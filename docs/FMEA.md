# Failure review (FMEA)

Every part of gpu-mon, how it can fail, what happens, how we notice without a person
reporting it, and how it recovers. Ranked by severity × likelihood, worst first. Update
this file with every design change and every failure that is not listed here.

**Signals used below**
- **Page:** the status badge (Live / Degraded / GPU unavailable / Stale / Disconnected), the
  banner, and a screen-reader announcement of each status change.
- **Tray:** icon colour (blue live, amber degraded, red down) and tooltip.
- **Health:** `GET /healthz` returns 503 when not live; its body has `last_error` and
  `per_app_error`.
- **Metrics:** `gpu_mon_up`, `gpu_mon_sample_errors_total`, `gpu_mon_last_sample_age_seconds`,
  `gpu_mon_per_app_up`, `gpu_mon_refused_requests_total`.
- **Log:** `%LOCALAPPDATA%\gpu-mon\data\logs\gpu-mon.*.log` (desktop) or standard error (server).
  A persisting fault is logged when it starts and when it ends, not every tick.

**Status key:** *Tested* = caused on purpose in a test or a manual run. *Designed* = handled
in code, not yet caused on purpose. *Open* = known gap.

## Ranked table

| # | Part | Failure | Effect | How we notice | Recovery, and what is lost | Status |
|---|---|---|---|---|---|---|
| 1 | NVIDIA driver / GPU | Driver missing or updating, GPU reset (TDR) or GPU lost mid-run | NVML calls fail with a fatal error | Page "GPU unavailable" with the real cause (kept steady while waiting to retry); tray red; Health 503; `gpu_mon_up 0`; logged once | NVML dropped and re-initialised, backoff 1 s doubling to 10 s, reset only after a good sample, so a GPU that fails right after init does not spin; gap in history | Designed (unit tests for fatal-error handling; a real driver reset not caused yet) |
| 2 | Sampler thread | An NVML or PDH call hangs forever | No new samples | Within 3 intervals (at least 3 s, on the monotonic clock): page "Stale" (heartbeat frames keep an open page current), tray red, Health 503, age metric grows | Quit waits at most interval + 2 s for the thread, then leaves it to the process exit | Tested (unit tests: stale detection, bounded stop with a stuck source) |
| 3 | NVML | A driver keeps returning the same non-fatal error | Every tick fails | Page "Degraded" with the error; Health 503; error count rises | After 5 failed ticks in a row NVML is started afresh | Designed |
| 4 | Per-app counters | PDH counters missing or corrupt (performance counters disabled, `lodctr` damage) | No per-app table | Table shows the reason; Health `per_app_error`; `gpu_mon_per_app_up 0`; logged once, and again when it recovers | Retried every 10 s; GPU metrics unaffected | Designed |
| 5 | Per-app counters | First reading after (re)opening the counters | Every app would show 0 % (the rate has no baseline yet) | n/a | The first tick after opening is skipped | Tested (reproduced live before the fix; probe after) |
| 6 | GPU ↔ adapter matching | Windows lists a GPU twice (seen here: RTX 4090 twice) | Per-app data could come from the phantom adapter | `per_app_error` names any GPU left unmatched | Same-model adapters only (PCI vendor and device id); one that has had counter data wins and is kept | Tested (unit tests with this PC's LUIDs; live run) |
| 7 | GPU ↔ adapter matching | An idle GPU of another model | Could have taken the busy GPU's adapter | n/a | A GPU never matches another model's adapter | Tested (unit test) |
| 8 | GPU ↔ adapter matching | Two or more identical NVIDIA GPUs | Per-app rows could be swapped between them | Not detectable automatically | Choice is kept tick to tick, so rows do not jump. **Open:** a correct match needs the PCI bus (D3DKMT); no hardware to test | Open |
| 9 | Counter values | Impossible reading (Discord at 2.7 TB of VRAM, seen here) | Wrong but plausible-looking number | Shown as "n/a" with a hover note | Values above the matched GPU's VRAM are dropped | Tested (unit tests) |
| 10 | Single metric | Query unsupported or refused (fan on some cards, PCIe in VMs, no Compute engine in the counters) | That figure missing | Shows "n/a"; left out of `/metrics`, never 0 | None needed | Tested (unit tests) |
| 11 | Sampler | Panic inside a binding | Tick lost | Page "Degraded"; error count rises; the hub logs each new panic message once | Caught; next tick runs normally | Tested (unit test) |
| 12 | Desktop app | Panic on the UI thread | App would vanish without a word | Message box with the error and the log folder; logged | Restart the app | Designed |
| 13 | Server shutdown | Ctrl+C while a dashboard tab is open | Graceful shutdown would wait forever for the open stream | n/a | Shutdown ends every stream at once | Tested (unit test with a real socket) |
| 14 | Desktop quit | Log lines written just before exit | Lost: the event loop ends the process with `exit` | n/a | The log writer is flushed last, inside quit | Designed |
| 15 | Browser page | Server stops or the network drops | Numbers freeze | Within 5 s: banner, faded numbers, badge "Disconnected", red pulse, announcement | EventSource reconnects every 2 s; the page recovers by itself | Tested (manual: server killed and restarted) |
| 16 | Browser page | Tab hidden | Frames are not needed | n/a | Stream closed while hidden, reopened on return | Designed |
| 17 | Port | Another program holds 7420 | App cannot serve | Desktop: error box; server: error log and exit code 1 | Choose another with `--port` | Tested (unit test) |
| 18 | Second launch | Desktop app started twice, or the first is just exiting | Two copies fighting over the port | None needed | Second launch asks the first to show its window and exits 0; if the port came free in between, it binds | Tested (manual; unit test) |
| 19 | Security | A web page uses DNS rebinding to reach 127.0.0.1 | Could read GPU data and app names | First refusal logged; then counted in `gpu_mon_refused_requests_total` | Non-loopback `Host` refused with 421 | Tested (unit tests) |
| 20 | Security | A web page fires requests at 127.0.0.1 (no-cors, `<img>`, many streams) | Load on the server; log flooding | `gpu_mon_refused_requests_total` | Browsers mark these `Sec-Fetch-Site: cross-site`; refused (links still work). Refusals after the first are logged at debug only | Tested (unit test; curl) |
| 21 | Security | Script injection through a process or GPU name | Could run script in the page | n/a | maud escapes on the server; script uses `textContent`; CSP allows only own scripts and enforces one Trusted Types policy for the frame swap | Tested (unit tests; browser check that raw `innerHTML` is refused) |
| 22 | Security | A planted `nvml.dll` next to the program | Loaded instead of the driver's | n/a | NVML is loaded from the system folder when the driver put it there | Designed |
| 23 | Security | Another local user or program reads the dashboard | Sees GPU load and app names | Not detected | **Accepted:** loopback only, no login; the data is low-sensitivity | Accepted |
| 24 | Dashboard window | WebView2 runtime missing or broken | No window | Error logged | Opens the default browser instead; the window is only shown once the web view exists | Designed |
| 25 | Tray | Explorer restarts; tray icon lost | No tray icon | n/a | tray-icon 0.28 re-adds the icon on `TaskbarCreated` (read in its source) | Designed (not caused live) |
| 26 | Clock | Wall clock steps backwards (time sync) | History could fall out of order; a stuck sampler could look live | n/a | Staleness uses the monotonic clock; sample times never go backwards in history | Tested (unit test) |
| 27 | Sleep / hibernate | PC sleeps | Gap in data | Lines break at gaps longer than the stale limit | Sampling resumes on wake | Designed |
| 28 | Sampling cost | Each tick takes ~65 ms (the PCIe throughput queries wait for NVML's sampling window) | Slight CPU use; a tick can overrun on a slow system | `took … ms` shown in the status row and in `/api/v1/snapshot` | Missed ticks are skipped, never queued | Measured |
| 29 | Page size | 15-minute window at short intervals | Large frames every tick | n/a | Charts draw at most 450 points per series (peaks of groups, labelled "peak per …") | Tested (unit test) |
| 30 | Memory | Growth over long runs | Rising RAM | History is a fixed ring buffer; process name cache pruned each tick | None needed | Designed (unit tests) |
| 31 | Logs | Log folder not writable | Desktop logs lost | Tray tooltip says "log file unavailable" | Files rotate daily, 7 kept | Designed |
| 32 | Logs | No size cap on a day's file | A noisy fault could fill a file | Faults are logged on change only; refusals after the first at debug | Daily rotation, 7 files | Designed |
| 33 | PID reuse | A process exits and its PID is reused within one interval by another GPU user | Old name shown for the new process while it runs | Not detected | Name cache drops PIDs not seen in a tick, so this needs reuse within one interval | Open (rare) |
| 34 | Meaning | NVML "GPU load" is the share of time any kernel ran, not the share of the GPU in use | A busy-looking GPU may have headroom | README explains | None: it is the documented NVML meaning | Documented |
| 35 | Meaning | Some drivers report CUDA work under the 3D engine and have no Compute engine | "Compute" reads n/a | README explains | None | Documented |
| 36 | Multi-GPU | One of several GPUs fails | The whole tick fails, so healthy GPUs show no data either | Page and Health show the error | **Open:** per-GPU isolation; not testable here (one GPU) | Open |
| 37 | Upgrades | Pre-1.0 crates change API (maud 0.28 already renamed `Markup`); NVML deprecates throttle reasons in favour of clock-event reasons | Build breaks or warnings | CI and clippy `-D warnings`; Dependabot monthly | Upgrade one crate at a time; record in DECISIONS | Open (ongoing) |
| 38 | Dependencies | A RustSec advisory, a yanked crate or a new licence | Unsafe or unlicensable build | `cargo deny check` in CI on every pull request | Upgrade or record an exception with a reason | Designed |
| 39 | Thresholds | Warning levels (temperature from the slowdown point minus 15 °C, VRAM 90 %, power 95 %) are heuristics | False alarm or a missed one | Owner feedback | Tune in `render.rs` | Open (review in use) |
| 40 | Non-Windows | Linux or macOS build | Per-app data and window helpers are Windows-only | `cfg(windows)`; `per_app_error` says so | **Open:** not built or tested off Windows | Open |

## What has not been caused on purpose yet

Items 1, 3, 4, 12, 14, 22, 24 and 25 are handled in code, and most have unit tests of the
logic, but the real failure has not been caused on a live system (a driver reset, a stuck
driver error, disabled performance counters, a UI-thread panic, a planted DLL, a missing
WebView2, an Explorer restart). Cause each one deliberately before relying on gpu-mon for
anything important.
