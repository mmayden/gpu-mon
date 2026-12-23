//! Prometheus text exposition (format 0.0.4) of the latest sample and of the
//! collector's own health, so outside tools can graph long-term history and
//! alert when gpu-mon itself stops working.
//!
//! Names follow Prometheus conventions: base units (bytes, seconds, watts,
//! celsius, hertz), ratios as 0..1, `_total` for counters.

use std::fmt::Write;

use gpu_mon_core::{Health, Sample};

pub fn render(health: &Health, latest: Option<&Sample>) -> String {
    let mut out = String::new();
    let mut family = |name: &str, kind: &str, help: &str, rows: &[(String, f64)]| {
        let _ = writeln!(out, "# HELP {name} {help}");
        let _ = writeln!(out, "# TYPE {name} {kind}");
        for (labels, v) in rows {
            if v.is_finite() {
                let _ = writeln!(out, "{name}{labels} {v}");
            }
        }
    };

    let up = f64::from(u8::from(health.state.is_healthy()));
    family(
        "gpu_mon_up",
        "gauge",
        "1 when samples are arriving on time.",
        &[(String::new(), up)],
    );
    family(
        "gpu_mon_samples_total",
        "counter",
        "Successful sampling ticks since start.",
        &[(String::new(), health.samples_total as f64)],
    );
    family(
        "gpu_mon_sample_errors_total",
        "counter",
        "Failed sampling ticks since start.",
        &[(String::new(), health.errors_total as f64)],
    );
    if let Some(age) = health.last_sample_age_ms {
        family(
            "gpu_mon_last_sample_age_seconds",
            "gauge",
            "Age of the newest sample.",
            &[(String::new(), age as f64 / 1000.0)],
        );
    }

    let Some(sample) = latest else { return out };
    let gpus = &sample.gpus;
    let label = |g: &gpu_mon_core::GpuSample| {
        format!(
            "{{gpu=\"{}\",name=\"{}\",uuid=\"{}\"}}",
            g.info.index,
            escape(&g.info.name),
            escape(g.info.uuid.as_deref().unwrap_or(""))
        )
    };
    let rows = |f: &dyn Fn(&gpu_mon_core::GpuReading) -> Option<f64>| -> Vec<(String, f64)> {
        gpus.iter()
            .filter_map(|g| f(&g.reading).map(|v| (label(g), v)))
            .collect()
    };
    let ratio = |v: Option<u32>| v.map(|v| f64::from(v) / 100.0);

    family(
        "gpu_mon_gpu_utilization_ratio",
        "gauge",
        "Share of time a kernel was running.",
        &rows(&|r| ratio(r.util_gpu_pct)),
    );
    family(
        "gpu_mon_memory_utilization_ratio",
        "gauge",
        "Share of time device memory was being read or written.",
        &rows(&|r| ratio(r.util_memory_pct)),
    );
    family(
        "gpu_mon_encoder_utilization_ratio",
        "gauge",
        "Video encoder load.",
        &rows(&|r| ratio(r.encoder_pct)),
    );
    family(
        "gpu_mon_decoder_utilization_ratio",
        "gauge",
        "Video decoder load.",
        &rows(&|r| ratio(r.decoder_pct)),
    );
    family(
        "gpu_mon_memory_used_bytes",
        "gauge",
        "VRAM in use.",
        &rows(&|r| r.memory_used_bytes.map(|b| b as f64)),
    );
    family(
        "gpu_mon_memory_total_bytes",
        "gauge",
        "VRAM installed.",
        &rows(&|r| r.memory_total_bytes.map(|b| b as f64)),
    );
    family(
        "gpu_mon_temperature_celsius",
        "gauge",
        "GPU core temperature.",
        &rows(&|r| r.temp_c.map(f64::from)),
    );
    family(
        "gpu_mon_power_watts",
        "gauge",
        "Power draw.",
        &rows(&|r| r.power_w),
    );
    family(
        "gpu_mon_power_limit_watts",
        "gauge",
        "Enforced power limit.",
        &rows(&|r| r.power_limit_w),
    );
    family(
        "gpu_mon_fan_speed_ratio",
        "gauge",
        "Average fan speed.",
        &rows(&|r| ratio(r.fan_pct)),
    );
    family(
        "gpu_mon_clock_graphics_hertz",
        "gauge",
        "Graphics clock.",
        &rows(&|r| r.clock_graphics_mhz.map(|m| f64::from(m) * 1e6)),
    );
    family(
        "gpu_mon_clock_memory_hertz",
        "gauge",
        "Memory clock.",
        &rows(&|r| r.clock_memory_mhz.map(|m| f64::from(m) * 1e6)),
    );
    family(
        "gpu_mon_performance_state",
        "gauge",
        "Performance state, 0 fastest to 15.",
        &rows(&|r| r.pstate.map(f64::from)),
    );
    family(
        "gpu_mon_pcie_receive_bytes_per_second",
        "gauge",
        "PCIe traffic into the GPU.",
        &rows(&|r| r.pcie_rx_kib_s.map(|k| f64::from(k) * 1000.0)),
    );
    family(
        "gpu_mon_pcie_transmit_bytes_per_second",
        "gauge",
        "PCIe traffic out of the GPU.",
        &rows(&|r| r.pcie_tx_kib_s.map(|k| f64::from(k) * 1000.0)),
    );
    out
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
    use gpu_mon_core::{GpuInfo, GpuReading, GpuSample, State};
    use std::sync::Arc;

    #[test]
    fn exposes_health_and_readings() {
        let health = Health {
            state: State::Live,
            last_sample_unix_ms: Some(1000),
            last_sample_age_ms: Some(500),
            samples_total: 10,
            errors_total: 1,
            last_error: None,
            interval_ms: 1000,
        };
        let sample = Sample {
            seq: 1,
            at_unix_ms: 1000,
            took_ms: 2,
            gpus: vec![GpuSample {
                info: Arc::new(GpuInfo {
                    index: 0,
                    name: "Quote \" GPU".into(),
                    uuid: Some("GPU-1".into()),
                    pci_bus_id: None,
                    driver_version: None,
                    memory_total_bytes: None,
                    temp_slowdown_c: None,
                    temp_shutdown_c: None,
                    clock_graphics_max_mhz: None,
                    clock_memory_max_mhz: None,
                }),
                reading: GpuReading {
                    util_gpu_pct: Some(37),
                    temp_c: Some(53),
                    ..GpuReading::default()
                },
            }],
        };
        let text = render(&health, Some(&sample));
        assert!(text.contains("gpu_mon_up 1\n"));
        assert!(text.contains("gpu_mon_last_sample_age_seconds 0.5\n"));
        assert!(text.contains(
            r#"gpu_mon_gpu_utilization_ratio{gpu="0",name="Quote \" GPU",uuid="GPU-1"} 0.37"#
        ));
        assert!(text.contains("gpu_mon_temperature_celsius{"));
        // Missing readings are left out, not reported as zero.
        assert!(!text.contains("gpu_mon_power_watts{"));
    }
}
