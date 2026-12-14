# TODO

Remaining work for MAD-Orchestra. Everything from the original list is done
except the explicitly-deferred IaC layer; new items discovered along the way
are listed at the bottom.

## Done (2026-12-14, seventh session)

- [x] `db::runs_stats` / `db::notes_stats` — the per-role run digest and
      per-recipient note digest helpers moved from `main.rs` into `db.rs`
      next to `scores_stats` (shared CLI+API, same ordering/semantics);
      db unit tests `runs_stats_digests_per_role_counts_tokens_and_ordering`
      / `notes_stats_groups_recipients_with_broadcast_bucket` (2026-12-14)
- [x] API `GET /runs?stats=true` — machine-readable per-role run digest
      (`{"stats": [{"role", "runs", "failed", "prompt_tokens",
      "completion_tokens", "latest_iteration"}]}`), pagination ignored and
      other filters honored; parity with the CLI `runs --stats --json`;
      api test `runs_endpoint_stats_digest` (2026-12-14)
- [x] API `GET /notes?stats=true` — per-recipient note digest
      (`{"stats": [{"to", "count", "newest_iteration"}]}`) with the same
      parity/semantics; api test `notes_endpoint_stats_digest`;
      docs/features.md documents `?stats=true` on all three listing
      endpoints (2026-12-14)

## Done (2026-12-14, sixth session)

- [x] `run --heartbeat` live e2e coverage — `tests/cli_heartbeat.rs` asserts
      stage heartbeat lines hit stderr while a slow stage runs and that
      elapsed advances, plus JSON-record mode (landed in 9afede2; this entry
      closes the TODO item)
- [x] `export --scores-fields <CSV>` — field projection for the `scores`
      section, parity with `--runs-fields`/`--notes-fields` (valid fields
      `id,iteration,role,score`; unknown fields rejected up front); unit test
      `parse_scores_fields_validates_and_orders`, CLI tests
      `export_scores_fields_projects_each_score` /
      `export_scores_fields_rejects_unknown_field`
- [x] `runs --last-failure --json --out <file>` — the last-failure digest now
      honors `--out` like every other render mode (parent dirs created,
      stdout stays empty); CLI test
      `runs_last_failure_out_writes_json_to_file`
- [x] `validate --out <file>` / `doctor --out <file>` — write the `--json`
      check report to a file (requires `--json`; the report is written before
      the exit-code gate, so CI still fails on problems); tests
      `json_out_writes_report_to_file` (cli_validate) and
      `json_out_writes_report_to_file_and_gates_exit_code` (cli_doctor)
- [x] `db --json` for every action — `vacuum` emits
  `{before_bytes, after_bytes, freed_bytes}`, `integrity-check` and `analyze`
  emit `{status}` (integrity still exits non-zero on problems); the former
  "--json only for stats/maintain/prune/backup" guard is gone; CLI tests
  `vacuum_json_reports_machine_readable_result`,
  `integrity_check_json_reports_status_ok`, `analyze_json_reports_status_ok`
  (`tests/cli_db.rs`)
- [x] `reset --json` — machine-readable `{workspace, removed, kept}` wipe
  report (lists the db/sidecars/STATE.md files actually removed; PLAN.md
  reported as kept); test `reset_json_reports_removed_and_kept`
  (`tests/cli_db.rs`); docs updated (README, docs/features.md)

## Done (2026-12-14, fifth session)

- [x] `show --summary --json` — machine-readable counts shape
      (`{"runs_ok", "runs_failed", "notes", "scores"}`) instead of the
      former `--summary`+`--json` conflict (filters and `--out` honored);
      test `show_summary_json_emits_counts_shape`
      (`tests/cli_show_markdown.rs`)
- [x] `run --heartbeat <secs>` — periodic stderr liveness line (iteration,
      stage, elapsed; idle note between stages) while the chain runs, for
      cron/systemd-watchdog logs of long chains; rides the pipeline event
      hub (shared with `--json-events`), `0` disables, default off; unit
      test `heartbeat_line_reports_stage_and_idle` +
      `heartbeat_flag_conflicts_with_dry_run`
- [x] `init --roles <a,b>` — scaffold only the named roles' `agents/` dirs
      and a `project.toml` chain of exactly those roles (each with a
      variant entry) for minimal experiments; unknown/empty role names are
      rejected with the known-role list; tests
      `init_roles_scaffolds_only_the_named_roles` and
      `init_roles_rejects_unknown_and_empty_names`
      (`tests/cli_ergonomics.rs`)
- [x] `serve` site tests no longer race on a shared pid-derived port
      (`free_port(offset)` per test in `tests/serve_site.rs`)

## Done (2026-12-14, fifth session)

- [x] `Vary: If-None-Match` on `serve --site` responses — every site 200 and
      304 now carries `Vary: If-None-Match` so shared caches key the
      revalidation pair correctly; serve_site caching test asserts the header
      on both the 200 and the 304 path
- [x] `init --roles` opt-in roles — role names beyond the default five
      (scorer, critic, …) are accepted with a generic `AGENT.md` stub
      (“Performs the named role in the chain.”); names must be
      filesystem-safe (alphanumeric, `-`, `_`), empty/unsafe names still
      error; tests `init_roles_scaffolds_opt_in_roles_with_generic_stub` and
      `init_roles_rejects_empty_and_unsafe_names`
- [x] `run --heartbeat` JSON-log mode — with `--json-logs` the heartbeat
      tick emits a tracing-style JSON record (`level`/`fields.message`/
      `target`) instead of the raw text line; pure helper
      `heartbeat_record`, unit test
      `heartbeat_record_wraps_json_when_logs_are_json`

## Done (2026-12-14, fourth session)

- [x] `serve` static-asset caching headers — every `--site` response now
      carries a weak `ETag` (FNV-1a over the bytes) and `Cache-Control`
      (`no-cache` for `index.html`, `public, max-age=3600` for assets);
      `If-None-Match` with the current tag revalidates as a body-less 304 so
      the built UI's assets stop refetching every load; api.rs
      `site_etag`/`serve_site_file`, serve_site test
      `serve_site_caching_headers_and_revalidation`
- [x] `completions --install` — write the completion script to the standard
      per-shell user location (`~/.local/share/bash-completion/completions/`,
      `~/.local/share/zsh/site-functions/`, `~/.config/fish/completions/`;
      parent dirs created, existing scripts replaced) instead of requiring a
      manual pipe; bash/zsh/fish only, other shells get a clear error; tests
      `install_writes_to_standard_home_locations` and
      `install_rejects_powershell`
- [x] `runs --out <file>` / `scores --out <file>` — write the `--json`
      (incl. `--total`/`--stats --json`) or `--markdown` output to a file
      (parent dirs created; requires `--json` or `--markdown`), parity with
      `notes --out` / `show --out`; tests
      `runs_out_writes_json_and_markdown_to_file` and
      `scores_out_writes_json_to_file_and_requires_render_mode`

## Done (2026-12-14, third session)

- [x] `run --stop-file <path>` — sentinel-file graceful stop: while the file
      exists the chain halts at the next stage/iteration boundary like SIGINT
      (committed state kept); `Pipeline::with_stop_file`, `stopped()` checks
      the path, a startup warning fires when the sentinel already exists;
      unit test `stop_file_halts_at_the_next_boundary`
- [x] `MAD_PROJECT` env fallback for `--project` — all 12 `--project` args
      gained `env = "MAD_PROJECT"` (clap `env` feature); an explicit flag
      still wins; tests `mad_project_env_feeds_project_arg` and
      `mad_project_env_overrides_default_not_explicit_flag`
- [x] `init --force` — refreshes the template `AGENT.md` stubs, the
      `default` variant stub, and `project.toml` over existing files (custom
      variants and other files are never touched); test
      `init_force_refreshes_templates_but_keeps_custom_variants`
- [x] `show --out <file>` — write the `--json`/`--markdown`/`--compare`
      output to a file (parent dirs created; requires `--json` or
      `--markdown`, parity with `notes --out`); tests
      `show_json_out_writes_file_and_requires_render_mode` and
      `show_markdown_out_writes_file` (`tests/cli_ergonomics.rs`)

## Done (2026-12-14, second session)

Full pass over the remaining "New ideas" list — everything below landed
with tests; the only open items left are the explicitly-deferred IaC layer.

- [x] `run --label <text>` + `runs --label <text>` — experiment label on
      every run of one invocation (schema v3 `runs.label` column with an
      idempotent migration; `Db::set_run_label`; exact-match filter shared
      by the CLI and `GET /runs?label=`; label rides along in `runs --json`,
      `export --runs-fields`, and the run-line format); e2e test
      `run_label_tags_every_run_and_runs_filters` + db/api unit tests
