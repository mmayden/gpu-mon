# Contributing

Thanks for helping. Everything a contributor needs is in [AGENTS.md](AGENTS.md): the
layout, the checks to run, the rules for the code and how changes land. In short:

1. Branch from an up-to-date `main` (`feat/...`, `fix/...`, `docs/...` or `chore/...`).
2. Run every check before you push: `cargo fmt --all --check`,
   `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` and
   `cargo deny check`.
3. Use Conventional Commits messages, one complete change per commit.
4. Open one pull request for the finished piece of work.

Report security problems privately; see [SECURITY.md](SECURITY.md).
