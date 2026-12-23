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
- **Loaded from the system folder** (`NvmlBuilder::lib_path`, present in 0.13.0 per its
  source) when the driver installed it there, as current drivers do; otherwise the default
  search. nvml-wrapper's default loads `nvml.dll` by bare name, which searches the
  program's own folder first.
- **Not DCGM:** NVIDIA's data-center tool targets Linux data-center GPUs, not GeForce on Windows.

## Per-app data: Windows GPU performance counters

- **Chosen:** PDH counters `\GPU Engine(*)\Utilization Percentage` and
  `\GPU Process Memory(*)\Dedicated Usage`, the source Task Manager uses. They are matched to
  NVML GPUs through DXGI adapter LUIDs.
- **Why:** NVML cannot report per-process memory under WDDM: "Under WDDM,
  NVML_VALUE_NOT_AVAILABLE is always reported" (NVML API reference, nvmlProcessInfo_t,
  https://docs.nvidia.com/deploy/nvml-api/api/structnvmlProcessInfo__t.html, checked 2026-12-22).
- **Matching:** by PCI vendor and device id (DXGI `VendorId`/`DeviceId` against NVML
  `pciDeviceId`), by name only when NVML gives no id. Among same-model adapters, one that
  has had counter data wins, and the choice is kept from tick to tick.
- **Found on this PC:** DXGI lists the RTX 4090 twice; only one of the two LUIDs has counter
  data. Discord reported 2.7 TB of dedicated memory, so readings above the matched GPU's
  VRAM are dropped as invalid. `dwm.exe` cannot be opened by a normal user, so names fall
  back to a process-list snapshot (`CreateToolhelp32Snapshot`), which needs no access rights.
- **Rates need a baseline:** the first collect after opening the counters is skipped;
  reading it showed every process at 0 % (reproduced on this PC).

## Libraries (versions from crates.io via `cargo info`, checked 2026-12-22)

| Crate | Version | Role |
|---|---|---|
| axum | 0.8.9 | HTTP server, SSE |
| tokio | 1.55.0 | Async runtime, watch channel |
| futures-util | 0.3.34 | `stream::unfold` for the live stream |
| maud | 0.28.0 (feature `json`) | HTML templates in Rust; `json::Json` escapes data for `<script>` |
| nvml-wrapper | 0.13.0 | NVML |
| windows | 0.101.0 | PDH, DXGI, process names, ShellExecute, MessageBox |
| tao / wry / tray-icon | 0.38.0 / 0.58.2 / 0.28.0 | Window, WebView2, tray |
| clap | 4.6.10 | Command line |
| tracing / tracing-subscriber / tracing-appender | 0.1.45 / 0.3.24 / 0.2.6 | Logs, daily files kept 7 days |
| directories | 6.0.0 | `%LOCALAPPDATA%` paths |
| winresource (build only) | 0.1.34 | Icon, version info and manifest in the `.exe` files |
| tower / http-body-util (tests only) | 0.5.3 / 0.1.5 | Calling the router in tests |

Re-checked 2026-12-22 against `https://crates.io/api/v1/crates/<name>`: every direct
dependency is its latest release, `cargo update --dry-run` finds nothing, and no locked
crate is yanked. tokio-stream was dropped: the stream is now a small `unfold` that also
ends on shutdown and sends heartbeat frames.

**winresource over embed-resource** (both current on crates.io, updated October 2026):
winresource fills the version information from `Cargo.toml` and can target each binary,
so `build.rs` stays short. The icon is drawn at build time by the same code as the tray
icon (`src/art.rs`), so there is no binary asset to keep in step. The manifest declares
per-monitor DPI awareness, which Microsoft recommends over the API call
(https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setprocessdpiawarenesscontext,
checked 2026-12-22), Common Controls 6 and `asInvoker`. Building needs the Windows SDK's
`rc.exe` (installed with the MSVC build tools); without it the build warns and continues.

maud 0.28 renamed `Markup` to `Html` and removed `PreEscaped`; the code uses the new API.
Pre-1.0 crates (axum, maud, nvml-wrapper, tao, wry, tray-icon) can break on minor versions:
upgrade one at a time and run every check.

## Metrics format