- [x] `run --resume` (+ `run --resume --dry-run`) — continue the chain from
      the `state` iteration anchor instead of replaying from 1 (missing
      anchor → full chain; anchor at/beyond the chain → runs nothing with a
      warning); `Pipeline::with_resume`; the dry run previews the window it
      would execute (`resume` section in `run --dry-run --json`); unit tests
      `resume_continues_from_state_anchor`,
      `resume_without_anchor_runs_the_full_chain`,
      `resume_beyond_the_chain_runs_nothing`
- [x] `run --json-events <file|->` — tee the pipeline lifecycle stream (the
      same `RunEvent`s the SSE endpoint serves) to a file as JSON lines
      (`{"seq", "event"}`) via the `EventHub`; e2e test
      `run_json_events_tees_the_lifecycle_stream`
- [x] `run --stage-timeout <secs>` / `run --stop-after-failures <n>` —
      implemented in the previous (uncommitted) tree, verified here: unit
      tests `stage_timeout_fails_slow_stage_without_retry`,
      `stop_after_failures_halts_on_repeated_role_failures`,
      `stop_after_failures_resets_streak_on_success`; CLI validation
      (`>= 1`) and docs
- [x] `run --stop-on-error` with parallel stage groups — semantics
      clarified and tested: group members all run to completion (`join_all`;
      a failing member does not cancel in-flight siblings), the halt takes
      effect after the group's outcomes are recorded; unit test
      `stop_on_error_lets_group_members_finish_then_halts` + e2e
      `stop_on_error_with_parallel_group_lets_members_finish_then_halts`
      (`FAKE_ENGINE_FAIL_ROLE=tester` inside a group)
- [x] `runs --last-failure` — one-shot digest of the newest failed run (id,
      iteration, stage, role, error, `error_kind`, label) for CI alerting;
      text + `--json` (`{"failed": ...|null}`); conflicts with the other
      render modes/pagination; tests `runs_last_failure_digests_the_newest_failure`
- [x] `serve --read-only` — every `/api/*` write (non-GET/HEAD) is rejected
      with 403 before auth (`write_guard`); the startup log lists the
      enabled read endpoints (`read_only_info_line`); test
      `read_only_mode_rejects_writes_and_keeps_reads`
- [x] `serve` startup info line for the read-only mode — same `read_only_info_line`
      (the second TODO item folded into the first)
- [x] `serve --socket <path>` — Unix domain socket listener (hyper-util
      accept loop; stale socket file replaced, removed on shutdown;
      conflicts with `--addr`/`--port-file`/TLS flags)
