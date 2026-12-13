# MAD-Orchestra

A lightweight, deterministic multi-agent orchestrator written in Rust. It runs a
chain of agents **one-by-one** against local LLM engines — **MAD-Engine**
(custom inference engine for the Radeon 7900 XTX, serving Qwen4-35B-A3B via an
OpenAI-compatible endpoint) — resetting the context between every agent run.

See [ARCHITECTURE.md](ARCHITECTURE.md) for design decisions and
[TODO.md](TODO.md) for remaining work.

## Features

- **Deterministic chain scheduler** — the daemon owns the loop; agents (including
  the "manager" role) are just stages in a configured pipeline.
- **Stage groups** — list stages as `["scorer", "critic"]` to run them
  concurrently against one shared context snapshot.
- **Fresh context per run** — every agent prompt is rebuilt from the database:
  role description, selected variant, team roster, notes for you, and pipeline
  state — trimmed to a configurable context budget, with optional note TTL
  (`[context] note_ttl_iterations`) so stale notes drop out of prompts.
- **SQLite (WAL) as source of truth** — runs, notes, scores, and state in one
  file, with schema versioning.
- **Git-tracked Markdown** — `PLAN.md` (stages ticked off as they succeed) and
  `STATE.md` (latest summaries + scores).
- **Agent variants** — e.g. a "friendly" vs "task-driven" manager, chosen per project.
- **Typed agent output** — JSON-schema structured output via rig-core, with a
  tolerant parser fallback.
- **Retries** — configurable attempts with exponential backoff on engine errors.
- **Remote nodes** — `[nodes]` config lets stages target other machines'
  MAD-Engine instances (`node = "box2"` per agent).
- **SSE streaming** — optional `streaming = true` for long runs.
- **Env overrides** — `MAD_BASE_URL` / `MAD_API_KEY` replace the `[model]`
  `base_url` / `api_key` at load time (empty values ignored), and
  `MAD_NODE_<NAME>_URL` replaces a `[nodes.<name>]` `base_url` (name
  uppercased, `-`/`.` → `_`), so hosts and secrets stay out of `project.toml`;
  `run --base-url` still wins. `doctor` and `validate` report which values
  came from the environment.
- **Quiet mode** — a global `--quiet` flag (any subcommand) suppresses
  info-level log output (warnings and errors still print); explicit `RUST_LOG`
  still wins. Handy for CI.
- **Run controls** — `run --max-iterations <n>` caps the iteration count,
  `run --stop-on-error` halts on the first failed stage (debugging),
  `run --benchmark` prints per-stage latency and tokens/sec, and
  `run --json-logs` switches logs to structured JSON. A SIGINT during `run`
  is graceful: the current stage finishes and all committed state is kept.
- **Iteration snapshots** — `[snapshot] git = true` commits PLAN.md/STATE.md
  after each iteration when the workspace is a git repo (best-effort);
  `doctor` warns when the flag is set but the workspace isn't a git repo
  (snapshots would silently no-op).
- **Role proposals** — agents can propose new roles, written to `proposals/`
  as drafts for human review (never auto-added to the chain).
- **Read-only HTTP API** — `/health`, `/runs`, `/notes`, `/scores`, and
  `/export` over Axum, with every request logged (method, path, status).
  `/runs` accepts `?role=`, `?iteration=`, `?failed=`, `?since=`, `?until=`, `?search=`, `?limit=`,
  `?offset=`, `?total=`; `/notes` accepts `?to=`, `?from=`, `?iteration=`,
  `?since=`, `?until=`, `?search=`, `?limit=`, `?offset=`, `?total=`; `/scores` accepts `?role=`,
  `?iteration=`, `?since=`, `?until=`, `?search=`, `?limit=`, `?offset=` (same filter semantics as the
  `runs`/`notes` CLI commands; `?total=true` adds the unpaginated match
  count as a `total` field, like the CLI `--total`; `/runs`, `/notes`, and
  `/scores` also answer `HEAD` as body-less liveness probes);
  `/export` mirrors the CLI export JSON with `?role=`, `?iteration=`,
  `?since=`, `?until=`, plus the section filters `?tokens_only=`, `?notes_only=`, and
  `?runs_only=` (same precedence as the CLI flags). `GET /` serves a minimal
  embedded UI (runs timeline, notes, scores) over the same endpoints.
