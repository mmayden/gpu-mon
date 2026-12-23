# gpu-mon: instructions for agents and contributors

This is the one instruction file for this repository. `CLAUDE.md` only imports it.

## What this is

A live GPU monitor for Windows and NVIDIA GPUs, written in Rust. Two programs share one
dashboard:

- `gpu-mon`: tray icon with live load, plus a dashboard window (WebView2).
- `gpu-mon-server`: headless, for a terminal or a process supervisor.

Both serve the dashboard on `http://127.0.0.1:7420/`, along with JSON, Prometheus
metrics and a health check. See `README.md` for use, and `docs/` for the reasons.

## Layout

| Path | What it holds |
|---|---|
| `crates/gpu-mon-core` | Data model, NVML source, Windows per-process counters, sampler thread, hub (history, health) |
| `crates/gpu-mon-web` | axum server, server-rendered dashboard (maud), SVG charts, SSE stream, metrics, assets |
| `crates/gpu-mon` | The two programs: settings, logging, tray and window (tao, wry, tray-icon); `build.rs` embeds the icon, version info and manifest |
| `.github/` | CI workflow and Dependabot settings |
| `deny.toml` | cargo-deny policy: advisories, licences, sources |
| `docs/DECISIONS.md` | Every tool and library choice, with its source and the date it was checked |
| `docs/FMEA.md` | Failure review: every part, how it fails, how we notice, how it recovers |
| `docs/DESIGN.md` | Dashboard and chart rules, palette |
| `docs/DESIGN-RHYTHM.md` | Log of what the owner's design feedback turned out to mean |

## Checks: run all of them after every change

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check
```

Never report work as done while any of these fail. For a change to the page, also run
`gpu-mon-server --port 7421` and look at it in a browser, in light and dark themes, with
the console open (the Content-Security-Policy enforces Trusted Types, so a stray
`innerHTML` fails there). After raising `rust-version` or using a newer Rust feature, run
`cargo +1.92 check --workspace --all-targets` (or the new minimum).

## Rules for the code

- Rust as far as it goes. The browser side is limited to `assets/app.js` (stream swap,
  hover, theme) and CSS; render HTML in Rust, not in JavaScript.
- A metric that cannot be read is `None` and shows as "n/a", never as zero.
- Every failure must be visible without a person reporting it: in the page's status,
  in `/healthz`, in `/metrics` (`gpu_mon_up`, `gpu_mon_sample_errors_total`), and in the log.
  A new feature brings its own failure signal.
- Log a persisting fault once, when it starts and when it ends, not on every tick.
- `unsafe` only for Windows APIs, each block with a `// SAFETY:` comment.
- Untrusted text (process names, GPU names) is escaped by maud on the server and placed
  with `textContent` in JavaScript. Never `innerHTML` with anything but a server frame,
  and only through the `gpu-mon` Trusted Types policy in `app.js`.
- Serve loopback only, and keep the `Host` check, the fetch-metadata check and the
  Content-Security-Policy.
- Anything that can block (NVML, PDH, threads) must stop in bounded time on quit.
- Before adding or upgrading a dependency, check its registry page and docs and record
  the choice in `docs/DECISIONS.md` with the source and date. Dependabot's grouped
  minor and patch updates need no entry if every check passes; a new crate or a new
  major (or pre-1.0 minor) version does.
- When the design changes or something fails in a way `docs/FMEA.md` does not list,
  update `docs/FMEA.md` in the same change.

## Git

GitHub flow (https://docs.github.com/en/get-started/using-github/github-flow):

- Never commit to `main`. Branch from an up-to-date `main`, one branch per set of
  related changes, named `feat/...`, `fix/...`, `docs/...` or `chore/...`.
- One complete change per commit, with a Conventional Commits message
  (https://www.conventionalcommits.org/en/v1.0.0/): `feat(web): add PCIe chart`.
- One pull request per finished piece of work, never per small step, never stacked.
  Run every check locally before pushing; every push to an open pull request costs CI
  minutes if CI is added.
- Delete the branch after merging. Never rewrite pushed history.
- `Cargo.lock` is committed: these are programs, and the lock file makes builds repeatable.
- The repository is public: commit with a GitHub no-reply address, never a personal one,
  and keep machine-specific paths, user names and tokens out of files.

## CI

`.github/workflows/ci.yml` runs on every pull request and every push to `main`: the checks
above on `windows-latest`, a Rust 1.92 build, and cargo-deny on `ubuntu-latest`. While the
repository is public this is free: standard GitHub-hosted runners cost nothing in public
repositories (https://docs.github.com/en/billing/concepts/product-billing/github-actions,
checked 2026-12-22). If it becomes private, Windows runners bill $0.010 a minute and Linux
$0.006, about $0.10 to $0.15 a run. Ask the owner, with the per-run cost, before adding a
workflow, job, operating system or schedule.

- Run every check locally before pushing; never push to see whether CI passes. When CI
  fails, reproduce and fix it locally.
- Pin actions to full commit SHAs with the version in a comment; Dependabot updates them.
