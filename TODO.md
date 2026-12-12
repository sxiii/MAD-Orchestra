# TODO

Remaining work for MAD-Orchestra, roughly ordered by value.

## Near-term (completes the current design)

- [ ] **PLAN.md stage checkoff** — `ensure_plan_md` writes the checklist but
  stages are never checked off after a successful run; tick `- [x]` per role
  when its latest run is ok.
- [ ] **Scores in `show` and STATE.md** — scores are stored but never
  surfaced; add a scores column to `show` and a line per role in STATE.md.
- [ ] **Retries on engine errors** — one retry with backoff for transient
  MAD-Engine failures before recording a run as failed (Rig has Backoff/Retry
  primitives we can wire through).
- [ ] **`mad-orchestra reset`** — wipe orchestra.db + STATE.md for a fresh
  run of the same project (today you `rm` files by hand).
- [ ] **Score table endpoint** — `/scores` on the read-only API (runs/notes
  already served).
- [ ] **Config: per-stage engine overrides** — allow a stage to use a
  different temperature/max_tokens (e.g. scorer at 0.2).

## Mid-term (architecture says "future", seams already exist)

- [ ] **Streaming** — stream engine output through rig's `stream` for long
  runs; today each stage waits for the full reply.
- [ ] **Remote nodes** — the daemon is already an HTTP service and rig's
  provider abstraction is config-swappable; add a `[nodes]` table so stages
  can target MAD-Engine instances on other machines.
- [ ] **Self-developed roles** — let the manager propose new `agents/<role>/`
  dirs (AGENT.md + variants) as draft output for human review.
- [ ] **Parallel stages** — the chain is sequential by design, but independent
  stages (e.g. scorer + critic) could run concurrently against the one engine
  with a small concurrency permit (rig `PermitPool`).
- [ ] **Context budget management** — token-aware trimming of notes/state
  injection so prompts stay within the engine's context window as runs accrue.

## Infra / hygiene

- [ ] **CI** — GitHub Actions: `cargo fmt --check`, `clippy -D warnings`,
  `cargo test` on push.
- [ ] **Integration test against fake_engine.py** — the demo flow is only
  manually verified; script it as an e2e test.
- [ ] **DB migration versioning** — schema is v1 with `CREATE TABLE IF NOT
  EXISTS`; add a `schema_version` table before the schema evolves.
- [ ] **Packaging** — `cargo dist` or a simple release binary + systemd unit
  for long-running daemon mode.
- [ ] **IaC / multi-machine bootstrapping** (explicitly out of scope per
  ARCHITECTURE.md) — XCP-NG/Coolify-style recipe layer; do not start until
  remote nodes land first.