Prometheus text format 0.0.4, `Content-Type: text/plain; version=0.0.4`
(https://prometheus.io/docs/instrumenting/exposition_formats/, checked 2026-12-22). Names
use base units, `_total` for counters and 0..1 ratios
(https://prometheus.io/docs/practices/naming/, checked 2026-12-22). Value series carry only a
`gpu` label; the GPU's name, UUID and driver are on `gpu_mon_gpu_info` (value 1), the
info-metric pattern, so a driver update does not start new series. Readings are left out
unless the state is Live or Degraded: a frozen value would graph as a believable flat line.

## Page security

- **Content-Security-Policy:** own scripts and styles only, no `data:` images, and
  `require-trusted-types-for 'script'` with one policy (`gpu-mon`) that only the frame swap
  uses. A browser without Trusted Types ignores the directive; the script falls back to
  plain `innerHTML` for server frames.
- **DNS rebinding:** non-loopback `Host` refused with 421 (case-insensitive; a missing port
  is accepted only for port 80, as browsers omit it).
- **Fetch metadata:** requests a browser marks `Sec-Fetch-Site: cross-site` are refused
  unless they are a navigation, so links to the dashboard still work but other sites'
  scripts cannot poke the server.
- **Show-window request:** needs the custom header (forces a CORS preflight that is never
  approved) and no `Origin` header.
- HTTP/2 without TLS would carry the host in `:authority`, not `Host`; such requests are
  refused, which fails safe. Browsers do not use it.

## Toolchain and build

- Rust 1.100.1 pinned in `rust-toolchain.toml` (rustup accepts a full version as `channel`:
  https://rust-lang.github.io/rustup/overrides.html, checked 2026-12-22). Edition 2024,
  `rust-version` 1.92 (the minimum that tao, wry and tray-icon declare).
- `Cargo.lock` is committed. Cargo leaves the choice to the package
  (https://doc.rust-lang.org/cargo/faq.html, checked 2026-12-22); for programs, a lock file
  makes builds repeatable.
- Clippy `pedantic` is on, with a few noisy lints allowed in `Cargo.toml`. Checks are
  `fmt --check`, `clippy -D warnings`, `test` and `cargo deny check`.
- `rust-version` 1.92 is built in CI (`cargo +1.92 check`), and was built locally on
  2026-12-22, so the declared minimum is tested, not assumed.
- **cargo-deny** (`deny.toml`): RustSec advisories, licences (allow-list of the permissive
  licences in the tree today; one MPL-2.0 crate, `option-ext`, via `directories`), and
  crates.io as the only source. Duplicate versions only warn: tao and wry bring an older
  `windows`. Docs: https://embarkstudios.github.io/cargo-deny/ (checked 2026-12-22).

## Git

GitHub flow (https://docs.github.com/en/get-started/using-github/github-flow, checked by the
owner 2026-12-21) and Conventional Commits 1.0.0
(https://www.conventionalcommits.org/en/v1.0.0/, checked 2026-12-22). `main` started with an
empty root commit, so the first pull request shows the whole project. All work happens on
branches. Commits use the owner's GitHub no-reply address, so no personal address is
published (https://docs.github.com/en/account-and-profile/how-tos/email-preferences/setting-your-commit-email-address,
checked 2026-12-22).

## CI and dependency updates

- **GitHub Actions** (`.github/workflows/ci.yml`) on pull requests and pushes to `main`:
  fmt, clippy and tests on `windows-latest` (NVML and WebView2 need Windows), a Rust 1.92
  build, and cargo-deny on `ubuntu-latest`. Standard runners are free in public
  repositories (https://docs.github.com/en/billing/concepts/product-billing/github-actions,
  checked 2026-12-22); if the repository goes private, a run costs about $0.10 to $0.15.
- Actions are pinned to full commit SHAs, permissions are read-only and checkout does not
  keep credentials (GitHub, Secure use reference,
  https://docs.github.com/en/actions/reference/security/secure-use, checked 2026-12-22).
  GitHub now prefers workflow dependency lockfiles (`gh actions-lock`), but lists them for
  GitHub Enterprise Cloud; for other repositories the same page says to pin full SHAs.
  Revisit if lockfiles reach personal accounts. Versions checked on GitHub 2026-12-22: actions/checkout v7.0.1,
  Swatinem/rust-cache v2.9.3, EmbarkStudios/cargo-deny-action v2.1.5.
- **Dependabot** (`.github/dependabot.yml`): monthly, grouped, for Cargo and Actions, to
  keep pull requests and CI runs few. Security updates are a separate repository setting.

## License

MIT OR Apache-2.0, the Rust project's own choice and the common one for Rust crates; chosen
by the owner on 2026-12-22. The texts come from GitHub's licenses API.

## Port

7420 by default (`--port`, or the `GPU_MON_PORT` environment variable). It avoids common
development and exporter ports (3000, 5173, 8080, 9090, 9400 DCGM exporter, 9835
nvidia_gpu_exporter).

## Not decided: left to the owner

- **Installer, releases and start at sign-in.** Not built; the README shows a manual
  shortcut. Shipping binaries would also need a third-party licence notice.
- **Code signing.** The `.exe` files are unsigned, so SmartScreen may warn on other PCs.
