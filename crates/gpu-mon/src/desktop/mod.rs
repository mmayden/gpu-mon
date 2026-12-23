//! The desktop shell: a tray icon showing live load, and a window that shows
//! the dashboard served by the embedded server.
//!
//! Closing the window keeps gpu-mon running in the tray and frees the web view;
//! the tray menu's Quit ends it.

pub mod os;

use std::sync::Arc;
use std::time::Duration;

use gpu_mon::art::{self, Tone};
use gpu_mon_core::{Hub, Sampler, State};
use tao::dpi::LogicalSize;
use tao::event::{Event, StartCause, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::window::{Window, WindowBuilder};
use tokio::runtime::Runtime;
use tracing_appender::non_blocking::WorkerGuard;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{NewWindowResponse, WebContext, WebView, WebViewBuilder};

/// What the tray shows, computed off the UI thread.
#[derive(Debug, Clone)]
pub struct TrayStatus {
    load: Option<u32>,
    tone: Tone,
    tooltip: String,
}

#[derive(Debug)]
pub enum UserEvent {
    Show,
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    Status(TrayStatus),
}

/// Everything the running app owns. `quit` takes it apart in a set order.
pub struct Running {
    pub runtime: Runtime,
    pub hub: Arc<Hub>,
    pub sampler: Sampler,
    pub shutdown: gpu_mon_web::Shutdown,
    pub url: String,
    pub start_hidden: bool,
    /// False when logging fell back to standard error, which this windowed
    /// program does not have: the tray says so.
    pub logs_to_file: bool,
    pub log_guard: Option<WorkerGuard>,
}

/// The window and its web view. The web view must drop before the window.
struct Shown {
    #[expect(dead_code, reason = "held so the web view lives as long as the window")]
    webview: WebView,
    window: Window,
}

struct Ui {
    tray: Option<TrayIcon>,
    open_item: MenuItem,
    browser_item: MenuItem,
    quit_item: MenuItem,
    shown: Option<Shown>,
    web_context: WebContext,
    url: String,
    last_tone: Option<(Tone, Option<u32>)>,
}

pub fn proxy_event_loop() -> (
    tao::event_loop::EventLoop<UserEvent>,
    EventLoopProxy<UserEvent>,
) {
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    (event_loop, proxy)
}

/// Runs the tray and window until Quit. Never returns.
pub fn run(event_loop: tao::event_loop::EventLoop<UserEvent>, running: Running) -> ! {
    let proxy = event_loop.create_proxy();
    forward_tray_events(&proxy);
    spawn_status_feed(&running, proxy);

    let mut running = Some(running);
    let mut ui = Ui {
        tray: None,
        open_item: MenuItem::new("Open dashboard", true, None),
        browser_item: MenuItem::new("Open in browser", true, None),
        quit_item: MenuItem::new("Quit gpu-mon", true, None),
        shown: None,
        web_context: WebContext::new(gpu_mon::webview_dir()),
        url: running.as_ref().map(|r| r.url.clone()).unwrap_or_default(),
        last_tone: None,
    };

    event_loop.run(move |event, target, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            // Windows needs the tray created on the running event loop's thread.
            Event::NewEvents(StartCause::Init) => {
                ui.tray = build_tray(&ui);
                if ui.tray.is_none() {
                    tracing::warn!("tray icon unavailable; keeping the window open");
                }
                let start_hidden = running.as_ref().is_some_and(|r| r.start_hidden);
                if !start_hidden || ui.tray.is_none() {
                    ui.show(target);
                }
            }
            Event::UserEvent(
                UserEvent::Show
                | UserEvent::Tray(TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }),
            ) => ui.show(target),
            Event::UserEvent(UserEvent::Menu(e)) => {
                if e.id == ui.open_item.id() {
                    ui.show(target);
                } else if e.id == ui.browser_item.id() {
                    os::open_in_browser(&ui.url);
                } else if e.id == ui.quit_item.id() {
                    quit(&mut ui, &mut running);
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::UserEvent(UserEvent::Status(s)) => ui.update_tray(&s),
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                // Free the web view's processes; keep running in the tray.
                ui.shown = None;
                if ui.tray.is_none() {
                    quit(&mut ui, &mut running);
                    *control_flow = ControlFlow::Exit;
                }
            }
            Event::LoopDestroyed => quit(&mut ui, &mut running),
            _ => {}
        }
    })
}

/// Stops everything, each step bounded in time, so a hung driver call cannot
/// leave an invisible process behind. The log is flushed last.
fn quit(ui: &mut Ui, running: &mut Option<Running>) {
    ui.shown = None;
    ui.tray = None;
    if let Some(r) = running.take() {
        tracing::info!("quitting");
        r.shutdown.trigger();
        r.runtime.shutdown_timeout(Duration::from_secs(2));
        drop(r.sampler);
        tracing::info!("stopped");
        drop(r.log_guard);
    }
}

/// Routes tray and menu callbacks (which fire on other threads) into the loop.
fn forward_tray_events(proxy: &EventLoopProxy<UserEvent>) {
    let p = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = p.send_event(UserEvent::Tray(e));
    }));
    let p = proxy.clone();
    MenuEvent::set_event_handler(Some(Arc::new(move |e: MenuEvent| {
        let _ = p.send_event(UserEvent::Menu(e));
    })));
}

