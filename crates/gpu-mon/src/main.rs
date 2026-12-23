//! gpu-mon desktop: a tray icon with live GPU load and a dashboard window.
//! The same dashboard is served at <http://127.0.0.1:7420/> for any browser.

// No console window when started from Explorer or at sign-in.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod desktop;

use std::process::ExitCode;

use clap::Parser;
use gpu_mon::Settings;
use gpu_mon_web::ClaimError;

use desktop::{Running, UserEvent, os};

/// Live GPU monitor: tray icon plus a dashboard window.
#[derive(Debug, Parser)]
#[command(version)]
struct Cli {
    #[command(flatten)]
    settings: Settings,

    /// Start in the tray without opening the window (for starting at sign-in).
    #[arg(long)]
    minimized: bool,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(c) => c,
        Err(e) => {
            // No console to print to: show help, version and errors in a box.
            os::error_box(&e.to_string());
            return if e.use_stderr() {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    // Kept in `Running` and dropped last: the event loop ends the process with
    // `exit`, so a guard left here would never flush the final log lines.
    let log_guard = gpu_mon::init_file_logging();
    os::show_panics();
    let s = cli.settings;
    tracing::info!(
        version = env!("CARGO_PKG_VERSION"),
        port = s.port,
        "gpu-mon starting"
    );

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("gpu-mon-io")
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            os::error_box(&format!("Cannot start: {e}"));
            return ExitCode::FAILURE;
        }
    };

    // One instance per port: a second launch brings the first one forward.
    let listener = match runtime.block_on(gpu_mon_web::claim(s.port)) {
        Ok(l) => l,
        Err(ClaimError::GpuMon) => {
            // Let the running copy take the foreground; Windows otherwise
            // refuses focus to a process the user did not just click.
            os::allow_foreground();
            if !runtime.block_on(gpu_mon_web::request_show(s.port)) {
                // A headless gpu-mon-server holds the port: show it in the browser.
                os::open_in_browser(&s.url());
            }
            return ExitCode::SUCCESS;
        }
        Err(ClaimError::Other) => {
            os::error_box(&format!(
                "Port {} is used by another program.\nStart gpu-mon with --port <number> to use a different one.",
                s.port
            ));
            return ExitCode::FAILURE;
        }
        Err(ClaimError::Io(e)) => {
            os::error_box(&format!("Cannot listen on port {}: {e}", s.port));
            return ExitCode::FAILURE;
        }
    };
    let (hub, sampler) = match s.start_sampling() {
        Ok(v) => v,
        Err(e) => {
            os::error_box(&format!("Cannot start sampling: {e}"));
            return ExitCode::FAILURE;
        }
    };

    let (event_loop, proxy) = desktop::proxy_event_loop();
    let show_proxy = proxy.clone();
    let on_show: gpu_mon_web::ShowHook = std::sync::Arc::new(move || {
        let _ = show_proxy.send_event(UserEvent::Show);
    });
    let shutdown = gpu_mon_web::Shutdown::new();
    let router = gpu_mon_web::router(
        std::sync::Arc::clone(&hub),
        s.port,
        Some(on_show),
        shutdown.signal(),
    );
    let signal = shutdown.signal();
    runtime.spawn(async move {
        if let Err(e) = gpu_mon_web::serve(listener, router, signal).await {
            tracing::error!(error = %e, "server stopped with an error");
        }
    });
    tracing::info!(url = %s.url(), "serving");

    desktop::run(
        event_loop,
        Running {
            runtime,
            hub,
            sampler,
            shutdown,
            url: s.url(),
            start_hidden: cli.minimized,
            logs_to_file: log_guard.is_some(),
            log_guard,
        },
    )
}
