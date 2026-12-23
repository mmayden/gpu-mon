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
        // load is its busiest engine, as Task Manager shows it. Engines outside
        // the named families only count towards the overall figure.
        let slot = match kind {
            EngineKind::ThreeD => &mut p.three_d_pct,
            EngineKind::Compute => &mut p.compute_pct,
            EngineKind::Copy => &mut p.copy_pct,
            EngineKind::VideoEncode => &mut p.video_encode_pct,
            EngineKind::VideoDecode => &mut p.video_decode_pct,
            EngineKind::Other => &mut p.util_pct,
        };
        *slot = Some(slot.map_or(pct, |s| s.max(pct)));
    }

    /// Adds one `GPU Process Memory\Dedicated Usage` reading in bytes. A
    /// negative reading is invalid and becomes `None`.
    pub fn add_dedicated(&mut self, inst: &InstanceName, bytes: i64) {
        self.entry(inst).dedicated_bytes = u64::try_from(bytes).ok();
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
                        .flatten()
                        .reduce(f64::max);
                        p
                    })
                    .filter(is_active)
                    .collect();
                sort_busiest_first(&mut list);
                (luid, list)
            })
            .collect()
    }
}

/// Whether a process is worth listing: using the GPU or holding VRAM.
pub fn is_active(p: &GpuProcess) -> bool {
    const MIN_BYTES: u64 = 1024 * 1024;
    p.util_pct.is_some_and(|u| u >= 0.05) || p.dedicated_bytes.is_some_and(|b| b >= MIN_BYTES)
}

/// Busiest first, then most VRAM, then lowest PID, so the order is stable.
pub fn sort_busiest_first(list: &mut [GpuProcess]) {
    list.sort_by(|a, b| {
        b.util_pct
            .unwrap_or(-1.0)
            .total_cmp(&a.util_pct.unwrap_or(-1.0))
            .then(b.dedicated_bytes.cmp(&a.dedicated_bytes))
            .then(a.pid.cmp(&b.pid))
    });
}

/// A GPU as NVML reports it, for matching to a Windows adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GpuKey<'a> {
    pub name: &'a str,
    /// NVML's combined id: vendor in the low 16 bits, device in the high 16.
    pub pci_device_id: Option<u32>,
}

/// A hardware adapter as DXGI reports it, for matching to an NVML GPU.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterKey {
    pub luid: Luid,
    pub name: String,
    pub vendor_id: u32,
    pub device_id: u32,
}

impl AdapterKey {
    /// Whether this adapter is the same model as `gpu`: by PCI ids when NVML
    /// gave them, by name otherwise.
    fn same_model(&self, gpu: &GpuKey<'_>) -> bool {
        match gpu.pci_device_id {
            Some(id) => id & 0xFFFF == self.vendor_id && id >> 16 == self.device_id,
            None => gpu.name == self.name,
        }
    }
}

