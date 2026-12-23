//! The dashboard page and the live fragment pushed to it once per sample.

use std::sync::Arc;

use gpu_mon_core::{ClockLimit, GpuProcess, GpuReading, GpuSample, Health, Sample, State};
use maud::{DOCTYPE, Html, html};

use crate::chart::{Chart, RefLine, Series};
use crate::format::{gib, mb_s, num, thousands, watts};

/// Time windows the page offers, in seconds.
pub const WINDOWS: [u64; 3] = [60, 300, 900];
const PROCESS_ROWS: usize = 12;

/// What one viewer is looking at: chosen by the page's query string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct View {
    pub window_s: u64,
    pub gpu: usize,
}

impl View {
    pub fn query(self) -> String {
        format!("window={}&gpu={}", self.window_s, self.gpu)
    }
}

/// Severity of a reading, shown with an icon and a word, never colour alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warning,
    Critical,
}

impl Level {
    fn class(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warning => "warning",
            Self::Critical => "critical",
        }
    }
}

/// The whole page. The live region inside it is replaced by each stream frame.
pub fn page(view: View, health: &Health, samples: &[Arc<Sample>]) -> Html {
    let latest = samples.last();
    let gpus = latest.map(|s| s.gpus.as_slice()).unwrap_or_default();
    let title = gpus.get(view.gpu).map_or_else(
        || "gpu-mon".to_owned(),
        |g| format!("{} · gpu-mon", g.info.name),
    );
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                meta name="color-scheme" content="light dark";
                title { (title) }
                link rel="stylesheet" href="/assets/app.css";
                link rel="icon" href="/assets/icon.svg" type="image/svg+xml";
                // Applies the saved theme before first paint, so there is no flash.
                script src="/assets/theme.js" {}
                script src="/assets/app.js" defer {}
                noscript { meta http-equiv="refresh" content="2"; }
            }
            body {
                header class="top" {
                    div class="brand" {
                        span class="pulse" aria-hidden="true" {}
                        "gpu-mon"
                    }
                    nav class="controls" aria-label="View" {
                        div class="seg" role="group" aria-label="Time window" {
                            @for w in WINDOWS {
                                a href={"?" (View { window_s: w, ..view }.query())}
                                    aria-current=[(w == view.window_s).then_some("true")] {
                                    (window_label(w))
                                }
                            }
                        }
                        @if gpus.len() > 1 {
                            div class="seg" role="group" aria-label="GPU" {
                                @for g in gpus {
                                    @let i = g.info.index as usize;
                                    a href={"?" (View { gpu: i, ..view }.query())}
                                        aria-current=[(i == view.gpu).then_some("true")] {
                                        "GPU " (i)
                                    }
                                }
                            }
                        }
                        button type="button" id="theme" class="ghost" aria-label="Colour theme" { "Theme: auto" }
                    }
                }
                div id="conn" class="banner" role="status" hidden {
                    span class="icon warning" aria-hidden="true" { "!" }
                    "Lost connection to the gpu-mon service. Retrying; the numbers below are frozen."
                }
                main id="live" data-stream={"/api/v1/stream?" (view.query())} aria-live="off" {
                    (live(view, health, samples))
                }
                footer {
                    "Readings from NVIDIA NVML; per-app use from Windows GPU counters. "
                    a href="/api/v1/snapshot" { "JSON" } " · "
                    a href="/metrics" { "Prometheus metrics" } " · "
                    a href="/healthz" { "Health" }
                }
            }
        }
    }
}

fn window_label(s: u64) -> String {
    if s.is_multiple_of(60) {
        format!("{} min", s / 60)
    } else {
        format!("{s} s")
    }
}

/// The live region: status, figures, charts and processes.
pub fn live(view: View, health: &Health, samples: &[Arc<Sample>]) -> Html {
    let latest = samples.last();
    let gpu = latest.and_then(|s| s.gpus.get(view.gpu));
    html! {
        (status(health, latest.map(AsRef::as_ref), gpu))
        @match gpu {
            Some(g) => {
                (figures(g))
                section class="charts" aria-label="History" {
                    @for c in charts(view, health, samples) { (c.render()) }
                }
                (processes(g))
            }
            None => {
                section class="empty" {
                    @match health.state {
                        State::Starting => p { "Waiting for the first reading…" },
                        _ => {
                            p { "No GPU reading available." }
                            @if let Some(e) = &health.last_error { p class="muted" { (e) } }
                        }
                    }
                }
            }
        }
    }
}