/// Sends the tray a status on every sample, and every two seconds regardless,
/// so a stalled sampler still turns the icon red.
fn spawn_status_feed(running: &Running, proxy: EventLoopProxy<UserEvent>) {
    let hub = Arc::clone(&running.hub);
    let logs_to_file = running.logs_to_file;
    running.runtime.spawn(async move {
        let mut rx = hub.subscribe();
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tokio::select! {
                changed = rx.changed() => if changed.is_err() { break },
                _ = tick.tick() => {}
            }
            if proxy
                .send_event(UserEvent::Status(status(&hub, logs_to_file)))
                .is_err()
            {
                break;
            }
        }
    });
}

fn status(hub: &Hub, logs_to_file: bool) -> TrayStatus {
    let health = hub.health();
    let latest = hub.latest();
    let gpu = latest.as_ref().and_then(|s| s.gpus.first());
    let tone = match health.state {
        State::Live => Tone::Live,
        State::Starting | State::Degraded => Tone::Degraded,
        State::Stale | State::Unavailable => Tone::Down,
    };
    let tooltip = match (health.state, gpu) {
        (State::Live | State::Degraded, Some(g)) => {
            let r = &g.reading;
            let mut parts = vec![format!(
                "GPU {}%",
                r.util_gpu_pct
                    .map_or_else(|| "n/a".into(), |v| v.to_string())
            )];
            if let Some(t) = r.temp_c {
                parts.push(format!("{t} °C"));
            }
            if let Some(p) = r.power_w {
                parts.push(format!("{p:.0} W"));
            }
            if let (Some(u), Some(t)) = (r.memory_used_bytes, r.memory_total_bytes) {
                parts.push(format!(
                    "VRAM {:.1}/{:.0} GiB",
                    u as f64 / 1_073_741_824.0,
                    t as f64 / 1_073_741_824.0
                ));
            }
            let suffix = if health.state == State::Degraded {
                " (degraded)"
            } else {
                ""
            };
            format!("gpu-mon: {}{suffix}", parts.join(" · "))
        }
        (state, _) => format!("gpu-mon: {}", state.label()),
    };
    let tooltip = if logs_to_file {
        tooltip
    } else {
        format!("{tooltip} · log file unavailable")
    };
    TrayStatus {
        load: gpu.and_then(|g| g.reading.util_gpu_pct),
        tone,
        tooltip,
    }
}

fn build_tray(ui: &Ui) -> Option<TrayIcon> {
    let menu = Menu::new();
    let sep = PredefinedMenuItem::separator();
    if let Err(e) = menu.append_items(&[&ui.open_item, &ui.browser_item, &sep, &ui.quit_item]) {
        tracing::error!(error = %e, "tray menu");
        return None;
    }
    let size = os::tray_icon_size();
    let icon = tray_icon::Icon::from_rgba(art::gauge(size, 0, Tone::Degraded), size, size).ok()?;
    TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip("gpu-mon: starting")
        .with_icon(icon)
        .build()
        .inspect_err(|e| tracing::error!(error = %e, "tray icon"))
        .ok()
}

impl Ui {
    fn update_tray(&mut self, s: &TrayStatus) {
        let Some(tray) = &self.tray else { return };
        let _ = tray.set_tooltip(Some(&s.tooltip));
        // Redraw only when the picture would change (load in 5% steps).
        let key = (s.tone, s.load.map(|l| l / 5));
        if self.last_tone != Some(key) {
            self.last_tone = Some(key);
            let size = os::tray_icon_size();
            if let Ok(icon) = tray_icon::Icon::from_rgba(
                art::gauge(size, s.load.unwrap_or(0), s.tone),
                size,
                size,
            ) {
                let _ = tray.set_icon(Some(icon));
            }
        }
        if let Some(shown) = &self.shown {
            shown.window.set_title(&s.tooltip);
        }
    }

    fn show(&mut self, target: &EventLoopWindowTarget<UserEvent>) {
        if let Some(shown) = &self.shown {
            shown.window.set_visible(true);
            shown.window.set_minimized(false);
            shown.window.set_focus();
            return;
        }
        match self.create_window(target) {
            Ok(shown) => self.shown = Some(shown),
            Err(e) => {
                // Most likely the WebView2 runtime is missing or broken.
                tracing::error!(error = %e, "cannot open the dashboard window; using the browser");
                os::open_in_browser(&self.url);
            }
        }
    }

    fn create_window(
        &mut self,
        target: &EventLoopWindowTarget<UserEvent>,
    ) -> Result<Shown, String> {
        let icon = tao::window::Icon::from_rgba(art::gauge(64, 60, Tone::Live), 64, 64).ok();
        let window = WindowBuilder::new()
            .with_title("gpu-mon")
            .with_inner_size(LogicalSize::new(1280.0, 900.0))
            .with_min_inner_size(LogicalSize::new(420.0, 320.0))
            .with_window_icon(icon)
            // Shown once the web view exists, so there is no blank flash, and
            // no window at all if the web view cannot start.
            .with_visible(false)
            .build(target)
            .map_err(|e| e.to_string())?;
        let nav_origin = self.url.trim_end_matches('/').to_owned();
        let webview = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_url(&self.url)
            .with_devtools(cfg!(debug_assertions))
            // Stay on the dashboard; anything else opens in the real browser.
            .with_navigation_handler(move |url| {
                let ours = url == nav_origin || url.starts_with(&format!("{nav_origin}/"));
                if !ours {
                    os::open_in_browser(&url);
                }
                ours
            })
            .with_new_window_req_handler(move |url, _| {
                os::open_in_browser(&url);
                NewWindowResponse::Deny
            })
            .build(&window)
            .map_err(|e| e.to_string())?;
        window.set_visible(true);
        window.set_focus();
        Ok(Shown { webview, window })
    }
}