- **Control-center UI** — a Leptos (CSR, wasm) dark-theme app in `ui/`:
  dashboard with live run status over the SSE stream, start/stop buttons,
  and a start dialog with run options (`max_iterations`, `stop_on_error`,
  `base_url` override),
  pipeline/config editor, agents file editor (AGENT.md + variants), runs /
  notes / scores browser, and db maintenance actions — all over the Control
  API, a maintenance panel with preflight checks (`/api/doctor`), db stats,
  PLAN/STATE viewer, and a confirm-gated project reset, paginated runs and
  notes browsing with exact page counts (`?total=true`), an inline
  score-trend sparkline, expandable per-run rows (full summary/error/
  variant/tokens on click), and a note composer (`POST /api/notes`); the
  SSE stream reconnects automatically (with `Last-Event-ID` replay of missed
  events) so every run streams live. Built with `./ui/build.sh` (cargo + wasm-bindgen-cli) and served
  via `serve --site ui/target/site` (a missing/unbuilt site dir warns at
  startup instead of silently 404ing); the API keeps working alongside it.
- **Control API** — `serve` also runs the pipeline in-process: `POST
  /api/run` (start; `base_url`/`max_iterations`/`stop_on_error` options),
  `POST /api/run/stop` (graceful), `GET /api/run` (status), `GET
  /api/run/events` (SSE: `run`/`status`/`done` events), `GET/PUT /api/config`
  (project.toml editor with validation), `GET/PUT/DELETE /api/agents[/{role}]`
  (AGENT.md + variants), `POST /api/db/maintenance` (vacuum/analyze/integrity/
  prune/maintain bundle), `GET /api/db/stats` (file size, page metrics, table
  counts), `GET /api/doctor` (preflight checks as JSON, no engine probe),
  `GET /api/files/{PLAN.md|STATE.md}` (allowlisted workspace files), and
  `POST /api/reset` (confirm-gated, API-safe: wipes rows, keeps the db file
  valid), and `POST /api/notes` (manually inject a note to steer agents —
  lands on the current iteration). Run status and the SSE `done` event
  carry per-stage benchmarks (latency + tokens/sec when reported); `/health`
  reports version and run state. SIGINT during `serve` gracefully stops an
  active run and drains it before exiting. `/api/*` is gated by
  `MAD_UI_TOKEN` or `serve --token-file <path>` (the file wins; trimmed
  contents, missing/empty file is an error; a world-readable token file
  warns with a `chmod 600` hint), sent as a Bearer header or
  `?token=` for EventSource, compared in constant time) when set; a
  non-loopback bind without a token warns. `serve --json-logs` switches the
  control-plane logs (including the per-request log) to structured JSON,
  parity with `run --json-logs`. `serve --port-file <path>` writes the
  actually-bound port to a file after binding — the robust way to discover
  the kernel-assigned port for `--addr ...:0` automation — and removes it
  again on shutdown, so a stale file never outlives the process.
  `serve --pid-file <path>` does the same for the process PID (for init
  scripts).
  `serve --shutdown-timeout <secs>` caps the SIGINT drain wait for an
  active run (default 30, max 3600; 0 exits without waiting).
