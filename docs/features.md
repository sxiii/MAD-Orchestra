# MAD-Orchestra — feature reference

Detailed feature list; the short version lives in [README.md](../README.md).

Full CLI/API behavior: run `mad-orchestra --help`, `serve` flags, or the
[exit-code table](cli.md).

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
  `run --max-runtime <mins>` aborts the chain once total wall-clock exceeds
  a budget (the current stage finishes, committed state is kept),
  `run --exit-code-on-failure` exits 2 when the report recorded failed
  stages (CI gating, after everything is committed/printed),
  `run --no-snapshot` disables `[snapshot]` git commits for one run,
  `run --benchmark` prints per-stage latency and tokens/sec,
  `run --json-summary <file>` writes the pipeline report
  (iterations run, stage ok/failed/skipped counts, per-stage benchmark rows)
  as pretty JSON after the run — a CI artifact; missing parent directories
  are created, and `-` writes it to stdout instead (the `done:`/bench lines
  move to stderr so the JSON stays pipeable into `jq`), and
  `run --json-logs` switches logs to structured JSON. A SIGINT during `run`
  is graceful: the current stage finishes and all committed state is kept.
  Further controls: `run --stage-timeout <secs>` bounds each engine call (a
  stage that exceeds the budget is recorded as a failed run with error kind
  `timeout`, not retried); `[model] timeout_secs = <n>` in `project.toml`
  sets that per-stage budget project-wide (the CLI flag overrides it for one
  invocation); `run --stop-after-failures <n>` halts the chain once any
  single role fails `n` consecutive stages (a crash-loop guard beyond
  `--stop-on-error`; a success resets that role's streak); `run --label
  <text>` tags every run of one invocation with an experiment label
  (`runs --label <text>` filters on it afterwards — cheap A/B bookkeeping);
  `run --resume` continues the chain from the last committed iteration (the
  `state` anchor) instead of replaying from 1 (crashed-run recovery;
  `run --resume --dry-run` previews the iteration window it would execute);
  and `run --json-events <file|->` tees the pipeline lifecycle stream
  (iteration/stage start/finish, one JSON object per line with its sequence
  id) to a file for post-hoc stage-timing analysis without a live SSE
  subscriber; `run --stop-file <path>` halts the chain gracefully (like
  SIGINT, committed state kept) while that sentinel file exists — a stop
  mechanism where signals are awkward (containers, remote hosts). Every
  subcommand's `--project` also reads `$MAD_PROJECT` when the flag is
  omitted (explicit flag wins) — handy for CI matrices and monorepos.
- **Iteration snapshots** — `[snapshot] git = true` commits PLAN.md/STATE.md
  after each iteration when the workspace is a git repo (best-effort);
  `doctor` warns when the flag is set but the workspace isn't a git repo
  (snapshots would silently no-op).
- **Role proposals** — agents can propose new roles, written to `proposals/`
  as drafts for human review (never auto-added to the chain).
- **Read-only HTTP API** — `/health`, `/runs`, `/notes`, `/scores`, and
  `/export` over Axum, with every request logged (method, path, status).
  `/runs` accepts `?role=`, `?iteration=`, `?failed=`, `?ever_failed=`, `?since=`, `?until=`, `?search=`, `?label=`, `?limit=`,
  `?offset=`, `?total=`, `?sort=id|tokens|role`, `?fields=<csv>`; `/notes` accepts `?to=`, `?from=`, `?iteration=`,
  `?since=`, `?until=`, `?search=`, `?limit=`, `?offset=`, `?total=`, `?sort=id|iteration|to`, `?fields=<csv>`; `/scores` accepts `?role=`,
  `?iteration=`, `?since=`, `?until=`, `?search=`, `?min=`, `?max=`, `?limit=`, `?offset=`, `?sort=id|iteration|score`, `?fields=<csv>` (same filter semantics as the
  `runs`/`notes` CLI commands; `?total=true` adds the unpaginated match
  count as a `total` field, like the CLI `--total`; `?sort=` mirrors the
  CLI `--sort` enums and is applied after limit/offset — unknown slugs are
  a 400; `?fields=` keeps only the named item keys per row, e.g.
  `?fields=id,iteration,role`, with unknown fields rejected as 400;
  `?stats=true` on `/runs`, `/notes`, or `/scores` swaps the listing for the
  machine-readable per-role/per-recipient digest (same shape as the CLI
  `runs`/`notes`/`scores --stats --json`); `/runs`, `/notes`, and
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
  runs and notes browsers have search boxes backed by `?search=` (the
  needle rides along across Prev/Next pages), and failed run rows carry
  an `error_kind` badge (timeout/output/engine) next to the FAIL status; the
  SSE stream reconnects automatically (with `Last-Event-ID` replay of missed
  events) so every run streams live. Built with `./ui/build.sh` (cargo + wasm-bindgen-cli) and served
  via `serve --site ui/target/site` (a missing/unbuilt site dir warns at
  startup instead of silently 404ing); the API keeps working alongside it.
- **Control API** — `serve` also runs the pipeline in-process: `POST
  /api/run` (start; `base_url`/`max_iterations`/`stop_on_error`/`label`
  options; `"dry_run": true` returns the resolved run plan as JSON — the
  same shape as `run --dry-run --json` — without starting anything),
  `POST /api/run/stop` (graceful), `GET /api/run` (status), `GET
  /api/run/events` (SSE: `run`/`status`/`done` events), `GET/PUT /api/config`
  (project.toml editor with validation), `GET/PUT/DELETE /api/agents[/{role}]`
  (AGENT.md + variants), `POST /api/agents/{role}/variants` (bulk variant
  import: `{"variants": {name: content, ...}}` writes several variants in
  one request), `GET /api/config/schema` (the JSON schema of `project.toml`,
  generated from the config types, so a UI editor can validate client-side),
  `POST /api/db/maintenance` (vacuum/analyze/integrity/
  prune/maintain bundle), `GET /api/db/stats` (file size, page metrics, table
  counts), `GET /api/doctor` (preflight checks as JSON, no engine probe),
  `GET /api/files/{PLAN.md|STATE.md}` (allowlisted workspace files), and
  `POST /api/reset` (confirm-gated, API-safe: wipes rows, keeps the db file
  valid), and `POST /api/notes` (manually inject a note to steer agents —
  lands on the current iteration). Run status and the SSE `done` event
  carry per-stage benchmarks (latency + tokens/sec when reported); `/health`
  reports version, run state, `db_file_bytes` (best-effort db file size), and
  `wal_file_bytes` (`null` when absent) for growth monitoring. SIGINT during `serve` gracefully stops an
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
  `serve --max-body-bytes <n>` rejects request bodies larger than n bytes
  with 413 before handlers see them (bounds memory use of the JSON write
  endpoints on exposed binds). `serve --log-file <path>` mirrors the log
  stream into a file (created on startup, appended, parent dirs made) while
  stderr keeps working — for hosts without a journald-style collector.
  `serve --probe-engine` TCP-probes the
  `[model] base_url` after startup (the same check as `doctor`) and logs the
  outcome — a misconfigured engine surfaces before the first run instead of
  failing inside the first stage; `serve --probe-engine-timeout <secs>`
  raises that probe budget (default 2, max 3600) for slow or remote engines.
  `serve --open` launches the default browser at the actually-bound address
  after binding (an ephemeral `--addr ...:0` port still resolves); a missing
  browser opener is logged, never fatal.
  Deployment hardening: `serve --read-only` rejects every `/api/*` write
  (non-GET/HEAD) with 403 for monitor-only deployments (the startup log
  lists the enabled read endpoints); `serve --socket <path>` listens on a
  Unix domain socket instead of TCP (no port; filesystem-permission access
  control); `serve --tls-cert <path> --tls-key <path>` serves native TLS so
  exposed binds carry the control token encrypted without a reverse proxy;
  `serve --reload-token` re-reads `--token-file` on SIGHUP (rotate the
  token without restarting an active serve); `serve --access-log` adds a
  structured one-line access record per `/api/*` call (method, path, status,
  duration ms); and `serve --rate-limit <n>` caps `/api/*` write requests at
  n per minute per token (429 + `Retry-After` beyond that). A non-loopback
  bind without a token — especially on a fresh workspace missing STATE.md /
  PLAN.md — gets a loud multi-line startup warning.
- **JSON export** — `mad-orchestra export` dumps runs, notes, scores, and a
  `token_totals` section (prompt/completion tokens summed per role and
  iteration), a `schema_version` stamp from the db's `schema_meta` table, a
  `generated_at` UTC timestamp (RFC 3339, so repeated dumps can be told
  apart), and a self-describing `pipeline` section (resolved chain stages
  and iteration count) for external tooling; pretty by default (`--compact` for one
  line), `--markdown` renders the same dump as a human-readable digest
  (pipeline/runs/notes/scores/token-total/state sections, respecting the
  same filters and field projections), `--out <file>` writes to a file instead of stdout (creating missing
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
  substring), `--failed-with-reason` (error-message substring only), and
  `--limit` (with
  `--offset` for pagination); `--ever-failed` also includes retries that
  eventually succeeded; `--sort tokens|role` reorders the listing;
  `--tokens-gt`/`--tokens-lt` bound the per-run total token usage
  (prompt+completion, SQL-side, strictly greater/less — pair them for a
  window); `--json`
  emits a machine-readable array (or `--total`-wrapped object), each run
  carrying an `error_kind` slug (`engine`/`output`/`timeout`, null for
  successes); `--tokens`
  appends per-run prompt/completion usage plus a total line; `--markdown`
  renders a review-friendly digest grouped by iteration (conflicts with
  `--json`); `--stats` summarizes per role instead (run count, failures,
  token totals, newest iteration; ignores `--limit`/`--offset`;
  `--stats --json` emits a machine-readable
  `{"stats": [{"role", "runs", "failed", "prompt_tokens", "completion_tokens", "latest_iteration"}]}`
  object; conflicts with `--total`/`--markdown`).
- **Score browsing** — `mad-orchestra scores` lists DB scores read-only,
  filterable by `--role`, `--iteration`, `--since`/`--until` (iteration
  window), `--search` (case-insensitive role-name substring), `--min <n>`/
  `--max <n>` (inclusive SQL-side value bounds; pair them for a range; an
  inverted range matches nothing), and `--limit`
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
  (runs/notes/scores/token_totals) with the same shape as `export`;
  `show --markdown` renders the same overview as a Markdown digest
  (`## Runs`/`## Notes`/`## Scores` sections with the filtered entries as
  bullets, conflicts with `--json`); `show --summary` prints only
  per-section counts (runs ok/fail, notes, scores) for a quick health
  glance; `show --compare <ITER_A> <ITER_B>` prints a side-by-side digest
  of two iterations (run counts/failures, optional token totals, note
  counts, per-role score deltas, per-role ok/FAIL/absent status) with a
  matching `--json` shape (see [cli.md](cli.md)); `show --out <file>`
  writes the `--json`/`--markdown` output to a file (parity with
  `notes --out`).
- **Shell completions** — `mad-orchestra completions <shell>` prints a
  bash/zsh/fish completion script; `--install` writes it straight to the
  standard per-shell user location.
- **Dry run** — `mad-orchestra run --dry-run` prints the resolved chain,
  agents, variants, and node assignments without touching the engine or
  database; useful for CI and config debugging; `--json` emits the same
  resolved plan as machine-readable JSON (model with `api_key_set` boolean
  instead of the secret, chain with per-role resolution, nodes, context
  budget, retry, agents on disk, and warnings). `run --print-config` dumps
  the fully resolved config (env/CLI overrides applied, `api_key` redacted)
  as TOML for debugging env/monorepo setups. `run --only-iteration <n>`
  executes exactly one iteration (re-run debugging) without rewinding or
  replaying the chain; the iteration's skip flags and state anchor still
  apply.
- **DB maintenance** — every `db` action accepts `--json` for cron/automation.
  `mad-orchestra db vacuum` reclaims free pages (reports
  file size before/after; `--json` emits
  `{"before_bytes", "after_bytes", "freed_bytes"}`); `mad-orchestra db integrity-check` runs SQLite's
  `PRAGMA integrity_check` and exits non-zero if the database is unhealthy;
  `mad-orchestra db stats` prints the db file size, per-table row counts, and
  page metrics (`page_count`, free/reclaimable pages — tells you whether a
  `vacuum` would help; `--json` emits a machine-readable object, including
  `wal_file_bytes`/`shm_file_bytes` for the `-wal`/`-shm` sidecars so a
  WAL-starvation check has a data source);
  `mad-orchestra db analyze` refreshes SQLite's query-planner statistics
  (`--json` emits `{"status": "ok"}`);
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
  (the anchor-guard inputs are reported so cron logs can explain the cutoff).
  `mad-orchestra db backup --out <path>` writes a consistent copy via
  SQLite's online backup API (`--verify` runs `integrity_check` on the copy,
  `--rotate <n>` trims an archive dir, `--json` reports a machine-readable
  result; `--compress` gzip-wraps the archive — a `.gz` suffix is appended —
  so rotated backups of large dbs stay cheap on disk). `[maintenance] auto_vacuum_mb = <n>` additionally vacuums
  automatically after `run` when the db file grew past the threshold.
- **Preflight checks** — `mad-orchestra doctor` (config, agent files, engine
  reachability, plain-HTTP-without-key warning, db schema-drift warning,
  chain roles with an empty/missing `variants/` dir, empty/placeholder
  `[model] model` warning, unwritable db directory warning, db files
  tracked by git warning, a STATE.md-ahead-of-db crashed-run residue
  warning (`db.state_ahead`), a stray `orchestra`-family db file
  warning (`db.stray_family`) — leftover db copies in the workspace or two
  projects sharing a directory silently cross-contaminate state — plus a
  crashed-process `-wal`/`-shm` residue warning (`db.stale_sidecar`), and
  resolved-policy surfacing (`config.retry`, `config.model_timeout`) so the
  retry backoff and the per-stage engine budget show up in the check report) and
  `mad-orchestra validate`
  (config-only) print actionable `hint:` fix suggestions per warning, and
  support `--json` (machine-readable report for CI dashboards, carrying the
  resolved `project` path so logs show exactly what was checked, and a
  stable dotted-slug `id` per check — `config.parse`, `db.open`,
  `engine.reachability`, … — so dashboards can track individual checks
  across versions without matching on message text) and
  `--strict` (warnings fail the check — CI gating). `doctor
  --engine-timeout <secs>` adjusts the engine probe budget (default 2,
  max 3600) for slow or remote engines. `doctor --no-db` skips every
  db-related check (open/schema version, auto-vacuum hint, db-dir
  writability, git-tracked db files) for config-only CI machines.