- [x] `serve --tls-cert <path>` / `--tls-key <path>` — native TLS via
      tokio-rustls/rustls (ring provider; PKCS#8/SEC1/PKCS#1 keys); e2e
      tests `serve_tls_serves_health_over_https` (openssl-generated
      self-signed cert) + `serve_tls_rejects_bad_key`
- [x] `serve --reload-token` — re-read `--token-file` on SIGHUP (the token
      lives behind an `RwLock` in `ApiState`; rotation needs no restart);
      unix-only, best-effort (an unreadable file keeps the previous token)
- [x] `serve --access-log` — structured one-line access record per `/api/*`
      call (`METHOD /path -> STATUS 12ms`, target `mad_orchestra::access`)
      on top of the per-request trace, which now also carries `duration_ms`;
      pure formatter `access_log_line` + test
- [x] `serve --rate-limit <n>` — per-token (or shared-anon) sliding-window
      cap on `/api/*` writes (429 + `Retry-After`); `RateLimiter` with
      unit tests + middleware e2e `rate_limit_answers_429_on_write_burst`
- [x] `serve` exposed-bind warning — loud multi-line startup warnings for a
      non-loopback bind without a token, escalated when STATE.md/PLAN.md are
      missing (fresh workspace + exposed bind); pure helper
      `exposed_bind_warnings` + test (this also covers the doctor-style
      "missing STATE/PLAN + no token" idea, surfaced where it matters: at
      serve startup)
- [x] `[model] timeout_secs` — per-stage engine-call budget from config
      (same mechanism as `run --stage-timeout`, which overrides it per
      invocation; wired through `cmd_run` and the API runner); surfaced by
      `doctor` (`config.model_timeout` check)
- [x] `[retry]` config surfacing — the section already existed (attempts /
      delay_ms); `doctor` now reports the resolved values (`config.retry`
      check) so the resolved-config view shows them
- [x] `doctor` stale db sidecar check — `db.stale_sidecar` warns on
      non-trivial `-wal`/`-shm` residue from a crashed process with a
      `db maintain`/remove hint (complements the existing
      `db.wal_starvation` ratio check); test
      `stale_sidecar_check_flags_crash_residue`
- [x] API `GET /api/config/schema` — JSON schema of `project.toml`
      (schemars over the config types; nested types under `$defs`); test
      `config_schema_endpoint_describes_project_toml`
- [x] API `POST /api/run` `"dry_run": true` — resolved plan JSON without
      starting (`dry_run_preview`; same shape as `run --dry-run --json`,
      with the effective capped iteration count); `RunOptions` gained
      `dry_run` + `label`; test `run_dry_run_returns_the_plan_without_starting`
- [x] API `POST /api/agents/{role}/variants` — bulk variant import
      (`{"variants": {name: content}}`); `PUT /api/agents/{role}` already
      covered multi-variant writes, the dedicated route makes the bulk case
      explicit; test `bulk_variant_import_writes_every_variant`
- [x] API `/runs?label=` — label filter parity + `label` in the run items
      and `?fields=` targets; test `runs_label_param_filters_exactly`
- [x] e2e smoke test `serve --site <dir>` — `tests/serve_site.rs`: index.html
      at `/`, static files under the site root, `/api/health` + `/runs`
      working alongside
- [x] Fix: `tests/cli_only_iteration.rs` used `export --json`, a flag that
      does not exist (`export` prints JSON by default) — the test shipped
      without a full-suite pass (exactly the failure mode the pre-commit
      item below exists for); fixed and the suite is green
- [x] Fix: `tests/cli_export.rs` asserted schema version `2` literally —
      now compares against `mad_orchestra::db::SCHEMA_VERSION`
- [x] Process: run `cargo test` before every commit — `.githooks/pre-commit`
      runs the full suite and blocks the commit on failure; install with
      `git config core.hooksPath .githooks` (documented in
      `docs/development.md`)
- [x] Process: concurrent-session guard — `scripts/mad-work-lock.sh`
      (`.mad-work.lock` with pid + heartbeat; acquire/heartbeat/release/
      status; stale locks reclaimed) + the pre-commit hook verifying the
      tree on commit; documented in `docs/development.md`
- [x] UI: maintenance "dry-run preview" button — Preview beside the prune
      input posts `{"action":"prune","older_than":N,"dry_run":true}` and
      shows the `would_prune` counts (`prune_preview_body`/
      `prune_preview_label` helpers, host tests)
- [x] UI: "export" download button — fetches `/api/export` and saves the
      JSON dump via Blob + object URL (`export_filename` helper, host test)
- [x] UI: score-range inputs in the scores panel — min/max backed by
      `/api/scores?min=&max=`, invalid numbers rejected client-side, the
      committed range rides along on pagination (`ScoreRange`/`score_range`/
      `with_range_in`, host tests)
- [x] UI: "jump to iteration" input in the runs/notes browser — sets
      `?iteration=N` and carries it across pages (`jump_param`/
      `with_iteration_in`/`list_path`, host tests)
- [x] UI: maintenance-panel `db_file_bytes` trend — polls `/api/health`
      (on open + every 10s, cleaned up on unmount), keeps the last 30
      samples, renders a size delta + text sparkline (`format_bytes`/
      `trend_summary`/`text_sparkline`, host tests)
- [x] UI: per-stage duration sparkline on the dashboard — collects
      `stage_finished` `duration_ms` from the SSE stream (last 20) and
      renders an SVG sparkline (generic `number_sparkline`; the old
      `sparkline` delegates to it, `stage_duration_ms` helper, host tests)
- [x] UI: keyboard shortcut hints — `?` toggles a help overlay (Esc /
      click-outside closes; typing in inputs is ignored), dashboard hint
      line (`is_help_key`/`help_overlay_lines`, host tests)
- [x] UI: run "Preview" button beside Start — posts the start options with
      `"dry_run": true` and renders the resolved plan (iterations, stages
      with parallel groups, warnings) without starting (`preview_summary`,
      host tests)
- [x] Decision: `db prune` anchor guard direction — kept as is. The guard
      refuses `cutoff <= anchor` (protecting the live anchor) and allows
      `cutoff > anchor`; when such a prune deletes the anchored iteration,
      the stale `state` anchor is reset (the 2026-12-14 `state_reset`
      work), which covers the dangerous side. No change needed.

## Done (2026-12-14)

- [x] UI: `error_kind` badge on failed runs — the runs browser badges FAIL
      rows with the API's `error_kind` slug (timeout/output/engine) via the
      new `mad_ui::error_badge` helper (host + wasm tests)
- [x] UI: search input in the runs browser backed by `/runs?search=` — the
      committed needle rides along on Prev/Next pagination
      (`mad_ui::with_search_in` + `encode_query_component`, percent-encoded;
      empty box drops the param; host + wasm tests)
- [x] UI: search input in the notes browser backed by `/notes?search=`,
      same pagination-needle pattern as the runs browser
- [x] `db prune` stale-anchor reset — a prune that deletes the anchored
      iteration (`anchor < cutoff`) now clears the `state` `iteration` key
      instead of leaving a stale anchor to guard/misreport the next prune
      (a cutoff at or below the anchor keeps it); new `Db::clear_state_key`
      (exact match); `--json` reports `state_reset`; tests
      `clear_state_key_removes_only_the_exact_key` + extended
      `prune_below_state_anchor_requires_force`
- [x] `run --only-iteration <n>` — execute exactly one iteration (re-run
      debugging) without rewinding/replaying the chain; `>= 1` enforced,
      beyond-chain values warn; `Pipeline::with_only_iteration`; report
      counts executed iterations (1, not n); tests
      `only_iteration_runs_just_that_iteration`,
      `tests/cli_only_iteration.rs`
- [x] `show --compare` docs — `docs/cli.md` section with flags and the
      `--json` shape; `docs/features.md` mentions for compare and
      `--only-iteration`
- [x] Fix: plain `show` (no `--compare`) regressed in 8dc3c5d — the
      dispatch bailed on `compare.len() != 2` even when `--compare` was
      absent, breaking every non-compare `show` invocation; now `None` /
      pair / error; regression tests `plain_show_works_without_compare` +
      three-iteration rejection
- [x] `show --compare <ITER_A> <ITER_B>` — side-by-side digest of two
      iterations (run counts/failures, optional token totals, note counts,
      per-role score deltas, per-role ok/FAIL/absent status); `--json` emits
      the same comparison machine-readably; pure `show_compare` helper over
      `IterationSlice`s; conflicts with the other filters/render modes; tests
      `show_compare_text_digest_covers_deltas_and_status`,
      `show_compare_json_shape_and_missing_roles`, `tests/cli_show_compare.rs`
- [x] Integration test: `run --stop-on-error` halts the chain after a failing
      stage — e2e via CLI + `tests/fake_engine.py` with new env-gated failure
      injection (`FAKE_ENGINE_FAIL_ROLE=developer` → HTTP 500); asserts the
      chain stops at the failure (no later stage, no later iteration); test
      `tests/cli_stop_on_error.rs`
- [x] Verified already-implemented ideas pruned from "New ideas":
      `mad-orchestra status` (`src/status.rs` + `tests/cli_status.rs`),
      `run --dump-prompts <dir>`, `POST /api/db/maintenance` prune
      `"dry_run": true` (API side; the UI preview button stays open),
      `runs --older-than <minutes>` (schema v2 `started_ts`),
      `mad-orchestra init` (existed as `cmd_init`), `run --notes-file <path>`,
      `doctor` PLAN.md/STATE.md untracked-in-git check
      (`plan_state_tracking_check`)

- [x] `doctor` STATE.md/db iteration-consistency check — warns (`db.state_ahead`)
      when STATE.md's `_Last iteration: N_` stamp claims a later iteration than
      the db actually holds (crashed-run residue or a reset that kept STATE.md);
      `Db::max_iteration` made pub for the cross-check; tests
      `db_state_ahead_flags_crashed_run_residue`, `state_md_iteration_parses_the_stamp`
- [x] `doctor` stray db-family check — warns (`db.stray_family`) when the
      workspace holds stray `orchestra`-family db files beyond the canonical
      `orchestra.db` + `-wal`/`-shm`/`-journal` (leftover copies or two
      projects sharing a directory silently cross-contaminate state); test
      `stray_db_family_flags_copies_and_second_dbs`
- [x] `serve --open` — launch the default browser (`xdg-open`/`open`/
      `cmd start`) at the actually-bound address after binding (ephemeral
      `--addr :0` ports resolve); best-effort, logged not fatal; tests
      `open_url_uses_the_bound_address`
- [x] Verified already-implemented ideas pruned from "New ideas":
      `run --min-score` (exit-3 CI gate), `run --dry-run --print-notes`,
      `doctor` disk-space check, API `?sort=`/`?fields=` parity,
      `doctor --json` check ids, `serve --log-file`, `export --markdown`,
      `db backup --compress`
- [x] `doctor --json` per-check `id` field — every `Check` now carries a
      stable dotted-slug id (`config.parse`, `db.open`, `engine.reachability`,
      `lint.*`, …) required at construction, so CI dashboards can track
      individual checks across versions instead of matching on message text;
      tests `json_report_checks_carry_stable_ids` + existing doctor suite
- [x] API `?sort=` param parity — `/runs?sort=id|tokens|role`,
      `/notes?sort=id|iteration|to`, `/scores?sort=id|iteration|score`; the
      sort enums and `sort_runs`/`sort_notes`/`sort_scores` helpers moved
      into `db.rs` and are shared by the CLI `--sort` flags and the API
      (applied after limit/offset, like the CLI; unknown slugs → 400); tests
      `sort_runs_reorders_by_tokens_and_role`,
      `sort_notes_and_scores_cover_every_ordering`,
      `runs_endpoint_sort_param`, `notes_and_scores_sort_and_fields`
- [x] `/runs`/`/notes`/`/scores` `?fields=` projection — trim list payloads
      per item (`?fields=id,iteration,role`); `parse_field_projection` moved
      to `db.rs` (shared with the CLI export flags), new
      `project_json_fields`; unknown fields → 400 with the valid set named;
      tests `field_projection_parses_and_projects`,
      `runs_endpoint_fields_projection`, `notes_and_scores_sort_and_fields`

## Done (2026-12-13)

- [x] `export --markdown` — human-readable full-export digest
      (pipeline/runs/notes/scores/token-total/state sections) rendered from
      the filtered dump, so every section filter/range/field projection
      applies; conflicts with `--compact`/`--pretty`; tests
      `export_markdown_*`
- [x] `db backup --compress` — gzip-wrapped backup archive (`.gz` appended
      via an atomic tmp+rename, plain copy removed; `--verify` checks the
      SQLite copy before compressing; `--json` reports `compressed`); tests
      `backup_compress_*`
- [x] `serve --log-file <path>` — mirror the log stream into a file
      (created/appended, parent dirs made, ANSI off) alongside stderr, for
      hosts without a log collector; test
      `serve_log_file_mirrors_logs_to_disk`
- [x] `export --notes-fields <csv>` — per-note field projection (same
      validation/ordered-dedupe rules as `--runs-fields`); shared
      `parse_field_projection` helper; tests `export_notes_fields_*` +
      `parse_notes_fields_validates_orders_and_dedupes`
- [x] `/health` carries `schema_version` (best-effort read from the served
      db, null on failure) so remote probes can spot a db/schema mismatch
      without `/export?schema-only`; test asserts the stamp
- [x] `run --variant <role>=<variant>` — repeatable one-off variant
      override (applies to run and dry-run; malformed specs rejected up
      front); tests `variant_override_*`
- [x] Zero-resolved-iteration guard — `run` fails fast when
      `--max-iterations`/`--iterations-file` resolve the chain to 0
      iterations instead of silently no-oping with exit ok; test
      `zero_resolved_iterations_is_rejected_up_front`

- [x] `serve` `/health` now reports `pid` and `started_at` (RFC 3339 UTC
      bind stamp; null for in-process states) so uptime probes don't need
      the pid file; test `health_reports_version_and_run_state`
- [x] `export --runs-fields <csv>` — per-run field projection for the runs
      section (unknown fields rejected up front, other sections untouched);
      `RUN_FIELDS`/`parse_runs_fields` unit tests +
      `export_runs_fields_projects_each_run`, `export_runs_fields_rejects_unknown_field`
- [x] `run --iterations-file <path>` — `chain.iterations` override from a
      file (CI-matrix parity; garbage/missing files fail fast before any
      engine call); `load_iterations_file` unit tests +
      tests/cli_iterations_file.rs

- [x] API `GET /runs/{id}` — single run by primary key (same field shape as
      the listing plus `error_kind`), 404 with a JSON error body on miss;
      `Db::run_by_id`; test `serve_run_detail_and_error_kind_filter`
- [x] `runs --error-kind <slug>` filter — SQL-side failure-mode filter
      (`RunFilter::error_kind`, precedence baked in to mirror
      `run_error_kind`); `/runs?error_kind=` API parity; CLI rejects unknown
      slugs up front; tests `query_runs_error_kind`,
      `runs_error_kind_filter_pulls_one_failure_mode`, serve_api parity
- [x] `export --failed-only` — keeps only terminal-failure runs in the
      runs section (other sections untouched); test
      `export_failed_only_keeps_just_failed_runs`

- [x] `run --max-runtime <mins>` — wall-clock budget aborts the chain at
      iteration/stage boundaries (current stage finishes, committed state
      kept); `Pipeline::with_max_runtime` + `max_runtime_abort` report flag;
      unit test `max_runtime_budget_aborts_chain`
- [x] `/health` reports `wal_file_bytes` (best-effort stat of the `-wal`
      sidecar, `null` when absent) next to `db_file_bytes`; serve_api test
      asserts the field
- [x] `runs --failed-with-reason <substr>` — SQL-side error-message
      substring filter (`RunFilter::failed_with_reason`, LIKE wildcards
      escaped); `/runs?failed_with_reason=` API parity; tests
      `query_runs_failed_with_reason`, `runs_failed_with_reason_filters_error_substring`,
      serve_api parity checks
- [x] `runs --json` per-run `error_kind` field (stable slugs `engine` /
      `output` / `timeout`, null for successes; `db::run_error_kind`);
      `/runs` API parity; tests `run_error_kind_classifies_failures`,
      `runs_json_carries_error_kind_slug`
- [x] `run --dry-run --json` retry backoff — verified already present
      (`retry.attempts` / `retry.delay_ms` in `dry_run_plan_json`)
- [x] `export --pretty` for the HTTP API — `/export?pretty=true` returns the
      indented dump (matching the CLI default); the default stays compact
      single-line JSON
- [x] `serve` request logging — the access-log line now carries
      `token_in_query` (presence only, never the value), so EventSource auth
      failures are debuggable from journald
- [x] `doctor` WAL-starvation check — warn when the db's `-wal` sidecar is
      larger than 8x the main db file (and past a 4 MiB floor); pure
      file-size inspection that runs before the db open, so it also reports
      stale wals from crashed runs


## Done (2026-12-13)

- [x] API `GET /runs?ever_failed=` parity — `RunQuery` gained `ever_failed`
      (mirrors the CLI `runs --ever-failed`), wired into the runs handler
      with an integration test (`?ever_failed=false` == unfiltered).
- [x] `db stats --json` (and `db maintain --json`) include `wal_file_bytes`
      / `shm_file_bytes` (`null` when the sidecar file is absent) — the
      WAL-starvation doctor check gets a stable data source.
- [x] Inverted-window lint: `runs`/`notes`/`scores` error on `--since >
      --until` instead of silently matching nothing (shared
      `ensure_iteration_window` helper; `export` now uses it too); CLI tests
      updated to expect the error. `show` and the HTTP API stay lenient.
- [x] completions test: `bash_and_zsh_cover_every_current_flag` probes every
      subcommand's `--help` and asserts each flag appears in the generated
      bash/zsh scripts.


- [x] `run --json-summary -` — `-` writes the report JSON to stdout instead
      of a file (pipes into `jq` without a temp artifact); the human-readable
      `done:`/bench lines move to stderr so stdout stays pure JSON; e2e test
      `run_json_summary_dash_writes_report_to_stdout`
      (2026-12-13)
- [x] `serve --probe-engine-timeout <secs>` — configurable TCP budget for
      the `--probe-engine` startup probe (default 2, max 3600, 0 rejected;
      `resolve_probe_engine_timeout`); unit test
      `resolve_probe_engine_timeout_defaults_and_bounds` (2026-12-13)
- [x] `docs/features.md` refresh for `scores --min/--max` (+ `/scores`
      `?min=&max=`), `run --json-summary` (incl. `-`/stdout), `run
      --exit-code-on-failure`, `run --no-snapshot`, and `serve
      --probe-engine[-timeout]` (2026-12-13)

## Done (2026-12-13)

- [x] `scores --min <f>`/`--max <f>` — SQL-side inclusive value-range
      filters (`ScoreFilter::min/max`, `CAST(? AS REAL)` so the comparison
      stays numeric); `/scores?min=&max=` API parity; tests
      `query_scores_value_bounds`, `scores_value_range_filters`,
      `serve_scores_value_bounds_filter` (2026-12-13)
- [x] `run --json-summary <file>` — write the `PipelineReport`
      (iterations, stage ok/failed/skipped, benchmark rows) as pretty JSON
      after the run, before the exit-code gate, creating parent dirs
      (`PipelineReport` derives `Serialize`; `write_json_summary` helper);
      tests `json_summary_writes_report_with_created_parents` +
      e2e `run_json_summary_writes_report_after_a_run` (2026-12-13)
- [x] `serve --probe-engine` — startup TCP reachability probe of the
      `[model] base_url` (reuses `doctor::host_port_of` + the default 2s
      budget); logs info/warn, serving continues either way; unit test
      `probe_engine_reachability_probes_host_port` (2026-12-13)

## Done (2026-12-13)

- [x] `doctor --no-db` — skip the db checks (open/schema version,
      auto-vacuum hint, db-dir writability, git-tracked db files) with a
      `db checks skipped` line (`doctor_opts(..., skip_db)`); CLI test
      `no_db_skips_database_checks` (2026-12-13)
- [x] `runs --tokens-gt <n>`/`--tokens-lt <n>` — SQL-side bounds on the
      per-run total token usage (prompt+completion, NULL = 0, strictly
      greater/less; `RunFilter::tokens_gt/tokens_lt`, CAST-bound so the
      comparison stays numeric); `/runs?tokens_gt=&tokens_lt=` API parity;
      tests `query_runs_token_bounds` + `runs_token_bounds_filter`
      (2026-12-13)
- [x] `serve --max-body-bytes <n>` — reject request bodies larger than n
      bytes with 413 before handlers see them (`router_with_body_limit` +
      axum `DefaultBodyLimit`); e2e test
      `serve_max_body_bytes_rejects_oversized_bodies` (2026-12-13)
- [x] `notes --from <agent>` — verified already implemented (CLI `--from`,
      API `?from_role=`, `NoteFilter::from` exact match on `from_role`);
      existing coverage in `cli_notes_json.rs` (2026-12-13)

## Done (2026-12-13)

- [x] `run --exit-code-on-failure` — exit 2 when the report recorded failed
  stages (after everything is committed/printed); the default stays exit 0
- [x] `run --no-snapshot` — one-off override disabling `[snapshot]` git
  commits (STATE.md still written; `Pipeline::with_git_snapshot(false)`)
- [x] `doctor`/`validate` lint warning for empty `[chain] stages` (silent
  no-op) with a fix hint; the hard `chain.stages is empty` config error was
  downgraded to this warning so `lint_checks` can surface it
- [x] `db backup --rotate <n>` — keep the newest N numbered backups sharing
  the destination's filename prefix (`Db::rotate_backups`); `rotated_removed`
  in the `--json` result; rejected for other actions and for `--rotate 0`
- [x] `show --stats` — per-section counts plus the per-recipient note
  summary (reuses `notes_stats`, parity with `notes --stats`); conflicts
  with `--json`/`--markdown`/`--summary`
- [x] `db backup --verify` — run `PRAGMA integrity_check` against the
  written copy and fail on a corrupt backup; `"verified"` field in the
  `--json` result; rejected for non-backup actions
- [x] `db backup` pre-hook — best-effort `PRAGMA wal_checkpoint(TRUNCATE)`
  before copying so committed WAL frames are merged into the main db first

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

- [x] Extend the best-effort db-path fallback to read-only listings
      (`show`/`runs`/`notes`, incl. `show --json`) so they work with a broken
      project.toml (`db_path_best_effort`; tests/cli_broken_project.rs)
      (2026-12-12)
- [x] `/export` API parity for the CLI section filters (`?notes_only=`,
      `?runs_only=`, same precedence as the CLI flags; `?tokens_only=` was
      already there) (2026-12-12)
- [x] Web UI over the read-only API — embedded minimal HTML page at `GET /`
      (runs timeline, notes, scores) fetching the JSON endpoints (2026-12-12)
- [x] Per-iteration artifact snapshots — `[snapshot] git = true` commits
      PLAN.md/STATE.md after each iteration in a git workspace
      (best-effort; `Pipeline::with_git_snapshot`) (2026-12-12)
- [x] Benchmark mode — `run --benchmark` prints per-stage latency and
      tokens/sec (`PipelineReport::benchmarks` / `StageBench`) (2026-12-12)
- [x] Structured (JSON) log output — `run --json-logs` switches the tracing
      subscriber to JSON (2026-12-12)
- [x] Graceful SIGINT during `run`: stop after the current stage, keep
      committed state (`Pipeline::with_stop_flag` + ctrl_c handler) (2026-12-12)
- [x] Note dedup: identical `to`/`body` notes collapse to their newest
      instance before prompt injection (context.rs) (2026-12-12)
- [x] Config parse errors surface toml span line/column
      (`config::parse_with_span`) (2026-12-12)
- [x] `serve`: log each API request (method, path, status) via tracing
      middleware (2026-12-12)
- [x] `--since <iteration>` window filter for `runs`/`notes` listings and the
      matching `?since=` API params (`RunFilter`/`NoteFilter.since`) (2026-12-12)
- [x] `doctor`/`validate` `--json` output for CI dashboards (2026-12-12)
- [x] Env-var overrides for `[nodes]` (`MAD_NODE_<NAME>_URL`); node
      `base_url` is now optional in project.toml when the env provides it
      (2026-12-12)
- [x] `doctor --fix` hints: every lint warning carries an actionable
      `hint:` with the exact project.toml edit (`Check.fix`) (2026-12-12)
- [x] `run --max-iterations` one-shot cap (2026-12-12)
- [x] `show`/`show --json` filters (`--role`, `--iteration`) (2026-12-12)
- [x] `show`: score trend line — delta vs the previous iteration per role
      (`+0.15 vs iter1`) (2026-12-12)
- [x] `runs --sort <id|tokens|role>` ordering (2026-12-12)
- [x] `serve --addr`: documented `host:port` semantics (loopback default,
      `0.0.0.0` to expose) + real-port binding covered by serve_api tests
      (2026-12-12)
- [x] API pagination smoke test over a large seeded db (1k runs via
      `/runs?limit=&offset=`) (2026-12-12)
- [x] `run --stop-on-error` — halt on the first failed stage
      (`Pipeline::with_stop_on_error`) (2026-12-12)
- [x] Auto-vacuum option — `[maintenance] auto_vacuum_mb` vacuums after `run`
      when the db file grew past the threshold (`db::auto_vacuum_if_larger`)
      (2026-12-12)
- [x] `doctor --strict` / `validate --strict` — warnings fail the check
      (non-zero exit) for CI gating (2026-12-12)
- [x] `runs --ever-failed` — includes retries that eventually succeeded
      (terminal failures + successes after an earlier failure of the same
      (iteration, role)); `--failed` help clarified (2026-12-12)
- [x] `export --tokens-only` — dump just `token_totals` (fast cost audit)
      (2026-12-12)
- [x] `runs`/`notes` `--json --total` — `{"total": N, "items": [...]}` via
      new `Db::count_runs`/`Db::count_notes` (2026-12-12)
- [x] `doctor` check for plain-HTTP non-loopback `[model]` base_url with no
      `api_key` (unencrypted-traffic warning + fix hint) (2026-12-12)
- [x] `/export` API endpoint mirroring the CLI export JSON (with `?role=`,
      `?iteration=`, `?since=`) (2026-12-12)
- [x] `db prune --older-than <n>` — drop runs/notes/scores with
      `iteration < n` via `Db::prune_older_than` (2026-12-12)

- [x] Control API (phase 1 of the web control center): in-process runner in
      `serve` (`runner::Runner`, dedicated thread — `&Db` is !Sync), run
      control endpoints (`POST /api/run`, `POST /api/run/stop`,
      `GET /api/run`, SSE `GET /api/run/events`), config editor
      (`GET/PUT /api/config` with `ProjectConfig::parse_validated`), agents
      CRUD (`/api/agents[/{role}]` with name-traversal guard), db maintenance
      (`POST /api/db/maintenance`), `MAD_UI_TOKEN` bearer/query gating for
      `/api/*` (2026-12-12)

- [x] Runner: per-stage lifecycle events over SSE instead of polling the runs
      table — `Pipeline::with_event_tx` emits `RunEvent`s
      (IterationStarted/StageStarted/StageFinished) on a broadcast channel;
      the SSE endpoint subscribes via `Runner::subscribe` and closes with a
      final `done` status (2026-12-12)
- [x] UI: variant create/rename/delete in the agents editor — plus editing
      the selected variant's content (second textarea), a live event log on
      the dashboard fed by the SSE stream, and `done` closes the stream
      (2026-12-12)
- [x] UI tests: pure helpers extracted to `ui/src/lib.rs` with host tests
      (`cargo test`) and wasm-bindgen-test smoke tests
      (`cargo test --target wasm32-unknown-unknown`, headless browser; CI
      runs both) (2026-12-12)

- [x] Web UI (phase 2): Leptos control center in `ui/` (CSR, wasm32) —
      dark theme; dashboard with live run status over the `/api/run/events`
      SSE stream + start/stop, config editor over `/api/config`, agents
      editor over `/api/agents`, runs/notes/scores browser over `/export`,
      maintenance actions over `/api/db/maintenance`; `serve --site <dir>`
      serves the built site alongside the API (embedded page stays as
      fallback); `ui/build.sh` (cargo + wasm-bindgen-cli, no cargo-leptos
      needed for CSR); CI builds the UI in a separate job (2026-12-12)

- [x] UI: run options in the dashboard start dialog — `max_iterations`,
      `stop_on_error`, and `base_url` override feed `POST /api/run` via the
      pure `run_options_json` helper (host + wasm tests; API test verifies
      the cap is applied) (2026-12-12)

- [x] `/scores` API filtering (`?role=`, `?iteration=`, `?limit=`, `?offset=`)
      via new `Db::query_scores` + `ScoreFilter` (2026-12-12)
- [x] Web UI: pagination controls (runs page size 25 with Prev/Next over
      `/runs?limit=&offset=`) and a score trend chart (inline SVG sparkline,
      avg per iteration, pure `sparkline` helper with host+wasm tests)
      (2026-12-12)
- [x] `GET /api/doctor` — preflight checks (config/agents/db, no engine probe)
      as JSON with problems/warnings counts; UI maintenance panel renders the
      check list with fix hints (2026-12-12)
- [x] `GET /api/db/stats` — db file size, page metrics, and table counts as
      JSON; UI maintenance panel shows them (2026-12-12)
- [x] Run summary carries per-stage benchmarks (`StageBench` list: latency +
      token usage); dashboard renders `role: Nms (X tok/s)` lines via the pure
      `bench_line` helper (host+wasm tests) (2026-12-12)

- [x] `/runs` and `/notes` `?total=true` — unpaginated match count as a
      `total` field via `Db::count_runs`/`count_notes` (same semantics as the
      CLI `--total`); UI paginators show exact `page X of Y` (2026-12-12)
- [x] UI: notes browser pagination — 25 rows per page with Prev/Next over
      `/notes?limit=&offset=&total=true` (2026-12-12)

- [x] Graceful `serve` shutdown: ctrl_c requests a stop of an active run and
      drains it (`Runner::wait_until_idle`, 30s cap) before exiting
      (2026-12-12)
- [x] UI: SSE stream reconnects on mount and after Start, so runs begun
      later still stream live into the dashboard log (2026-12-12)
- [x] `POST /api/reset` — confirm-gated, refused while a run is active;
      API-safe wipe (`Db::wipe`: rows removed, db file/connection stay valid)
      + STATE.md removal, PLAN.md kept; UI button with a confirm dialog
      (2026-12-12)
- [x] `GET /api/files/{PLAN.md|STATE.md}` — allowlisted human-readable state
      viewer (no arbitrary file reads); UI Plan/State panel (2026-12-12)
- [x] `/health` reports version and run state; `/export?tokens_only=`,
      `maintain` bundle action for parity with the CLI (2026-12-12)
- [x] ARCHITECTURE.md: documented the control plane (in-process runner,
      event flow, write endpoints, auth, UI) (2026-12-12)

- [x] Constant-time API token comparison (`subtle::ConstantTimeEq` via
      `token_matches`; query tokens now parsed as key/value pairs instead of
      exact string match) (2026-12-12)
- [x] UI: expandable per-run rows — click toggles full details (variant,
      prompt/completion tokens, summary, error) without leaving the table
      (2026-12-12)
- [x] `POST /api/notes` — manually inject a note (to/body/from, lands on the
      current iteration); UI note composer in the data view (2026-12-12)

- [x] `mad-orchestra scores` — CLI score listing mirroring `notes`/`runs`
      (`--role`, `--iteration`, `--limit`, `--offset`, `--json`, `--total`) via
      `Db::query_scores` + new `Db::count_scores`/`score_conds`
      (tests/cli_scores.rs) (2026-12-12)
- [x] SSE reconnect replay: `EventHub` (broadcast + bounded 512-event
      sequence-numbered buffer); `/api/run/events` accepts `Last-Event-ID`
      or `?last_id=`, replays missed buffered events before going live, and
      lagged subscribers catch up from the buffer; UI tracks the last id and
      sends it on reconnect (2026-12-12)
- [x] `db prune --dry-run` — report how many runs/notes/scores would be
      dropped by `--older-than <n>` without deleting (`Db::count_older_than`;
      `--dry-run` rejected for non-prune actions) (2026-12-12)
- [x] `db prune --json` — machine-readable prune result
      (`{"older_than", "dry_run", "pruned": {...}}`) for cron/automation,
      mirroring `db maintain --json`
- [x] `export` includes `schema_version` from `schema_meta` in the dump so
      external tools can tie a dump to its db schema — CLI `export` and
      `GET /export` both carry it (kept under `--tokens-only` too)
      (2026-12-12) (2026-12-12)
- [x] `doctor` schema-drift warning — flag when the `schema_meta` version in
      the db differs from the version the code expects; expected version is now
      the `db::SCHEMA_VERSION` constant stamped at init; warning carries a
      fix hint, tests cover drift + match (2026-12-12)
- [x] `notes --search <substr>` — case-insensitive body/recipient substring
      filter for the `notes` listing (`NoteFilter::search` + `escape_like`
      wildcard escaping, honored by `count_notes`) and the matching `?search=`
      API param; db/CLI/API tests (2026-12-12)
- [x] `runs --search <substr>` — case-insensitive summary/error substring
      filter for the `runs` listing (`RunFilter::search` + `escape_like`,
      honored by `count_runs`) and the matching `?search=` API param;
      db/CLI/API tests (2026-12-12)
- [x] `export --notes-only` / `--runs-only` section filters, mirroring
      `--tokens-only` (mutually exclusive; `token_totals`/`pipeline`/
      `schema_version` stay); `cmd_export` refactored to an `ExportArgs`
      bundle (2026-12-12)
- [x] `db prune --keep-latest <n>` — prune by "keep the newest N iterations"
      instead of an absolute cutoff (`Db::keep_latest_cutoff`; mutually
      exclusive with `--older-than`, works with `--dry-run`/`--json` which
      now also report `keep_latest` + resolved `cutoff`) (2026-12-12)

- [x] `export` includes a `generated_at` UTC timestamp so repeated dumps can
      be told apart by external tools — RFC 3339 stamp via new `timestamp`
      module (pure `unix_secs_to_rfc3339_utc` + unit tests); CLI `export` and
      `GET /export` both carry it, surviving the section filters
      (2026-12-12)
- [x] `export --generated-at <RFC3339>` — pin the `generated_at` stamp so
      repeated dumps are byte-identical (golden-file/diffable exports);
      validated with a pure `timestamp::is_rfc3339_utc` (fail-fast on bad
      shapes), plus `GET /export?generated_at=` API parity with a 400 on
      invalid input; timestamp/api/cli tests (2026-12-13)
- [x] `export --out <file>` — create missing parent directories before
      writing, so a dump path into a not-yet-existing dir doesn't fail with a
      raw io error (test `export_out_creates_missing_parent_dirs`)
      (2026-12-13)

## Done (2026-12-13)

- [x] `notes --sort <id|iteration|to>` ordering, mirroring `runs --sort`
      (client-side after pagination; chronological default, reverse-
      chronological `iteration`, alphabetical-by-recipient `to`); CLI test
      `notes_sort_orders_listings` (2026-12-13)
- [x] `scores --sort <id|iteration|score>` ordering, mirroring `runs --sort`
      and `notes --sort` (client-side after pagination; newest-first
      default, oldest-iteration-first `iteration`, highest-first `score`);
      CLI test `scores_sort_orders_listings` (2026-12-13)
- [x] `serve --token-file <path>` — read the `/api/*` control token from a
      file (trimmed contents) instead of the `MAD_UI_TOKEN` env var; takes
      precedence over the env, missing/empty file is a hard error so an
      explicit token request never silently disables auth (`resolve_ui_token`;
      e2e test `serve_token_file_gates_api`) (2026-12-13)
- [x] `serve --json-logs` — structured JSON log output for the control plane
      (incl. the per-request log), parity with `run --json-logs`; subprocess
      tests cover both the JSON and plain formats
      (`serve_json_logs_emits_json_lines`, `serve_plain_logs_are_not_json`)
- [x] `export --scores-only` — section filter parity for the scores section
      (alongside `--tokens-only`/`--notes-only`/`--runs-only`, mutually
      exclusive with all of them), plus `GET /export?scores_only=true` API
      parity with the same precedence; CLI test
      `export_scores_only_keeps_scores_section` + conflict pairs, api.rs test
      extended (2026-12-13)
      (2026-12-13)
- [x] `serve` prints the actually-bound port after binding — a
      `listening on <host:port>` info log (with an "ephemeral port"
      annotation when `--addr` requested port 0), so scripts can discover
      the kernel-assigned port; pure `bound_addr_message` helper (unit
      test) + subprocess test `serve_port_zero_logs_bound_port` that
      parses the log line and queries `/health` on it (2026-12-13)
- [x] `serve --port-file <path>` — write the bound port to a file on startup
      (robust alternative to scraping the `listening on` log line for
      `--addr 127.0.0.1:0` automation); hard error on unwritable path, pure
      `write_port_file` unit test + subprocess test
      `serve_port_file_records_bound_port` (2026-12-13)
- [x] `export --until <n>` — inclusive iteration upper bound complementing
      `--since` (range dumps `--since a --until b`, or a start-capped dump
      `--until b` alone); conflicts with `--role`/`--iteration`, inverted
      windows rejected; `Db::export_json_range` backs it (`export_json_since`
      delegates), `GET /export?since=&until=` API parity with a 400 on an
      inverted window; db/cli/api tests (2026-12-13)
- [x] `runs`/`notes` listings: `--until <n>` upper bound complementing
      `--since`, plus the matching `?until=` API params (`RunFilter`/
      `NoteFilter.until`, honored by `count_*`; inverted windows simply match
      nothing); db/cli/api tests (2026-12-13)
- [x] `scores` listing `--since/--until` window filters + `?since=&until=`
      API params (`ScoreFilter.since/until` honored by `count_scores`;
      inverted windows simply match nothing); db/cli/api tests (2026-12-13)
- [x] `scores --search <substr>` — case-insensitive role-name substring
      filter mirroring `notes --search` (`ScoreFilter.search` via
      `escape_like` in `score_conds`, honored by `count_scores`) + `?search=`
      API param; db unit test `query_scores_search`, CLI test
      `scores_search_filters_by_role_substring`, api test extended (2026-12-13)
- [x] `serve` removes its `--port-file` on shutdown (best-effort
  `remove_port_file`), so a stale file can't mislead automation after the
  process exits; unit test `remove_port_file_is_best_effort` + subprocess
  test `serve_port_file_removed_on_shutdown` (SIGINT, file gone, clean
  exit) (2026-12-13)
- [x] `doctor` check: warn when a chain role's `variants/` dir is missing or
  holds no `.md` files (incomplete agent setup; `chain_roles_without_variants`
  in doctor.rs, warning carries a fix hint, roles without an agent dir are
  left to the unknown-role warning); doctor unit tests
  `empty_variants_dir_warns_with_hint`, `role_with_variant_files_is_silent`,
  `missing_variants_dir_and_unknown_roles_do_not_double_report` (2026-12-13)
- [x] `doctor` check: warn when an `AGENT.md` is empty or whitespace-only
  (the role would run with a blank description; `chain_roles_with_blank_agent_md`
  in doctor.rs, warning carries a fix hint, unknown roles and a missing
  AGENT.md are left to the unknown-role/load checks to avoid double
  reporting); doctor unit tests `empty_agent_md_warns_with_hint`,
  `nonempty_agent_md_is_silent`,
  `blank_agent_md_of_unknown_role_is_not_double_reported` (2026-12-13)
- [x] `doctor` check: warn when a variant `.md` file is empty or
  whitespace-only (mirror of the AGENT.md blank check, for variants/;
  `blank_variant_files` in doctor.rs with `role/variants/<name>.md` labels,
  warning carries a fix hint, roles outside the chain and empty-variants-dir
  roles are left to the other checks to avoid double reporting); doctor unit
  tests `empty_variant_file_warns_with_hint`,
  `nonblank_variant_files_are_silent`,
  `blank_variant_of_role_outside_chain_is_not_reported` (2026-12-13)

- [x] `serve --shutdown-timeout <secs>` — configurable cap for the SIGINT
  run-drain wait (default 30s, max 3600s, 0 exits without waiting) instead
  of a fixed 30s constant; out-of-range values are rejected before binding
  (`resolve_shutdown_timeout`); the drain timeout also now logs a warning
  when the run is still active at the cap; unit test
  `resolve_shutdown_timeout_defaults_and_bounds` + subprocess tests
  `serve_shutdown_timeout_flag_accepted`,
  `serve_rejects_oversized_shutdown_timeout` (2026-12-13)
- [x] Subprocess-level tests for the `doctor` CLI (`--json` report shape,
  `--strict` non-zero exit on warnings, `--no-engine` probe skip, unreachable
  engine warns but passes, broken config FAILs) — `tests/cli_doctor.rs`;
  the `validate` half was already covered by `tests/cli_validate.rs`
  (2026-12-13)
- [x] `--project` also accepts a workspace directory (auto-resolves
  `project.toml` inside it) — CLI ergonomics for monorepo-style layouts;
  pure `config::resolve_project_path` + clap value parser on every
  `--project` arg (unit test `resolve_project_path_accepts_file_or_directory`,
  CLI tests `project_flag_accepts_workspace_directory` /
  `project_directory_without_config_fails_cleanly`) (2026-12-13)
- [x] `doctor` warning when `[model] model` is empty or an obvious
      placeholder (empty, stand-ins like `changeme`/`model`, or template
      leftovers like `your-…`/`replace-…`/`<…>`; the engine would reject
      every run at the first stage) — shared `lint_checks` warning with a
      fix hint, so `validate` gets it too; pure
      `placeholder_model_description` + doctor/validate tests
      (2026-12-13)
- [x] `serve` warning when `--site <dir>` can't actually serve the UI — missing
      dir, non-directory path, or a dir without `index.html` now logs a startup
      warning with a fix hint instead of silently 404ing every `/` request
      (pure `site_dir_warning` + unit test + subprocess test
      `serve_warns_on_unusable_site_dir`) (2026-12-13)
- [x] `doctor --engine-timeout <secs>` — configurable engine probe timeout
      (was a fixed 2s constant in `check_engine_reachability`); clap range
      1..=3600 validated at parse; new `doctor_with_engine_timeout` +
      `DEFAULT_ENGINE_TIMEOUT` (old `doctor` delegates); unit test
      `custom_engine_timeout_is_honored` and CLI tests
      `engine_timeout_flag_accepted_and_probed` /
      `engine_timeout_rejects_out_of_range_values` (2026-12-13)
- [x] `export --schema-only` — cheapest dump: just `schema_version` (+
      `generated_at`), reading no run/note/score data — a cheap db
      compatibility probe; conflicts with the section filters and the
      role/iteration/range flags; `write_export_out` helper extracted; CLI
      tests `export_schema_only_is_a_stamp_probe` + conflict pairs (2026-12-13)
- [x] `notes --markdown` — review-friendly Markdown digest of the note
      listing (`# Notes` heading, `## Iteration N` sections, one bullet per
      note, broadcasts as `-> team`, multi-line bodies flattened); pure
      `notes_markdown` helper; conflicts with `--json`; CLI tests
      `notes_markdown_renders_iteration_sections`,
      `notes_markdown_empty_lists_a_placeholder`,
      `notes_markdown_conflicts_with_json` (2026-12-13)
- [x] `show`/`show --json` `--since`/`--until` window filters — parity with
      the `runs`/`notes`/`scores` listings (inclusive bounds; inverted window
      matches nothing); window-only JSON narrowing filters every body
      section; `cmd_show` refactored to a `ShowArgs` bundle + pure
      `window_match`/`iter_match_u32`/`rec_window` helpers; CLI test
      `show_since_until_bound_the_iteration_window` (2026-12-13)
- [x] `doctor`/`validate` `--json` reports the resolved `project` path (a
      `--project` directory input resolves to the `project.toml` inside it)
      so CI logs show exactly what was checked; `report_checks` takes the
      project path; CLI test `json_report_names_the_resolved_project_path`
      (2026-12-13)
- [x] README exit-code table — one place documenting which commands exit
      non-zero and when (`--strict` gating, db integrity failures, config
      flag conflicts, `run` stage failures stay exit 0) (2026-12-13)
- [x] `--quiet` global flag — suppress info-level CLI log output (warnings
      and errors still print; explicit `RUST_LOG` still wins) for CI usage;
      subprocess tests `serve_quiet_suppresses_info_logs` /
      `serve_quiet_still_warns` (2026-12-13)
- [x] `doctor` check: warn when the db directory is not writable (a run
      would burn engine time and fail at the first commit) — best-effort
      temp-file probe in the deepest existing ancestor of the db path
      (`db_dir_writable_check`), warning carries a fix hint; unit tests
      `db_dir_not_writable_warns_with_hint` / `writable_db_dir_is_silent`
      (2026-12-13)
- [x] `doctor` check: warn when `orchestra.db` (or its `-wal`/`-shm` files)
      are tracked by git in the workspace — machine state shouldn't be
      committed (`git_tracked_db_files`, best-effort: silent outside a git
      repo; warning carries a `git rm --cached` + `.gitignore` fix hint);
      unit tests `git_tracked_db_files_warns` /
      `non_git_workspace_is_silent_about_tracked_db` (2026-12-13)
- [x] `notes --markdown --out <file>` — write the Markdown digest to a file
      (missing parent dirs created via `write_export_out`) instead of stdout;
      `--out` requires `--markdown` (clap `requires`); CLI tests
      `notes_markdown_out_writes_to_file` / `notes_out_requires_markdown`
      (2026-12-13)
- [x] `serve --token-file` warns when the token file is world-readable —
      loose permissions leak the control token; pure `token_file_mode_warning`
      (any "other" permission bit set; unix-only, best-effort) with a
      `chmod 600` fix hint logged at startup; unit test
      `world_readable_token_file_warns` (2026-12-13)
- [x] `doctor` check: warn when `[snapshot] git = true` but the workspace is
      not a git repo — per-iteration snapshots would silently no-op
      (`snapshot_git_check`, mirrors the pipeline's `workspace/.git`
      detection; warning carries a `git init` / `git = false` fix hint);
      unit tests `snapshot_git_without_repo_warns_with_hint` /
      `snapshot_git_disabled_is_silent` (2026-12-13)
- [x] `notes --json --out <file>` — file output for the JSON listing (incl.
      `--total` shape) via the shared `write_export_out` helper; `--out`
      now accepts `--json` or `--markdown` (rejected without either); CLI
      tests `notes_json_out_writes_file` / `notes_json_out_total_wraps_items`
      (2026-12-13)
- [x] `serve --pid-file <path>` — write the process PID after binding (like
      `--port-file`, for init scripts), removed again on shutdown;
      `write_pid_file` unit test + subprocess test
      `serve_pid_file_records_pid_and_removed_on_shutdown` (2026-12-13)
- [x] `doctor` check: warn when `[maintenance] auto_vacuum_mb` is set but the
      db file doesn't exist yet (post-run vacuum has nothing to do; stale or
      mistyped config), with a fix hint; unit tests
      `auto_vacuum_without_db_warns_with_hint` /
      `fresh_project_without_maintenance_config_is_silent` (2026-12-13)