- **JSON export** — `mad-orchestra export` dumps runs, notes, scores, and a
  `token_totals` section (prompt/completion tokens summed per role and
  iteration), a `schema_version` stamp from the db's `schema_meta` table, a
  `generated_at` UTC timestamp (RFC 3339, so repeated dumps can be told
  apart), and a self-describing `pipeline` section (resolved chain stages
  and iteration count) for external tooling; pretty by default (`--compact` for one
  line), `--out <file>` writes to a file instead of stdout (creating missing
  parent directories), `--role <role>`
  narrows the dump to one agent role (its runs, authored notes, scores, and
  token totals), `--iteration <n>` narrows it to one iteration (conflicts
  with `--role`), and `--since <n>` dumps cumulatively from iteration `n`
  onward (`iteration >= n`; conflicts with `--role`/`--iteration`), and
  `--until <n>` caps the dump at iteration `n` (`iteration <= n`; pairs
  with `--since` for range dumps `--since a --until b`, conflicts with
  `--role`/`--iteration`). A
  `--tokens-only` skips the runs/notes/scores bodies and dumps just
  `token_totals` (fast cost audit); `--notes-only` / `--runs-only` /
  `--scores-only` keep just the notes, runs, or scores body section (all
  conflict with each other and with `--tokens-only`); `--schema-only` is the
  cheapest probe of all — just the `schema_version` stamp (and `generated_at`)
  with no data reads at all, for db compatibility checks; `--generated-at
  <RFC3339>` pins the `generated_at` stamp so repeated dumps are
  byte-identical (reproducible/diffable exports, `GET /export?generated_at=`
  on the API); a missing or invalid
  `project.toml` is
  not fatal: the data sections are still dumped, the `pipeline` section is
  omitted, and a warning goes to stderr.
- **Note browsing** — `mad-orchestra notes` lists DB notes read-only,
  filterable by `--to`, `--from`, `--iteration`, `--since`, `--until`
  (inclusive upper bound), `--search`
  (case-insensitive body/recipient substring), and `--limit`
  (with `--offset` for pagination); `--sort id|iteration|to` reorders the
  listing (chronological by default); `--json` emits a machine-readable array,
  or `{"total": N, "items": [...]}` with `--total` for paging consumers;
  `--markdown` renders a review-friendly digest grouped by iteration;
  `--stats` summarizes instead of listing (per-recipient note counts and
  newest note's iteration; `--stats --json` emits a machine-readable
  `{"stats": [{"to", "count", "newest_iteration"}]}` object); `--out <file>` writes the `--markdown` digest or
  the `--json` output to a file instead of stdout (creating missing parent
  dirs).
- **Run browsing** — `mad-orchestra runs` lists DB runs read-only, filterable
  by `--role`, `--iteration`, `--failed`, `--since`, `--until` (inclusive
  upper bound), `--search` (summary/error
  substring), and `--limit` (with
  `--offset` for pagination); `--ever-failed` also includes retries that
  eventually succeeded; `--sort tokens|role` reorders the listing; `--json`
  emits a machine-readable array (or `--total`-wrapped object); `--tokens`
  appends per-run prompt/completion usage plus a total line.
- **Score browsing** — `mad-orchestra scores` lists DB scores read-only,
  filterable by `--role`, `--iteration`, `--since`/`--until` (iteration
  window), `--search` (case-insensitive role-name substring), and `--limit`
  (with `--offset` for
  pagination); `--sort id|iteration|score` reorders the listing (newest
  first by default); `--json` emits a machine-readable array, or
  `{"total": N, "items": [...]}` with `--total` for paging consumers;
  `--markdown` renders a review-friendly digest grouped by iteration;
  `--stats` summarizes per role instead (latest/best/average score and the
  count; `--stats --json` emits a machine-readable
  `{"stats": [{"role", "latest_score", "best_score", "average_score", "count"}]}`
  object; conflicts with `--total`).
- **Run/score overview** — `mad-orchestra show` prints runs, notes, and
  scores, narrowed by `--role`/`--iteration`/`--since`/`--until` when given;
  scores show a trend
  delta vs the previous iteration (`+0.15 vs iter1`); `show --tokens`
  appends per-run token usage and a total line (same as `runs --tokens`);
  `show --json` emits the machine-readable overview
  (runs/notes/scores/token_totals) with the same shape as `export`.
- **Shell completions** — `mad-orchestra completions <shell>` prints a
  bash/zsh/fish completion script.
- **Dry run** — `mad-orchestra run --dry-run` prints the resolved chain,
  agents, variants, and node assignments without touching the engine or
  database; useful for CI and config debugging. `run --print-config` dumps
  the fully resolved config (env/CLI overrides applied, `api_key` redacted)
  as TOML for debugging env/monorepo setups.