fn status(health: &Health, latest: Option<&Sample>, gpu: Option<&GpuSample>) -> Html {
    let (level, icon) = match health.state {
        State::Live => (Level::Ok, "✓"),
        State::Starting | State::Degraded => (Level::Warning, "!"),
        State::Stale | State::Unavailable => (Level::Critical, "✕"),
    };
    html! {
        section class="status" {
            span class={"pill " (level.class())} data-state=(format!("{:?}", health.state).to_lowercase()) {
                span class="icon" aria-hidden="true" { (icon) }
                (health.state.label())
            }
            @if let Some(g) = gpu {
                span class="gpu-name" { (g.info.name) }
                span class="muted" {
                    @if let Some(d) = &g.info.driver_version { "Driver " (d) }
                    @if let Some(link) = g.reading.pcie_link_gen {
                        " · PCIe Gen " (link)
                        @if let Some(w) = g.reading.pcie_link_width { " x" (w) }
                    }
                }
            }
            @if let Some(s) = latest {
                span class="muted right" data-sample-at=(s.at_unix_ms) {
                    "Sample #" (thousands(s.seq.cast_signed())) " · took " (s.took_ms) " ms"
                }
            }
            @if !matches!(health.state, State::Live | State::Starting) {
                @if let Some(e) = &health.last_error {
                    p class="status-detail" { (e) }
                }
            }
        }
    }
}

fn level_for(v: f64, warn: f64, crit: f64) -> Level {
    if v >= crit {
        Level::Critical
    } else if v >= warn {
        Level::Warning
    } else {
        Level::Ok
    }
}

/// A thin meter: fill share 0..1, coloured by level, on a track of the same ramp.
fn meter(share: Option<f64>, level: Level, label: &str) -> Html {
    let pct = share.map_or(0.0, |s| (s * 100.0).clamp(0.0, 100.0));
    html! {
        svg class={"meter " (level.class())} width="100%" height="6" role="img" aria-label=(label) {
            rect class="track" width="100%" height="6" rx="3" {}
            @if pct > 0.0 {
                rect class="fill" width={(format!("{pct:.1}")) "%"} height="6" rx="3" {}
            }
        }
    }
}

fn level_note(level: Level, words: &str) -> Html {
    html! {
        @if level != Level::Ok {
            span class={"flag " (level.class())} {
                span class="icon" aria-hidden="true" { @if level == Level::Critical { "✕" } @else { "!" } }
                (words)
            }
        }
    }
}