- [x] `db prune` guard: a cutoff reaching the `state` table's `iteration`
  anchor is refused without `--force` (new `Db::state_iteration`; `--force`
  rejected for non-prune actions); CLI test
  `prune_below_state_anchor_requires_force` (2026-12-13)
- [x] `notes --stats` — per-recipient note counts + newest-note iteration
  (pure `notes_stats` helper, most-notes-first; ignores pagination, honors
  the other filters; conflicts with `--json`/`--markdown`); CLI tests
  `notes_stats_counts_per_recipient` / `notes_stats_conflicts_with_json`
  (2026-12-13)
- [x] `run --print-config` — dump the fully resolved config (env/CLI
  overrides applied) as TOML with secrets redacted (`api_key` skipped at the
  serde level) and env-source comments; conflicts with `--dry-run`; CLI tests
  `print_config_dump_resolved_toml_with_redacted_secrets` /
  `print_config_honors_base_url_override_and_env_comments` /
  `print_config_conflicts_with_dry_run` (2026-12-13)
- [x] API `HEAD` support on `/health` for lightweight liveness probes
  (`health_head`, same status as GET without a body); serve_api test
  extended (2026-12-13)
- [x] `notes --stats --json` — machine-readable stats output
  (`{"stats": [{"to", "count", "newest_iteration"}]}`); `--stats` now only
  conflicts with `--markdown`, and the JSON stats honor `--out` via
  `write_export_out`; tests `notes_stats_json_reports_per_recipient_counts` /
  `notes_stats_conflicts_with_markdown` (2026-12-13)
