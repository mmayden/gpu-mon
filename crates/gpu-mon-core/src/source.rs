//! Where samples come from: NVML for the GPU itself, plus the Windows counters
//! for per-process use.

#[cfg(windows)]
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nvml_wrapper::Device;
use nvml_wrapper::Nvml;
use nvml_wrapper::bitmasks::device::ThrottleReasons;
use nvml_wrapper::enum_wrappers::device::{
    Clock, PcieUtilCounter, PerformanceState, TemperatureSensor, TemperatureThreshold,
};
use nvml_wrapper::error::NvmlError;

#[cfg(windows)]
use crate::model::GpuProcess;
use crate::model::{ClockLimit, GpuInfo, GpuReading, GpuSample};

/// Why a tick produced no sample.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SourceError {
    /// The GPU or its driver cannot be reached (no driver, driver updating,
    /// GPU lost). The source keeps retrying with backoff.
    #[error("GPU unavailable: {0}")]
    Unavailable(String),
    /// Anything else that failed this tick.
    #[error("sampling failed: {0}")]
    Failed(String),
}

/// What one tick collected.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Collected {
    pub gpus: Vec<GpuSample>,
    /// Why per-app data is missing this tick, when it is.
    pub per_app_error: Option<String>,
}

/// A producer of GPU samples. The sampler thread calls it once per tick.
pub trait Source: Send {
    fn sample(&mut self) -> Result<Collected, SourceError>;
}

/// Samples every NVIDIA GPU through NVML.
#[derive(Debug)]
pub struct NvmlSource {
    nvml: Option<Nvml>,
    infos: Vec<Arc<GpuInfo>>,
    retry_at: Option<Instant>,
    backoff: Duration,
    /// Why NVML is down, repeated on every tick until it is back, so the hub
    /// sees one steady message and logs it once.
    down: Option<String>,
    /// Ticks in a row that failed without a fatal error.
    failed_streak: u32,
    initialised_once: bool,
    #[cfg(windows)]
    procs: ProcState,
}

const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(10);
/// After this many failed ticks in a row, start NVML afresh.
const FAILS_BEFORE_REINIT: u32 = 5;

impl Default for NvmlSource {
    fn default() -> Self {
        Self::new()
    }
}

impl NvmlSource {
    pub fn new() -> Self {
        Self {
            nvml: None,
            infos: Vec::new(),
            retry_at: None,
            backoff: BACKOFF_MIN,
            down: None,
            failed_streak: 0,
            initialised_once: false,
            #[cfg(windows)]
            procs: ProcState::default(),
        }
    }

    fn ensure_nvml(&mut self) -> Result<(), SourceError> {
        if self.nvml.is_some() {
            return Ok(());
        }
        if let Some(at) = self.retry_at
            && Instant::now() < at
        {
            let why = self
                .down
                .clone()
                .unwrap_or_else(|| "waiting to retry NVML".to_owned());
            return Err(SourceError::Unavailable(why));
        }
        match init_nvml() {
            Ok(nvml) => {
                if self.initialised_once {
                    tracing::debug!("NVML re-initialised");
                } else {
                    tracing::info!("NVML initialised");
                    self.initialised_once = true;
                }
                self.nvml = Some(nvml);
                self.infos.clear();
                self.retry_at = None;
                Ok(())
            }
            Err(e) => {
                let why = format!("NVML init: {e}");
                self.mark_down(why.clone());
                Err(SourceError::Unavailable(why))
            }
        }
    }

    /// Drops the NVML handle and schedules a retry with growing backoff. The
    /// backoff only resets after a successful sample, so a GPU that keeps
    /// failing right after a successful init does not spin.
    fn mark_down(&mut self, why: String) {
        tracing::debug!(error = %why, backoff = ?self.backoff, "NVML down; will retry");
        self.nvml = None;
        self.infos.clear();
        self.retry_at = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
        self.down = Some(why);
        self.failed_streak = 0;
        #[cfg(windows)]
        {
            self.procs = ProcState::default();
        }
    }
}

