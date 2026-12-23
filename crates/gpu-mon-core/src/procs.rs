//! Per-process GPU use from the Windows GPU performance counters.
//!
//! NVML cannot report per-process memory or utilization for consumer cards under
//! the Windows Display Driver Model (`WDDM`), so this reads the same counters Task
//! Manager uses: `\GPU Engine(*)\Utilization Percentage` and
//! `\GPU Process Memory(*)\Dedicated Usage`. Their instance names look like
//! `pid_1234_luid_0x00000000_0x0000C3CE_phys_0_eng_0_engtype_3D`.

use std::collections::HashMap;

use crate::model::{EngineKind, GpuProcess};

/// A Windows adapter id (LUID), as `(high, low)`.
pub type Luid = (u32, u32);

/// The parts of a counter instance name this module needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstanceName {
    pub pid: u32,
    pub luid: Luid,
    /// `Some` for `GPU Engine` instances, `None` for `GPU Process Memory`.
    pub engine: Option<(u32, EngineKind)>,
}

/// Parses a `GPU Engine` or `GPU Process Memory` counter instance name.
/// Returns `None` for anything that does not follow the documented pattern.
pub fn parse_instance(name: &str) -> Option<InstanceName> {
    let lower = name.to_ascii_lowercase();
    let mut it = lower.split('_');
    if it.next()? != "pid" {
        return None;
    }
    let pid = it.next()?.parse().ok()?;
    if it.next()? != "luid" {
        return None;
    }
    let high = parse_hex(it.next()?)?;
    let low = parse_hex(it.next()?)?;
    let engine = match lower.split_once("_eng_") {
        Some((_, rest)) => {
            let (index, kind) = rest.split_once("_engtype_")?;
            Some((index.parse().ok()?, EngineKind::from_engtype(kind)))
        }
        None => None,
    };
    Some(InstanceName {
        pid,
        luid: (high, low),
        engine,
    })
}

fn parse_hex(s: &str) -> Option<u32> {
    u32::from_str_radix(s.strip_prefix("0x")?, 16).ok()
}

/// Accumulates raw counter rows into per-process records for each adapter.
#[derive(Debug, Default)]
pub struct Aggregator {
    by_luid: HashMap<Luid, HashMap<u32, GpuProcess>>,
}

impl Aggregator {
    /// Adds one `GPU Engine` reading (percent busy for one engine of one process).
    pub fn add_engine(&mut self, inst: &InstanceName, pct: f64) {
        let Some((_, kind)) = inst.engine else { return };
        if !pct.is_finite() || pct < 0.0 {
            return;
        }
        let pct = pct.min(100.0);
        let p = self.entry(inst);
        // Each engine instance is a separate piece of hardware, so a family's
        // load is its busiest engine, as Task Manager shows it.
        let slot = match kind {
            EngineKind::ThreeD => &mut p.three_d_pct,
            EngineKind::Compute => &mut p.compute_pct,
            EngineKind::Copy => &mut p.copy_pct,
            EngineKind::VideoEncode => &mut p.video_encode_pct,
            EngineKind::VideoDecode => &mut p.video_decode_pct,
            EngineKind::Other => &mut p.util_pct,
        };
        *slot = slot.max(pct);
    }

    /// Adds one `GPU Process Memory\Dedicated Usage` reading in bytes.
    /// Readings above `vram_total` are impossible and are dropped as invalid.
    pub fn add_dedicated(&mut self, inst: &InstanceName, bytes: i64, vram_total: Option<u64>) {
        let p = self.entry(inst);
        p.dedicated_bytes = u64::try_from(bytes)
            .ok()
            .filter(|b| vram_total.is_none_or(|t| *b <= t));
    }

    fn entry(&mut self, inst: &InstanceName) -> &mut GpuProcess {
        self.by_luid
            .entry(inst.luid)
            .or_default()
            .entry(inst.pid)
            .or_insert_with(|| GpuProcess {
                pid: inst.pid,
                ..GpuProcess::default()
            })
    }