- **DB maintenance** — `mad-orchestra db vacuum` reclaims free pages (reports
  file size before/after); `mad-orchestra db integrity-check` runs SQLite's
  `PRAGMA integrity_check` and exits non-zero if the database is unhealthy;
  `mad-orchestra db stats` prints the db file size, per-table row counts, and
  page metrics (`page_count`, free/reclaimable pages — tells you whether a
  `vacuum` would help; `--json` emits a machine-readable object);
  `mad-orchestra db analyze` refreshes SQLite's query-planner statistics;
  `mad-orchestra db maintain` bundles the full cleanup (integrity check,
  vacuum, analyze) and finishes with a stats summary (`--json` emits a
  machine-readable bundle summary for cron jobs); `mad-orchestra db prune`
  caps db growth with either `--older-than <n>` (drop iterations `< n`) or
  `--keep-latest <n>` (keep only the newest `n` iterations present)
  (`--dry-run` reports what it would drop without deleting; a prune reaching
  the iteration recorded in `state` is refused unless `--force` is given;
  `--json` emits a
  machine-readable `{"older_than", "keep_latest", "cutoff", "dry_run",
  "state_iteration", "forced", "pruned": {...}}` object for cron/automation
  (the anchor-guard inputs are reported so cron logs can explain the cutoff). `[maintenance] auto_vacuum_mb = <n>` additionally vacuums
  automatically after `run` when the db file grew past the threshold.
- **Preflight checks** — `mad-orchestra doctor` (config, agent files, engine
  reachability, plain-HTTP-without-key warning, db schema-drift warning,
  chain roles with an empty/missing `variants/` dir, empty/placeholder
  `[model] model` warning, unwritable db directory warning, db files
  tracked by git warning) and
  `mad-orchestra validate`
  (config-only) print actionable `hint:` fix suggestions per warning, and
  support `--json` (machine-readable report for CI dashboards, carrying the
  resolved `project` path so logs show exactly what was checked) and
  `--strict` (warnings fail the check — CI gating). `doctor
  --engine-timeout <secs>` adjusts the engine probe budget (default 2,
  max 3600) for slow or remote engines.

## Try it in 30 seconds (no GPU needed)

The repository root is a ready-made workspace (`project.toml` + `agents/`),
and a fake MAD-Engine (`tests/fake_engine.py`) lets you exercise the whole
orchestrator locally:

```sh
cargo build --release

# terminal 1: start the fake engine
python3 tests/fake_engine.py

# terminal 2: run the chain (project.toml points at the fake engine)
./target/release/mad-orchestra run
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

# machine-readable dump of runs/notes/scores
./target/release/mad-orchestra export

# preflight checks (config, agent files, engine reachability)
./target/release/mad-orchestra doctor

# config-only check (parse + lint; no agents/, db, or engine — CI-friendly)
./target/release/mad-orchestra validate

# --project accepts a workspace directory too (resolves project.toml inside it)
./target/release/mad-orchestra run --project ./my-project

# preview the resolved chain without running anything
./target/release/mad-orchestra run --dry-run

# database maintenance (reclaim pages / health check)
./target/release/mad-orchestra db vacuum
./target/release/mad-orchestra db integrity-check

# serve the API + embedded UI at / (default 127.0.0.1:7878; use --addr
# 0.0.0.0:7878 to bind all interfaces, or port 0 for an ephemeral port —
# the actually-bound port is logged as "listening on <host:port>").
# Set MAD_UI_TOKEN — or pass --token-file <path> (file contents, wins
# over the env var) — to gate /api/* when exposing beyond loopback.
./target/release/mad-orchestra serve

# serve the full control-center UI instead (build it once; needs the
# wasm32-unknown-unknown target and a matching wasm-bindgen-cli):
rustup target add wasm32-unknown-unknown
./ui/build.sh
./target/release/mad-orchestra serve --site ui/target/site

# shell completions (bash/zsh/fish/…): install per your shell's docs
./target/release/mad-orchestra completions bash
```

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

## Creating new agents

Every role is a directory under `agents/`:

```text
agents/<role>/AGENT.md          # base profile: Mission / Scope / Inputs /
                                # Output / Forbidden / Done when
agents/<role>/variants/*.md     # optional behavior variants
```

To add a role:

1. Create `agents/<role>/AGENT.md`. Follow the structure of the existing
   roles (`agents/manager/AGENT.md` is a good template): a one-paragraph
   **Mission**, concrete **Scope** bullets, **Inputs**, **Output**, an
   explicit **Forbidden** list, and a **Done when** criterion. The system
   prompt embeds this file, so keep it focused — it is prompt budget.
2. Add the role to `[chain] stages` in `project.toml` (string = sequential
   stage; array = parallel group).
3. Optional: add `agents/<role>/variants/<name>.md` files and select one
   per project with:
   ```toml
   [agents.<role>]
   variant = "<name>"
   ```

Variant rules:

- A variant may change style, strictness, and emphasis — it must **not**
  expand the role's scope or permissions. The `Forbidden` list in
  `AGENT.md` always wins over any variant text.
- Variants are prompt-only: adding or removing one never changes the
  database schema or CLI surface.

Checking your work:

```sh
./target/release/mad-orchestra validate   # config only, CI-friendly
./target/release/mad-orchestra doctor     # also loads agents/ and probes the engine
```

`doctor` warns about chain stages without an agent directory (the stage
gets skipped at runtime) and about `[agents.*]` entries that select an
unknown variant or no chain stage at all.

Ready-made `[agents.*]` presets for common workflows (local dev, CI,
release, incident) live in `profiles/` — merge the relevant fragments
into `project.toml`.

## Agent output contract

Every agent must return JSON matching:

```json
{
  "summary": "what this agent did",
  "next_hint": "optional hint for the next agent",
  "notes": [{ "to": "developer", "body": "..." }],
  "score": 0.85,
  "skip_next": ["tester"],
  "propose_agent": { "name": "security", "description": "Hunts vulns." }
}
```

Notes are delivered to addressed agents (and broadcasts with `"to": ""`);
`skip_next` makes the pipeline skip those stages next iteration;
`propose_agent` writes a draft to `proposals/` for human review.

## Exit codes

The CLI exits `0` on success and `1` on any error (`error: …` on stderr).
The non-obvious cases:

| Command / flag | Exits non-zero when |
|---|---|
| `doctor` / `validate` | any check is an error (bad config, missing agent files, …) — or any warning with `--strict` |
| `doctor --engine-timeout` | the value is outside 1..=3600 (parse error) |
| `db integrity-check` | `PRAGMA integrity_check` reports problems |
| `db maintain` | the integrity check fails (bundle aborts before vacuum) |
| `db prune` | the required `--older-than`/`--keep-latest` is missing, the action flags conflict, or the cutoff reaches the `state` iteration anchor without `--force` |
| `serve` | the requested address/port cannot be bound, a `--token-file` is missing/empty, or `--port-file`/`--pid-file` is unwritable |
| `export` | `--generated-at` is not RFC 3339 UTC, the iteration window is inverted, or section/range flags conflict |
| `run` | the config or engine setup fails before any stage runs (stage failures themselves are recorded in the db and the run still exits 0 — even with `--stop-on-error`, which only halts the chain early) |

Any invalid flag combination exits non-zero via clap's parse error.

## Deployment

### systemd (bare metal)

`packaging/mad-orchestra.service` is a systemd unit for the read-only API
daemon; install the binary to `/usr/local/bin` and adjust paths.

### Docker / Coolify

`Dockerfile` (multi-stage, non-root, `/health` healthcheck) and
`docker-compose.yml` ship the read-only control API + embedded UI. The
workspace (`project.toml`, `agents/`) is mounted read-only from the repo;
`orchestra.db`, `PLAN.md`/`STATE.md` persist in the `mad-data` volume.

```sh
docker compose up -d          # serves 0.0.0.0:7878 inside the container
curl http://127.0.0.1:7878/health
```

On **Coolify**: New Resource → Docker Compose (this repo). Coolify's proxy
routes your domain to container port 7878 automatically — the compose file
deliberately has no host port binding or Traefik labels. Set `MAD_UI_TOKEN`
in the Coolify environment (it gates the `/api/*` control endpoints; the
read-only endpoints and embedded UI stay open). Point the engine via
`base_url` in `project.toml` or `$MAD_BASE_URL`.

## Development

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