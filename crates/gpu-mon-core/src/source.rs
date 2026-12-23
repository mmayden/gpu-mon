//! Where samples come from: NVML for the GPU itself, plus the Windows counters
//! for per-process use.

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

use crate::model::{ClockLimit, GpuInfo, GpuProcess, GpuReading, GpuSample};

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

/// A producer of GPU samples. The sampler thread calls it once per tick.
pub trait Source: Send {
    fn sample(&mut self) -> Result<Vec<GpuSample>, SourceError>;
}

/// Samples every NVIDIA GPU through NVML.
#[derive(Debug)]
pub struct NvmlSource {
    nvml: Option<Nvml>,
    infos: Vec<Arc<GpuInfo>>,
    retry_at: Option<Instant>,
    backoff: Duration,
    #[cfg(windows)]
    procs: ProcState,
}

const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(10);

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
            return Err(SourceError::Unavailable("waiting to retry NVML".to_owned()));
        }
        match Nvml::init() {
            Ok(nvml) => {
                tracing::info!("NVML initialised");
                self.nvml = Some(nvml);
                self.infos.clear();
                self.retry_at = None;
                self.backoff = BACKOFF_MIN;
                Ok(())
            }
            Err(e) => {
                self.retry_at = Some(Instant::now() + self.backoff);
                self.backoff = (self.backoff * 2).min(BACKOFF_MAX);
                Err(SourceError::Unavailable(format!("NVML init: {e}")))
            }
        }
    }

    fn drop_nvml(&mut self, why: &NvmlError) {
        tracing::warn!(error = %why, "lost NVML; will re-initialise");
        self.nvml = None;
        self.infos.clear();
        self.retry_at = Some(Instant::now() + BACKOFF_MIN);
        #[cfg(windows)]
        {
            self.procs = ProcState::default();
        }
    }
}

impl Source for NvmlSource {
    fn sample(&mut self) -> Result<Vec<GpuSample>, SourceError> {
        self.ensure_nvml()?;
        let result = {
            let nvml = self.nvml.as_ref().expect("ensured above");
            read_all(nvml, &mut self.infos)
        };
        let mut gpus = match result {
            Ok(g) => g,
            Err(e) if is_fatal(&e) => {
                self.drop_nvml(&e);
                return Err(SourceError::Unavailable(e.to_string()));
            }
            Err(e) => return Err(SourceError::Failed(e.to_string())),
        };
        #[cfg(windows)]
        self.procs.attach(&mut gpus);
        #[cfg(not(windows))]
        let _ = &mut gpus;
        Ok(gpus)
    }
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
    Ok(GpuInfo {
        index,
        name: opt(d.name())?.unwrap_or_else(|| format!("GPU {index}")),
        uuid: opt(d.uuid())?,
        pci_bus_id: opt(d.pci_info())?.map(|p| p.bus_id),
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
        pcie_tx_kib_s: opt(d.pcie_throughput(PcieUtilCounter::Send))?,
        pcie_rx_kib_s: opt(d.pcie_throughput(PcieUtilCounter::Receive))?,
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
    /// NVIDIA hardware adapters as DXGI lists them: `(LUID, name)`. May hold
    /// phantom duplicates of one GPU (seen on hybrid-graphics desktops).
    adapters: Vec<(crate::procs::Luid, String)>,
    retry_at: Option<Instant>,
    /// Last error, so a persisting failure is logged once, not every second.
    last_error: Option<String>,
    mismatch_logged: bool,
}

#[cfg(windows)]
impl ProcState {
    fn attach(&mut self, gpus: &mut [GpuSample]) {
        match self.collect(gpus) {
            // Waiting out the retry delay after a failure: no per-process data.
            Ok(None) => {}
            Ok(Some(mut by_luid)) => {
                if self.last_error.take().is_some() {
                    tracing::info!("per-process GPU counters recovered");
                }
                let names: Vec<&str> = gpus.iter().map(|g| g.info.name.as_str()).collect();
                let matched = crate::procs::match_adapters(&names, &self.adapters, |l| {
                    by_luid.contains_key(l)
                });
                if matched.iter().any(Option::is_none) && !self.mismatch_logged {
                    self.mismatch_logged = true;
                    tracing::warn!(
                        gpus = gpus.len(),
                        adapters = ?self.adapters,
                        "could not match every GPU to a Windows adapter; per-app data missing for some"
                    );
                }
                for (gpu, luid) in gpus.iter_mut().zip(matched) {
                    gpu.reading.processes = luid.map(|l| by_luid.remove(&l).unwrap_or_default());
                }
            }
            Err(e) => {
                if self.last_error.as_deref() != Some(e.as_str()) {
                    tracing::warn!(error = %e, "per-process GPU counters unavailable");
                    self.last_error = Some(e);
                }
                self.counters = None;
                self.retry_at = Some(Instant::now() + Duration::from_secs(10));
            }
        }
    }

    fn collect(
        &mut self,
        gpus: &[GpuSample],
    ) -> Result<Option<HashMap<crate::procs::Luid, Vec<GpuProcess>>>, String> {
        const NVIDIA: u32 = 0x10DE;
        if self.counters.is_none() {
            if self.retry_at.is_some_and(|at| Instant::now() < at) {
                return Ok(None);
            }
            self.adapters = crate::procs::list_adapters()?
                .into_iter()
                .filter(|a| a.vendor_id == NVIDIA && !a.software)
                .map(|a| (a.luid, a.description))
                .collect();
            self.adapters.dedup_by_key(|a| a.0);
            tracing::debug!(adapters = ?self.adapters, "NVIDIA adapters");
            self.counters = Some(crate::procs::ProcessCounters::new()?);
        }
        // VRAM size per adapter, to reject impossible per-process readings.
        let totals: HashMap<_, _> = self
            .adapters
            .iter()
            .filter_map(|(luid, name)| {
                gpus.iter()
                    .find(|g| g.info.name == *name)
                    .and_then(|g| g.reading.memory_total_bytes)
                    .map(|t| (*luid, t))
            })
            .collect();
        self.counters
            .as_mut()
            .expect("created above")
            .collect(&totals)
            .map(Some)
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