    /// Finishes aggregation: computes each process's overall load, drops idle
    /// processes with no VRAM, and sorts busiest first.
    pub fn finish(self) -> HashMap<Luid, Vec<GpuProcess>> {
        const MIN_BYTES: u64 = 1024 * 1024;
        self.by_luid
            .into_iter()
            .map(|(luid, procs)| {
                let mut list: Vec<GpuProcess> = procs
                    .into_values()
                    .map(|mut p| {
                        p.util_pct = [
                            p.util_pct,
                            p.three_d_pct,
                            p.compute_pct,
                            p.copy_pct,
                            p.video_encode_pct,
                            p.video_decode_pct,
                        ]
                        .into_iter()
                        .fold(0.0, f64::max);
                        p
                    })
                    .filter(|p| p.util_pct >= 0.05 || p.dedicated_bytes.unwrap_or(0) >= MIN_BYTES)
                    .collect();
                list.sort_by(|a, b| {
                    b.util_pct
                        .total_cmp(&a.util_pct)
                        .then(b.dedicated_bytes.cmp(&a.dedicated_bytes))
                        .then(a.pid.cmp(&b.pid))
                });
                (luid, list)
            })
            .collect()
    }
}

/// Matches each GPU (NVML order, by name) to a Windows adapter LUID.
///
/// Windows can list one GPU more than once (a phantom copy on hybrid-graphics
/// desktops), but only the real adapter has counter data, so only adapters for
/// which `has_data` is true are used. A GPU takes the first unused adapter with
/// the same name, else the first unused one; `None` when none is left.
pub fn match_adapters(
    gpu_names: &[&str],
    adapters: &[(Luid, String)],
    has_data: impl Fn(&Luid) -> bool,
) -> Vec<Option<Luid>> {
    let mut free: Vec<&(Luid, String)> = adapters.iter().filter(|(l, _)| has_data(l)).collect();
    gpu_names
        .iter()
        .map(|name| {
            let i = free
                .iter()
                .position(|(_, n)| n == name)
                .or(if free.is_empty() { None } else { Some(0) })?;
            Some(free.remove(i).0)
        })
        .collect()
}

#[cfg(windows)]
pub use win::{Adapter, ProcessCounters, list_adapters};