impl Source for NvmlSource {
    fn sample(&mut self) -> Result<Collected, SourceError> {
        self.ensure_nvml()?;
        let result = {
            let nvml = self.nvml.as_ref().expect("ensured above");
            read_all(nvml, &mut self.infos)
        };
        let mut gpus = match result {
            Ok(g) => g,
            Err(e) if is_fatal(&e) => {
                let why = e.to_string();
                self.mark_down(why.clone());
                return Err(SourceError::Unavailable(why));
            }
            Err(e) => {
                // A driver stuck returning the same non-fatal error is only
                // cleared by starting over.
                self.failed_streak += 1;
                if self.failed_streak >= FAILS_BEFORE_REINIT {
                    self.mark_down(format!("NVML kept failing: {e}"));
                }
                return Err(SourceError::Failed(e.to_string()));
            }
        };
        self.backoff = BACKOFF_MIN;
        self.down = None;
        self.failed_streak = 0;
        #[cfg(windows)]
        let per_app_error = self.procs.attach(&mut gpus);
        #[cfg(not(windows))]
        let per_app_error = Some("per-app data is only available on Windows".to_owned());
        Ok(Collected {
            gpus,
            per_app_error,
        })
    }
}

/// Loads NVML from the Windows system folder, where current NVIDIA drivers
/// install it, so a planted `nvml.dll` next to the program cannot be loaded
/// first. Falls back to the default search only when it is not there.
fn init_nvml() -> Result<Nvml, NvmlError> {
    #[cfg(windows)]
    if let Some(path) = system_nvml_path() {
        return Nvml::builder().lib_path(path.as_os_str()).init();
    }
    Nvml::init()
}

#[cfg(windows)]
fn system_nvml_path() -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 512];
    // SAFETY: the slice gives the API both the buffer and its length.
    let n = unsafe { GetSystemDirectoryW(Some(&mut buf)) } as usize;
    if n == 0 || n >= buf.len() {
        return None;
    }
    let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])).join("nvml.dll");
    path.is_file().then_some(path)
}

/// Errors after which the NVML handle is no longer usable.
fn is_fatal(e: &NvmlError) -> bool {
    matches!(
        e,
        NvmlError::Uninitialized
            | NvmlError::DriverNotLoaded
            | NvmlError::GpuLost
            | NvmlError::ResetRequired
            | NvmlError::LibloadingError(_)
            | NvmlError::LibraryNotFound
    )
}

/// Turns a refused query into `None`, but lets fatal errors through.
fn opt<T>(r: Result<T, NvmlError>) -> Result<Option<T>, NvmlError> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_fatal(&e) => Err(e),
        Err(_) => Ok(None),
    }
}

fn read_all(nvml: &Nvml, infos: &mut Vec<Arc<GpuInfo>>) -> Result<Vec<GpuSample>, NvmlError> {
    let count = nvml.device_count()?;
    if infos.len() != count as usize {
        let driver = opt(nvml.sys_driver_version())?;
        *infos = (0..count)
            .map(|i| read_info(&nvml.device_by_index(i)?, i, driver.clone()).map(Arc::new))
            .collect::<Result<_, _>>()?;
    }
    infos
        .iter()
        .map(|info| {
            let device = nvml.device_by_index(info.index)?;
            Ok(GpuSample {
                info: Arc::clone(info),
                reading: read_device(&device, info)?,
            })
        })
        .collect()
}

fn read_info(
    d: &Device<'_>,
    index: u32,
    driver_version: Option<String>,
) -> Result<GpuInfo, NvmlError> {
    let pci = opt(d.pci_info())?;
    Ok(GpuInfo {
        index,
        name: opt(d.name())?.unwrap_or_else(|| format!("GPU {index}")),
        uuid: opt(d.uuid())?,
        pci_device_id: pci.as_ref().map(|p| p.pci_device_id),
        pci_bus_id: pci.map(|p| p.bus_id),
        driver_version,
        memory_total_bytes: opt(d.memory_info())?.map(|m| m.total),
        temp_slowdown_c: opt(d.temperature_threshold(TemperatureThreshold::Slowdown))?,
        temp_shutdown_c: opt(d.temperature_threshold(TemperatureThreshold::Shutdown))?,
        clock_graphics_max_mhz: opt(d.max_clock_info(Clock::Graphics))?,
        clock_memory_max_mhz: opt(d.max_clock_info(Clock::Memory))?,
    })
}