- [x] API HEAD support on the read-only listings (`/runs`, `/notes`,
  `/scores`) for load-balancer probes (`list_head`, body-less 200 like
  `health_head`); api.rs unit test `head_on_listings_is_a_body_less_probe`
  (2026-12-13)
- [x] `db prune --json` reports the anchor guard inputs (`state_iteration`,
  `forced`) on both dry-run and real prunes; cli_db tests extended
  (`prune_json_reports_machine_readable_result`,
  `prune_below_state_anchor_requires_force`) (2026-12-13)
- [x] `run --print-config` round-trip test — the dumped TOML written back as
  a project.toml dumps to an identical body (fixed point, so the dump always
  re-parses); test `print_config_round_trips_through_parse_validated`
  (2026-12-13)
- [x] `scores --stats` — per-role digest (latest/best/average score + count,
  most-scored role first; pagination ignored; `--stats --json` emits
  `{"stats": [{"role", "latest_score", "best_score", "average_score",
  "count"}]}`; conflicts with `--total`) via pure `scores_stats` helper;
  CLI tests `scores_stats_reports_per_role_digest` /
  `scores_stats_json_reports_machine_readable_digest` /
  `scores_stats_honors_filters_and_conflicts_with_total` (2026-12-13)
- [x] `doctor` check: warn when `[retry] attempts` is below 1 — the pipeline
  clamps to 1 (`.max(1)`), so a 0 is a typo that silently disables engine
  retries; warning carries a fix hint, shared with `validate` via
  `lint_checks`; unit tests `retry_zero_attempts_warns_with_hint` /
  `retry_attempts_positive_is_silent` (2026-12-13)