#[cfg(windows)]
mod win {
    use std::collections::{HashMap, HashSet};

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIFactory1,
    };
    use windows::Win32::System::Performance::{
        PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT, PDH_FMT_COUNTERVALUE_ITEM_W,
        PDH_FMT_DOUBLE, PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA,
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW,
        PdhOpenQueryW,
    };
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::{PCWSTR, PWSTR, w};

    use super::{Aggregator, Luid, parse_instance};
    use crate::model::GpuProcess;

    /// One display adapter as DXGI reports it.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Adapter {
        pub description: String,
        pub vendor_id: u32,
        pub device_id: u32,
        pub luid: Luid,
        pub dedicated_bytes: usize,
        pub software: bool,
    }

    /// Every adapter DXGI enumerates, in order.
    pub fn list_adapters() -> Result<Vec<Adapter>, String> {
        // SAFETY: plain COM factory creation; the returned interface is ref-counted.
        let factory: IDXGIFactory1 =
            unsafe { CreateDXGIFactory1() }.map_err(|e| format!("DXGI factory: {e}"))?;
        let mut out = Vec::new();
        for i in 0.. {
            // SAFETY: valid factory; enumeration ends with DXGI_ERROR_NOT_FOUND.
            let adapter = match unsafe { factory.EnumAdapters1(i) } {
                Ok(a) => a,
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => break,
                Err(e) => return Err(format!("DXGI adapter {i}: {e}")),
            };
            // SAFETY: valid adapter interface.
            let desc = unsafe { adapter.GetDesc1() }.map_err(|e| format!("DXGI desc: {e}"))?;
            let len = desc
                .Description
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(desc.Description.len());
            out.push(Adapter {
                description: String::from_utf16_lossy(&desc.Description[..len]),
                vendor_id: desc.VendorId,
                device_id: desc.DeviceId,
                luid: (desc.AdapterLuid.HighPart as u32, desc.AdapterLuid.LowPart),
                dedicated_bytes: desc.DedicatedVideoMemory,
                software: desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0,
            });
        }
        Ok(out)
    }

    /// An open PDH query over the GPU engine and process memory counters.
    #[derive(Debug)]
    pub struct ProcessCounters {
        query: PDH_HQUERY,
        engine: PDH_HCOUNTER,
        memory: PDH_HCOUNTER,
        names: HashMap<u32, String>,
    }

    // SAFETY: the PDH handles are only ever used by the one thread that owns this
    // value (the sampler thread); moving them between threads is allowed by PDH.
    unsafe impl Send for ProcessCounters {}

    impl ProcessCounters {
        pub fn new() -> Result<Self, String> {
            let mut query = PDH_HQUERY::default();
            // SAFETY: out-pointer to a local; no data source means live counters.
            check(
                unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &raw mut query) },
                "PdhOpenQuery",
            )?;
            let mut this = Self {
                query,
                engine: PDH_HCOUNTER::default(),
                memory: PDH_HCOUNTER::default(),
                names: HashMap::new(),
            };
            // SAFETY: valid query; English counter paths work on every UI language.
            unsafe {
                check(
                    PdhAddEnglishCounterW(
                        this.query,
                        w!(r"\GPU Engine(*)\Utilization Percentage"),
                        0,
                        &raw mut this.engine,
                    ),
                    "add GPU Engine counter",
                )?;
                check(
                    PdhAddEnglishCounterW(
                        this.query,
                        w!(r"\GPU Process Memory(*)\Dedicated Usage"),
                        0,
                        &raw mut this.memory,
                    ),
                    "add GPU Process Memory counter",
                )?;
                // Utilization is a rate: prime it so the next collect has a baseline.
                check(PdhCollectQueryData(this.query), "prime collect")?;
            }
            Ok(this)
        }

        /// Reads the counters. `vram_total` maps each LUID to its VRAM size, used
        /// to reject impossible memory readings.
        pub fn collect(
            &mut self,
            vram_total: &HashMap<Luid, u64>,
        ) -> Result<HashMap<Luid, Vec<GpuProcess>>, String> {
            // SAFETY: valid query handle owned by self.
            check(unsafe { PdhCollectQueryData(self.query) }, "collect")?;
            let mut agg = Aggregator::default();
            read_array(self.engine, PDH_FMT_DOUBLE, |name, item| {
                if let Some(inst) = parse_instance(name) {
                    // SAFETY: PDH_FMT_DOUBLE selects the doubleValue member.
                    agg.add_engine(&inst, unsafe { item.FmtValue.Anonymous.doubleValue });
                }
            })?;
            read_array(self.memory, PDH_FMT_LARGE, |name, item| {
                if let Some(inst) = parse_instance(name) {
                    let total = vram_total.get(&inst.luid).copied();
                    // SAFETY: PDH_FMT_LARGE selects the largeValue member.
                    agg.add_dedicated(&inst, unsafe { item.FmtValue.Anonymous.largeValue }, total);
                }
            })?;
            let mut out = agg.finish();
            let mut seen = HashSet::new();
            for list in out.values_mut() {
                for p in list.iter_mut() {
                    seen.insert(p.pid);
                    p.name = self
                        .names
                        .entry(p.pid)
                        .or_insert_with(|| process_name(p.pid))
                        .clone();
                }
            }
            // Forget exited processes so a reused PID gets its new name.
            self.names.retain(|pid, _| seen.contains(pid));
            Ok(out)
        }
    }

    impl Drop for ProcessCounters {
        fn drop(&mut self) {
            // SAFETY: the query was opened in `new` and is closed exactly once.
            unsafe { PdhCloseQuery(self.query) };
        }
    }

    fn check(status: u32, what: &str) -> Result<(), String> {
        if status == 0 {
            Ok(())
        } else {
            Err(format!("{what} failed: PDH status 0x{status:08X}"))
        }
    }

    /// Calls `f` for every valid instance row of a wildcard counter.
    fn read_array(
        counter: PDH_HCOUNTER,
        format: PDH_FMT,
        mut f: impl FnMut(&str, &PDH_FMT_COUNTERVALUE_ITEM_W),
    ) -> Result<(), String> {
        const ITEM: usize = size_of::<PDH_FMT_COUNTERVALUE_ITEM_W>();
        // Instances can appear between the size query and the read: retry a few times.
        for _ in 0..4 {
            let mut bytes = 0u32;
            let mut count = 0u32;
            // SAFETY: size query with no buffer, as documented.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(counter, format, &raw mut bytes, &raw mut count, None)
            };
            if status == 0 && count == 0 {
                return Ok(());
            }
            if status != PDH_MORE_DATA {
                return check(status, "size counter array");
            }
            // Allocate in items so the buffer is aligned; the strings follow the items.
            let mut buf: Vec<PDH_FMT_COUNTERVALUE_ITEM_W> =
                vec![PDH_FMT_COUNTERVALUE_ITEM_W::default(); (bytes as usize).div_ceil(ITEM)];
            // SAFETY: buffer is at least `bytes` long and suitably aligned.
            let status = unsafe {
                PdhGetFormattedCounterArrayW(
                    counter,
                    format,
                    &raw mut bytes,
                    &raw mut count,
                    Some(buf.as_mut_ptr()),
                )
            };
            if status == PDH_MORE_DATA {
                continue;
            }
            check(status, "read counter array")?;
            for item in buf.iter().take(count as usize) {
                let cs = item.FmtValue.CStatus;
                if cs != PDH_CSTATUS_VALID_DATA && cs != PDH_CSTATUS_NEW_DATA {
                    continue;
                }
                // SAFETY: szName points into `buf` and is NUL-terminated.
                let name = unsafe { item.szName.to_string() }.unwrap_or_default();
                f(&name, item);
            }
            return Ok(());
        }
        Err("counter array kept changing size".to_owned())
    }

    fn process_name(pid: u32) -> String {
        let fallback = || format!("pid {pid}");
        // SAFETY: limited query rights; the handle is closed below.
        let Ok(handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return fallback();
        };
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        // SAFETY: buffer and length describe valid writable memory.
        let ok = unsafe {
            QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &raw mut len,
            )
        };
        // SAFETY: handle came from OpenProcess.
        let _ = unsafe { CloseHandle(handle) };
        if ok.is_err() {
            return fallback();
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .map_or_else(fallback, str::to_owned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_engine_instance() {
        let i =
            parse_instance("pid_32876_luid_0x00000000_0x0000C3CE_phys_0_eng_3_engtype_VideoDecode")
                .unwrap();
        assert_eq!(i.pid, 32876);
        assert_eq!(i.luid, (0, 0xC3CE));
        assert_eq!(i.engine, Some((3, EngineKind::VideoDecode)));
    }

    #[test]
    fn parses_memory_instance() {
        let i = parse_instance("pid_2336_luid_0x00000000_0x0000c3ce_phys_0").unwrap();
        assert_eq!(i.pid, 2336);
        assert_eq!(i.engine, None);
    }

    #[test]
    fn rejects_malformed_names() {
        for bad in [
            "",
            "_Total",
            "pid_x_luid_0x0_0x1",
            "pid_1_luid_00_0x1_phys_0",
            "pid_1",
        ] {
            assert_eq!(parse_instance(bad), None, "{bad}");
        }
    }

    #[test]
    fn engine_with_underscored_type() {
        let i = parse_instance("pid_1_luid_0x0_0x1_phys_0_eng_7_engtype_Compute_1").unwrap();
        assert_eq!(i.engine, Some((7, EngineKind::Compute)));
    }

    #[test]
    fn aggregates_like_task_manager() {
        let mut agg = Aggregator::default();
        let e3d0 = parse_instance("pid_10_luid_0x0_0x1_phys_0_eng_0_engtype_3D").unwrap();
        let e3d1 = parse_instance("pid_10_luid_0x0_0x1_phys_0_eng_1_engtype_3D").unwrap();
        let dec = parse_instance("pid_10_luid_0x0_0x1_phys_0_eng_2_engtype_VideoDecode").unwrap();
        let mem = parse_instance("pid_10_luid_0x0_0x1_phys_0").unwrap();
        agg.add_engine(&e3d0, 30.0);
        agg.add_engine(&e3d1, 45.0);
        agg.add_engine(&dec, 60.0);
        agg.add_dedicated(&mem, 512 * 1024 * 1024, Some(24 << 30));
        let out = agg.finish();
        let p = &out[&(0, 1)][0];
        assert!((p.three_d_pct - 45.0).abs() < f64::EPSILON);
        assert!((p.util_pct - 60.0).abs() < f64::EPSILON);
        assert_eq!(p.dedicated_bytes, Some(512 * 1024 * 1024));
    }

    #[test]
    fn rejects_impossible_memory_and_bad_percentages() {
        let mut agg = Aggregator::default();
        let e = parse_instance("pid_5_luid_0x0_0x1_phys_0_eng_0_engtype_3D").unwrap();
        let mem = parse_instance("pid_5_luid_0x0_0x1_phys_0").unwrap();
        agg.add_engine(&e, f64::NAN);
        agg.add_engine(&e, 250.0);
        // 2.7 TB on a 24 GiB card: seen from a real process on Windows 11.
        agg.add_dedicated(&mem, 2_733_600_002_048, Some(24 << 30));
        let out = agg.finish();
        let p = &out[&(0, 1)][0];
        assert!((p.util_pct - 100.0).abs() < f64::EPSILON);
        assert_eq!(p.dedicated_bytes, None);
    }

    #[test]
    fn skips_phantom_adapter_without_data() {
        // Seen on a real desktop: DXGI lists the RTX 4090 twice; only the
        // first LUID has counter instances.
        let adapters = vec![
            ((0, 0xC3CE), "RTX".to_owned()),
            ((0, 0x16CEC), "RTX".to_owned()),
        ];
        let m = match_adapters(&["RTX"], &adapters, |l| *l == (0, 0x16CEC));
        assert_eq!(m, vec![Some((0, 0x16CEC))]);
        let m = match_adapters(&["RTX"], &adapters, |l| *l == (0, 0xC3CE));
        assert_eq!(m, vec![Some((0, 0xC3CE))]);
    }

    #[test]
    fn matches_by_name_then_order() {
        let adapters = vec![((0, 1), "A".to_owned()), ((0, 2), "B".to_owned())];
        let m = match_adapters(&["B", "A", "C"], &adapters, |_| true);
        assert_eq!(m, vec![Some((0, 2)), Some((0, 1)), None]);
    }

    #[test]
    fn drops_idle_processes_and_sorts() {
        let mut agg = Aggregator::default();
        for (pid, pct) in [(1, 0.0), (2, 5.0), (3, 50.0)] {
            let e =
                parse_instance(&format!("pid_{pid}_luid_0x0_0x1_phys_0_eng_0_engtype_3D")).unwrap();
            agg.add_engine(&e, pct);
        }
        let out = agg.finish();
        let pids: Vec<u32> = out[&(0, 1)].iter().map(|p| p.pid).collect();
        assert_eq!(pids, vec![3, 2]);
    }
}
