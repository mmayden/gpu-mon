# Decisions

Each choice records what was chosen, why, what else was considered, the source checked
and the date. Re-check the source before changing a choice.

## Architecture: one Rust service, server-rendered page, two shells

- **Chosen:** a Rust sampler thread feeds an in-memory hub. An axum server renders the whole
  dashboard as HTML in Rust (maud) and pushes a fresh rendered frame over Server-Sent Events
  (SSE) after each sample. The desktop app shows that same page in a WebView2 window with a
  tray icon; the headless server serves it to any browser.
- **Why:** the owner asked for Rust "as much as possible" and for both a browser tab and a
  standalone app. Rendering in Rust leaves about 300 lines of JavaScript (stream swap,
  hover, theme) and needs no WebAssembly toolchain. One page serves both shells.
- **Considered:** a Rust WebAssembly front end (Leptos, Dioxus): more Rust, but adds the
  wasm32 target, trunk and wasm-bindgen version matching to every build, for no gain on
  one page. egui (native Rust UI): a second UI to maintain for the browser, and its
  hide-to-tray handling is fragile. Tauri: its value is JavaScript-to-Rust calls and bundled
  front-end files, which this design does not use; it would wrap a second app framework
  around the axum server. tao, wry and tray-icon, the crates Tauri is built on, give the
  window and tray directly. Move to Tauri if an installer or auto-update is wanted.
- **SSE, not WebSocket:** data flows one way only. Browsers reconnect SSE on their own, and
  the `retry:` field sets the delay (HTML standard, Server-sent events,
  https://html.spec.whatwg.org/multipage/server-sent-events.html, checked 2026-12-22).

## History: in memory, bounded

- **Chosen:** a ring buffer of 15 minutes at 1 sample a second (900 samples; settable with
  `--interval-ms` and `--history-minutes`). Long-term history: scrape `/metrics` with Prometheus
  or any compatible tool.
- **Why:** the owner's use is checking what is happening right now. A bounded buffer
  keeps memory fixed. Prometheus scraping is the common practice for long-term history.

## GPU data: NVML via `nvml-wrapper`

- **Chosen:** `nvml-wrapper` 0.13.0, the maintained Rust binding to NVIDIA's NVML (crates.io,
  checked 2026-12-22). nvml.dll loads at run time, so the app starts without an NVIDIA
  driver and reports "GPU unavailable".
- **Not DCGM:** NVIDIA's data-center tool targets Linux data-center GPUs, not GeForce on Windows.

## Per-app data: Windows GPU performance counters

- **Chosen:** PDH counters `\GPU Engine(*)\Utilization Percentage` and
  `\GPU Process Memory(*)\Dedicated Usage`, the source Task Manager uses. They are matched to
  NVML GPUs through DXGI adapter LUIDs.
- **Why:** NVML cannot report per-process memory under WDDM: "Under WDDM,
  NVML_VALUE_NOT_AVAILABLE is always reported" (NVML API reference, nvmlProcessInfo_t,
  https://docs.nvidia.com/deploy/nvml-api/api/structnvmlProcessInfo__t.html, checked 2026-12-22).
- **Found on this PC:** DXGI lists the RTX 4090 twice; only one of the two LUIDs has counter
  data, so matching uses adapters that have data. Discord reported 2.7 TB of dedicated
  memory, so readings above the card's VRAM are dropped as invalid.

## Libraries (versions from crates.io via `cargo info`, checked 2026-12-22)

| Crate | Version | Role |
|---|---|---|
| axum | 0.8.9 | HTTP server, SSE |
| tokio / tokio-stream | 1.55.0 / 0.1.19 | Async runtime, watch stream |
| maud | 0.28.0 (feature `json`) | HTML templates in Rust; `json::Json` escapes data for `<script>` |
| nvml-wrapper | 0.13.0 | NVML |
| windows | 0.101.0 | PDH, DXGI, process names, ShellExecute, MessageBox |
| tao / wry / tray-icon | 0.38.0 / 0.58.2 / 0.28.0 | Window, WebView2, tray |
| clap | 4.6.10 | Command line |
| tracing / tracing-subscriber / tracing-appender | 0.1.45 / 0.3.24 / 0.2.6 | Logs, daily files kept 7 days |
| directories | 6.0.0 | `%LOCALAPPDATA%` paths |

maud 0.28 renamed `Markup` to `Html` and removed `PreEscaped`; the code uses the new API.
Pre-1.0 crates (axum, maud, nvml-wrapper, tao, wry, tray-icon) can break on minor versions:
upgrade one at a time and run every check.

## Metrics format

Prometheus text format 0.0.4, `Content-Type: text/plain; version=0.0.4`
(https://prometheus.io/docs/instrumenting/exposition_formats/, checked 2026-12-22). Names
use base units, `_total` for counters and 0..1 ratios
(https://prometheus.io/docs/practices/naming/, checked 2026-12-22).

## Toolchain and build

- Rust 1.100.1 pinned in `rust-toolchain.toml` (rustup accepts a full version as `channel`:
  https://rust-lang.github.io/rustup/overrides.html, checked 2026-12-22). Edition 2024,
  `rust-version` 1.92 (the minimum that tao, wry and tray-icon declare).
- `Cargo.lock` is committed. Cargo leaves the choice to the package
  (https://doc.rust-lang.org/cargo/faq.html, checked 2026-12-22); for programs, a lock file
  makes builds repeatable.
- Clippy `pedantic` is on, with a few noisy lints allowed in `Cargo.toml`. Checks are
  `fmt --check`, `clippy -D warnings` and `test`.

## Git

GitHub flow (https://docs.github.com/en/get-started/using-github/github-flow, checked by the
owner 2026-12-21) and Conventional Commits 1.0.0
(https://www.conventionalcommits.org/en/v1.0.0/, checked 2026-12-22). `main` holds only an
empty root commit, so the first pull request can show the whole project. All work happens
on branches.

## Port

7420 by default (`--port`, or the `GPU_MON_PORT` environment variable). It avoids common
development and exporter ports (3000, 5173, 8080, 9090, 9400 DCGM exporter, 9835
nvidia_gpu_exporter).

## Not decided: left to the owner

- **License.** None is set (the project is private). Rust projects commonly use
  "MIT OR Apache-2.0"; choose one before publishing.
- **CI.** Not added; see the cost note in `AGENTS.md`.
- **Installer and start at sign-in.** Not built; the README shows a manual shortcut.