fn figures(g: &GpuSample) -> Html {
    let r = &g.reading;
    let info = &g.info;
    let used = r.memory_used_bytes.map(gib);
    let total = r.memory_total_bytes.map(gib);
    let vram_share = used.zip(total).map(|(u, t)| u / t);
    let vram_level = vram_share.map_or(Level::Ok, |s| level_for(s, 0.90, 0.97));
    let slowdown = info.temp_slowdown_c.map(f64::from);
    let temp = r.temp_c.map(f64::from);
    let temp_level = match (temp, slowdown) {
        (Some(t), Some(s)) => level_for(t, s - 15.0, s - 5.0),
        (Some(t), None) => level_for(t, 83.0, 90.0),
        _ => Level::Ok,
    };
    let power_share = r.power_w.zip(r.power_limit_w).map(|(p, l)| p / l);
    let power_level = power_share.map_or(Level::Ok, |s| level_for(s, 0.95, 1.05));
    let util = r.util_gpu_pct.map(f64::from);
    html! {
        section class="figures" aria-label="Now" {
            div class="hero card" {
                div class="label" { "GPU load" }
                div class="hero-value" {
                    (num(util, 0)) @if util.is_some() { span class="unit" { "%" } }
                }
                (meter(util.map(|u| u / 100.0), Level::Ok, "GPU load"))
                div class="sub" {
                    "Memory controller " (num(r.util_memory_pct.map(f64::from), 0)) "%"
                    @if let Some(p) = r.pstate { " · P" (p) }
                }
            }
            div class="tiles" {
                div class="tile card" {
                    div class="label" { "VRAM" }
                    div class="value" { (num(used, 1)) span class="unit" { " / " (num(total, 1)) " GiB" } }
                    (meter(vram_share, vram_level, "VRAM used"))
                    div class="sub" { (level_note(vram_level, "Nearly full")) }
                }
                div class="tile card" {
                    div class="label" { "Temperature" }
                    div class="value" { (num(temp, 0)) span class="unit" { " °C" } }
                    (meter(temp.zip(slowdown).map(|(t, s)| t / s), temp_level, "Temperature against slowdown point"))
                    div class="sub" {
                        (level_note(temp_level, "Hot"))
                        @if let Some(s) = info.temp_slowdown_c { " Slows down at " (s) " °C" }
                    }
                }
                div class="tile card" {
                    div class="label" { "Power" }
                    div class="value" { (r.power_w.map_or_else(|| "n/a".into(), watts)) span class="unit" { " W" } }
                    (meter(power_share, power_level, "Power against limit"))
                    div class="sub" {
                        (level_note(power_level, "At limit"))
                        @if let Some(l) = r.power_limit_w { " Limit " (watts(l)) " W" }
                    }
                }
                div class="tile card" {
                    div class="label" { "Fan" }
                    div class="value" { (num(r.fan_pct.map(f64::from), 0)) span class="unit" { " %" } }
                    (meter(r.fan_pct.map(|f| f64::from(f) / 100.0), Level::Ok, "Fan speed"))
                    div class="sub" { @if r.fan_pct == Some(0) { "Fans stopped (normal at low load)" } }
                }
                div class="tile card" {
                    div class="label" { "Graphics clock" }
                    div class="value" { (num(r.clock_graphics_mhz.map(f64::from), 0)) span class="unit" { " MHz" } }
                    (meter(r.clock_graphics_mhz.zip(info.clock_graphics_max_mhz).map(|(c, m)| f64::from(c) / f64::from(m)), Level::Ok, "Graphics clock against maximum"))
                    div class="sub" {
                        "Memory " (num(r.clock_memory_mhz.map(f64::from), 0)) " MHz"
                    }
                }
                div class="tile card" {
                    div class="label" { "Clocks limited by" }
                    (clock_limits(r))
                }
                div class="tile card" {
                    div class="label" { "Video engines" }
                    div class="value" {
                        (num(r.encoder_pct.map(f64::from), 0)) span class="unit" { "% enc" } " "
                        (num(r.decoder_pct.map(f64::from), 0)) span class="unit" { "% dec" }
                    }
                }
                div class="tile card" {
                    div class="label" { "PCIe traffic" }
                    div class="value" {
                        (num(r.pcie_rx_kib_s.map(mb_s), 0)) span class="unit" { " MB/s in" }
                    }
                    div class="sub" { (num(r.pcie_tx_kib_s.map(mb_s), 0)) " MB/s out" }
                }
            }
        }
    }
}

fn clock_limits(r: &GpuReading) -> Html {
    html! {
        @match &r.clock_limits {
            None => div class="value" { "n/a" },
            Some(list) if list.is_empty() => div class="value" { "Nothing" },
            Some(list) => {
                ul class="limits" {
                    @for l in list {
                        li {
                            @if l.is_concerning() {
                                span class="flag warning" { span class="icon" aria-hidden="true" { "!" } (l.label()) }
                            } @else {
                                (l.label())
                            }
                        }
                    }
                }
                @if list.contains(&ClockLimit::Idle) { div class="sub" { "Low clocks because there is little work" } }
            }
        }
    }
}

