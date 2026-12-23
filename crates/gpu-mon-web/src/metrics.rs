//! Prometheus text exposition (format 0.0.4) of the latest sample and of the
//! collector's own health, so outside tools can graph long-term history and
//! alert when gpu-mon itself stops working.
//!
//! Names follow Prometheus conventions: base units (bytes, seconds, watts,
//! celsius, hertz), ratios as 0..1, `_total` for counters.

use std::fmt::Write;

use gpu_mon_core::{ClockLimit, GpuReading, GpuSample, Health, Sample, State};

/// Every clock-limit reason, so each gets a 0 or 1 series that alerts can use.
const CLOCK_LIMITS: [ClockLimit; 7] = [
    ClockLimit::Idle,
    ClockLimit::PowerCap,
    ClockLimit::Thermal,
    ClockLimit::HardwareSlowdown,
    ClockLimit::ClockSetting,
    ClockLimit::SyncBoost,
    ClockLimit::Display,
];

/// Renders the exposition. Readings are left out unless they are current
/// (state Live or Degraded): a frozen value would draw a flat line that looks
/// real. Per-GPU series carry only a `gpu` label; names and ids are on
/// `gpu_mon_gpu_info`, to be joined in queries.
pub fn render(health: &Health, latest: Option<&Sample>, refused_total: u64) -> String {
    let mut out = String::new();
    let mut family = |name: &str, kind: &str, help: &str, rows: &[(String, f64)]| {
        if rows.is_empty() {
            return;
        }
        let _ = writeln!(out, "# HELP {name} {help}");
        let _ = writeln!(out, "# TYPE {name} {kind}");
        for (labels, v) in rows {
            if v.is_finite() {
                let _ = writeln!(out, "{name}{labels} {v}");
            }
        }
    };
    let one = |v: f64| [(String::new(), v)];

    family(
        "gpu_mon_build_info",
        "gauge",
        "Always 1; the version is in the label.",
        &[(
            format!("{{version=\"{}\"}}", env!("CARGO_PKG_VERSION")),
            1.0,
        )],
    );
    let up = f64::from(u8::from(health.state.is_healthy()));
    family(
        "gpu_mon_up",
        "gauge",
        "1 when samples are arriving on time.",
        &one(up),
    );
    family(
        "gpu_mon_samples_total",
        "counter",
        "Successful sampling ticks since start.",
        &one(health.samples_total as f64),
    );
    family(
        "gpu_mon_sample_errors_total",
        "counter",
        "Failed sampling ticks since start.",
        &one(health.errors_total as f64),
    );
    family(
        "gpu_mon_per_app_up",
        "gauge",
        "1 when per-app GPU data is available.",
        &one(f64::from(u8::from(health.per_app_error.is_none()))),
    );
    family(
        "gpu_mon_refused_requests_total",
        "counter",
        "Requests refused because another site or host name sent them.",
        &one(refused_total as f64),
    );
    if let Some(age) = health.last_sample_age_ms {
        family(
            "gpu_mon_last_sample_age_seconds",
            "gauge",
            "Age of the newest sample.",
            &one(age as f64 / 1000.0),
        );
    }

    let current = matches!(health.state, State::Live | State::Degraded);
    let Some(sample) = latest.filter(|_| current) else {
        return out;
    };
    let gpus = &sample.gpus;
    let label = |g: &GpuSample| format!("{{gpu=\"{}\"}}", g.info.index);
    let rows = |f: &dyn Fn(&GpuSample) -> Option<f64>| -> Vec<(String, f64)> {
        gpus.iter()
            .filter_map(|g| f(g).map(|v| (label(g), v)))
            .collect()
    };
    let reading = |f: &dyn Fn(&GpuReading) -> Option<f64>| rows(&|g| f(&g.reading));
    let ratio = |v: Option<u32>| v.map(|v| f64::from(v) / 100.0);
    let mhz = |v: Option<u32>| v.map(|m| f64::from(m) * 1e6);

    family(
        "gpu_mon_gpu_info",
        "gauge",
        "Always 1; the GPU's name, UUID and driver are in the labels.",
        &gpus
            .iter()
            .map(|g| {
                (
                    format!(
                        "{{gpu=\"{}\",name=\"{}\",uuid=\"{}\",driver_version=\"{}\"}}",
                        g.info.index,
                        escape(&g.info.name),
                        escape(g.info.uuid.as_deref().unwrap_or("")),
                        escape(g.info.driver_version.as_deref().unwrap_or(""))
                    ),
                    1.0,
                )
            })
            .collect::<Vec<_>>(),
    );
    family(
        "gpu_mon_gpu_utilization_ratio",
        "gauge",
        "Share of time a kernel was running.",
        &reading(&|r| ratio(r.util_gpu_pct)),
    );
    family(
        "gpu_mon_memory_utilization_ratio",
        "gauge",
        "Share of time device memory was being read or written.",
        &reading(&|r| ratio(r.util_memory_pct)),
    );
    family(
        "gpu_mon_encoder_utilization_ratio",
        "gauge",
        "Video encoder load.",
        &reading(&|r| ratio(r.encoder_pct)),
    );
    family(
        "gpu_mon_decoder_utilization_ratio",
        "gauge",
        "Video decoder load.",
        &reading(&|r| ratio(r.decoder_pct)),
    );
    family(
        "gpu_mon_memory_used_bytes",
        "gauge",
        "VRAM in use.",
        &reading(&|r| r.memory_used_bytes.map(|b| b as f64)),
    );
    family(
        "gpu_mon_memory_total_bytes",
        "gauge",
        "VRAM installed.",
        &reading(&|r| r.memory_total_bytes.map(|b| b as f64)),
    );
    family(
        "gpu_mon_temperature_celsius",
        "gauge",
        "GPU core temperature.",
        &reading(&|r| r.temp_c.map(f64::from)),
    );
    family(
        "gpu_mon_temperature_slowdown_celsius",
        "gauge",
        "Temperature at which the GPU starts slowing itself down.",
        &rows(&|g| g.info.temp_slowdown_c.map(f64::from)),
    );
    family(
        "gpu_mon_power_watts",
        "gauge",
        "Power draw.",
        &reading(&|r| r.power_w),
    );
    family(
        "gpu_mon_power_limit_watts",
        "gauge",
        "Enforced power limit.",
        &reading(&|r| r.power_limit_w),
    );
    family(
        "gpu_mon_fan_speed_ratio",
        "gauge",
        "Average fan speed.",
        &reading(&|r| ratio(r.fan_pct)),
    );
    family(
        "gpu_mon_clock_graphics_hertz",
        "gauge",
        "Graphics clock.",
        &reading(&|r| mhz(r.clock_graphics_mhz)),
    );
    family(
        "gpu_mon_clock_graphics_max_hertz",
        "gauge",
        "Highest graphics clock the GPU supports.",
        &rows(&|g| mhz(g.info.clock_graphics_max_mhz)),
    );
    family(
        "gpu_mon_clock_memory_hertz",
        "gauge",
        "Memory clock.",
        &reading(&|r| mhz(r.clock_memory_mhz)),
    );
    family(
        "gpu_mon_clock_limited",
        "gauge",
        "1 while this reason holds the clocks down.",
        &gpus
            .iter()
            .filter_map(|g| g.reading.clock_limits.as_ref().map(|l| (g, l)))
            .flat_map(|(g, limits)| {
                CLOCK_LIMITS.iter().map(move |reason| {
                    (
                        format!(
                            "{{gpu=\"{}\",reason=\"{}\"}}",
                            g.info.index,
                            reason_label(*reason)
                        ),
                        f64::from(u8::from(limits.contains(reason))),
                    )
                })
            })
            .collect::<Vec<_>>(),
    );
    family(
        "gpu_mon_performance_state",
        "gauge",
        "Performance state, 0 fastest to 15.",
        &reading(&|r| r.pstate.map(f64::from)),
    );
    family(
        "gpu_mon_pcie_receive_bytes_per_second",
        "gauge",
        "PCI Express traffic into the GPU.",
        &reading(&|r| r.pcie_rx_kb_s.map(|k| f64::from(k) * 1000.0)),
    );
    family(
        "gpu_mon_pcie_transmit_bytes_per_second",
        "gauge",
        "PCI Express traffic out of the GPU.",
        &reading(&|r| r.pcie_tx_kb_s.map(|k| f64::from(k) * 1000.0)),
    );
    out
}

