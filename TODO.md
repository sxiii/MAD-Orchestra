# TODO

Remaining work for MAD-Orchestra. Everything from the original list is done
except the explicitly-deferred IaC layer; new items discovered along the way
are listed at the bottom.

## Done (2026-12-12)

- [x] PLAN.md stage checkoff — ticks `- [x]` per role when its latest run is ok
- [x] Scores in `show`, STATE.md, and the API (`/scores`)
- [x] Retries on engine errors — `[retry] attempts` + exponential backoff
- [x] `mad-orchestra reset` — wipes db + STATE.md, keeps PLAN.md
- [x] Per-stage engine overrides — `temperature` / `max_tokens` per agent
- [x] Streaming — `[model] streaming = true`, SSE via rig; fake engine speaks SSE
- [x] Remote nodes — `[nodes]` table, per-agent `node` selection
- [x] Self-developed roles — `propose_agent` output → `proposals/<name>.md` drafts
- [x] Parallel stages — `["scorer", "critic"]` groups run concurrently
- [x] Context budget management — `[context]` note/state truncation + entry cap
- [x] Note TTL — `[context] note_ttl_iterations` drops stale notes from prompts (2026-12-12)
- [x] CI — GitHub Actions: fmt, clippy `-D warnings`, test, release build
- [x] `mad-orchestra doctor` — preflight project.toml, agent files, engine reachability (2026-12-12)
- [x] E2E test against fake_engine.py — `tests/e2e.rs` (oneshot + streaming)
- [x] DB migration versioning — `schema_meta` table stamped at v1
- [x] Packaging — `packaging/mad-orchestra.service` systemd unit
- [x] Config lint: flag `[agents]` entries that no chain stage uses (dead config;
      `doctor` warns, `run` logs) (2026-12-12)
- [x] `mad-orchestra export` — dump runs/notes/scores as JSON for external tooling (2026-12-12)
- [x] `mad-orchestra notes` — read-only note listing with `--to/--from/--iteration/--limit`
      filters (2026-12-12)
- [x] `mad-orchestra notes --json` — machine-readable note output from the CLI (2026-12-12)
- [x] `export --pretty/--compact` flag and `--out <file>` for the JSON dump (2026-12-12)
- [x] `mad-orchestra runs` — filtered run listing (`--role`, `--iteration`,
      `--failed`, `--limit`, `--json`), via new `Db::query_runs` (2026-12-12)
- [x] Pagination (`--offset`) for `runs`/`notes` listings on large databases —
      `offset` field on `RunFilter`/`NoteFilter` + `page_clause` helper (2026-12-12)
- [x] Warn (not fail) when a chain stage references an unknown agent role —
      `AgentStore::unknown_stage_roles`, runtime warn+skip, doctor warning (2026-12-12)
- [x] API query params for `/notes` and `/runs` (`?to=`, `?from=`, `?iteration=`,
      `?role=`, `?failed=`, `?limit=`, `?offset=`) reusing `Db::query_*` filters (2026-12-12)
- [x] `mad-orchestra validate` — standalone config check (parse + lint, no
      engine/DB), handy for CI on project.toml-only changes (2026-12-12)
- [x] Token usage in `runs` output (`--tokens` column + total line; DB already
      stores `prompt_tokens`/`completion_tokens`) (2026-12-12)
- [x] `show --tokens` — reuse the `runs` token suffix (per-run `(tok p/c)` +
      total line) in the `show` output (2026-12-12)
- [x] Lint `[nodes]` entries no agent references (dead node config, like
      `unused_agents`) — `ProjectConfig::unused_nodes`, doctor/validate warn,
      `run` logs (2026-12-12)
- [x] Reject duplicate roles within a single stage group (e.g.
      `["manager", "manager"]`) at config validation — `ProjectConfig::validate` (2026-12-12)
- [x] Warn on absurdly large `chain.iterations` (e.g. > 100) — catches typos
      that waste engine time; `doctor`/`validate` warning (2026-12-12)
- [x] Env-var overrides for `[model] base_url` / `api_key` (`MAD_BASE_URL`,
      `MAD_API_KEY`) applied in `ProjectConfig::load`; `doctor`/`validate`/`run`
      report which values came from the environment (2026-12-12)
- [x] Shell completions via `clap_complete` — `mad-orchestra completions
      <shell>` prints a bash/zsh/fish/etc. script (2026-12-12)
- [x] Per-stage token usage aggregation in `export` — `token_totals` section
      (sum prompt/completion tokens per role and iteration) via
      `Db::token_totals` (2026-12-12)
- [x] `export --role <role>` — narrow the dump to one agent role (its runs,
      authored notes, scores, and token totals) via `Db::export_json_role`
      (2026-12-12)
- [x] `export --iteration <n>` — narrow the dump to one iteration (runs, notes,
      scores, token totals) via `Db::export_json_iteration`; conflicts with
      `--role` (2026-12-12)
- [x] Test `serve` endpoints end-to-end — `tests/serve_api.rs` spawns
      `api::serve` on a real TCP port over a seeded file db and queries
      `/health`, `/runs?role=`, `/runs?failed=`, `/notes?to=`, `/scores` with
      reqwest (2026-12-12)
- [x] `run --dry-run` — print the resolved chain, agents, variants, and node
      assignments without touching the engine or DB (2026-12-12)
- [x] `mad-orchestra show --json` — machine-readable overview output
      (runs/notes/scores/token_totals) mirroring the `export` shape (2026-12-12)
