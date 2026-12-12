# MAD-Orchestra — Architecture

A lightweight agent orchestrator that runs a chain of agents **one-by-one** against a single
local LLM engine, resetting context between runs.

## Hardware & model

- **GPU:** AMD Radeon 7900 XTX (24 GB)
- **Model:** Qwen4-35B-A3B (MoE, ~3B active — fast on 24 GB at Q4/Q5 quant)
- **Serving:** MAD-Engine — our own custom inference engine written specifically for the 7900 XTX,
  exposing an OpenAI-compatible endpoint. One engine instance is reused by all agents —
  agents are context-swap-only, no model duplication.

## Decisions

| Concern | Choice | Rationale |
|---|---|---|
| Orchestration model | **Deterministic chain scheduler** (daemon), not an LLM "manager runtime" | Predictable, cheap, debuggable. The manager is just another agent in the chain. |
| Build vs adopt | **Thin orchestrator (~crate) on top of Rig** | Rig covers providers, tools, structured output. Orchestration is the only thing we own. |
| State | **SQLite (WAL) as source of truth + Git-tracked Markdown for plans/state** | DB for machine state (runs, notes, scores); Markdown for human review. Hybrid avoids both extremes. |
| Actor/scheduler | **None** — plain Tokio + sequential task queue | Single machine, one engine. Add `tokio::sync` parallelism later only if needed. |
| Prompts | **Tera templates** | Mature, sandboxed, good enough. |
| Structured output | **Rig structured output (Schemars + JSON Schema)** | Type-safe agent responses. |
| API/UI | **Axum** for the daemon API; minimal embedded UI (or CLI) | UI is optional; API-first keeps it decoupled. |

## Runtime design

```
orchestrator daemon (Rust, Tokio)
 ├─ pipeline config (TOML): ordered chain + variants per role
 ├─ scheduler: run agent i → collect structured result → commit to SQLite → next
 ├─ context builder: render AGENT.md + variant + team roster + DB notes → fresh prompt each run
 └─ engine client: Rig → OpenAI-compatible endpoint (local)
```

Each agent run:
1. Daemon builds a **fresh context**: agent's `AGENT.md`, selected variant, team roster,
   relevant notes from the DB, and the current plan/state.
2. Agent runs with **typed output** (e.g. `AgentResult { summary, notes_for_others, artifacts, next_hint }`).
3. Result is stored in SQLite; human-readable plan/state files are updated in the Git repo.

**Chain (default):** Manager → Developer → Tester → Deployer → Verifyer → Manager → …
Other roles (UI-designer, scorer, critic, analytic, visionary) are opt-in stages in the pipeline TOML.

## Agent definition

```
agents/<role>/AGENT.md        # role description
agents/<role>/variants/*.md   # 3 selectable variants (e.g. manager: friendly | task-driven)
project.toml                  # per-project chain + chosen variants
```

- Every agent sees a **team roster** (who exists, what they do) and can leave **notes for others**
  (stored in SQLite, injected into other agents' contexts).
- Verifyer can set flags the Manager reads to skip steps next iteration.

## Persistence

- **SQLite (WAL):** runs, agent notes, scores, pipeline state. One file per project.
- **Filesystem + Git:** `PLAN.md`, `STATE.md`, artifacts — human-readable, versioned, reviewable.
- No separate KV store (redb rejected: SQLite covers queries + notes + scores with one dependency).

## Control API & UI

`serve` is both the read-only API and the control plane:

- **In-process runner** (`runner.rs`) — `POST /api/run` starts a pipeline on a
  dedicated thread with its own current-thread runtime and its own `Db`
  connection. A dedicated thread (not `tokio::spawn`) because the pipeline
  borrows `&Db` across awaits and rusqlite is `!Sync`; WAL keeps the writer
  and the API's readers concurrent. `POST /api/run/stop` is graceful (the
  current stage finishes, committed state is kept); SIGINT/ctrl_c during
  `serve` requests the same stop and drains the run before exiting.
- **Event flow** — the pipeline emits `RunEvent`s (iteration/stage
  start/finish) through an `EventHub`: a broadcast channel plus a bounded,
  sequence-numbered replay buffer (512 events). `GET /api/run/events` (SSE)
  subscribes directly instead of polling the runs table, carries event ids,
  and is reconnect-safe: `Last-Event-ID` (or `?last_id=`) replays buffered
  events missed while disconnected, and lagged subscribers catch up from the
  buffer. The stream closes with a final `done` status event.
- **Write endpoints** — config editor (`PUT /api/config`, validated with
  line/col hints before writing), agents CRUD (`/api/agents`), maintenance
  (`/api/db/maintenance`, `/api/db/stats`), preflight (`/api/doctor`),
  workspace file viewer (`/api/files`, allowlist PLAN.md/STATE.md), and a
  confirm-gated `POST /api/reset` (API-safe: wipes rows, keeps the file and
  connection valid).
- **Auth** — `/api/*` is gated by `MAD_UI_TOKEN` (Bearer header or `?token=`
  for EventSource, which cannot set headers), compared in constant time
  (`subtle`); a non-loopback bind without a token warns.
- **UI** — the control center is a separate Leptos CSR crate (`ui/`, wasm32,
  no SSR): dark theme, dashboard with live SSE log and run options, config
  and agents editors, paginated runs/notes browsing, score-trend sparkline,
  maintenance. Built with `ui/build.sh` (cargo + wasm-bindgen-cli) and served
  via `serve --site <dir>`; the minimal embedded page remains the no-build
  fallback. Pure UI logic lives in `ui/src/lib.rs` and is covered by host +
  wasm-bindgen-test suites.

This keeps the API-first decision: every UI action is an ordinary HTTP
endpoint, testable without a browser.

## Future path (multi-machine / IaC)

Designed for, not built now:
- Daemon is already an HTTP service (Axum) → remote nodes are just extra endpoints.
- Rig's provider abstraction → cloud/other engines swap in via config, no code changes.
- Engine serving is external (MAD-Engine), so adding a machine = deploying a MAD-Engine server, not a code change.
- Infra-from-recipes (XCP-NG/Coolify-style) explicitly out of scope; keep zero infra dependencies so
  it can be layered on later without rework.