- [x] `doctor` check: warn when two variants of the same role have
  byte-identical content (likely copy-paste; the variants stop being a real
  choice) — `duplicate_variant_files` in doctor.rs (chain roles only,
  blank files left to the blank check), warning carries a fix hint; unit
  tests `duplicate_variant_files_warn_with_hint`,
  `distinct_and_blank_variants_are_not_reported_as_duplicates`,
  `duplicate_variants_of_role_outside_chain_are_not_reported` (2026-12-13)

- [x] `doctor` check: warn when `[context] note_ttl_iterations` is 0 — every
  note goes stale immediately, so prompts would silently drop all notes
  (likely typo, like the `[retry] attempts` guard); warning carries a fix
  hint, shared with `validate` via `lint_checks`; unit tests
  `note_ttl_zero_warns_with_hint` / `note_ttl_positive_is_silent` (2026-12-13)
- [x] `doctor` check: warn when the config pins a `root` path that doesn't
  exist (db/workspace lookups would silently create it somewhere
  surprising); warning carries a fix hint; unit tests
  `missing_root_dir_warns_with_hint` / `existing_root_dir_is_silent` (2026-12-13)
- [x] `scores --markdown` — Markdown digest of the score listing, mirroring
  `notes --markdown` (heading, `## Iteration N` sections, one bullet per
  score); conflicts with `--json`/`--stats`; pure `scores_markdown` helper;
  CLI tests `scores_markdown_renders_iteration_sections` /
  `scores_markdown_empty_lists_a_placeholder` /
  `scores_markdown_conflicts_with_json_and_stats` (2026-12-13)