fn charts(view: View, health: &Health, samples: &[Arc<Sample>]) -> Vec<Chart> {
    let Some(last) = samples.last() else {
        return Vec::new();
    };
    let t1 = last.at_unix_ms;
    let t0 = t1.saturating_sub(view.window_s * 1000);
    let in_window: Vec<&Sample> = samples
        .iter()
        .filter(|s| s.at_unix_ms >= t0)
        .map(AsRef::as_ref)
        .collect();
    let times: Vec<u64> = in_window.iter().map(|s| s.at_unix_ms).collect();
    let pick = |f: &dyn Fn(&GpuSample) -> Option<f64>| -> Vec<Option<f64>> {
        in_window
            .iter()
            .map(|s| s.gpus.get(view.gpu).and_then(f))
            .collect()
    };
    let gpu = last.gpus.get(view.gpu);
    let info = gpu.map(|g| &g.info);
    let gap_ms = (health.interval_ms * 3).max(3000);
    let base = |id, title, unit, decimals, y_min_top, series, reference| Chart {
        id,
        title,
        unit,
        decimals,
        times: times.clone(),
        t0,
        t1,
        y_min_top,
        series,
        reference,
        gap_ms,
    };
    let s = |name, slot, values| Series { name, slot, values };
    vec![
        base(
            "c-util",
            "Utilization",
            "%",
            0,
            100.0,
            vec![
                s("GPU", 1, pick(&|g| g.reading.util_gpu_pct.map(f64::from))),
                s(
                    "Memory controller",
                    2,
                    pick(&|g| g.reading.util_memory_pct.map(f64::from)),
                ),
                s(
                    "Encoder",
                    3,
                    pick(&|g| g.reading.encoder_pct.map(f64::from)),
                ),
                s(
                    "Decoder",
                    4,
                    pick(&|g| g.reading.decoder_pct.map(f64::from)),
                ),
            ],
            None,
        ),
        base(
            "c-vram",
            "VRAM used",
            "GiB",
            1,
            info.and_then(|i| i.memory_total_bytes).map_or(1.0, gib),
            vec![s(
                "Used",
                1,
                pick(&|g| g.reading.memory_used_bytes.map(gib)),
            )],
            None,
        ),
        base(
            "c-temp",
            "Temperature",
            "°C",
            0,
            50.0,
            vec![s("GPU", 1, pick(&|g| g.reading.temp_c.map(f64::from)))],
            info.and_then(|i| i.temp_slowdown_c).map(|v| RefLine {
                name: "Slowdown",
                value: f64::from(v),
            }),
        ),
        base(
            "c-power",
            "Power",
            "W",
            0,
            50.0,
            vec![s("Draw", 1, pick(&|g| g.reading.power_w))],
            gpu.and_then(|g| g.reading.power_limit_w).map(|v| RefLine {
                name: "Limit",
                value: v,
            }),
        ),
        base(
            "c-clock",
            "Graphics clock",
            "MHz",
            0,
            500.0,
            vec![s(
                "Graphics",
                1,
                pick(&|g| g.reading.clock_graphics_mhz.map(f64::from)),
            )],
            info.and_then(|i| i.clock_graphics_max_mhz)
                .map(|v| RefLine {
                    name: "Max",
                    value: f64::from(v),
                }),
        ),
        base(
            "c-pcie",
            "PCIe traffic",
            "MB/s",
            0,
            10.0,
            vec![
                s(
                    "In (to GPU)",
                    1,
                    pick(&|g| g.reading.pcie_rx_kib_s.map(mb_s)),
                ),
                s(
                    "Out (from GPU)",
                    2,
                    pick(&|g| g.reading.pcie_tx_kib_s.map(mb_s)),
                ),
            ],
            None,
        ),
    ]
}

fn processes(g: &GpuSample) -> Html {
    html! {
        section class="procs card" aria-label="Apps using the GPU" {
            h3 { "Apps using the GPU" }
            @match &g.reading.processes {
                None => p class="muted" { "Per-app data is not available right now." },
                Some(list) if list.is_empty() => p class="muted" { "No app is using the GPU." },
                Some(list) => {
                    table {
                        thead {
                            tr {
                                th scope="col" { "App" }
                                th scope="col" class="num" { "PID" }
                                th scope="col" class="num" { "GPU" }
                                th scope="col" class="num" { "3D" }
                                th scope="col" class="num" { "Compute" }
                                th scope="col" class="num" { "Copy" }
                                th scope="col" class="num" { "Encode" }
                                th scope="col" class="num" { "Decode" }
                                th scope="col" class="num" { "VRAM" }
                            }
                        }
                        tbody {
                            @for p in list.iter().take(PROCESS_ROWS) { (process_row(p)) }
                        }
                    }
                    @if list.len() > PROCESS_ROWS {
                        p class="muted" { (list.len() - PROCESS_ROWS) " more not shown." }
                    }
                }
            }
        }
    }
}