/// Stable label values for clock-limit reasons.
fn reason_label(l: ClockLimit) -> &'static str {
    match l {
        ClockLimit::Idle => "idle",
        ClockLimit::PowerCap => "power_cap",
        ClockLimit::Thermal => "thermal",
        ClockLimit::HardwareSlowdown => "hardware_slowdown",
        ClockLimit::ClockSetting => "clock_setting",
        ClockLimit::SyncBoost => "sync_boost",
        ClockLimit::Display => "display",
    }
}

/// Escapes a label value: backslash, double quote and newline.
fn escape(s: &str) -> String {
    s.replace('\\', r"\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpu_mon_core::GpuInfo;
    use std::sync::Arc;

    fn health(state: State) -> Health {
        Health {
            state,
            last_sample_unix_ms: Some(1000),
            last_sample_age_ms: Some(500),
            samples_total: 10,
            errors_total: 1,
            last_error: None,
            interval_ms: 1000,
            stale_after_ms: 3000,
            per_app_error: Some("counters off".into()),
        }
    }

    fn sample() -> Sample {
        Sample {
            seq: 1,
            at_unix_ms: 1000,
            took_ms: 2,
            per_app_error: None,
            gpus: vec![GpuSample {
                info: Arc::new(GpuInfo {
                    index: 0,
                    name: "Quote \" back\\slash\nGPU".into(),
                    uuid: Some("GPU-1".into()),
                    pci_bus_id: None,
                    pci_device_id: None,
                    driver_version: None,
                    memory_total_bytes: None,
                    temp_slowdown_c: Some(90),
                    temp_shutdown_c: None,
                    clock_graphics_max_mhz: None,
                    clock_memory_max_mhz: None,
                }),
                reading: GpuReading {
                    util_gpu_pct: Some(37),
                    temp_c: Some(53),
                    clock_limits: Some(vec![ClockLimit::Thermal]),
                    ..GpuReading::default()
                },
            }],
        }
    }

    #[test]
    fn exposes_health_and_readings() {
        let text = render(&health(State::Live), Some(&sample()), 4);
        assert!(text.contains("gpu_mon_up 1\n"));
        assert!(text.contains("gpu_mon_per_app_up 0\n"));
        assert!(text.contains("gpu_mon_refused_requests_total 4\n"));
        assert!(text.contains("gpu_mon_last_sample_age_seconds 0.5\n"));
        assert!(text.contains(r#"gpu_mon_gpu_info{gpu="0",name="Quote \" back\\slash\nGPU",uuid="GPU-1",driver_version=""} 1"#));
        assert!(text.contains(r#"gpu_mon_gpu_utilization_ratio{gpu="0"} 0.37"#));
        assert!(text.contains(r#"gpu_mon_clock_limited{gpu="0",reason="thermal"} 1"#));
        assert!(text.contains(r#"gpu_mon_clock_limited{gpu="0",reason="power_cap"} 0"#));
        assert!(text.contains("gpu_mon_temperature_slowdown_celsius{gpu=\"0\"} 90"));
        // Missing readings are left out, not reported as zero.
        assert!(!text.contains("gpu_mon_power_watts"));
    }

    #[test]
    fn readings_are_left_out_when_not_current() {
        for state in [State::Stale, State::Unavailable] {
            let text = render(&health(state), Some(&sample()), 0);
            assert!(text.contains("gpu_mon_up 0\n"));
            assert!(!text.contains("gpu_mon_temperature_celsius"), "{state:?}");
        }
        let text = render(&health(State::Degraded), Some(&sample()), 0);
        assert!(text.contains("gpu_mon_temperature_celsius"));
    }
}
