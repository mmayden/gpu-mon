# gpu-mon: instructions for agents and contributors

This is the one instruction file for this repository. `CLAUDE.md` only imports it.

## What this is

A live GPU monitor for Windows and NVIDIA GPUs, written in Rust. Two programs share one
dashboard:

- `gpu-mon`: tray icon with live load, plus a dashboard window (WebView2).
- `gpu-mon-server`: headless, for a terminal or a service.

Both serve the dashboard on `http://127.0.0.1:7420/`, along with JSON, Prometheus
metrics and a health check. See `README.md` for use, and `docs/` for the reasons.

## Layout

| Path | What it holds |
|---|---|
| `crates/gpu-mon-core` | Data model, NVML source, Windows per-process counters, sampler thread, hub (history, health) |
| `crates/gpu-mon-web` | axum server, server-rendered dashboard (maud), SVG charts, SSE stream, metrics, assets |
| `crates/gpu-mon` | The two programs: settings, logging, tray and window (tao, wry, tray-icon) |
| `docs/DECISIONS.md` | Every tool and library choice, with its source and the date it was checked |
| `docs/FMEA.md` | Failure review: every part, how it fails, how we notice, how it recovers |
| `docs/DESIGN.md` | Dashboard and chart rules, palette |
| `docs/DESIGN-RHYTHM.md` | Log of what the owner's design feedback turned out to mean |

## Checks: run all of them after every change

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Never report work as done while any of these fail. For a change to the page, also run
`gpu-mon-server --port 7421` and look at it in a browser, in light and dark themes.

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
  with `textContent` in JavaScript. Never `innerHTML` with anything but a server frame.
- Serve loopback only, and keep the `Host` check and the Content-Security-Policy.
- Before adding or upgrading a dependency, check its registry page and docs and record
  the choice in `docs/DECISIONS.md` with the source and date.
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

## CI

There is no CI workflow yet. Adding one costs GitHub Actions money on private repositories:
the build needs a Windows runner (NVML, WebView2), billed at $0.010 a minute against $0.006
for standard Linux (source: https://docs.github.com/en/billing/concepts/product-billing/github-actions,
checked 2026-12-22; included usage is now a dollar amount, not a minute count). Ask the
owner, with the per-run cost, before adding a workflow, job or schedule.
