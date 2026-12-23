# Failure review (FMEA)

Every part of gpu-mon, how it can fail, what happens, how we notice without a person
reporting it, and how it recovers. Ranked by severity × likelihood, worst first. Update
this file with every design change and every failure that is not listed here.

**Signals used below**
- **Page:** the status badge (Live / Degraded / GPU unavailable / Stale / Disconnected) and the banner.
- **Tray:** icon colour (blue live, amber degraded, red down) and tooltip.
- **Health:** `GET /healthz` returns 503 when not live.
- **Metrics:** `gpu_mon_up`, `gpu_mon_sample_errors_total`, `gpu_mon_last_sample_age_seconds`.
- **Log:** `%LOCALAPPDATA%\gpu-mon\data\logs\gpu-mon.*.log` (desktop) or standard error (server).

**Status key:** *Tested* = caused on purpose in a test or a manual run. *Designed* = handled
in code, not yet caused on purpose. *Open* = known gap.

## Ranked table

| # | Part | Failure | Effect | How we notice | Recovery, and what is lost | Status |
|---|---|---|---|---|---|---|
| 1 | NVIDIA driver / GPU | Driver update, GPU reset (TDR) or GPU lost mid-run | NVML calls fail with a fatal error | Page "GPU unavailable" with the error; tray red; Health 503; `gpu_mon_up 0`; log once | NVML dropped and re-initialised, backoff 1 s to 10 s; gap in history; lines break across the gap | Designed (unit test for fatal-error handling; a real driver reset not caused yet) |
| 2 | Sampler thread | An NVML or PDH call hangs forever | No new samples | After 3 missed ticks: page "Stale", tray red, Health 503, age metric grows | **Open:** a stuck thread cannot be stopped; restart the app. Quit may also hang on the join | Designed (stale detection unit-tested) |
| 3 | Per-app counters | PDH counters missing or corrupt (performance counters disabled, `lodctr` damage) | No per-app table | Table says "Per-app data is not available right now"; warning logged once | Retried every 10 s; GPU metrics unaffected | Designed |
| 4 | GPU ↔ adapter matching | Windows lists a GPU twice (seen here: RTX 4090 twice) | Per-app data could come from the phantom adapter | Warning logged if any GPU stays unmatched | Only adapters with counter data are used, matched by name | Tested (unit test with this PC's LUIDs; live run) |
| 5 | GPU ↔ adapter matching | Two or more identical NVIDIA GPUs | Per-app rows could be swapped between them | Not detectable automatically | **Open:** needs PCI-bus matching (D3DKMT); untested, no hardware | Open |
| 6 | Counter values | Impossible reading (Discord at 2.7 TB of VRAM, seen here) | Wrong but plausible-looking number | Shown as "n/a" with a hover note | Values above the card's VRAM are dropped | Tested (unit test with the real value) |
| 7 | Single metric | Query unsupported or refused (fan on some cards, PCIe in VMs) | That figure missing | Shows "n/a"; left out of `/metrics`, never 0 | None needed | Tested (unit test) |
| 8 | Sampler | Panic inside a binding | Tick lost | Page "Degraded"; error count rises; panic logged | Caught; next tick runs normally | Tested (unit test) |
| 9 | Browser page | Server stops or the network drops | Numbers freeze | Within 5 s: banner, faded numbers, badge "Disconnected", red pulse | EventSource reconnects every 2 s; the page recovers by itself | Tested (manual: server killed and restarted) |
| 10 | Port | Another program holds 7420 | App cannot serve | Desktop: error box; server: error log and exit code 1 | Choose another with `--port` | Tested (unit test) |
| 11 | Second launch | Desktop app started twice | Two copies fighting over the port | None needed | Second launch asks the first to show its window (custom header required) and exits 0; if the holder is the headless server, opens the browser | Tested (manual) |
| 12 | Security | A web page uses DNS rebinding to reach 127.0.0.1 | Could read GPU data and app names | Refused requests logged with their `Host` | Non-loopback `Host` refused with 421; CSP blocks inline scripts; `/api/v1/show` needs a custom header (forces a CORS preflight that is never approved) | Tested (unit tests) |
| 13 | Security | Another local user or program reads the dashboard | Sees GPU load and app names | Not detected | **Accepted:** loopback only, no login; the data is low-sensitivity | Accepted |
| 14 | Dashboard window | WebView2 runtime missing or broken | No window | Error logged | Opens the default browser instead | Designed |
| 15 | Tray | Explorer restarts; tray icon lost | No tray icon | Not detected by the app | **Open:** check whether tray-icon re-adds the icon after Explorer restarts | Open |
| 16 | Clock | Wall clock jumps backwards (time sync) | Charts briefly misplace points; history order assumed | Not detected | Heals once the window passes; samples use wall time for display only | Open (low) |
| 17 | Sleep / hibernate | PC sleeps | Gap in data | Lines break at gaps longer than 3 intervals | Sampling resumes on wake | Designed |
| 18 | Sampling cost | Each tick takes ~65 ms (the PCIe throughput queries wait for NVML's sampling window) | Slight CPU use; a tick can overrun on a slow system | `took … ms` shown in the status row and in `/api/v1/snapshot` | Missed ticks are skipped, never queued | Measured |
| 19 | Memory | Growth over long runs | Rising RAM | History is a fixed ring buffer (900 samples); process name cache pruned each tick | None needed | Designed (unit tests) |
| 20 | Logs | Log folder not writable | Desktop logs lost | Falls back to standard error (invisible in the GUI) | Files rotate daily, 7 kept | Designed |
| 21 | PID reuse | A process exits and its PID is reused | Wrong app name for a tick | Not detected | Name cache drops PIDs not seen in the current tick | Designed |
| 22 | Meaning | NVML "GPU load" is the share of time any kernel ran, not the share of the GPU in use | A busy-looking GPU may have headroom | README explains | None: it is the documented NVML meaning | Documented |
| 23 | Upgrades | Pre-1.0 crates change API (maud 0.28 already renamed `Markup`); NVML deprecates throttle reasons in favour of clock-event reasons | Build breaks or warnings | Compiler and clippy `-D warnings` | Upgrade one crate at a time; record in DECISIONS | Open (ongoing) |
| 24 | Thresholds | Warning levels (temperature from the slowdown point minus 15 °C, VRAM 90 %, power 95 %) are heuristics | False alarm or a missed one | Owner feedback | Tune in `render.rs` | Open (review in use) |
| 25 | Non-Windows | Linux or macOS build | Per-app data and window helpers are Windows-only | `cfg(windows)` | **Open:** not built or tested off Windows | Open |

## What has not been caused on purpose yet

Items 1, 2, 3 and 14 are handled in code and covered by unit tests of the state logic, but
the real failure has not been caused on a live system (a driver reset, a hung NVML call,
disabled performance counters, a missing WebView2). Cause each one deliberately before
relying on gpu-mon for anything important.