fn read_device(d: &Device<'_>, info: &GpuInfo) -> Result<GpuReading, NvmlError> {
    let util = opt(d.utilization_rates())?;
    let memory = opt(d.memory_info())?;
    Ok(GpuReading {
        util_gpu_pct: util.as_ref().map(|u| u.gpu),
        util_memory_pct: util.as_ref().map(|u| u.memory),
        encoder_pct: opt(d.encoder_utilization())?.map(|u| u.utilization),
        decoder_pct: opt(d.decoder_utilization())?.map(|u| u.utilization),
        memory_used_bytes: memory.as_ref().map(|m| m.used),
        memory_total_bytes: memory.as_ref().map(|m| m.total).or(info.memory_total_bytes),
        temp_c: opt(d.temperature(TemperatureSensor::Gpu))?,
        power_w: opt(d.power_usage())?.map(|mw| f64::from(mw) / 1000.0),
        power_limit_w: opt(d.enforced_power_limit())?.map(|mw| f64::from(mw) / 1000.0),
        fan_pct: read_fans(d)?,
        clock_graphics_mhz: opt(d.clock_info(Clock::Graphics))?,
        clock_sm_mhz: opt(d.clock_info(Clock::SM))?,
        clock_memory_mhz: opt(d.clock_info(Clock::Memory))?,
        clock_video_mhz: opt(d.clock_info(Clock::Video))?,
        pstate: opt(d.performance_state())?.and_then(pstate_number),
        clock_limits: opt(d.current_throttle_reasons())?.map(clock_limits),
        pcie_tx_kb_s: opt(d.pcie_throughput(PcieUtilCounter::Send))?,
        pcie_rx_kb_s: opt(d.pcie_throughput(PcieUtilCounter::Receive))?,
        pcie_link_gen: opt(d.current_pcie_link_gen())?,
        pcie_link_width: opt(d.current_pcie_link_width())?,
        processes: None,
    })
}

/// Average speed across all fans, in percent.
fn read_fans(d: &Device<'_>) -> Result<Option<u32>, NvmlError> {
    let n = opt(d.num_fans())?.unwrap_or(0);
    let mut speeds = Vec::new();
    for i in 0..n {
        if let Some(s) = opt(d.fan_speed(i))? {
            speeds.push(s);
        }
    }
    if speeds.is_empty() {
        return opt(d.fan_speed(0));
    }
    Ok(Some(speeds.iter().sum::<u32>() / speeds.len() as u32))
}

fn pstate_number(p: PerformanceState) -> Option<u8> {
    use PerformanceState as P;
    Some(match p {
        P::Zero => 0,
        P::One => 1,
        P::Two => 2,
        P::Three => 3,
        P::Four => 4,
        P::Five => 5,
        P::Six => 6,
        P::Seven => 7,
        P::Eight => 8,
        P::Nine => 9,
        P::Ten => 10,
        P::Eleven => 11,
        P::Twelve => 12,
        P::Thirteen => 13,
        P::Fourteen => 14,
        P::Fifteen => 15,
        P::Unknown => return None,
    })
}

/// Maps NVML's clock-limit bits to the reasons shown to the user.
pub fn clock_limits(r: ThrottleReasons) -> Vec<ClockLimit> {
    let mut out = Vec::new();
    let mut add = |bits: ThrottleReasons, limit: ClockLimit| {
        if r.intersects(bits) && !out.contains(&limit) {
            out.push(limit);
        }
    };
    add(ThrottleReasons::GPU_IDLE, ClockLimit::Idle);
    add(ThrottleReasons::SW_POWER_CAP, ClockLimit::PowerCap);
    add(
        ThrottleReasons::SW_THERMAL_SLOWDOWN | ThrottleReasons::HW_THERMAL_SLOWDOWN,
        ClockLimit::Thermal,
    );
    add(
        ThrottleReasons::HW_SLOWDOWN | ThrottleReasons::HW_POWER_BRAKE_SLOWDOWN,
        ClockLimit::HardwareSlowdown,
    );
    add(
        ThrottleReasons::APPLICATIONS_CLOCKS_SETTING,
        ClockLimit::ClockSetting,
    );
    add(ThrottleReasons::SYNC_BOOST, ClockLimit::SyncBoost);
    add(ThrottleReasons::DISPLAY_CLOCK_SETTING, ClockLimit::Display);
    out
}

/// Per-process counters and the map from NVML GPUs to Windows adapters.
#[cfg(windows)]
#[derive(Debug, Default)]
struct ProcState {
    counters: Option<crate::procs::ProcessCounters>,
    /// NVIDIA hardware adapters as DXGI lists them. May hold phantom
    /// duplicates of one GPU (seen on hybrid-graphics desktops).
    adapters: Vec<crate::procs::AdapterKey>,
    /// Adapters that have had counter data since the counters were opened.
    seen_data: std::collections::HashSet<crate::procs::Luid>,
    /// Last tick's adapter for each GPU.
    assigned: Vec<Option<crate::procs::Luid>>,
    retry_at: Option<Instant>,
    /// Current problem, so a persisting one is logged once, and its end too.
    problem: Option<String>,
}

