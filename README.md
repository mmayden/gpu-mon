# gpu-mon

A live monitor for NVIDIA GPUs on Windows, written in Rust. It shows what the GPU is doing
right now, what it did over the last 1, 5 or 15 minutes, and which apps are using it.

- **`gpu-mon`:** a tray icon that fills with GPU load, plus a dashboard window. Closing the
  window keeps it running in the tray; use the tray menu's **Quit gpu-mon** to stop it.
- **`gpu-mon-server`:** the same dashboard, headless, for a terminal. To keep it running in
  the background, start it from Task Scheduler or a process supervisor (it is not a
  Windows service by itself).

Both serve the dashboard at <http://127.0.0.1:7420/>, which any browser on this PC can open.

## What it shows

- GPU load, memory-controller load, video encoder and decoder load
- VRAM used and total; temperature and the slowdown point; power draw and limit; fan speed
- Graphics and memory clocks (SM and video clocks in the JSON API); performance state; what is limiting the clocks
  (idle, power limit, thermal, ...)
- PCIe traffic in and out, and the current link generation and width
- Per-app use: load by engine (3D, compute, copy, encode, decode) and dedicated VRAM, from the
  same Windows counters Task Manager uses

A note on "GPU load": NVML reports the share of time in which any work ran on the GPU, not
how much of the GPU that work used. A light game can show high load at low power.

Per-app "Compute" reads n/a when the driver lists no compute engine; many GeForce drivers
count CUDA work under 3D.

## Requirements

- Windows 10 or 11 with an NVIDIA driver (nvml.dll ships with the driver)
- The WebView2 runtime for the window (built into Windows 11; without it, the dashboard
  opens in your browser instead)
- To build: Rust (the version is pinned in `rust-toolchain.toml`; rustup installs it) and
  the MSVC build tools with the Windows SDK (for the linker and the icon resources)

## Build and run

```sh
cargo build --release
target/release/gpu-mon.exe            # tray and window
target/release/gpu-mon-server.exe     # headless; Ctrl+C to stop
```

Options (both programs):

| Option | Default | Meaning |
|---|---|---|
| `--port` (or `GPU_MON_PORT`) | 7420 | Port on 127.0.0.1 |
| `--interval-ms` | 1000 | Time between samples (250 to 10 000) |
| `--history-minutes` | 15 | History kept in memory (1 to 60) |
| `--minimized` | off | `gpu-mon` only: start in the tray without opening the window |

Starting `gpu-mon` a second time brings the running window forward.

**Start at sign-in:** press Win+R, enter `shell:startup`, and in that folder create a
shortcut to `gpu-mon.exe`. In the shortcut's properties, add ` --minimized` after the
quoted path in **Target**, for example `"C:\Tools\gpu-mon.exe" --minimized`.

## Endpoints

| Path | What |
|---|---|
| `/` | Dashboard (`?window=60\|300\|900&gpu=0`) |
| `/api/v1/stream` | Live rendered frames (Server-Sent Events) |
| `/api/v1/snapshot` | Latest sample and health, JSON |
| `/api/v1/history?window=300` | Samples in the window, JSON |
| `/metrics` | Prometheus text format, for long-term history and alerts |
| `/healthz` | 200 when the state is Live, 503 otherwise (starting, degraded, stale, GPU unavailable); JSON body with the reason |

To keep history beyond 15 minutes, point Prometheus (or any compatible collector) at
`http://127.0.0.1:7420/metrics`. Alert on `gpu_mon_up == 0`, and on
`gpu_mon_per_app_up == 0` if you rely on the per-app table. Readings carry a `gpu` label;
join `gpu_mon_gpu_info` for the name, UUID and driver. `gpu_mon_clock_limited{reason="thermal"}`
is 1 while heat holds the clocks down.

## Logs

The desktop app writes to `%LOCALAPPDATA%\gpu-mon\data\logs` (daily files, 7 kept). The
server writes to standard error. Set `GPU_MON_LOG=debug` for more detail.

## Security

The server listens on 127.0.0.1 only. It refuses requests whose `Host` is not a loopback
name (DNS rebinding) and requests that a browser marks as made by another site, and the
page runs under a strict Content-Security-Policy with Trusted Types. There is no login:
other programs and users on this PC can open the dashboard. See `docs/FMEA.md`, and
`SECURITY.md` to report a problem.

## Development

Read `AGENTS.md` first; `CONTRIBUTING.md` has the short version. The checks, which CI
also runs on every pull request:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check        # advisories, licences, sources (install: cargo install cargo-deny)
```

Diagnostics: `cargo run -p gpu-mon-core --example probe` prints one real sample as JSON;
`--example adapters` lists the display adapters Windows reports.

## Docs

- `docs/DECISIONS.md`: why each tool and library, with sources and dates
- `docs/FMEA.md`: how each part can fail, and how you would know
- `docs/DESIGN.md`: dashboard and chart rules
- `docs/DESIGN-RHYTHM.md`: design feedback log

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option. Unless you explicitly state otherwise, any
contribution intentionally submitted for inclusion in this project by you, as defined in
the Apache-2.0 license, shall be dual licensed as above, without any additional terms or
conditions.
