//! Data model for one sampling tick.
//!
//! Every metric is an `Option`: a GPU, driver or OS can refuse any single query
//! (`NotSupported`, no permission, a counter that is missing) and the rest of the
//! sample must still arrive. `None` is shown as "n/a", never as zero.

use std::sync::Arc;

use serde::Serialize;

/// Facts about a GPU that do not change while it stays attached.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GpuInfo {
    /// NVML device index.
    pub index: u32,
    pub name: String,
    pub uuid: Option<String>,
    pub pci_bus_id: Option<String>,
    /// PCI vendor ID in the low 16 bits, device ID in the high 16 bits, as
    /// NVML reports it. Used to find this GPU among the Windows adapters.
    pub pci_device_id: Option<u32>,
    pub driver_version: Option<String>,
    pub memory_total_bytes: Option<u64>,
    /// Temperature at which the GPU starts slowing itself down.
    pub temp_slowdown_c: Option<u32>,
    pub temp_shutdown_c: Option<u32>,
    pub clock_graphics_max_mhz: Option<u32>,
    pub clock_memory_max_mhz: Option<u32>,
}

/// Why the GPU is running below its top clocks right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClockLimit {
    /// Nothing to do: the GPU is idle. Normal.
    Idle,
    /// Held by the power limit (software power cap).
    PowerCap,
    /// Held by temperature (software or hardware thermal slowdown).
    Thermal,
    /// Hardware slowdown: power brake, external signal or overheating.
    HardwareSlowdown,
    /// Clocks pinned by an application or the user.
    ClockSetting,
    /// Synced to another GPU (SLI / sync boost).
    SyncBoost,
    /// Held by the display clock setting.
    Display,
}

impl ClockLimit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::PowerCap => "Power limit",
            Self::Thermal => "Thermal",
            Self::HardwareSlowdown => "Hardware slowdown",
            Self::ClockSetting => "Clock setting",
            Self::SyncBoost => "Sync boost",
            Self::Display => "Display clock",
        }
    }

    /// Whether this limit is worth a warning (it costs performance under load).
    pub fn is_concerning(self) -> bool {
        matches!(self, Self::Thermal | Self::HardwareSlowdown)
    }
}

/// GPU engine families as Windows names them in the `GPU Engine` counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    ThreeD,
    Compute,
    Copy,
    VideoEncode,
    VideoDecode,
    Other,
}

impl EngineKind {
    /// Parses the `engtype_*` suffix of a counter instance name, case-insensitively.
    pub fn from_engtype(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "3d" | "graphics" => Self::ThreeD,
            s if s.starts_with("compute") || s == "cuda" => Self::Compute,
            "copy" => Self::Copy,
            "videoencode" => Self::VideoEncode,
            "videodecode" => Self::VideoDecode,
            _ => Self::Other,
        }
    }
}

/// One process's use of one GPU, from the Windows GPU performance counters.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GpuProcess {
    pub pid: u32,
    pub name: String,
    /// Busiest engine, in percent: the figure Task Manager shows. `None` when
    /// Windows reported no engine for this process (memory only).
    pub util_pct: Option<f64>,
    /// Per engine family. `None` when this GPU has no such engine in the
    /// counters (many drivers report CUDA work under 3D, with no Compute engine).
    pub three_d_pct: Option<f64>,
    pub compute_pct: Option<f64>,
    pub copy_pct: Option<f64>,
    pub video_encode_pct: Option<f64>,
    pub video_decode_pct: Option<f64>,
    /// Dedicated VRAM in use. `None` when Windows reported an impossible value.
    pub dedicated_bytes: Option<u64>,
}

/// Live readings for one GPU at one tick.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GpuReading {
    pub util_gpu_pct: Option<u32>,
    pub util_memory_pct: Option<u32>,
    pub encoder_pct: Option<u32>,
    pub decoder_pct: Option<u32>,
    pub memory_used_bytes: Option<u64>,
    pub memory_total_bytes: Option<u64>,
    pub temp_c: Option<u32>,
    pub power_w: Option<f64>,
    pub power_limit_w: Option<f64>,
    pub fan_pct: Option<u32>,
    pub clock_graphics_mhz: Option<u32>,
    pub clock_sm_mhz: Option<u32>,
    pub clock_memory_mhz: Option<u32>,
    pub clock_video_mhz: Option<u32>,
    /// Performance state, 0 (fastest) to 15.
    pub pstate: Option<u8>,
    /// `None` when the query failed; empty when nothing limits the clocks.
    pub clock_limits: Option<Vec<ClockLimit>>,
    /// PCI Express traffic in kilobytes (1000 bytes) per second, as NVML documents it.
    pub pcie_tx_kb_s: Option<u32>,
    pub pcie_rx_kb_s: Option<u32>,
    /// Current link generation and width: the GPU lowers them when idle to save power.
    pub pcie_link_gen: Option<u32>,
    pub pcie_link_width: Option<u32>,
    /// Processes using this GPU, busiest first. `None` when per-process data is
    /// unavailable on this platform or the counters failed.
    pub processes: Option<Vec<GpuProcess>>,
}

/// One GPU at one tick: its fixed facts and its readings.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GpuSample {
    pub info: Arc<GpuInfo>,
    pub reading: GpuReading,
}

/// Everything collected at one tick.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Sample {
    /// Monotonic sequence number, starting at 1.
    pub seq: u64,
    /// Wall-clock time of the sample, milliseconds since the Unix epoch.
    pub at_unix_ms: u64,
    /// How long the collection took, in milliseconds.
    pub took_ms: u32,
    pub gpus: Vec<GpuSample>,
    /// Why per-app data is missing this tick, when it is: shown on the page,
    /// in `/healthz` and in `/metrics`.
    pub per_app_error: Option<String>,
}