- [x] `runs --markdown` — Markdown digest of the runs listing, mirroring
  the notes/scores digests (`# Runs` heading, `## Iteration N` sections,
  one bullet per run with status/variant and summary-or-error, `--tokens`
  adds per-run usage + a total line); conflicts with `--json`; pure
  `run_bullet`/`runs_markdown` helpers (note/score bullets extracted for
  reuse); CLI tests `runs_markdown_renders_iteration_sections` /
  `runs_markdown_tokens_appends_usage_and_total` /
  `runs_markdown_empty_lists_a_placeholder` /
  `runs_markdown_conflicts_with_json` (2026-12-13)
- [x] `runs --stats` — per-role run digest (run count, failures, prompt/
  completion token totals, newest iteration; most-runs-first), completing
  the `--stats` family with `notes`/`scores`; ignores pagination, honors
  the other filters; `--stats --json` emits `{"stats": [{"role", "runs",
  "failed", "prompt_tokens", "completion_tokens", "latest_iteration"}]}`;
  conflicts with `--total`/`--markdown`; pure `runs_stats` helper; CLI
  tests `runs_stats_reports_per_role_digest` /
  `runs_stats_json_reports_machine_readable_digest` /
  `runs_stats_honors_filters_and_conflicts_with_total` (2026-12-13)
