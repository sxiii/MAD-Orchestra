# Development

Part of the [README](../README.md).



```sh
cargo test        # unit + integration tests (mock + fake-engine e2e)
cargo clippy      # lint
cargo fmt         # format

# control-center UI (separate wasm crate)
cd ui && cargo fmt
cargo test                            # host tests (pure helpers)
cargo test --target wasm32-unknown-unknown   # wasm tests (headless browser)
./build.sh
```

CI (GitHub Actions) runs fmt, clippy `-D warnings`, tests, and a release
build on every push.

### Committing safely (concurrent sessions)

Two failure modes motivated the guards below: a regression that shipped
without a full-suite pass (8dc3c5d), and a parallel agent session that
committed another session's half-done work mid-edit and left the tree
uncompilable (abfe50a).

- **Pre-commit hook** — install once per clone with
  `git config core.hooksPath .githooks`; the hook runs the full `cargo test`
  suite and blocks the commit on failure (emergency bypass: `--no-verify`).
- **Work lock** — `scripts/mad-work-lock.sh acquire` takes `.mad-work.lock`
  (pid + heartbeat mtime, git-ignored) so two improvement sessions don't
  edit the same tree; `heartbeat` / `release` / `status` manage it. A lock
  whose pid is dead and heartbeat is older than 15 minutes is reclaimed.
  The lock makes double-entry loud; the pre-commit hook is what keeps a
  half-done tree from landing.