#[cfg(windows)]
impl ProcState {
    /// Fills in each GPU's processes. Returns why per-app data is missing, if it is.
    fn attach(&mut self, gpus: &mut [GpuSample]) -> Option<String> {
        use crate::procs::{GpuKey, is_active, match_adapters, sort_busiest_first};
        let problem = match self.collect() {
            // Waiting out the retry delay, or the first tick after opening the
            // counters: no data, and the problem (if any) is unchanged.
            Ok(None) => self.problem.clone(),
            Ok(Some(mut by_luid)) => {
                self.seen_data.extend(by_luid.keys().copied());
                let keys: Vec<GpuKey<'_>> = gpus
                    .iter()
                    .map(|g| GpuKey {
                        name: &g.info.name,
                        pci_device_id: g.info.pci_device_id,
                    })
                    .collect();
                let matched = match_adapters(
                    &keys,
                    &self.adapters,
                    |l| self.seen_data.contains(l),
                    &self.assigned,
                );
                let mut unmatched = Vec::new();
                for (gpu, luid) in gpus.iter_mut().zip(&matched) {
                    let Some(luid) = luid else {
                        unmatched.push(gpu.info.name.clone());
                        continue;
                    };
                    let mut list = by_luid.remove(luid).unwrap_or_default();
                    // Windows sometimes reports impossible VRAM use (2.7 TB for
                    // one process on a 24 GiB card): drop what exceeds this GPU.
                    let total = gpu
                        .reading
                        .memory_total_bytes
                        .or(gpu.info.memory_total_bytes);
                    for p in &mut list {
                        p.dedicated_bytes =
                            p.dedicated_bytes.filter(|b| total.is_none_or(|t| *b <= t));
                    }
                    list.retain(is_active);
                    sort_busiest_first(&mut list);
                    gpu.reading.processes = Some(list);
                }
                self.assigned = matched;
                (!unmatched.is_empty())
                    .then(|| format!("no Windows adapter matches {}", unmatched.join(", ")))
            }
            Err(e) => {
                self.counters = None;
                self.retry_at = Some(Instant::now() + Duration::from_secs(10));
                Some(format!("per-process counters: {e}"))
            }
        };
        if problem != self.problem {
            if let Some(p) = &problem {
                tracing::warn!(error = %p, adapters = ?self.adapters, "per-app GPU data unavailable");
            } else {
                tracing::info!("per-app GPU data available again");
            }
            self.problem.clone_from(&problem);
        }
        problem
    }

    /// Reads the counters. `Ok(None)` when there is nothing to read this tick.
    fn collect(&mut self) -> Result<Option<HashMap<crate::procs::Luid, Vec<GpuProcess>>>, String> {
        const NVIDIA: u32 = 0x10DE;
        let Some(counters) = self.counters.as_mut() else {
            if self.retry_at.is_some_and(|at| Instant::now() < at) {
                return Ok(None);
            }
            self.adapters = crate::procs::list_adapters()?
                .into_iter()
                .filter(|a| a.vendor_id == NVIDIA && !a.software)
                .map(|a| crate::procs::AdapterKey {
                    luid: a.luid,
                    name: a.description,
                    vendor_id: a.vendor_id,
                    device_id: a.device_id,
                })
                .collect();
            self.adapters.dedup_by_key(|a| a.luid);
            // LUIDs can change when the driver restarts: start matching afresh.
            self.seen_data.clear();
            self.assigned.clear();
            tracing::debug!(adapters = ?self.adapters, "NVIDIA adapters");
            self.counters = Some(crate::procs::ProcessCounters::new()?);
            // Utilization is a rate over the time since the last collect. The
            // counters were primed just now, so reading again in this tick
            // would show every process at 0 %: wait for the next tick.
            return Ok(None);
        };
        counters.collect().map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_clock_limits() {
        let r = ThrottleReasons::SW_POWER_CAP | ThrottleReasons::HW_THERMAL_SLOWDOWN;
        assert_eq!(
            clock_limits(r),
            vec![ClockLimit::PowerCap, ClockLimit::Thermal]
        );
        assert_eq!(clock_limits(ThrottleReasons::NONE), Vec::new());
    }

    #[test]
    fn thermal_bits_collapse_to_one_reason() {
        let r = ThrottleReasons::SW_THERMAL_SLOWDOWN | ThrottleReasons::HW_THERMAL_SLOWDOWN;
        assert_eq!(clock_limits(r), vec![ClockLimit::Thermal]);
    }

    #[test]
    fn fatal_errors_propagate_and_others_become_none() {
        assert_eq!(opt::<u32>(Err(NvmlError::NotSupported)).unwrap(), None);
        assert!(opt::<u32>(Err(NvmlError::GpuLost)).is_err());
    }
}