fn process_row(p: &GpuProcess) -> Html {
    let pct = |v: f64| num(Some(v), 1) + "%";
    html! {
        tr {
            td { (p.name) }
            td class="num" { (p.pid) }
            td class="num strong" { (pct(p.util_pct)) }
            td class="num" { (pct(p.three_d_pct)) }
            td class="num" { (pct(p.compute_pct)) }
            td class="num" { (pct(p.copy_pct)) }
            td class="num" { (pct(p.video_encode_pct)) }
            td class="num" { (pct(p.video_decode_pct)) }
            td class="num" {
                @match p.dedicated_bytes {
                    Some(b) if b >= 1 << 30 => { (num(Some(gib(b)), 1)) " GiB" }
                    Some(b) => { (num(Some(b as f64 / (1024.0 * 1024.0)), 0)) " MiB" }
                    None => span title="Windows reported an impossible value" { "n/a" },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpu_mon_core::{GpuInfo, Hub, now_unix_ms};
    use std::time::Duration;

    fn info() -> Arc<GpuInfo> {
        Arc::new(GpuInfo {
            index: 0,
            name: "Test <GPU>".into(),
            uuid: None,
            pci_bus_id: None,
            driver_version: Some("1.0".into()),
            memory_total_bytes: Some(24 << 30),
            temp_slowdown_c: Some(99),
            temp_shutdown_c: Some(104),
            clock_graphics_max_mhz: Some(3000),
            clock_memory_max_mhz: Some(10_000),
        })
    }

    fn hub_with(n: u64) -> Arc<Hub> {
        let hub = Hub::new(Duration::from_secs(1), 100);
        let info = info();
        let now = now_unix_ms();
        for i in 0..n {
            let reading = GpuReading {
                util_gpu_pct: Some(u32::try_from(i * 10 % 100).unwrap()),
                memory_used_bytes: Some(3 << 30),
                memory_total_bytes: Some(24 << 30),
                temp_c: Some(96),
                power_w: Some(41.5),
                power_limit_w: Some(450.0),
                clock_limits: Some(vec![ClockLimit::Thermal]),
                processes: Some(vec![GpuProcess {
                    pid: 7,
                    name: "<evil>.exe".into(),
                    util_pct: 12.0,
                    dedicated_bytes: None,
                    ..GpuProcess::default()
                }]),
                ..GpuReading::default()
            };
            hub.publish(
                vec![GpuSample {
                    info: Arc::clone(&info),
                    reading,
                }],
                now - (n - i) * 1000,
                Duration::from_millis(3),
            );
        }
        hub
    }

    #[test]
    fn page_renders_and_escapes_untrusted_names() {
        let hub = hub_with(20);
        let html = page(
            View {
                window_s: 60,
                gpu: 0,
            },
            &hub.health(now_unix_ms()),
            &hub.since(0),
        )
        .into_string();
        assert!(html.contains("Test &lt;GPU&gt;"));
        assert!(html.contains("&lt;evil&gt;.exe"));
        assert!(!html.contains("<evil>"));
        // Severe temperature is flagged with a word, not colour alone.
        assert!(html.contains("Hot"));
        assert!(html.contains("Thermal"));
    }

    #[test]
    fn live_without_samples_says_waiting() {
        let hub = Hub::new(Duration::from_secs(1), 10);
        let html = live(
            View {
                window_s: 60,
                gpu: 0,
            },
            &hub.health(0),
            &[],
        )
        .into_string();
        assert!(html.contains("Waiting for the first reading"));
    }

    #[test]
    fn missing_gpu_index_is_handled() {
        let hub = hub_with(3);
        let html = live(
            View {
                window_s: 60,
                gpu: 5,
            },
            &hub.health(now_unix_ms()),
            &hub.since(0),
        )
        .into_string();
        assert!(html.contains("No GPU reading"));
    }
}