- [x] `db` subcommand: `vacuum`/`integrity-check` maintenance on the SQLite
      file after long runs — `Db::vacuum` + `Db::integrity_check`, non-zero
      exit on a corrupt db
- [x] `db stats` — db file size + per-table row counts via `Db::table_counts`
      (2026-12-12) (2026-12-12)
- [x] `db stats --json` — machine-readable stats output (`db_path`,
      `db_file_bytes`, `tables` map); `--json` rejected for non-stats actions
      (2026-12-12)
- [x] `db stats` page metrics — `page_count`, `freelist_count`, and
      reclaimable bytes via `Db::page_info` (`PRAGMA page_size/page_count/
      freelist_count`), in both text and `--json` output, to judge when a
      `vacuum` pays off (2026-12-12)
- [x] `export --since <n>` — cumulative dump from an iteration onward
      (generalizes `--iteration`) via `Db::export_json_since`
- [x] `db analyze` — refresh SQLite planner statistics (ANALYZE) alongside
      vacuum/stats maintenance via `Db::analyze` (2026-12-12) (2026-12-12)
- [x] `db maintain` — one-shot integrity check + vacuum + analyze bundle
      finishing with a stats summary (2026-12-12)
- [x] `db maintain --json` — machine-readable bundle summary for cron jobs
      (`integrity`, `vacuum_before_bytes`/`vacuum_after_bytes`, page metrics,
      `tables`) (2026-12-12)
- [x] `export` includes a self-describing `pipeline` section (resolved chain
      stages + iteration count from project.toml; omitted with a warning if
      the config can't be loaded) (2026-12-12)
- [x] Export test: warn-and-omit path — export with a missing/invalid
      project.toml emits the warning and still dumps data sections; required
      fixing a hard-fail where db-path resolution loaded the config eagerly
      (now falls back to the db next to project.toml) (2026-12-12)

## Deferred (by design)

- [ ] **IaC / multi-machine bootstrapping** — XCP-NG/Coolify-style recipe
      layer; explicitly out of scope per ARCHITECTURE.md. Remote-node config
      now exists, so this can layer on later without rework. Start only when
      real second hardware is available.

## New ideas (not committed)

- [ ] Extend the best-effort db-path fallback (from the export warn-and-omit
      fix) to read-only listings (`show`/`runs`/`notes`) so they work with a
      broken project.toml too.

- [ ] Web UI over the read-only API (runs timeline, notes graph, scores).

- [ ] Per-iteration artifact snapshots (git commit per iteration of PLAN/STATE).
- [ ] Benchmark mode — measure tokens/sec and stage latency per iteration.
- [ ] Structured (JSON) log output option for run logs (`run --json-logs`).


- [ ] Graceful SIGINT during `run`: stop after the current stage, keep committed state.

- [ ] Note dedup: collapse identical `to`/`body` notes across iterations
      before injecting into prompts (saves context budget).
- [ ] Config parse errors: surface toml span/line info instead of raw message.
- [ ] `serve`: log each API request (method, path, status) via tracing.
- [ ] `--since <iteration|date>` time-window filter for `runs`/`notes`
      listings and the matching API params.
- [ ] `doctor`/`validate` `--json` output for CI dashboards.

- [ ] Env-var overrides for `[nodes]` too (e.g. `MAD_NODE_<NAME>_URL`), so
      remote hosts stay out of project.toml like the `[model]` ones.
- [ ] `doctor --fix` hints: suggest the exact project.toml edit per warning.
- [ ] `run --max-iterations` one-shot cap: run at most N iterations from the
      current DB state, for long projects driven interactively.
- [ ] `show`/`show --json` filters (`--role`, `--iteration`) — the overview
      always dumps the whole db; use the listing commands for narrow views.
- [ ] `show`: score trend line — when scores exist for several iterations,
      print the delta vs the previous iteration.
- [ ] `runs --sort <field>` — order the listing by tokens/role instead of the
      default newest-first id order.
- [ ] `serve --addr` override flag check: document/verify binding address and
      port options beyond the current default.
- [ ] API pagination smoke test over a large seeded db (e.g. 1k runs via
      `/runs?limit=&offset=`) to catch slow-scan regressions.
- [ ] `run --stop-on-error` — halt the pipeline on the first failed stage
      instead of continuing (useful for debugging).
- [ ] Auto-vacuum option — run `VACUUM` automatically after `reset` or at the
      end of a long `run` when the db file grew past a threshold.
- [ ] `doctor --strict` / `validate --strict` — treat lint warnings as errors
      (non-zero exit) so CI can gate on them explicitly.

- [ ] `runs --failed` should also include retries that eventually succeeded
      (currently only terminal failures) — clarify in `--help` or add
      `--ever-failed`.

- [ ] `export --tokens-only` — skip runs/notes/scores bodies, dump just the
      `token_totals` section (fast cost audit on large dbs).
- [ ] `runs`/`notes` `--json` should optionally include a `total` count so
      paginated consumers know how many pages exist.
- [ ] `doctor` check for `[model]` pointing at a non-loopback host with no
      `MAD_API_KEY` set (plain-HTTP remote engine warning).
- [ ] `/export` API endpoint mirroring the CLI `export` JSON for remote tooling.
- [ ] `db prune --older-than <n>` — drop runs/notes/scores older than N
      iterations to cap db growth on long projects.
