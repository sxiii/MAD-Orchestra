# MAD-Orchestra

A lightweight, deterministic multi-agent orchestrator written in Rust. It runs a
chain of agents **one-by-one** against local LLM engines — **MAD-Engine**
(custom inference engine for the Radeon 7900 XTX, serving Qwen4-35B-A3B via an
OpenAI-compatible endpoint) — resetting the context between every agent run.

**Docs:** [features](docs/features.md) ·
[creating agents](docs/agents.md) ·
[CLI / exit codes](docs/cli.md) ·
[deployment](docs/deployment.md) ·
[development](docs/development.md) ·
[ARCHITECTURE.md](ARCHITECTURE.md) · [TODO.md](TODO.md)

## Features (short version)

- **Deterministic chain scheduler** — the daemon owns the loop; agents are
  just stages in a configured pipeline (stage groups run concurrently).
- **Fresh context per run** — every prompt is rebuilt from the SQLite (WAL)
  database under a configurable context budget, with optional note TTL.
- **Git-tracked Markdown** — `PLAN.md` / `STATE.md` digests, optionally
  committed per iteration (`[snapshot] git = true`).
- **Agent variants** — per-project behavior profiles that change style, not
  scope ([how to create agents](docs/agents.md)).
- **Typed agent output** — JSON-schema structured output with a tolerant
  parser fallback; configurable retries; optional SSE streaming; remote
  engine nodes; env overrides (`MAD_BASE_URL` / `MAD_API_KEY` /
  `MAD_NODE_<NAME>_URL`).
- **HTTP API + embedded UI** — read-only endpoints (`/runs`, `/runs/{id}`,
  `/notes`, `/scores`, `/export`), a control API (`POST /api/run`, config/agents
  editors, db maintenance, token-gated), and a Leptos control-center UI.
- **CLI inspection** — `show`, `runs`, `notes`, `scores` (filters, sorting,
  `--json` / `--markdown` / `--stats`), `export` (section/range/failed-only
  filters, reproducible stamps), `db` maintenance (`vacuum` / `prune` / `stats` /
  `maintain` — every action takes `--json`), `doctor` / `validate` preflight checks.
- **Ops-friendly** — `--dry-run`, `--print-config`, `--quiet`, `--json-logs`,
  `run --json-summary <file|->` CI artifacts (stdout with `-`),
  `run --stop-file <path>` sentinel-file stop, `run --heartbeat <secs>`
  stderr liveness lines, `init --roles <a,b>` minimal scaffold,
  `show --summary --json` counts probe, `$MAD_PROJECT` env fallback
  for `--project`, `serve --probe-engine` startup
  check, `reset --json` wipe report, graceful SIGINT, shell completions
  (`completions --install`), Docker/Coolify recipe.

See [docs/features.md](docs/features.md) for the full annotated list.

## Try it in 30 seconds (no GPU needed)

The repository root is a ready-made workspace (`project.toml` + `agents/`),
and a fake MAD-Engine (`tests/fake_engine.py`) lets you exercise the whole
orchestrator locally:

```sh
cargo build --release

# terminal 1: start the fake engine
python3 tests/fake_engine.py

# terminal 2: run the chain against the fake engine (the default
# project.toml targets MAD-Engine on :8080, so override the endpoint)
./target/release/mad-orchestra run --base-url http://127.0.0.1:8099/v1
./target/release/mad-orchestra show
cat STATE.md
```

You should see 2 iterations × 7 stages, notes flowing between agents
(manager → developer → tester), the `task-driven`/`strict` variants in use,
and one stage skipped in iteration 2 (the verifyer's `skip_next` flag).
Reset between runs with `./target/release/mad-orchestra reset`.

## Quick start (real MAD-Engine)

```sh
cargo build --release

# scaffold agents/ and project.toml in the current directory
./target/release/mad-orchestra init .

# run the chain against MAD-Engine
./target/release/mad-orchestra run            # uses project.toml
./target/release/mad-orchestra run --base-url http://127.0.0.1:8080/v1

# inspect results
./target/release/mad-orchestra show
./target/release/mad-orchestra export        # machine-readable dump

# preflight checks
./target/release/mad-orchestra doctor        # config + agents + engine
./target/release/mad-orchestra validate      # config only, CI-friendly

# serve the API + embedded UI (MAD_UI_TOKEN gates /api/*)
./target/release/mad-orchestra serve
```

More flags (dry-run, db maintenance, full UI build, completions):
[docs/features.md](docs/features.md) and `mad-orchestra --help`.

## Project layout

```
agents/<role>/AGENT.md          # role description
agents/<role>/variants/*.md     # selectable behavior variants
project.toml                    # engine endpoint, chain, iterations, variants
orchestra.db                    # SQLite state (created on first run)
PLAN.md / STATE.md              # human-readable plan and state digest
proposals/<role>.md             # draft role proposals for review
ui/                             # Leptos control-center UI (wasm, standalone)
```

Example `project.toml`:

```toml
[model]
base_url = "http://127.0.0.1:8080/v1"   # MAD-Engine
model = "qwen4-35b-a3b"
temperature = 0.7
max_tokens = 2048
streaming = false        # SSE streaming (engine must support it)
# base_url / api_key can also come from $MAD_BASE_URL / $MAD_API_KEY

[chain]
# strings run sequentially; arrays run concurrently as one group
stages = ["manager", ["scorer", "critic"], "verifyer"]
iterations = 2

[agents.manager]
variant = "task-driven"

[agents.critic]          # per-stage overrides + remote node
temperature = 0.2
node = "box2"

[nodes.box2]             # another machine's MAD-Engine
base_url = "http://10.0.0.2:8080/v1"   # or omit and set $MAD_NODE_BOX2_URL

[context]                # prompt budget
note_max_chars = 500
state_max_chars = 300
state_max_entries = 20

[retry]
attempts = 2
delay_ms = 250

[snapshot]               # git-commit PLAN.md/STATE.md per iteration
git = false

[maintenance]            # auto-VACUUM after run past this db size (MiB)
# auto_vacuum_mb = 256
```

## Where to go next

- **Adding agents or variants** — [docs/agents.md](docs/agents.md)
- **Agent output contract & exit codes** — [docs/cli.md](docs/cli.md)
- **systemd / Docker / Coolify** — [docs/deployment.md](docs/deployment.md)
- **Tests, UI build, CI** — [docs/development.md](docs/development.md)