- [x] `show --markdown` — Markdown digest of the `show` overview
  (`# Overview` + `## Runs`/`## Notes`/`## Scores` sections with the
  role/iteration/window-filtered entries as the same bullets as the
  per-listing digests, placeholders for empty sections); `--tokens` adds
  per-run usage + a total line; conflicts with `--json`; pure
  `show_markdown` helper; CLI tests `show_markdown_renders_sections` /
  `show_markdown_honors_role_filter_with_placeholders` /
  `show_markdown_tokens_appends_usage_and_total` /
  `show_markdown_conflicts_with_json` (2026-12-13)

- [x] `run --dry-run --json` — machine-readable resolved plan (model with
  `api_key_set` boolean instead of the secret, env-override descriptions,
  chain stages with per-role variant/node/temp/max_tokens, nodes, context
  budget, retry, agents on disk, warnings) for CI/automation; `run --json`
  without `--dry-run` is rejected; pure `dry_run_plan_json` helper; CLI
  tests `dry_run_json_emits_resolved_plan_with_redacted_secrets` /
  `dry_run_json_lists_agents_on_disk_and_warnings` /
  `dry_run_json_requires_dry_run` (2026-12-13)
- [x] `show --summary` — one-line per-section counts (runs ok/fail, notes,
  scores) with the role/iteration/window filters applied, for a quick
  health glance; conflicts with `--json`/`--markdown`; pure
  `show_summary` helper; CLI tests `show_summary_counts_sections` /
  `show_summary_honors_role_filter` /
  `show_summary_conflicts_with_json_and_markdown` (2026-12-13)
- [x] `/health` reports `db_file_bytes` — best-effort db file size (0 when
  no workspace is known) so monitoring dashboards can watch db growth
  without a separate stats call; api unit test + serve_api subprocess test
  extended (2026-12-13)

- [x] `export --include-state` — add the `state` key/value pairs (sorted, via
  new `Db::state_pairs`) to the dump; `export --state-only` keeps just the
  `state` section plus stamps (conflicts with the section filters and the
  role/iteration/range flags); `GET /export?include_state=`/`?state_only=`
  API parity; db unit tests `state_pairs_lists_state_sorted_by_key`, CLI
  tests `export_include_state_adds_the_state_section` /
  `export_state_only_keeps_just_state_and_stamps` /
  `export_state_flags_reject_conflicting_combinations`, api test
  `export_state_filters_mirror_cli` (2026-12-13)
- [x] `db backup` — consistent copy of the db to `--out <path>` via the
  SQLite online backup API (`Db::backup_to`, rusqlite `backup` feature) for
  safe archiving before maintenance; `--out` required for backup and
  rejected for the other actions; CLI tests
  `backup_copies_db_contents_to_a_new_file` /
  `backup_requires_out_and_out_is_backup_only` (2026-12-13)
- [x] `serve --cors <origin>` — opt-in `Access-Control-Allow-Origin` on every
  response plus a direct OPTIONS preflight answer (allow-methods/headers),
  for a separately-hosted UI without a proxy; default-off (no headers when
  unset); `api::serve` parameter bundle (`ServeOpts`/`serve_opts`) for the
  growing serve surface; serve_api tests
  `serve_cors_flag_sets_allow_origin_headers` /
  `serve_without_cors_sends_no_allow_origin` (2026-12-13)
- [x] `serve --cors` preflight carries `Access-Control-Max-Age: 600` so the
  browser caches the preflight answer (regular responses stay hint-free);
  serve_api test extended (2026-12-13)
- [x] API `/scores?stats=true` — machine-readable per-role score digest
  (`{"stats": [{"role", "latest_score", "best_score", "average_score",
  "count"}]}`, pagination ignored, other filters honored), parity with the
  CLI `scores --stats --json`; digest helper moved to `db::scores_stats`
  (shared CLI+API); api test extended (2026-12-13)
- [x] `db backup` creates missing parent directories for `--out` (parity with
  `export --out`; a backup into a fresh archive dir no longer fails with a
  raw io error); CLI test `backup_creates_missing_parent_dirs_for_out`
  (2026-12-13)
- [x] `db backup --json` — machine-readable `{src, dest, bytes}` result for
  cron jobs (parity with `db maintain --json`; `--json` now accepted for
  backup, still rejected for the other actions); CLI test
  `backup_json_reports_machine_readable_result` (2026-12-13)

## Deferred (by design)

- [ ] **IaC / multi-machine bootstrapping** — XCP-NG/Coolify-style recipe
      layer; explicitly out of scope per ARCHITECTURE.md. Remote-node config
      now exists, so this can layer on later without rework. Start only when
      real second hardware is available.

## New ideas (not committed)

- [ ] `db restore <file>` — restore a `db backup` copy back over the
      project db (refuse without `--force` when a run is anchored); the
      backup half exists, the restore half does not.
- [ ] `export --label <text>` — filter the dumped runs by experiment label
      (`/runs` already has `?label=`, export does not).
- [ ] `notes --mark-read` polling e2e — a test that cycles
      `notes --unread --json` → `notes --mark-read` against a seeded db.