/// Matches each GPU (NVML order) to a Windows adapter LUID.
///
/// A GPU only ever matches an adapter of the same model. Windows can list one
/// GPU more than once (a phantom copy on hybrid-graphics desktops), and only
/// the real adapter ever has counter data. `has_data` says whether an adapter
/// has had counter data at any point so far. Among same-model adapters the
/// choice is, in order: last tick's adapter if it has had data, any adapter
/// that has, last tick's adapter, the first one. Keeping last tick's choice
/// stops rows from jumping between two identical cards as their load changes.
/// `None` when no adapter of that model is left.
pub fn match_adapters(
    gpus: &[GpuKey<'_>],
    adapters: &[AdapterKey],
    has_data: impl Fn(&Luid) -> bool,
    previous: &[Option<Luid>],
) -> Vec<Option<Luid>> {
    let mut taken: Vec<Luid> = Vec::new();
    gpus.iter()
        .enumerate()
        .map(|(i, gpu)| {
            let candidates: Vec<Luid> = adapters
                .iter()
                .filter(|a| a.same_model(gpu) && !taken.contains(&a.luid))
                .map(|a| a.luid)
                .collect();
            let prev = previous
                .get(i)
                .copied()
                .flatten()
                .filter(|l| candidates.contains(l));
            let pick = prev
                .filter(&has_data)
                .or_else(|| candidates.iter().copied().find(&has_data))
                .or(prev)
                .or_else(|| candidates.first().copied());
            taken.extend(pick);
            pick
        })
        .collect()
}

#[cfg(windows)]
pub use win::{Adapter, ProcessCounters, list_adapters};

#[cfg(windows)]
mod win {
    use std::collections::{HashMap, HashSet};

    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, DXGI_ERROR_NOT_FOUND, IDXGIFactory1,
    };
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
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
    use windows::core::{Owned, PCWSTR, PWSTR, w};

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

        /// Reads the counters: per adapter LUID, the processes using it.
        pub fn collect(&mut self) -> Result<HashMap<Luid, Vec<GpuProcess>>, String> {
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
                    // SAFETY: PDH_FMT_LARGE selects the largeValue member.
                    agg.add_dedicated(&inst, unsafe { item.FmtValue.Anonymous.largeValue });
                }
            })?;
            let mut out = agg.finish();
            self.name_processes(&mut out);
            Ok(out)
        }

        /// Fills in process names, from a cache of earlier ticks where possible.
        fn name_processes(&mut self, out: &mut HashMap<Luid, Vec<GpuProcess>>) {
            let seen: HashSet<u32> = out.values().flatten().map(|p| p.pid).collect();
            // Forget exited processes so a reused PID gets its new name.
            self.names.retain(|pid, _| seen.contains(pid));
            // Opening the process gives the full image path. That is refused for
            // processes of other accounts (dwm.exe, services), so fall back to
            // one process-list snapshot per tick, which needs no access rights.
            let mut snapshot: Option<HashMap<u32, String>> = None;
            for pid in seen {
                if self.names.contains_key(&pid) {
                    continue;
                }
                let name = image_name(pid).or_else(|| {
                    snapshot
                        .get_or_insert_with(snapshot_names)
                        .get(&pid)
                        .cloned()
                });
                // Only real names are cached; an unknown one is tried again next tick.
                if let Some(name) = name {
                    self.names.insert(pid, name);
                }
            }
            for p in out.values_mut().flatten() {
                p.name = self
                    .names
                    .get(&p.pid)
                    .cloned()
                    .unwrap_or_else(|| format!("pid {}", p.pid));
            }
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
                if item.szName.is_null() {
                    continue;
                }
                // SAFETY: szName is non-null and points to a NUL-terminated
                // string inside `buf`, which is still alive.
                let name = unsafe { item.szName.to_string() }.unwrap_or_default();
                f(&name, item);
            }
            return Ok(());
        }
        Err("counter array kept changing size".to_owned())
    }

    /// The executable's file name, from its full image path. `None` when the
    /// process cannot be opened (another account's process, or it has exited).
    fn image_name(pid: u32) -> Option<String> {
        // SAFETY: limited query rights; on success the handle is owned here and
        // closed when `handle` drops.
        let handle =
            unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) };
        // Long enough for any extended-length path.
        let mut buf = vec![0u16; 32_768];
        let mut len = buf.len() as u32;
        // SAFETY: buffer and length describe valid writable memory.
        unsafe {
            QueryFullProcessImageNameW(
                *handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &raw mut len,
            )
        }
        .ok()?;
        let path = String::from_utf16_lossy(buf.get(..len as usize)?);
        path.rsplit(['\\', '/'])
            .next()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    }

    /// Executable names of every running process, keyed by PID.
    fn snapshot_names() -> HashMap<u32, String> {
        let mut out = HashMap::new();
        // SAFETY: snapshot of the process list; the handle is owned here and
        // closed when `snap` drops.
        let Ok(snap) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
            return out;
        };
        // SAFETY: the handle came from a successful call above and is not shared.
        let snap = unsafe { Owned::new(snap) };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        // SAFETY: valid snapshot handle; `dwSize` is set, as the API requires.
        let mut more = unsafe { Process32FirstW(*snap, &raw mut entry) }.is_ok();
        while more {
            let len = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            if len > 0 {
                out.insert(
                    entry.th32ProcessID,
                    String::from_utf16_lossy(&entry.szExeFile[..len]),
                );
            }
            // SAFETY: as above.
            more = unsafe { Process32NextW(*snap, &raw mut entry) }.is_ok();
        }
        out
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

    fn approx(a: Option<f64>, b: f64) -> bool {
        a.is_some_and(|a| (a - b).abs() < f64::EPSILON)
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
        agg.add_dedicated(&mem, 512 * 1024 * 1024);
        let out = agg.finish();
        let p = &out[&(0, 1)][0];
        assert!(approx(p.three_d_pct, 45.0));
        assert!(approx(p.util_pct, 60.0));
        assert_eq!(p.dedicated_bytes, Some(512 * 1024 * 1024));
        // No Compute engine in the counters: unknown, not zero.
        assert_eq!(p.compute_pct, None);
    }

    #[test]
    fn rejects_bad_percentages_and_negative_memory() {
        let mut agg = Aggregator::default();
        let e = parse_instance("pid_5_luid_0x0_0x1_phys_0_eng_0_engtype_3D").unwrap();
        let mem = parse_instance("pid_5_luid_0x0_0x1_phys_0").unwrap();
        agg.add_engine(&e, f64::NAN);
        agg.add_engine(&e, -3.0);
        agg.add_engine(&e, 250.0);
        agg.add_dedicated(&mem, -1);
        let out = agg.finish();
        let p = &out[&(0, 1)][0];
        assert!(approx(p.util_pct, 100.0));
        assert_eq!(p.dedicated_bytes, None);
    }

    #[test]
    fn memory_only_process_has_no_load() {
        let mut agg = Aggregator::default();
        let mem = parse_instance("pid_7_luid_0x0_0x1_phys_0").unwrap();
        agg.add_dedicated(&mem, 64 << 20);
        let out = agg.finish();
        assert_eq!(out[&(0, 1)][0].util_pct, None);
    }

    fn adapter(luid: u32, name: &str, device: u32) -> AdapterKey {
        AdapterKey {
            luid: (0, luid),
            name: name.to_owned(),
            vendor_id: 0x10DE,
            device_id: device,
        }
    }

    fn gpu(name: &str, device: u32) -> GpuKey<'_> {
        GpuKey {
            name,
            pci_device_id: Some(device << 16 | 0x10DE),
        }
    }

    #[test]
    fn skips_phantom_adapter_without_data() {
        // Seen on a real desktop: DXGI lists the RTX 4090 twice; only one LUID
        // has counter instances.
        let adapters = vec![
            adapter(0xC3CE, "RTX", 0x2684),
            adapter(0x16CEC, "RTX", 0x2684),
        ];
        let g = [gpu("RTX", 0x2684)];
        let m = match_adapters(&g, &adapters, |l| *l == (0, 0x16CEC), &[]);
        assert_eq!(m, vec![Some((0, 0x16CEC))]);
        let m = match_adapters(&g, &adapters, |l| *l == (0, 0xC3CE), &[]);
        assert_eq!(m, vec![Some((0, 0xC3CE))]);
    }

    #[test]
    fn idle_gpu_never_takes_another_models_adapter() {
        let adapters = vec![adapter(1, "A", 0x1111), adapter(2, "B", 0x2222)];
        let g = [gpu("A", 0x1111), gpu("B", 0x2222)];
        // Only B has processes; A is idle but still gets its own adapter.
        let m = match_adapters(&g, &adapters, |l| *l == (0, 2), &[]);
        assert_eq!(m, vec![Some((0, 1)), Some((0, 2))]);
        // A GPU of a model Windows does not list gets nothing.
        let m = match_adapters(&[gpu("C", 0x3333)], &adapters, |_| true, &[]);
        assert_eq!(m, vec![None]);
    }

    #[test]
    fn matches_by_name_without_pci_ids() {
        let adapters = vec![adapter(1, "A", 0x1111), adapter(2, "B", 0x2222)];
        let g = [
            GpuKey {
                name: "B",
                pci_device_id: None,
            },
            GpuKey {
                name: "A",
                pci_device_id: None,
            },
        ];
        let m = match_adapters(&g, &adapters, |_| true, &[]);
        assert_eq!(m, vec![Some((0, 2)), Some((0, 1))]);
    }

    #[test]
    fn identical_cards_keep_their_adapter() {
        let adapters = vec![adapter(1, "X", 0x2684), adapter(2, "X", 0x2684)];
        let g = [gpu("X", 0x2684), gpu("X", 0x2684)];
        let prev = [Some((0, 2)), Some((0, 1))];
        let m = match_adapters(&g, &adapters, |_| true, &prev);
        assert_eq!(m, prev.to_vec());
    }

    #[test]
    fn leaves_a_phantom_once_the_real_adapter_shows_data() {
        let adapters = vec![adapter(1, "X", 0x2684), adapter(2, "X", 0x2684)];
        let g = [gpu("X", 0x2684)];
        // Nothing had data yet, so the first adapter was taken: the phantom.
        let m = match_adapters(&g, &adapters, |_| false, &[]);
        assert_eq!(m, vec![Some((0, 1))]);
        // The real adapter shows data: switch to it.
        let m = match_adapters(&g, &adapters, |l| *l == (0, 2), &m);
        assert_eq!(m, vec![Some((0, 2))]);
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
