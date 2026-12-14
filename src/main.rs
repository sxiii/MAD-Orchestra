//! MAD-Orchestra CLI.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "mad-orchestra",
    version,
    about = "Sequential multi-agent orchestrator"
)]
struct Cli {
    /// Suppress info-level log output (warnings and errors only); handy for
    /// CI where the info chatter is noise.
    #[arg(long, global = true)]
    quiet: bool,

    #[command(subcommand)]
    command: Command,
}

/// Clap value parser for `--project`: a `project.toml` path or a workspace
/// directory (resolved to the `project.toml` inside it).
fn project_path_arg(value: &str) -> Result<PathBuf, String> {
    Ok(mad_orchestra::config::resolve_project_path(Path::new(
        value,
    )))
}

/// Maintenance actions for the `db` subcommand.
#[derive(clap::ValueEnum, Clone, Copy, PartialEq, Eq)]
enum DbAction {
    /// Rebuild the database file to reclaim free pages (`VACUUM`).
    Vacuum,
    /// Check database file health (`PRAGMA integrity_check`).
    IntegrityCheck,
    /// Show the database file size and per-table row counts.
    Stats,
    /// Refresh SQLite's query-planner statistics (`ANALYZE`).
    Analyze,
    /// Full cleanup bundle: integrity check, VACUUM, ANALYZE, then a stats
    /// summary.
    Maintain,
    /// Drop runs/notes/scores from iterations older than `--older-than <n>`
    /// (keeps iteration `n` and newer).
    Prune,
    /// Consistent offline copy to `--out <path>` via SQLite's online backup
    /// API — for safe archiving before maintenance (`--json` for a
    /// machine-readable `{src, dest, bytes}` result).
    Backup,
}

// Listing sort orders live in `mad_orchestra::db` (shared with the
// `?sort=` API params); re-exported here for the clap arg definitions.
use mad_orchestra::db::{NoteSort, RunSort, ScoreSort};

#[derive(Subcommand)]
enum Command {
    /// Run the chain for the given project.
    Run {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Override model base URL (e.g. http://127.0.0.1:8080/v1).
        #[arg(long)]
        base_url: Option<String>,
        /// Print the resolved chain, agents, variants, and nodes without
        /// touching the engine or database, then exit.
        #[arg(long)]
        dry_run: bool,
        /// Print the fully resolved config (env overrides applied, secrets
        /// redacted) as TOML and exit, for debugging env/monorepo setups.
        #[arg(long, conflicts_with = "dry_run")]
        print_config: bool,
        /// Also print the newest stored notes addressed to each chain role
        /// (requires `--dry-run`), to sanity-check note routing without
        /// engine calls.
        #[arg(long, requires = "dry_run")]
        print_notes: bool,
        /// Run at most N iterations (caps `chain.iterations`).
        #[arg(long)]
        max_iterations: Option<u32>,
        /// Read the `chain.iterations` override from this file (a single
        /// number) — env-var/file parity for CI matrix jobs that generate
        /// configs; `--max-iterations` still caps the result.
        #[arg(long, value_name = "FILE")]
        iterations_file: Option<PathBuf>,
        /// Execute exactly this one iteration (re-run debugging): the chain
        /// is not rewound or replayed; the iteration's skip flags and state
        /// anchor still apply. Must be >= 1.
        #[arg(long, value_name = "N", conflicts_with = "dry_run")]
        only_iteration: Option<u32>,
        /// Halt the pipeline on the first failed stage (debugging aid).
        #[arg(long)]
        stop_on_error: bool,
        /// Per-stage wall-clock budget in seconds: a stage whose engine call
        /// exceeds it is recorded as a failed run (error kind `timeout`)
        /// instead of hanging the whole chain (not retried).
        #[arg(long, value_name = "SECONDS")]
        stage_timeout: Option<u64>,
        /// Halt the chain once any single role has failed this many
        /// consecutive stages (crash-loop guard beyond `--stop-on-error`;
        /// a success resets that role's streak).
        #[arg(long, value_name = "N")]
        stop_after_failures: Option<usize>,
        /// One-off variant override `role=variant` (repeatable): selects a
        /// different variant file for that role without editing project.toml
        /// (quick experiments; errors when the role or variant is unknown).
        #[arg(long, value_name = "ROLE=VARIANT")]
        variant: Vec<String>,
        /// Abort the chain once total wall-clock exceeds this budget in
        /// minutes (CI guard; the current stage finishes and committed
        /// state is kept).
        #[arg(long, value_name = "MINUTES")]
        max_runtime: Option<u64>,
        /// Exit with code 2 when any stage failed (CI gating; the run itself
        /// still completes and commits).
        #[arg(long)]
        exit_code_on_failure: bool,
        /// After the run, exit with code 3 when the newest score of any role
        /// is below this threshold (CI quality gate on run artifacts; the
        /// run itself still completes and commits — no scores means the gate
        /// passes with a warning).
        #[arg(long, value_name = "SCORE")]
        min_score: Option<f64>,
        /// Disable `[snapshot]` git commits for this run (one-off override,
        /// e.g. experimental iterations).
        #[arg(long)]
        no_snapshot: bool,
        /// Print per-stage latency and tokens/sec benchmark rows after the run.
        #[arg(long)]
        benchmark: bool,
        /// Structured JSON log output instead of the human-readable format.
        #[arg(long)]
        json_logs: bool,
        /// Emit the resolved dry-run plan as JSON (requires `--dry-run`)
        /// instead of the human-readable dump — for CI/automation.
        #[arg(long)]
        json: bool,
        /// Write the pipeline report (iterations run, stage ok/failed/skipped
        /// counts, per-stage benchmark rows) as JSON to this file after the
        /// run — a CI artifact (missing parent directories are created).
        /// `-` writes it to stdout instead, so it can pipe into `jq`.
        #[arg(long, value_name = "FILE")]
        json_summary: Option<PathBuf>,
        /// Write every constructed agent prompt (system + user) to files in
        /// this directory before sending it to the engine — debugging prompt
        /// assembly without touching the engine; pairs with `--dry-run`,
        /// which shows resolution only.
        #[arg(long, value_name = "DIR")]
        dump_prompts: Option<PathBuf>,
        /// Inject the file's contents as a broadcast operator note (author
        /// `operator`, iteration 0) before the chain starts — human-in-the-loop
        /// steering without editing agent files; the note reaches every role's
        /// context like any other team note.
        #[arg(long, value_name = "FILE", conflicts_with = "dry_run")]
        notes_file: Option<PathBuf>,
        /// Tag every run of this invocation with an experiment label — cheap
        /// A/B bookkeeping across experiments; `runs --label <text>` filters
        /// on it afterwards.
        #[arg(long, value_name = "TEXT", conflicts_with = "dry_run")]
        label: Option<String>,
        /// Continue the chain from the last committed iteration (the `state`
        /// anchor) instead of restarting at 1 — crashed-run recovery without
        /// a full replay. A missing anchor runs the full chain; an anchor at
        /// or beyond the resolved chain runs nothing.
        #[arg(long, conflicts_with = "only_iteration")]
        resume: bool,
        /// Tee the pipeline's lifecycle event stream (iteration/stage
        /// start/finish, one JSON object per line with its sequence id) to
        /// this file for post-hoc stage-timing analysis without a live SSE
        /// subscriber; `-` writes to stdout.
        #[arg(long, value_name = "FILE")]
        json_events: Option<PathBuf>,
        /// Stop the chain gracefully when this sentinel file exists (checked
        /// at stage/iteration boundaries, committed state kept) — a stop
        /// mechanism where signals are awkward (containers, remote hosts);
        /// `touch` the file to request the stop, remove it to cancel.
        #[arg(long, value_name = "PATH", conflicts_with = "dry_run")]
        stop_file: Option<PathBuf>,
        /// Print a liveness line to stderr every N seconds while the chain
        /// runs (current iteration, stage, and elapsed) — a watchdog trail
        /// for cron/systemd logs of long chains; `0` disables (default off).
        #[arg(long, value_name = "SECONDS", conflicts_with = "dry_run")]
        heartbeat: Option<u64>,
    },
    /// Scaffold an agents/ directory and project.toml template.
    Init {
        /// Target directory.
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Overwrite existing `AGENT.md`, variant stubs, and `project.toml`
        /// template files instead of skipping them (re-scaffold after a
        /// template update; custom files are never touched).
        #[arg(long)]
        force: bool,
        /// Scaffold only these roles (comma-separated, e.g.
        /// `developer,tester`) instead of the full default set: just their
        /// `agents/` dirs and a `project.toml` chain of exactly those roles
        /// — for minimal single-role experiments.
        #[arg(long, value_name = "ROLES", value_delimiter = ',')]
        roles: Vec<String>,
    },
    /// Print runs, notes, and scores from the project database.
    Show {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Append per-run token usage (prompt/completion) and a total line.
        #[arg(long)]
        tokens: bool,
        /// Emit JSON (runs/notes/scores/token_totals, same shape as `export`)
        /// instead of the human-readable overview.
        #[arg(long)]
        json: bool,
        /// Render the overview as a Markdown digest (`## Runs`/`## Notes`/
        /// `## Scores` sections with the filtered entries as bullets);
        /// conflicts with `--json`.
        #[arg(long, conflicts_with = "json")]
        markdown: bool,
        /// Print only per-section counts (runs ok/fail, notes, scores)
        /// instead of listing rows — a quick health glance. With `--json`
        /// the counts come out as `{"runs_ok", "runs_failed", "notes",
        /// "scores"}` for CI probes; conflicts with `--markdown`.
        #[arg(long, conflicts_with = "markdown")]
        summary: bool,
        /// Print the per-section counts plus a per-recipient note summary
        /// (who is talking to whom, mirroring `notes --stats`); conflicts
        /// with `--json`/`--markdown`/`--summary`.
        #[arg(long, conflicts_with_all = ["json", "markdown", "summary"])]
        stats: bool,
        /// Only runs/notes/scores of this role (notes: authored or addressed).
        #[arg(long)]
        role: Option<String>,
        /// Only entries from this iteration.
        #[arg(long)]
        iteration: Option<u32>,
        /// Cumulative window: entries from this iteration onward.
        #[arg(long)]
        since: Option<u32>,
        /// Inclusive upper bound: entries up to this iteration. Pairs with
        /// `--since` for a range window; an inverted window matches nothing.
        #[arg(long)]
        until: Option<u32>,
        /// Side-by-side digest of two iterations `ITER_A ITER_B` (run/note
        /// counts, token totals, per-role score deltas, per-role ok/FAIL
        /// status) — a review aid after multi-iteration runs; `--json`
        /// emits the same comparison machine-readably. Conflicts with the
        /// other filters and render modes.
        #[arg(
            long,
            value_names = ["ITER_A", "ITER_B"],
            num_args = 2,
            conflicts_with_all = [
                "role",
                "iteration",
                "since",
                "until",
                "markdown",
                "summary",
                "stats"
            ]
        )]
        compare: Vec<u32>,
        /// Write the `--json` or `--markdown` output to this file (missing
        /// parent directories are created) instead of stdout — parity with
        /// `notes --out`; requires `--json` or `--markdown`.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// List notes from the project database (read-only).
    Notes {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Only notes addressed to this role (broadcasts included).
        #[arg(long)]
        to: Option<String>,
        /// Only notes written by this role.
        #[arg(long)]
        from: Option<String>,
        /// Only notes from this iteration.
        #[arg(long)]
        iteration: Option<u32>,
        /// Cumulative window: notes from this iteration onward.
        #[arg(long)]
        since: Option<u32>,
        /// Inclusive upper bound: notes up to this iteration. Pairs with
        /// `--since` for a range window; an inverted window matches nothing.
        #[arg(long)]
        until: Option<u32>,
        /// Case-insensitive substring of the note body or recipient role.
        #[arg(long)]
        search: Option<String>,
        /// Only notes added after the read marker (see `--mark-read`);
        /// without a marker yet, every note matches.
        #[arg(long)]
        unread: bool,
        /// Advance the read marker to the newest note id and exit (pollers
        /// call this after processing `--unread` output; the marker lives in
        /// the db state table so callers need not remember the last id).
        #[arg(long, conflicts_with_all = ["stats", "markdown"])]
        mark_read: bool,
        /// Sort order for the listing (applied after `--limit`/`--offset`).
        #[arg(long, value_enum, default_value = "id")]
        sort: NoteSort,
        /// Keep only the newest N matches.
        #[arg(long)]
        limit: Option<usize>,
        /// Skip the newest N matches before `--limit` applies (pagination).
        #[arg(long)]
        offset: Option<usize>,
        /// Emit JSON instead of the human-readable listing.
        #[arg(long)]
        json: bool,
        /// JSON output as `{"total": N, "items": [...]}` — the unpaginated
        /// match count for paging consumers.
        #[arg(long)]
        total: bool,
        /// Render the listing as a Markdown digest (grouped by iteration)
        /// instead of the plain-text lines; conflicts with `--json`.
        #[arg(long, conflicts_with = "json")]
        markdown: bool,
        /// Summarize instead of listing: per-recipient note counts and the
        /// newest note's iteration (a "who is talking to whom" digest);
        /// conflicts with `--markdown`, and `--json` emits the stats as a
        /// machine-readable object instead of the text digest.
        #[arg(long, conflicts_with = "markdown")]
        stats: bool,
        /// Write the `--markdown` digest or `--json` output to this file
        /// (missing parent directories are created) instead of stdout;
        /// requires `--markdown` or `--json`.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// List runs from the project database (read-only).
    Runs {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Only runs of this role.
        #[arg(long)]
        role: Option<String>,
        /// Only runs from this iteration.
        #[arg(long)]
        iteration: Option<u32>,
        /// Only failed runs (terminal failures only; use `--ever-failed` to
        /// also include retries that eventually succeeded).
        #[arg(long)]
        failed: bool,
        /// Include every run that ever failed: terminal failures plus runs
        /// that succeeded after an earlier failure of the same
        /// (iteration, role) — retries that eventually succeeded.
        #[arg(long)]
        ever_failed: bool,
        /// Cumulative window: runs from this iteration onward.
        #[arg(long)]
        since: Option<u32>,
        /// Inclusive upper bound: runs up to this iteration. Pairs with
        /// `--since` for a range window; an inverted window matches nothing.
        #[arg(long)]
        until: Option<u32>,
        /// Sort order for the listing (applied after `--limit`/`--offset`).
        #[arg(long, value_enum, default_value = "id")]
        sort: RunSort,
        /// Case-insensitive substring of the run summary or error message.
        #[arg(long)]
        search: Option<String>,
        /// Keep only failed runs whose error message contains this
        /// case-insensitive substring (error-only; complements `--search`,
        /// which also matches summaries).
        #[arg(long, value_name = "SUBSTR")]
        failed_with_reason: Option<String>,
        /// Keep only failed runs whose error-kind slug is this one
        /// (`timeout`, `output`, or `engine`) — pairs with the per-run
        /// `error_kind` field so CI can pull one failure mode directly.
        #[arg(long, value_name = "SLUG")]
        error_kind: Option<String>,
        /// Keep only runs whose total token usage (prompt + completion)
        /// exceeds this bound (SQL-side, strictly greater).
        #[arg(long, value_name = "N")]
        tokens_gt: Option<u64>,
        /// Keep only runs whose total token usage is below this bound
        /// (SQL-side, strictly less); pairs with `--tokens-gt` for a range.
        #[arg(long, value_name = "N")]
        tokens_lt: Option<u64>,
        /// Keep only runs recorded at least this many wall-clock minutes
        /// ago (SQL-side age gate; rows without a timestamp are dropped).
        #[arg(long, value_name = "MINUTES")]
        older_than: Option<u64>,
        /// Keep only runs carrying this exact experiment label
        /// (`run --label <text>` bookkeeping; exact match).
        #[arg(long, value_name = "TEXT")]
        label: Option<String>,
        /// Print a one-shot digest of the newest failed run (id, iteration,
        /// role, error, `error_kind`) and exit — a CI alerting hook;
        /// conflicts with the other render modes and pagination.
        #[arg(long, conflicts_with_all = ["markdown", "total", "stats", "limit", "offset"])]
        last_failure: bool,
        /// Keep only the newest N matches.
        #[arg(long)]
        limit: Option<usize>,
        /// Skip the newest N matches before `--limit` applies (pagination).
        #[arg(long)]
        offset: Option<usize>,
        /// Emit JSON instead of the human-readable listing.
        #[arg(long)]
        json: bool,
        /// JSON output as `{"total": N, "items": [...]}` — the unpaginated
        /// match count for paging consumers.
        #[arg(long)]
        total: bool,
        /// Append per-run token usage (prompt/completion) to each line.
        #[arg(long)]
        tokens: bool,
        /// Render the listing as a Markdown digest (iteration sections, one
        /// bullet per run with status), mirroring `notes --markdown`;
        /// conflicts with `--json`.
        #[arg(long, conflicts_with = "json")]
        markdown: bool,
        /// Per-role digest (run count, failures, token totals, newest
        /// iteration; ignores `--limit`/`--offset`, mirrors `notes --stats`
        /// and `scores --stats`); `--json` emits the stats as a
        /// machine-readable object instead of the text digest.
        #[arg(long, conflicts_with_all = ["markdown", "total"])]
        stats: bool,
        /// Write the `--json` (or `--markdown`) output to this file (missing
        /// parent directories are created) instead of stdout — parity with
        /// `notes --out`; requires `--json` or `--markdown`.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// List scores from the project database (read-only).
    Scores {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Only scores of this role.
        #[arg(long)]
        role: Option<String>,
        /// Only scores from this iteration.
        #[arg(long)]
        iteration: Option<u32>,
        /// Cumulative window: keep scores from this iteration onward.
        #[arg(long)]
        since: Option<u32>,
        /// Inclusive upper bound: keep scores up to this iteration (`--since`
        /// for a range window; an inverted window matches nothing).
        #[arg(long)]
        until: Option<u32>,
        /// Case-insensitive substring of the role name.
        #[arg(long)]
        search: Option<String>,
        /// Keep only scores with a value >= this bound (SQL-side, inclusive).
        #[arg(long, value_name = "N")]
        min: Option<f64>,
        /// Keep only scores with a value <= this bound (SQL-side, inclusive);
        /// pairs with `--min` for a range; an inverted range matches nothing.
        #[arg(long, value_name = "N")]
        max: Option<f64>,
        /// Sort order for the listing (applied after `--limit`/`--offset`).
        #[arg(long, value_enum, default_value = "id")]
        sort: ScoreSort,
        /// Keep only the newest N matches.
        #[arg(long)]
        limit: Option<usize>,
        /// Skip the newest N matches before `--limit` applies (pagination).
        #[arg(long)]
        offset: Option<usize>,
        /// Emit JSON instead of the human-readable listing.
        #[arg(long)]
        json: bool,
        /// JSON output as `{"total": N, "items": [...]}` — the unpaginated
        /// match count for paging consumers.
        #[arg(long)]
        total: bool,
        /// Markdown digest (iteration sections, one bullet per score,
        /// mirroring `notes --markdown`).
        #[arg(long, conflicts_with_all = ["json", "stats"])]
        markdown: bool,
        /// Per-role digest: latest/best/average score and the iteration
        /// count (ignores `--limit`/`--offset`, mirrors `notes --stats`).
        #[arg(long, conflicts_with = "total")]
        stats: bool,
        /// Write the `--json` (or `--markdown`) output to this file (missing
        /// parent directories are created) instead of stdout — parity with
        /// `notes --out`; requires `--json` or `--markdown`.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
    },
    /// Dump runs, notes, and scores as JSON (for external tooling).
    Export {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Pretty-printed JSON (the default).
        #[arg(long, conflicts_with = "compact")]
        pretty: bool,
        /// Single-line JSON.
        #[arg(long, conflicts_with = "pretty")]
        compact: bool,
        /// Human-readable Markdown digest (pipeline/runs/notes/scores/token
        /// sections) instead of JSON — respects the same section filters,
        /// ranges, and field projections.
        #[arg(long, conflicts_with_all = ["pretty", "compact"])]
        markdown: bool,
        /// Write the JSON to this file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Narrow the dump to one agent role (runs, authored notes, scores,
        /// token totals).
        #[arg(long)]
        role: Option<String>,
        /// Narrow the dump to one iteration (runs, notes, scores, token
        /// totals); conflicts with `--role`.
        #[arg(long, conflicts_with = "role")]
        iteration: Option<u32>,
        /// Cumulative dump from this iteration onward (`iteration >= N`);
        /// generalizes `--iteration`, conflicts with `--role`/`--iteration`.
        #[arg(long, conflicts_with_all = ["role", "iteration"])]
        since: Option<u32>,
        /// Inclusive upper bound for the dump (`iteration <= N`); pairs with
        /// `--since` for range dumps (`--since a --until b`) or caps a dump
        /// from the start (`--until b`); conflicts with `--role`/`--iteration`.
        #[arg(long, conflicts_with_all = ["role", "iteration"])]
        until: Option<u32>,
        /// Skip runs/notes/scores bodies; dump just `token_totals` (fast cost
        /// audit on large dbs).
        #[arg(long, conflicts_with_all = ["notes_only", "runs_only", "scores_only"])]
        tokens_only: bool,
        /// Dump just the `notes` section (drops runs and scores); conflicts
        /// with `--tokens-only`, `--runs-only`, and `--scores-only`.
        #[arg(long, conflicts_with_all = ["tokens_only", "runs_only", "scores_only"])]
        notes_only: bool,
        /// Dump just the `runs` section (drops notes and scores); conflicts
        /// with `--tokens-only`, `--notes-only`, and `--scores-only`.
        #[arg(long, conflicts_with_all = ["tokens_only", "notes_only", "scores_only"])]
        runs_only: bool,
        /// Keep only failed runs in the `runs` section (terminal failures;
        /// notes/scores/token totals are untouched) — CLI parity for the
        /// triage query CI does with jq today.
        #[arg(long)]
        failed_only: bool,
        /// Comma-separated list of run fields to keep in the `runs` section
        /// (e.g. `id,iteration,role,ok`) — smaller CI archives; unknown
        /// fields are rejected up front, other sections are untouched.
        #[arg(long, value_name = "CSV")]
        runs_fields: Option<String>,
        /// Comma-separated list of note fields to keep in the `notes` section
        /// (e.g. `id,iteration,from_role,to_role`) — the same projection as
        /// `--runs-fields` applied to notes; unknown fields are rejected up
        /// front, other sections are untouched.
        #[arg(long, value_name = "CSV")]
        notes_fields: Option<String>,
        /// Comma-separated list of score fields to keep in the `scores`
        /// section (e.g. `id,iteration,role,score`) — the same projection as
        /// `--runs-fields` applied to scores; unknown fields are rejected up
        /// front, other sections are untouched.
        #[arg(long, value_name = "CSV")]
        scores_fields: Option<String>,
        /// Dump just the `scores` section (drops runs and notes); conflicts
        /// with `--tokens-only`, `--notes-only`, and `--runs-only`.
        #[arg(long, conflicts_with_all = ["tokens_only", "notes_only", "runs_only"])]
        scores_only: bool,
        /// Dump only the `schema_version` stamp (plus `generated_at`) — a
        /// cheap db compatibility probe that reads no run/note/score data;
        /// conflicts with the section filters and the range flags.
        #[arg(long, conflicts_with_all = [
            "tokens_only", "notes_only", "runs_only", "scores_only",
            "role", "iteration", "since", "until",
        ])]
        schema_only: bool,
        /// Add the `state` key/value pairs to the dump; conflicts with the
        /// section filters and the schema-only probe.
        #[arg(long, conflicts_with_all = [
            "schema_only", "tokens_only", "notes_only", "runs_only", "scores_only",
        ])]
        include_state: bool,
        /// Dump only the `state` key/value pairs (plus the stamps); state is
        /// not per-iteration, so this conflicts with the section filters and
        /// the role/iteration/range narrowing flags.
        #[arg(long, conflicts_with_all = [
            "schema_only", "include_state", "tokens_only", "notes_only",
            "runs_only", "scores_only", "role", "iteration", "since", "until",
        ])]
        state_only: bool,
        /// Pin the `generated_at` stamp (RFC 3339 UTC, e.g.
        /// `2026-01-01T00:00:00Z`) instead of stamping the current time —
        /// makes repeated dumps byte-identical for golden-file/diffable
        /// exports.
        #[arg(long, value_name = "RFC3339")]
        generated_at: Option<String>,
    },
    /// Wipe the database and STATE.md for a fresh run (PLAN.md is kept).
    Reset {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Emit a machine-readable `{workspace, removed, kept}` result
        /// instead of the human-readable line.
        #[arg(long)]
        json: bool,
    },
    /// Maintain the project database: `vacuum` reclaims free pages,
    /// `integrity-check` runs SQLite's PRAGMA integrity_check, `stats` shows
    /// the db file size and per-table row counts, `analyze` refreshes the
    /// query planner statistics, `maintain` runs the full cleanup bundle
    /// (integrity check + vacuum + analyze, then a stats summary), and
    /// `prune --older-than <n>` / `prune --keep-latest <n>` drop old rows
    /// (`--dry-run` reports what it would drop without deleting; a prune
    /// below the `state` iteration anchor is refused without `--force`);
    /// `--json` emits a machine-readable object for every action.
    Db {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Maintenance action to perform.
        action: DbAction,
        /// Emit JSON instead of the human-readable output (every action).
        #[arg(long)]
        json: bool,
        /// Iteration cutoff for `prune` (one of the two cutoffs is required
        /// for it, both rejected elsewhere): delete runs/notes/scores with
        /// `iteration < N`, keeping `N` newer.
        #[arg(long, conflicts_with = "keep_latest")]
        older_than: Option<u32>,
        /// Keep the newest N iterations for `prune` (alternative to
        /// `--older-than`): delete runs/notes/scores older than the newest
        /// `N` iterations present in the db.
        #[arg(long)]
        keep_latest: Option<u32>,
        /// Report how many rows a `prune` would drop without deleting
        /// anything (`db prune` only).
        #[arg(long)]
        dry_run: bool,
        /// Allow a `prune` below the iteration recorded in `state` (the
        /// current-run anchor is protected by default; `db prune` only).
        /// When a prune deletes the anchored iteration, the stale `state`
        /// anchor is reset (reported as `state_reset` in `--json`).
        #[arg(long)]
        force: bool,
        /// Destination path for `backup` (required for `db backup`,
        /// rejected for every other action).
        #[arg(long)]
        out: Option<PathBuf>,
        /// Run `PRAGMA integrity_check` against the written backup copy and
        /// fail on a corrupt result (`db backup` only).
        #[arg(long)]
        verify: bool,
        /// Gzip the backup (`.gz` appended to `--out` when not already
        /// present) so rotated archives of large dbs stay cheap on disk
        /// (`db backup` only). `--verify` checks the SQLite copy before it
        /// is compressed; gzip's own CRC guards the archive on disk.
        #[arg(long)]
        compress: bool,
        /// After a `backup`, keep only the newest N files sharing the
        /// backup's filename prefix in its directory (`db backup` only) —
        /// an archive dir doesn't grow unbounded.
        #[arg(long, value_name = "N")]
        rotate: Option<u32>,
    },
    /// Validate project.toml only (parse + lint; no agents/, db, or engine).
    Validate {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Emit a machine-readable JSON check report.
        #[arg(long)]
        json: bool,
        /// Treat lint warnings as errors (non-zero exit) — CI gating.
        #[arg(long)]
        strict: bool,
        /// Write the `--json` report to this file (missing parent directories
        /// are created) instead of stdout — parity with `notes --out`;
        /// requires `--json`.
        #[arg(long, value_name = "FILE", requires = "json")]
        out: Option<PathBuf>,
    },
    /// Preflight a project: config validity, agent files, engine reachability.
    /// One-shot "is my project healthy?" snapshot: db row counts, newest
    /// runs and per-role scores, the STATE.md iteration stamp, and a
    /// best-effort engine reachability probe — the `doctor` + `db stats` +
    /// `show` chain in one command.
    Status {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Skip the engine reachability probe.
        #[arg(long)]
        no_engine: bool,
        /// Emit machine-readable JSON instead of the text summary.
        #[arg(long)]
        json: bool,
    },
    Doctor {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Skip the engine reachability probe.
        #[arg(long)]
        no_engine: bool,
        /// Skip the db checks (open/schema version, auto-vacuum hint,
        /// db-dir writability, git-tracked db files) — for config-only CI
        /// machines without a db.
        #[arg(long)]
        no_db: bool,
        /// Engine reachability probe timeout in seconds (default 2, max
        /// 3600) — raise it for slow or remote engines.
        #[arg(long, value_name = "SECS", default_value_t = mad_orchestra::doctor::DEFAULT_ENGINE_TIMEOUT.as_secs(), value_parser = clap::value_parser!(u64).range(1..=mad_orchestra::doctor::MAX_ENGINE_TIMEOUT_SECS))]
        engine_timeout: u64,
        /// Emit a machine-readable JSON check report.
        #[arg(long)]
        json: bool,
        /// Treat lint warnings as errors (non-zero exit) — CI gating.
        #[arg(long)]
        strict: bool,
        /// Write the `--json` report to this file (missing parent directories
        /// are created) instead of stdout — parity with `notes --out`;
        /// requires `--json`.
        #[arg(long, value_name = "FILE", requires = "json")]
        out: Option<PathBuf>,
    },
    /// Serve the read-only API (and a minimal embedded UI at `/`) over the
    /// project database. `--addr` is `host:port`; the default binds
    /// loopback only — use e.g. `0.0.0.0:7878` to expose on all interfaces.
    Serve {
        /// Path to project.toml, or a workspace directory containing one.
        #[arg(long, default_value = "project.toml", value_parser = project_path_arg, env = "MAD_PROJECT")]
        project: PathBuf,
        /// Bind address as `host:port` (default loopback-only).
        #[arg(long, default_value = "127.0.0.1:7878")]
        addr: String,
        /// Built UI site root (cargo-leptos output dir, e.g. ui/target/site);
        /// when given, `/` serves that site instead of the embedded page.
        #[arg(long)]
        site: Option<PathBuf>,
        /// Read the `/api/*` control token from this file (trimmed contents;
        /// takes precedence over the `MAD_UI_TOKEN` env var) so long tokens
        /// need not sit in the process environment.
        #[arg(long)]
        token_file: Option<PathBuf>,
        /// Structured JSON log output (incl. per-request logging) instead of
        /// the human-readable format — parity with `run --json-logs`.
        #[arg(long)]
        json_logs: bool,
        /// Also append the log stream to this file (in addition to stderr),
        /// for deployments without a journald-style log collector; the file
        /// (and its parent dir) is created on startup.
        #[arg(long, value_name = "PATH")]
        log_file: Option<PathBuf>,
        /// Write the actually-bound port to this file after binding — a
        /// robust way to discover the kernel-assigned port when `--addr`
        /// requests port 0, without scraping the log stream.
        #[arg(long)]
        port_file: Option<PathBuf>,
        /// Write the process PID to this file after binding (like
        /// `--port-file`, for init scripts); removed again on shutdown so a
        /// stale file can't outlive the process.
        #[arg(long)]
        pid_file: Option<PathBuf>,
        /// Cap in seconds for waiting on an active run to drain after SIGINT
        /// (default 30, max 3600; 0 exits without waiting).
        #[arg(long)]
        shutdown_timeout: Option<u64>,
        /// Send `Access-Control-Allow-Origin: <origin>` on every response
        /// (and answer OPTIONS preflight) so a separately-hosted UI can call
        /// the API without a proxy.
        #[arg(long, value_name = "ORIGIN")]
        cors: Option<String>,
        /// Reject request bodies larger than this many bytes (413) — bounds
        /// memory use of the JSON write endpoints on exposed binds.
        #[arg(long, value_name = "BYTES")]
        max_body_bytes: Option<usize>,
        /// Probe the `[model] base_url` reachability after startup (same TCP
        /// check as `doctor`) and log a warning when unreachable — surfaces a
        /// misconfigured engine before the first run.
        #[arg(long)]
        probe_engine: bool,
        /// TCP budget in seconds for the `--probe-engine` startup probe
        /// (default 2, max 3600) — raise it for slow or remote engines.
        #[arg(long, value_name = "SECS", value_parser = clap::value_parser!(u64).range(1..=mad_orchestra::doctor::MAX_ENGINE_TIMEOUT_SECS))]
        probe_engine_timeout: Option<u64>,
        /// Open the UI in the default browser after binding (local-use
        /// convenience; the actually-bound address is used, so an ephemeral
        /// `--addr` port still resolves).
        #[arg(long)]
        open: bool,
        /// Monitor-only mode: reject every `/api/*` write (non-GET/HEAD)
        /// request with 403 — run/config/agents/notes/maintenance/reset stay
        /// readable, nothing mutates. The startup log lists the enabled read
        /// endpoints.
        #[arg(long)]
        read_only: bool,
        /// Listen on this Unix domain socket instead of TCP
        /// (`--addr`): local-only deployments need no port and get
        /// filesystem-permission access control for free. Conflicts with
        /// `--addr`, `--port-file`, `--tls-cert`, and `--tls-key`.
        #[arg(long, value_name = "PATH", conflicts_with_all = ["addr", "port_file", "tls_cert", "tls_key"])]
        socket: Option<PathBuf>,
        /// Serve TLS with this certificate chain (PEM); requires
        /// `--tls-key` and a TCP `--addr` (not valid with `--socket`).
        /// Exposed binds then carry the control token encrypted without a
        /// reverse proxy.
        #[arg(
            long,
            value_name = "PATH",
            requires = "tls_key",
            conflicts_with = "socket"
        )]
        tls_cert: Option<PathBuf>,
        /// Private key for `--tls-cert` (PEM).
        #[arg(long, value_name = "PATH")]
        tls_key: Option<PathBuf>,
        /// Re-read `--token-file` on SIGHUP, so the control token can be
        /// rotated without restarting an active serve (requires
        /// `--token-file`).
        #[arg(long, requires = "token_file")]
        reload_token: bool,
        /// Structured one-line access log for `/api/*` calls (method, path,
        /// status, duration ms) in addition to the per-request trace —
        /// request visibility on exposed binds without a reverse proxy.
        #[arg(long)]
        access_log: bool,
        /// Per-client request rate limit for `/api/*` write endpoints: at
        /// most N requests per minute per token (or per client IP when no
        /// token is configured); excess requests get 429. Bounds abuse on
        /// exposed binds.
        #[arg(long, value_name = "N")]
        rate_limit: Option<u64>,
    },
    /// Print a shell completion script (install it per your shell's docs).
    Completions {
        /// Target shell (e.g. bash, zsh, fish).
        shell: clap_complete::Shell,
        /// Write the script to the standard per-shell completion location
        /// (`~/.local/share/bash-completion/completions/`,
        /// `~/.local/share/zsh/site-functions/`,
        /// `~/.config/fish/completions/`) instead of stdout; bash/zsh/fish
        /// only, parent directories are created, existing scripts replaced.
        #[arg(long)]
        install: bool,
    },
}

#[tokio::main]
async fn main() {
    // Parse first so `run --json-logs` / `serve --json-logs` can pick the
    // JSON formatter.
    let cli = Cli::parse();
    let json_logs = matches!(
        cli.command,
        Command::Run {
            json_logs: true,
            ..
        } | Command::Serve {
            json_logs: true,
            ..
        }
    );
    // `--quiet` tightens the default level to warnings+errors; an explicit
    // RUST_LOG still wins.
    let quiet = cli.quiet;
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        if quiet {
            "warn".into()
        } else {
            "info,mad_orchestra=debug".into()
        }
    });
    // Logs go to stderr so stdout stays free for machine-readable output;
    // service managers (journald, systemd) capture both anyway. `serve
    // --log-file` adds a second sink for hosts without a log collector.
    let log_file = match &cli.command {
        Command::Serve { log_file, .. } => log_file.clone(),
        _ => None,
    };
    if let Some(path) = log_file {
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::util::SubscriberInitExt;
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        // O_APPEND keeps every write at the end, so concurrent layer writes
        // never interleave mid-line.
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path);
        let file = match file {
            Ok(f) => f,
            Err(e) => {
                eprintln!("error: cannot open --log-file {}: {e}", path.display());
                std::process::exit(1);
            }
        };
        // The JSON and plain layers have distinct types, so the two sinks
        // are wired up per format instead of switching layers in place.
        if json_logs {
            let stderr_layer = tracing_subscriber::fmt::layer()
                .json()
                .with_writer(std::io::stderr);
            let file_layer = tracing_subscriber::fmt::layer()
                .json()
                .with_ansi(false)
                .with_writer(file);
            tracing_subscriber::registry()
                .with(stderr_layer)
                .with(file_layer)
                .with(filter)
                .init();
        } else {
            let stderr_layer = tracing_subscriber::fmt::layer().with_writer(std::io::stderr);
            let file_layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(file);
            tracing_subscriber::registry()
                .with(stderr_layer)
                .with(file_layer)
                .with(filter)
                .init();
        }
    } else if json_logs {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .json()
            .init();
    } else {
        tracing_subscriber::fmt()
            .with_env_filter(filter)
            .with_writer(std::io::stderr)
            .init();
    }
    if let Err(e) = run(cli).await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::Run {
            project,
            base_url,
            dry_run,
            print_config,
            print_notes,
            max_iterations,
            iterations_file,
            only_iteration,
            stop_on_error,
            stage_timeout,
            stop_after_failures,
            variant,
            max_runtime,
            exit_code_on_failure,
            min_score,
            no_snapshot,
            benchmark,
            json,
            json_summary,
            dump_prompts,
            notes_file,
            label,
            resume,
            json_events,
            stop_file,
            heartbeat,
            json_logs,
            ..
        } => {
            if dry_run {
                cmd_dry_run(
                    &project,
                    base_url.as_deref(),
                    &variant,
                    json,
                    print_notes,
                    resume,
                )
            } else if print_config {
                cmd_print_config(&project, base_url.as_deref())
            } else {
                if json {
                    anyhow::bail!("--json requires --dry-run");
                }
                cmd_run(
                    &project,
                    base_url,
                    max_iterations,
                    iterations_file.as_deref(),
                    only_iteration,
                    stop_on_error,
                    stage_timeout,
                    stop_after_failures,
                    &variant,
                    max_runtime,
                    exit_code_on_failure,
                    min_score,
                    no_snapshot,
                    benchmark,
                    json_summary.as_deref(),
                    dump_prompts.as_deref(),
                    notes_file.as_deref(),
                    label.as_deref(),
                    resume,
                    json_events.as_deref(),
                    stop_file,
                    heartbeat,
                    json_logs,
                )
                .await
            }
        }
        Command::Init { dir, force, roles } => cmd_init(&dir, force, &roles),
        Command::Show {
            project,
            tokens,
            json,
            markdown,
            summary,
            stats,
            role,
            iteration,
            since,
            until,
            compare,
            out,
        } => {
            // `--compare` is optional: absent (None), exactly two
            // iterations (the pair), or anything else is a usage error.
            let compare = match compare.len() {
                0 => None,
                2 => Some([compare[0], compare[1]]),
                _ => anyhow::bail!(
                    "--compare takes exactly two iterations: ITER_A ITER_B (got {})",
                    compare.len()
                ),
            };
            cmd_show(
                &project,
                &ShowArgs {
                    tokens,
                    json,
                    markdown,
                    summary,
                    stats,
                    role: role.as_deref(),
                    iteration,
                    since,
                    until,
                    compare,
                    out: out.as_deref(),
                },
            )
        }
        Command::Notes {
            project,
            to,
            from,
            iteration,
            since,
            until,
            search,
            sort,
            limit,
            offset,
            json,
            total,
            markdown,
            stats,
            out,
            unread,
            mark_read,
        } => cmd_notes(
            &project,
            &NotesArgs {
                to: to.as_deref(),
                from: from.as_deref(),
                iteration,
                since,
                until,
                search: search.as_deref(),
                sort,
                limit,
                offset,
                json,
                total,
                markdown,
                stats,
                out,
                unread,
                mark_read,
            },
        ),
        Command::Runs {
            project,
            role,
            iteration,
            failed,
            ever_failed,
            since,
            until,
            sort,
            search,
            failed_with_reason,
            error_kind,
            tokens_gt,
            tokens_lt,
            older_than,
            label,
            last_failure,
            limit,
            offset,
            json,
            total,
            tokens,
            markdown,
            stats,
            out,
        } => cmd_runs(
            &project,
            &RunsArgs {
                role: role.as_deref(),
                iteration,
                failed,
                ever_failed,
                since,
                until,
                sort,
                search: search.as_deref(),
                failed_with_reason: failed_with_reason.as_deref(),
                error_kind: error_kind.as_deref(),
                tokens_gt,
                tokens_lt,
                older_than,
                label: label.as_deref(),
                last_failure,
                limit,
                offset,
                json,
                total,
                tokens,
                markdown,
                stats,
                out,
            },
        ),
        Command::Scores {
            project,
            role,
            iteration,
            since,
            until,
            search,
            min,
            max,
            sort,
            limit,
            offset,
            json,
            total,
            markdown,
            stats,
            out,
        } => cmd_scores(
            &project,
            &ScoresArgs {
                role: role.as_deref(),
                iteration,
                since,
                until,
                search: search.as_deref(),
                min,
                max,
                sort,
                limit,
                offset,
                json,
                total,
                markdown,
                stats,
                out,
            },
        ),
        Command::Export {
            project,
            compact,
            markdown,
            role,
            iteration,
            since,
            until,
            out,
            tokens_only,
            notes_only,
            runs_only,
            failed_only,
            runs_fields,
            notes_fields,
            scores_fields,
            scores_only,
            schema_only,
            include_state,
            state_only,
            generated_at,
            ..
        } => cmd_export(&ExportArgs {
            project: &project,
            compact,
            markdown,
            role: role.as_deref(),
            iteration,
            since,
            until,
            out: out.as_deref(),
            tokens_only,
            notes_only,
            runs_only,
            failed_only,
            runs_fields: runs_fields.as_deref(),
            notes_fields: notes_fields.as_deref(),
            scores_fields: scores_fields.as_deref(),
            scores_only,
            schema_only,
            include_state,
            state_only,
            generated_at: generated_at.as_deref(),
        }),
        Command::Reset { project, json } => cmd_reset(&project, json),
        Command::Db {
            project,
            action,
            json,
            older_than,
            keep_latest,
            dry_run,
            force,
            out,
            verify,
            compress,
            rotate,
        } => cmd_db(&DbArgs {
            project: &project,
            action,
            json,
            older_than,
            keep_latest,
            dry_run,
            force,
            out: out.as_deref(),
            verify,
            compress,
            rotate,
        }),
        Command::Validate {
            project,
            json,
            strict,
            out,
        } => cmd_validate(&project, json, strict, out.as_deref()),
        Command::Status {
            project,
            no_engine,
            json,
        } => cmd_status(&project, !no_engine, json),
        Command::Doctor {
            project,
            no_engine,
            no_db,
            engine_timeout,
            json,
            strict,
            out,
        } => cmd_doctor(
            &project,
            !no_engine,
            std::time::Duration::from_secs(engine_timeout),
            no_db,
            json,
            strict,
            out.as_deref(),
        ),
        Command::Serve {
            project,
            addr,
            site,
            token_file,
            port_file,
            pid_file,
            shutdown_timeout,
            cors,
            max_body_bytes,
            probe_engine,
            probe_engine_timeout,
            open,
            read_only,
            socket,
            tls_cert,
            tls_key,
            reload_token,
            access_log,
            rate_limit,
            ..
        } => {
            mad_orchestra::api::serve_opts(mad_orchestra::api::ServeOpts {
                project: &project,
                addr: &addr,
                site: site.as_deref(),
                token_file: token_file.as_deref(),
                port_file: port_file.as_deref(),
                pid_file: pid_file.as_deref(),
                shutdown_timeout_secs: shutdown_timeout,
                cors_origin: cors.as_deref(),
                max_body_bytes,
                probe_engine,
                probe_engine_timeout_secs: probe_engine_timeout,
                open,
                read_only,
                socket: socket.as_deref(),
                tls_cert: tls_cert.as_deref(),
                tls_key: tls_key.as_deref(),
                reload_token,
                access_log,
                rate_limit_per_minute: rate_limit,
            })
            .await
        }
        Command::Completions { shell, install } => cmd_completions(shell, install),
    }
}

/// Print (or `--install`: write) a completion script for the requested shell.
///
/// `--install` targets the standard per-shell user location so no manual
/// piping is needed; bash/zsh/fish only, and the home directory comes from
/// `$HOME` (tests point it at a temp dir).
fn cmd_completions(shell: clap_complete::Shell, install: bool) -> Result<()> {
    let mut cmd = <Cli as clap::CommandFactory>::command();
    let mut buf: Vec<u8> = Vec::new();
    clap_complete::generate(shell, &mut cmd, "mad-orchestra", &mut buf);
    if !install {
        use std::io::Write;
        std::io::stdout()
            .write_all(&buf)
            .context("writing completion script to stdout")?;
        return Ok(());
    }
    let file_name = match shell {
        clap_complete::Shell::Bash => "mad-orchestra.bash",
        clap_complete::Shell::Zsh => "_mad-orchestra",
        clap_complete::Shell::Fish => "mad-orchestra.fish",
        other => anyhow::bail!(
            "--install supports bash, zsh, and fish only (got `{other}`); pipe the \
             script into your shell's completion directory by hand"
        ),
    };
    let sub = match shell {
        clap_complete::Shell::Bash => ".local/share/bash-completion/completions",
        clap_complete::Shell::Zsh => ".local/share/zsh/site-functions",
        _ => ".config/fish/completions",
    };
    let home =
        std::env::var("HOME").context("--install needs $HOME to locate the completion dir")?;
    let dir = PathBuf::from(home).join(sub);
    std::fs::create_dir_all(&dir)
        .with_context(|| format!("creating completion dir {}", dir.display()))?;
    let path = dir.join(file_name);
    std::fs::write(&path, &buf).with_context(|| format!("writing {}", path.display()))?;
    println!("installed {} completion to {}", shell, path.display());
    Ok(())
}

/// Workspace root for a project: its `root` key, else the config's directory.
fn workspace_for(project: &Path) -> Result<PathBuf> {
    let cfg = mad_orchestra::ProjectConfig::load(project)?;
    let dir = project
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(match cfg.root {
        Some(root) => dir.join(root),
        None => dir.to_path_buf(),
    })
}

fn db_path_for(project: &Path) -> Result<PathBuf> {
    Ok(workspace_for(project)?.join("orchestra.db"))
}

/// Parent directory of the project file, for commands that can work without
/// a readable config (e.g. `export` warns and omits its `pipeline` section
/// instead of failing). The `root` override is unavailable in that case.
fn project_dir_fallback(project: &Path) -> PathBuf {
    project
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

/// Single resolution point for the engine endpoint: `ProjectConfig::load`
/// reads project.toml and applies the `MAD_BASE_URL`/`MAD_API_KEY` env
/// overrides exactly once; the optional `--base-url` CLI flag then wins.
/// No command may set `cfg.model.base_url` anywhere else.
fn load_cfg_with_overrides(
    project: &Path,
    base_url_override: Option<&str>,
) -> Result<mad_orchestra::config::ProjectConfig> {
    let mut cfg = mad_orchestra::config::ProjectConfig::load(project)?;
    if let Some(url) = base_url_override {
        cfg.model.base_url = url.to_string();
    }
    cfg.validate()?;
    Ok(cfg)
}

#[allow(clippy::too_many_arguments)]
/// Print the fully resolved config (`run --print-config`): project.toml with
/// env overrides applied and validated, serialized back as TOML. Secrets
/// (`api_key`) are redacted by the config's serde attributes. Env-derived
/// values are noted as comments above the dump.
fn cmd_print_config(project: &Path, base_url_override: Option<&str>) -> Result<()> {
    let cfg = load_cfg_with_overrides(project, base_url_override)?;
    for line in cfg.active_env_overrides().describe() {
        println!("# (env) {line}");
    }
    if base_url_override.is_some() {
        println!("# (cli) model.base_url overridden by --base-url");
    }
    print!("{}", toml::to_string(&cfg)?);
    Ok(())
}

/// Read a `run --iterations-file` override: the file holds a single
/// `chain.iterations` number (trailing whitespace tolerated).
fn load_iterations_file(path: &Path) -> Result<u32> {
    let text = std::fs::read_to_string(path)
        .with_context(|| format!("reading --iterations-file {}", path.display()))?;
    let trimmed = text.trim();
    trimmed.parse::<u32>().with_context(|| {
        format!(
            "--iterations-file {}: expected a single number, got `{trimmed}`",
            path.display()
        )
    })
}

/// Apply one `run --variant ROLE=VARIANT` spec: set the selected variant for
/// that role in `cfg` (creating the agent selection when absent). Malformed
/// specs and empty parts are rejected up front; an unknown role/variant
/// surfaces later via `AgentStore::load` (missing variant file).
fn apply_variant_override(
    cfg: &mut mad_orchestra::config::ProjectConfig,
    spec: &str,
) -> Result<()> {
    let (role, variant) = spec
        .split_once('=')
        .with_context(|| format!("--variant expects ROLE=VARIANT, got `{spec}`"))?;
    anyhow::ensure!(
        !role.is_empty() && !variant.is_empty(),
        "--variant expects ROLE=VARIANT with both parts non-empty, got `{spec}`"
    );
    cfg.agents.entry(role.to_string()).or_default().variant = Some(variant.to_string());
    Ok(())
}

/// `run --notes-file <path>`: inject the file's contents as a broadcast note
/// (author `operator`, iteration 0) before the chain starts, so every role's
/// fresh context picks it up like any team note. An empty body is rejected —
/// there would be nothing to steer with.
fn inject_operator_note(db: &mad_orchestra::Db, path: &Path) -> Result<()> {
    use mad_orchestra::types::Note;
    let body = std::fs::read_to_string(path)
        .with_context(|| format!("reading --notes-file {}", path.display()))?;
    if body.trim().is_empty() {
        anyhow::bail!(
            "--notes-file {} is empty — nothing to inject",
            path.display()
        );
    }
    db.insert_notes(
        0,
        "operator",
        &[Note {
            to: String::new(),
            body,
        }],
    )?;
    tracing::info!("injected operator note from {}", path.display());
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn cmd_run(
    project: &Path,
    base_url: Option<String>,
    max_iterations: Option<u32>,
    iterations_file: Option<&Path>,
    only_iteration: Option<u32>,
    stop_on_error: bool,
    stage_timeout: Option<u64>,
    stop_after_failures: Option<usize>,
    variant_overrides: &[String],
    max_runtime_mins: Option<u64>,
    exit_code_on_failure: bool,
    min_score: Option<f64>,
    no_snapshot: bool,
    benchmark: bool,
    json_summary: Option<&Path>,
    prompt_dump: Option<&Path>,
    notes_file: Option<&Path>,
    label: Option<&str>,
    resume: bool,
    json_events: Option<&Path>,
    stop_file: Option<PathBuf>,
    heartbeat: Option<u64>,
    json_logs: bool,
) -> Result<()> {
    use mad_orchestra::{
        config::AgentStore, engine::EngineRegistry, pipeline::ensure_plan_md, Db, Pipeline,
    };

    let mut cfg = load_cfg_with_overrides(project, base_url.as_deref())?;
    if let Some(path) = iterations_file {
        // CI matrix parity: the file overrides `chain.iterations` outright;
        // `--max-iterations` still caps the resolved value below.
        cfg.chain.iterations = load_iterations_file(path)?;
        tracing::info!(
            "chain.iterations overridden to {} from {}",
            cfg.chain.iterations,
            path.display()
        );
    }
    // One-off `--variant role=variant` overrides (repeatable): swap the
    // selected variant per role before the agent store resolves variants, so
    // experiments don't need a project.toml edit. Unknown roles/variants
    // fail via `AgentStore::load` (missing variant file) below.
    for spec in variant_overrides {
        apply_variant_override(&mut cfg, spec)?;
    }
    for role in cfg.unused_agents() {
        tracing::warn!("[agents] entry `{role}` is not used by any chain stage (dead config)");
    }
    for node in cfg.unused_nodes() {
        tracing::warn!("[nodes] entry `{node}` is not selected by any agent (dead config)");
    }
    if let Some(n) = cfg.warn_large_iterations() {
        tracing::warn!("chain.iterations = {n} — unusually large, check for typos");
    }
    // A resolved 0 would silently no-op (and exit ok, misleading CI); fail
    // fast before any workspace/db work so `--iterations-file`/
    // `--max-iterations` typos surface immediately.
    let iterations = max_iterations
        .unwrap_or(cfg.chain.iterations)
        .min(cfg.chain.iterations);
    anyhow::ensure!(
        iterations >= 1,
        "resolved iteration count is 0 — the run would do nothing and exit \
         ok (check `chain.iterations`, `--iterations-file`, and \
         `--max-iterations`)"
    );
    // `--only-iteration <n>` runs exactly one iteration; 0 would silently
    // no-op, and n beyond the resolved chain is suspicious (typo guard).
    if let Some(n) = only_iteration {
        anyhow::ensure!(n >= 1, "`--only-iteration` must be >= 1");
        if n > iterations {
            tracing::warn!(
                "--only-iteration {n} is beyond the resolved chain \
                 ({iterations} iterations); the iteration may not exist yet"
            );
        }
    }
    if let Some(0) = stage_timeout {
        anyhow::bail!("`--stage-timeout` must be >= 1");
    }
    if let Some("") = label {
        anyhow::bail!("`--label` must not be empty");
    }
    // `[model] timeout_secs` is the per-stage budget default; the CLI flag
    // wins for one invocation. A configured 0 would disable the guard
    // silently — reject it like the flag's 0.
    if cfg.model.timeout_secs == Some(0) {
        anyhow::bail!("`[model] timeout_secs` must be >= 1 (or unset)");
    }
    let stage_timeout = stage_timeout.or(cfg.model.timeout_secs);
    if let Some(0) = stop_after_failures {
        anyhow::bail!("`--stop-after-failures` must be >= 1");
    }
    for line in cfg.active_env_overrides().describe() {
        tracing::info!("{line}");
    }
    let workspace = workspace_for(project)?;
    let store = AgentStore::load(&workspace.join("agents"), &cfg)?;
    for role in store.unknown_stage_roles(&cfg) {
        tracing::warn!("chain stage `{role}` has no agent dir; stage will be skipped");
    }
    let db_path = db_path_for(project)?;
    let db = Db::open(&db_path)?;
    if resume {
        match db.get_state("iteration")? {
            Some(anchor) => {
                tracing::info!(%anchor, "resuming after the state iteration anchor (--resume)")
            }
            None => tracing::info!("resume: no iteration anchor in state — running the full chain"),
        }
    }
    let stages = cfg.chain.stages();
    ensure_plan_md(&workspace, &stages)?;
    if let Some(path) = notes_file {
        inject_operator_note(&db, path)?;
    }

    let engines =
        EngineRegistry::<mad_orchestra::engine::RigEngine>::from_config(&cfg.model, &cfg.nodes)?;
    // Graceful SIGINT: finish the current stage, keep committed state.
    let stop_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let flag = stop_flag.clone();
        tokio::spawn(async move {
            if tokio::signal::ctrl_c().await.is_ok() {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        });
    }
    let pipeline = Pipeline::new(
        &db,
        &engines,
        &store,
        &cfg.agents,
        &stages,
        iterations,
        workspace.clone(),
        cfg.context.clone(),
        cfg.retry.clone(),
    )
    .with_stop_flag(stop_flag)
    .with_stop_on_error(stop_on_error);
    let pipeline = if let Some(path) = stop_file {
        if path.try_exists().unwrap_or(false) {
            tracing::warn!(
                "stop-file {} already exists — the chain will stop at the \
                 next stage boundary",
                path.display()
            );
        }
        pipeline.with_stop_file(path)
    } else {
        pipeline
    };
    let pipeline = pipeline
        .with_prompt_dump(prompt_dump.map(|p| p.to_path_buf()))
        .with_git_snapshot(cfg.snapshot.git && !no_snapshot);
    let pipeline = if let Some(secs) = stage_timeout {
        pipeline.with_stage_timeout(std::time::Duration::from_secs(secs))
    } else {
        pipeline
    };
    let pipeline = if let Some(n) = stop_after_failures {
        pipeline.with_stop_after_failures(n)
    } else {
        pipeline
    };
    let pipeline = match (only_iteration, max_runtime_mins) {
        (Some(n), mins) => {
            let p = pipeline.with_only_iteration(n);
            match mins {
                Some(mins) => p.with_max_runtime(std::time::Duration::from_secs(mins * 60)),
                None => p,
            }
        }
        (None, Some(mins)) => pipeline.with_max_runtime(std::time::Duration::from_secs(mins * 60)),
        (None, None) => pipeline,
    };
    let mut pipeline = pipeline
        .with_label(label.map(str::to_string))
        .with_resume(resume);
    // `--json-events <file|->`: tee the pipeline lifecycle stream (the same
    // events the SSE endpoint serves) to a file as JSON lines. The subscriber
    // thread owns the receiver; the hub closes the channel once the pipeline
    // (and our local clone) are dropped, so the thread drains and exits.
    let (mut events_hub, events_thread) = match json_events {
        Some(path) => {
            let hub = mad_orchestra::pipeline::EventHub::new();
            let mut rx = hub.subscribe();
            let path = path.to_path_buf();
            let handle = tokio::spawn(async move {
                use std::io::Write;
                let mut writer: Box<dyn Write + Send> = if path == Path::new("-") {
                    Box::new(std::io::stdout())
                } else {
                    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    match std::fs::File::create(&path) {
                        Ok(f) => Box::new(std::io::BufWriter::new(f)),
                        Err(e) => {
                            eprintln!("error: cannot open --json-events {}: {e}", path.display());
                            return;
                        }
                    }
                };
                use tokio::sync::broadcast::error::RecvError;
                loop {
                    match rx.recv().await {
                        Ok((seq, ev)) => {
                            let line = serde_json::json!({ "seq": seq, "event": ev });
                            if let Ok(text) = serde_json::to_string(&line) {
                                let _ = writeln!(writer, "{text}");
                            }
                        }
                        Err(RecvError::Closed) => break,
                        Err(RecvError::Lagged(n)) => {
                            tracing::warn!("json-events subscriber lagged by {n} events");
                        }
                    }
                }
                let _ = writer.flush();
            });
            (Some(hub), Some(handle))
        }
        None => (None, None),
    };
    // `--heartbeat <secs>`: a periodic liveness line on stderr (current
    // iteration, stage, elapsed) while the chain runs — a watchdog trail for
    // cron/systemd logs. It rides the same event hub as `--json-events`
    // (created on demand); `0` disables. With `--json-logs` the line is
    // emitted as a JSON log record instead of raw text.
    let heartbeat_task = match heartbeat.filter(|&s| s > 0) {
        Some(secs) => {
            let hub = events_hub
                .get_or_insert_with(mad_orchestra::pipeline::EventHub::new)
                .clone();
            // Subscribe before spawning and move only the receiver: capturing
            // the hub clone in the task would keep the broadcast sender alive
            // after `drop(events_hub)`, so `recv()` never sees `Closed` and
            // the `handle.await` below deadlocks.
            let mut rx = hub.subscribe();
            Some(tokio::spawn(async move {
                use tokio::sync::broadcast::error::RecvError;
                let mut tick = tokio::time::interval(std::time::Duration::from_secs(secs));
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                let started = std::time::Instant::now();
                let mut stage: Option<(u32, String, std::time::Instant)> = None;
                loop {
                    tokio::select! {
                        _ = tick.tick() => {
                            eprintln!(
                                "{}",
                                heartbeat_record(stage.as_ref(), started, json_logs)
                            );
                        }
                        ev = rx.recv() => match ev {
                            Ok((_, mad_orchestra::pipeline::RunEvent::StageStarted { iteration, role })) => {
                                stage = Some((iteration, role, std::time::Instant::now()));
                            }
                            Ok((_, mad_orchestra::pipeline::RunEvent::StageFinished { .. })) => {
                                stage = None;
                            }
                            Ok((_, mad_orchestra::pipeline::RunEvent::IterationStarted { .. })) => {}
                            Err(RecvError::Closed) => break,
                            Err(RecvError::Lagged(n)) => {
                                tracing::warn!("heartbeat subscriber lagged by {n} events");
                            }
                        }
                    }
                }
            }))
        }
        None => None,
    };
    if let Some(hub) = events_hub.as_ref() {
        pipeline = pipeline.with_event_tx(hub.clone());
    }
    let report = pipeline.run().await?;
    // Close the event streams before printing the report: drop the pipeline
    // (releases its hub clone), then the local hub — the subscriber tasks
    // see the channel closed, drain, and exit.
    drop(pipeline);
    drop(events_hub);
    if let Some(handle) = events_thread {
        if let Err(e) = handle.await {
            tracing::warn!("json-events writer task failed: {e:?}");
        }
    }
    if let Some(handle) = heartbeat_task {
        if let Err(e) = handle.await {
            tracing::warn!("heartbeat task failed: {e:?}");
        }
    }
    // `--json-summary -` puts the JSON on stdout; the human-readable lines go
    // to stderr so the stream stays pipeable into `jq`.
    let summary_to_stdout = json_summary == Some(std::path::Path::new("-"));
    let summary_line = |line: String| {
        if summary_to_stdout {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    };
    summary_line(format!(
        "done: {} iterations, {} ok, {} failed, {} skipped",
        report.iterations_run, report.stages_ok, report.stages_failed, report.stages_skipped
    ));
    if benchmark {
        for b in &report.benchmarks {
            let rate = b
                .tok_per_sec()
                .map(|t| format!(", {t:.1} tok/s"))
                .unwrap_or_default();
            summary_line(format!(
                "bench: iter{} {} {}ms{rate}",
                b.iteration, b.role, b.duration_ms
            ));
        }
    }
    // CI artifact: dump the report as JSON before the exit-code gate, so the
    // artifact exists even when stages failed. `-` targets stdout (pipes into
    // `jq` without a temp artifact).
    if let Some(path) = json_summary {
        if summary_to_stdout {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            write_json_summary(&report, path)?;
        }
    }
    if let Some(mb) = cfg.maintenance.auto_vacuum_mb {
        if mad_orchestra::db::auto_vacuum_if_larger(&db_path, mb.saturating_mul(1024 * 1024))? {
            tracing::info!(
                threshold_mb = mb,
                "auto-vacuum ran (db grew past threshold)"
            );
        }
    }
    // CI gating: `--exit-code-on-failure` turns recorded stage failures into
    // a non-zero process exit (after everything else is committed/printed).
    let mut code = stage_failure_exit_code(&report, exit_code_on_failure);
    // CI quality gate: `--min-score <f>` fails (code 3) when the newest
    // score of any role is below the threshold — distinct from the stage-
    // failure code so CI can tell the two gates apart.
    if code == 0 {
        if let Some(threshold) = min_score {
            let violations = min_score_violations(&db.latest_scores()?, threshold);
            if violations.is_empty() {
                tracing::info!(threshold, "min-score gate passed (no violations)");
            } else {
                for (role, score) in &violations {
                    tracing::error!(
                        "min-score gate: {role} newest score {score:.2} < {threshold:.2}"
                    );
                }
                code = 3;
            }
        }
    }
    if code != 0 {
        std::process::exit(code);
    }
    Ok(())
}

/// Roles whose newest score is below `threshold`, in [`Db::latest_scores`]
/// order — the `run --min-score` CI gate core (pure helper, testable).
fn min_score_violations(latest: &[(String, f64)], threshold: f64) -> Vec<(String, f64)> {
    latest
        .iter()
        .filter(|(_, score)| *score < threshold)
        .cloned()
        .collect()
}

/// Exit code for `run --exit-code-on-failure`: 2 when the flag is set and
/// the report recorded failed stages, 0 otherwise (pure helper, testable).
fn stage_failure_exit_code(report: &mad_orchestra::pipeline::PipelineReport, flag: bool) -> i32 {
    if flag && report.stages_failed > 0 {
        2
    } else {
        0
    }
}

/// One stderr line of the `run --heartbeat` liveness report: the running
/// stage (iteration, role, elapsed seconds) while a stage is in flight,
/// otherwise an idle note measured from the run start.
fn heartbeat_line(
    stage: Option<&(u32, String, std::time::Instant)>,
    started: std::time::Instant,
) -> String {
    match stage {
        Some((iteration, role, since)) => format!(
            "heartbeat: iteration {iteration} stage {role} running {}s",
            since.elapsed().as_secs()
        ),
        None => format!(
            "heartbeat: no stage running ({}s since start)",
            started.elapsed().as_secs()
        ),
    }
}

/// The heartbeat stderr record for one tick: with `--json-logs` the same
/// liveness text wrapped in a tracing-style JSON record (so log collectors
/// parse it uniformly); otherwise the raw text line.
fn heartbeat_record(
    stage: Option<&(u32, String, std::time::Instant)>,
    started: std::time::Instant,
    json_logs: bool,
) -> String {
    let line = heartbeat_line(stage, started);
    if json_logs {
        serde_json::json!({
            "level": "INFO",
            "fields": { "message": line },
            "target": "mad_orchestra::heartbeat",
        })
        .to_string()
    } else {
        line
    }
}

/// Write the `PipelineReport` as pretty JSON for `run --json-summary`
/// (missing parent directories are created); pure helper, testable.
fn write_json_summary(report: &mad_orchestra::pipeline::PipelineReport, path: &Path) -> Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("creating {}", parent.display()))?;
    }
    std::fs::write(path, serde_json::to_string_pretty(report)?)
        .with_context(|| format!("writing json summary {}", path.display()))?;
    tracing::info!("wrote json summary to {}", path.display());
    Ok(())
}

/// Print the resolved chain, agents, variants, and node assignments without
/// touching the engine or database. Useful for CI and debugging config.
fn cmd_dry_run(
    project: &Path,
    base_url_override: Option<&str>,
    variant_overrides: &[String],
    json: bool,
    print_notes: bool,
    resume: bool,
) -> Result<()> {
    let mut cfg = load_cfg_with_overrides(project, base_url_override)?;
    // `--variant` overrides apply here too, so the dry-run plan reflects them.
    for spec in variant_overrides {
        apply_variant_override(&mut cfg, spec)?;
    }

    if json {
        let mut value = dry_run_plan_json(project, &cfg)?;
        if print_notes {
            value["notes_routing"] = serde_json::to_value(note_routing_preview(project, &cfg)?)?;
        }
        if resume {
            value["resume"] = resume_preview(project, &cfg)?;
        }
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }

    // --- model section ---
    println!("== model ==");
    println!("  base_url: {}", cfg.model.base_url);
    println!("  model: {}", cfg.model.model);
    println!("  temperature: {}", cfg.model.temperature);
    println!("  max_tokens: {}", cfg.model.max_tokens);
    println!("  streaming: {}", cfg.model.streaming);
    if cfg.model.api_key.is_some() {
        println!("  api_key: <set>");
    }

    // --- env overrides ---
    for line in cfg.active_env_overrides().describe() {
        println!("  (env) {line}");
    }

    // --- chain section ---
    println!("\n== chain ({} iterations) ==", cfg.chain.iterations);
    if resume {
        let preview = resume_preview(project, &cfg)?;
        match preview["anchor"].as_i64() {
            Some(a) => println!(
                "  (resume) last committed iteration {a}; would run iterations {}..={}",
                preview["would_run_from"], preview["would_run_to"]
            ),
            None => println!("  (resume) no state anchor — would run the full chain"),
        }
    }
    let stages = cfg.chain.stages();
    for (i, stage) in stages.iter().enumerate() {
        match stage {
            mad_orchestra::config::Stage::One(role) => {
                let sel = cfg.selection_of(role);
                let variant = sel.and_then(|s| s.variant.as_deref());
                let node = sel.and_then(|s| s.node.as_deref());
                let temp = sel.and_then(|s| s.temperature);
                let mt = sel.and_then(|s| s.max_tokens);
                let mut parts = Vec::new();
                if let Some(v) = variant {
                    parts.push(format!("variant={v}"));
                }
                if let Some(n) = node {
                    parts.push(format!("node={n}"));
                }
                if let Some(t) = temp {
                    parts.push(format!("temp={t}"));
                }
                if let Some(mt) = mt {
                    parts.push(format!("max_tokens={mt}"));
                }
                let extra = if parts.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", parts.join(", "))
                };
                println!("  stage {}: {role}{extra}", i + 1);
            }
            mad_orchestra::config::Stage::Group(roles) => {
                println!("  stage {} (parallel): [{}]", i + 1, roles.join(", "));
                for role in roles {
                    let sel = cfg.selection_of(role);
                    let variant = sel.and_then(|s| s.variant.as_deref());
                    let node = sel.and_then(|s| s.node.as_deref());
                    let temp = sel.and_then(|s| s.temperature);
                    let mut parts = Vec::new();
                    if let Some(v) = variant {
                        parts.push(format!("variant={v}"));
                    }
                    if let Some(n) = node {
                        parts.push(format!("node={n}"));
                    }
                    if let Some(t) = temp {
                        parts.push(format!("temp={t}"));
                    }
                    let extra = if parts.is_empty() {
                        String::new()
                    } else {
                        format!("  ({})", parts.join(", "))
                    };
                    println!("    - {role}{extra}");
                }
            }
        }
    }

    // --- nodes section ---
    if !cfg.nodes.is_empty() {
        println!("\n== nodes ==");
        for (name, node) in &cfg.nodes {
            let url = node.base_url.clone().unwrap_or_else(|| {
                format!("(from ${})", mad_orchestra::config::env_node_url_var(name))
            });
            println!("  {name}: {url} (streaming={})", node.streaming);
        }
    }

    // --- context budget ---
    println!("\n== context ==");
    println!(
        "  note_max_chars={}, state_max_chars={}, state_max_entries={}, note_ttl={:?}",
        cfg.context.note_max_chars,
        cfg.context.state_max_chars,
        cfg.context.state_max_entries,
        cfg.context.note_ttl_iterations,
    );

    // --- retry ---
    println!("\n== retry ==");
    println!(
        "  attempts={}, delay_ms={}",
        cfg.retry.attempts, cfg.retry.delay_ms
    );

    // --- agent status ---
    use mad_orchestra::config::AgentStore;
    let workspace = workspace_for(project)?;
    let agents_dir = workspace.join("agents");
    if agents_dir.is_dir() {
        let store = AgentStore::load(&agents_dir, &cfg)?;
        let unknown = store.unknown_stage_roles(&cfg);
        println!("\n== agents on disk ==");
        for (name, desc) in store.roster() {
            let sel = cfg.selection_of(&name);
            let variant = sel.and_then(|s| s.variant.as_deref());
            let has_variant = if let Some(v) = variant {
                format!(" (variant: {v})")
            } else {
                String::new()
            };
            println!("  {name}{has_variant}: {desc}");
        }
        if !unknown.is_empty() {
            println!(
                "\n  WARNING: stages reference roles not on disk: {}",
                unknown.join(", ")
            );
        }
    } else {
        println!("\n== agents on disk ==\n  (no agents/ directory)");
    }

    // --- warnings ---
    let unused_agents = cfg.unused_agents();
    let unused_nodes = cfg.unused_nodes();
    if !unused_agents.is_empty()
        || !unused_nodes.is_empty()
        || cfg.warn_large_iterations().is_some()
    {
        println!("\n== warnings ==");
        for role in &unused_agents {
            println!("  [agents] `{role}` is not used by any chain stage");
        }
        for node in &unused_nodes {
            println!("  [nodes] `{node}` is not selected by any agent");
        }
        if let Some(n) = cfg.warn_large_iterations() {
            println!("  chain.iterations = {n} (unusually large)");
        }
    }

    if print_notes {
        // Note-routing preview: the newest stored notes addressed to each
        // chain role (reads the db; the dry-run stays free of engine calls).
        println!("\n== note routing ==");
        let preview = note_routing_preview(project, &cfg)?;
        if preview.is_empty() {
            println!("  (no database yet — nothing stored to route)");
        }
        for entry in &preview {
            let role = entry["role"].as_str().unwrap_or("?");
            let notes = entry["notes"].as_array();
            match notes {
                Some(notes) if !notes.is_empty() => {
                    println!("  {role}:");
                    for note in notes {
                        println!(
                            "    iter{} from {}: {}",
                            note["iteration"].as_u64().unwrap_or(0),
                            note["from_role"].as_str().unwrap_or("?"),
                            note["body"].as_str().unwrap_or("")
                        );
                    }
                }
                _ => println!("  {role}: (no notes)"),
            }
        }
    }

    // Don't touch the DB or PLAN.md — dry-run is read-only.
    Ok(())
}

/// Per-chain-role newest stored notes for `run --dry-run --print-notes`:
/// one entry per unique chain role (stage order, groups flattened), each
/// with up to 5 notes addressed to that role (broadcasts included — they
/// match every recipient). Returns an empty list when there is no db yet.
fn note_routing_preview(
    project: &Path,
    cfg: &mad_orchestra::config::ProjectConfig,
) -> Result<Vec<serde_json::Value>> {
    use mad_orchestra::Db;

    let db_path = db_path_for(project)?;
    if !db_path.exists() {
        return Ok(Vec::new());
    }
    let db = Db::open(&db_path)?;
    // Unique roles in stage order (groups flattened, deduped).
    let mut roles: Vec<String> = Vec::new();
    for stage in cfg.chain.stages() {
        for role in stage.roles() {
            if !roles.contains(&role) {
                roles.push(role);
            }
        }
    }
    let mut out = Vec::new();
    for role in &roles {
        let notes = db
            .query_notes(&mad_orchestra::db::NoteFilter {
                to: Some(role.as_str()),
                limit: Some(5),
                ..Default::default()
            })?
            .into_iter()
            .rev() // newest first
            .map(|n| {
                serde_json::json!({
                    "iteration": n.iteration,
                    "from_role": n.from_role,
                    "body": n.body,
                })
            })
            .collect::<Vec<_>>();
        out.push(serde_json::json!({ "role": role, "notes": notes }));
    }
    Ok(out)
}

/// Machine-readable resolved plan for `run --dry-run --json`: model
/// (secrets redacted to a boolean), env-override descriptions, the chain
/// with per-role resolution, nodes, context budget, retry settings, the
/// agents on disk, and lint warnings — the JSON twin of the text dump.
fn dry_run_plan_json(
    project: &Path,
    cfg: &mad_orchestra::config::ProjectConfig,
) -> Result<serde_json::Value> {
    // Shared with the API's `POST /api/run` dry-run preview (`plan` module).
    mad_orchestra::plan::plan_json(&workspace_for(project)?, cfg)
}

/// `run --resume --dry-run` preview: the `state` iteration anchor and the
/// iteration window a resumed run would execute. A missing/unreadable db
/// (or missing anchor) means a full-chain run; best-effort — a dry run must
/// not fail because the db cannot be opened.
fn resume_preview(
    project: &Path,
    cfg: &mad_orchestra::config::ProjectConfig,
) -> Result<serde_json::Value> {
    let anchor = match db_path_best_effort(project) {
        Ok(path) if path.exists() => match mad_orchestra::Db::open(&path) {
            Ok(db) => db
                .get_state("iteration")
                .ok()
                .flatten()
                .and_then(|v| v.parse::<u32>().ok()),
            Err(_) => None,
        },
        _ => None,
    };
    let iterations = cfg.chain.iterations;
    let (from, to) = match anchor {
        Some(a) if a < iterations => (a + 1, iterations),
        _ => (1, iterations),
    };
    Ok(serde_json::json!({
        "anchor": anchor,
        "would_run_from": from,
        "would_run_to": to,
        "noop": matches!(anchor, Some(a) if a >= iterations),
    }))
}

fn cmd_init(dir: &Path, force: bool, roles: &[String]) -> Result<()> {
    let agents = dir.join("agents");
    let defaults: [(&str, &str); 5] = [
        (
            "manager",
            "Plans work, sets scope and limits, reads state, decides next steps.",
        ),
        ("developer", "Writes and modifies code per the plan."),
        ("tester", "Tests the software written by the team."),
        ("deployer", "Deploys tested software."),
        (
            "verifyer",
            "Verifies outcomes and may suggest skipping stages next iteration.",
        ),
    ];
    // `--roles a,b` scaffolds only the named roles (minimal experiments);
    // without it the full default set is scaffolded.
    let selected: Vec<(String, &str)> = if roles.is_empty() {
        defaults
            .iter()
            .map(|(r, d)| ((*r).to_string(), *d))
            .collect()
    } else {
        let known = |name: &str| defaults.iter().find(|(r, _)| *r == name);
        let mut picked = Vec::with_capacity(roles.len());
        for name in roles {
            if name.is_empty() {
                anyhow::bail!("--roles contains an empty role name");
            }
            // Opt-in roles beyond the default five (scorer, critic, …) are
            // scaffolded with a generic stub — role names must stay
            // filesystem- and chain-safe.
            let safe = name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
            if !safe {
                anyhow::bail!(
                    "invalid role name `{name}` in --roles (alphanumeric, `-` and `_` only)"
                );
            }
            match known(name) {
                Some((r, desc)) => picked.push(((*r).to_string(), *desc)),
                None => picked.push((name.to_string(), "Performs the named role in the chain.")),
            }
        }
        picked
    };
    for (role, desc) in &selected {
        let role_dir = agents.join(role);
        std::fs::create_dir_all(role_dir.join("variants"))
            .with_context(|| format!("creating {}", role_dir.display()))?;
        let agent_md = role_dir.join("AGENT.md");
        // `--force` refreshes the template AGENT.md stubs; custom files
        // outside the scaffold set are never touched.
        if !agent_md.exists() || force {
            std::fs::write(&agent_md, format!("# {role}\n\n{desc}\n"))?;
        }
        let variants = role_dir.join("variants");
        let variants_empty = variants
            .read_dir()
            .map(|mut d| d.next().is_none())
            .unwrap_or(true);
        // Write the `default` variant stub when the dir is empty, or when
        // `--force` and the stub already exists (custom variants stay).
        if variants_empty || (force && variants.join("default.md").exists()) {
            std::fs::write(
                variants.join("default.md"),
                format!("Work as the {role}. Be precise and terse.\n"),
            )?;
        }
    }
    let toml_path = dir.join("project.toml");
    if !toml_path.exists() || force {
        // The chain is exactly the scaffolded roles, each with a variant
        // entry so `--roles developer` yields a runnable minimal project.
        let stages: Vec<String> = selected.iter().map(|(r, _)| format!("\"{r}\"")).collect();
        let stages = stages.join(", ");
        let agent_entries: String = selected
            .iter()
            .map(|(r, _)| format!("\n[agents.{r}]\nvariant = \"default\"\n"))
            .collect();
        let template = format!(
            r#"[model]
base_url = "http://127.0.0.1:8080/v1"   # MAD-Engine OpenAI-compatible endpoint
model = "qwen4-35b-a3b"
temperature = 0.7
max_tokens = 2048

[chain]
stages = [{stages}]
iterations = 2
{agent_entries}"#
        );
        std::fs::write(&toml_path, template)?;
    }
    println!("initialized {} (agents/, project.toml)", dir.display());
    Ok(())
}

/// Db path for read-only listings: the resolved workspace when the config
/// loads, else the db next to the project file (broken project.toml must not
/// break `show`/`runs`/`notes`).
fn db_path_best_effort(project: &Path) -> Result<PathBuf> {
    match db_path_for(project) {
        Ok(path) => Ok(path),
        Err(_) => Ok(project_dir_fallback(project).join("orchestra.db")),
    }
}

/// Argument bundle for [`cmd_show`] (kept in a struct to stay under the
/// clippy argument-count limit).
struct ShowArgs<'a> {
    tokens: bool,
    json: bool,
    markdown: bool,
    summary: bool,
    stats: bool,
    role: Option<&'a str>,
    iteration: Option<u32>,
    since: Option<u32>,
    until: Option<u32>,
    /// `Some([a, b])` selects `show --compare a b` (side-by-side digest).
    compare: Option<[u32; 2]>,
    /// `--out <file>`: write the `--json`/`--markdown` output to this file.
    out: Option<&'a Path>,
}

/// `true` when a record's iteration falls inside the `--since`/`--until`
/// window (both bounds inclusive; `None` is unbounded on that side). An
/// inverted window matches nothing, mirroring the listing commands.
fn window_match(iteration: u32, since: Option<u32>, until: Option<u32>) -> bool {
    iteration >= since.unwrap_or(0) && iteration <= until.unwrap_or(u32::MAX)
}

/// Per-iteration slice for [`show_compare`]: the runs, notes, and scores
/// stored at exactly one iteration.
struct IterationSlice {
    iteration: u32,
    runs: Vec<mad_orchestra::db::Run>,
    notes: Vec<mad_orchestra::db::StoredNote>,
    scores: Vec<mad_orchestra::db::Score>,
}

/// Run-count digest for one iteration of a [`show_compare`] pair.
fn slice_run_digest(slice: &IterationSlice) -> (u64, u64, u64, u64) {
    let failed = slice.runs.iter().filter(|r| !r.ok).count() as u64;
    let prompt: u64 = slice
        .runs
        .iter()
        .filter_map(|r| r.prompt_tokens)
        .map(u64::from)
        .sum();
    let completion: u64 = slice
        .runs
        .iter()
        .filter_map(|r| r.completion_tokens)
        .map(u64::from)
        .sum();
    (slice.runs.len() as u64, failed, prompt, completion)
}

/// Per-role ok/FAIL status for one iteration: `"ok"` when every run of the
/// role succeeded, `"FAIL"` when any failed, `"absent"` when the role has no
/// run at this iteration.
fn slice_role_status(slice: &IterationSlice) -> std::collections::BTreeMap<String, &'static str> {
    let mut map: std::collections::BTreeMap<String, (u64, u64)> = Default::default();
    for r in &slice.runs {
        let entry = map.entry(r.role.clone()).or_insert((0, 0));
        entry.0 += 1;
        if !r.ok {
            entry.1 += 1;
        }
    }
    map.into_iter()
        .map(|(role, (total, failed))| {
            (
                role,
                if failed > 0 {
                    "FAIL"
                } else if total > 0 {
                    "ok"
                } else {
                    "absent"
                },
            )
        })
        .collect()
}

/// `show --compare A B`: side-by-side digest of two iterations — run counts
/// and failures, token totals, note counts, per-role score deltas, and
/// per-role ok/FAIL status transitions. Pure over the two slices so the
/// rendering is unit-testable without a db.
fn show_compare(
    a: &IterationSlice,
    b: &IterationSlice,
    tokens: bool,
    json: bool,
) -> Result<String> {
    use std::collections::BTreeMap;
    let (runs_a, failed_a, prompt_a, completion_a) = slice_run_digest(a);
    let (runs_b, failed_b, prompt_b, completion_b) = slice_run_digest(b);
    let score_a: BTreeMap<&str, f64> = a
        .scores
        .iter()
        .map(|s| (s.role.as_str(), s.score))
        .collect();
    let score_b: BTreeMap<&str, f64> = b
        .scores
        .iter()
        .map(|s| (s.role.as_str(), s.score))
        .collect();
    let status_a = slice_role_status(a);
    let status_b = slice_role_status(b);
    if json {
        let roles: BTreeMap<String, serde_json::Value> = status_a
            .keys()
            .chain(status_b.keys())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|role| {
                (
                    role.clone(),
                    serde_json::json!({
                        "a": status_a.get(role.as_str()).copied().unwrap_or("absent"),
                        "b": status_b.get(role.as_str()).copied().unwrap_or("absent"),
                    }),
                )
            })
            .collect();
        let scores: serde_json::Map<String, serde_json::Value> = score_a
            .keys()
            .chain(score_b.keys())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .map(|role| {
                let av = score_a.get(*role).copied();
                let bv = score_b.get(*role).copied();
                (
                    role.to_string(),
                    serde_json::json!({
                        "a": av,
                        "b": bv,
                        "delta": match (av, bv) {
                            (Some(x), Some(y)) => Some(y - x),
                            _ => None,
                        },
                    }),
                )
            })
            .collect();
        let value = serde_json::json!({
            "iterations": [a.iteration, b.iteration],
            "runs": {
                "a": { "count": runs_a, "failed": failed_a,
                       "prompt_tokens": prompt_a, "completion_tokens": completion_a },
                "b": { "count": runs_b, "failed": failed_b,
                       "prompt_tokens": prompt_b, "completion_tokens": completion_b },
            },
            "notes": { "a": a.notes.len(), "b": b.notes.len() },
            "scores": scores,
            "roles": roles,
        });
        return Ok(serde_json::to_string_pretty(&value)?);
    }
    let mut out = format!("== compare iter{} vs iter{} ==\n", a.iteration, b.iteration);
    let tok_suffix = |p: u64, c: u64| {
        if tokens {
            format!(", {p} prompt / {c} completion tokens")
        } else {
            String::new()
        }
    };
    out.push_str(&format!(
        "runs:    iter{}: {} ({} failed){}   iter{}: {} ({} failed){}\n",
        a.iteration,
        runs_a,
        failed_a,
        tok_suffix(prompt_a, completion_a),
        b.iteration,
        runs_b,
        failed_b,
        tok_suffix(prompt_b, completion_b),
    ));
    out.push_str(&format!(
        "notes:   iter{}: {}   iter{}: {}\n",
        a.iteration,
        a.notes.len(),
        b.iteration,
        b.notes.len()
    ));
    if score_a.is_empty() && score_b.is_empty() {
        out.push_str("scores:  (none in either iteration)\n");
    } else {
        out.push_str("scores:\n");
        for role in score_a
            .keys()
            .chain(score_b.keys())
            .collect::<std::collections::BTreeSet<_>>()
        {
            match (score_a.get(*role), score_b.get(*role)) {
                (Some(x), Some(y)) => {
                    out.push_str(&format!("  {role}: {x:.2} -> {y:.2} ({:+.2})\n", y - x))
                }
                (Some(x), None) => out.push_str(&format!("  {role}: {x:.2} -> (dropped)\n")),
                (None, Some(y)) => out.push_str(&format!("  {role}: (new) {y:.2}\n")),
                (None, None) => unreachable!("role came from one of the maps"),
            }
        }
    }
    out.push_str("roles:\n");
    for role in status_a
        .keys()
        .chain(status_b.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let sa = status_a.get(role.as_str()).copied().unwrap_or("absent");
        let sb = status_b.get(role.as_str()).copied().unwrap_or("absent");
        out.push_str(&format!("  {role}: {sa} -> {sb}\n"));
    }
    Ok(out)
}

fn cmd_show(project: &Path, args: &ShowArgs<'_>) -> Result<()> {
    if args.out.is_some() && !args.json && !args.markdown {
        anyhow::bail!("--out requires --json or --markdown");
    }
    let db = mad_orchestra::Db::open(&db_path_best_effort(project)?)?;
    if let Some([iter_a, iter_b]) = args.compare {
        // Side-by-side digest of two iterations (no other filters apply —
        // clap rejects the combination).
        let slice_for = |iteration: u32| -> Result<IterationSlice> {
            Ok(IterationSlice {
                iteration,
                runs: db
                    .all_runs()?
                    .into_iter()
                    .filter(|r| r.iteration == iteration)
                    .collect(),
                notes: db
                    .all_notes()?
                    .into_iter()
                    .filter(|n| n.iteration == iteration)
                    .collect(),
                scores: db
                    .all_scores()?
                    .into_iter()
                    .filter(|s| s.iteration == iteration)
                    .collect(),
            })
        };
        let a = slice_for(iter_a)?;
        let b = slice_for(iter_b)?;
        let text = show_compare(&a, &b, args.tokens, args.json)?;
        return match args.out {
            Some(path) => write_export_out(Some(path), &text),
            None => {
                print!("{text}");
                Ok(())
            }
        };
    }
    if args.json && !args.summary {
        // Machine-readable overview: same shape as `export` (runs, notes,
        // scores, token_totals, schema_version), narrowed by --role/
        // --iteration/--since/--until when given. (`--summary --json` is
        // the counts shape, handled in the digest branch below.)
        let mut value = db.export_json()?;
        if let Some(obj) = value.as_object_mut() {
            obj.insert(
                "schema_version".into(),
                serde_json::json!(db.schema_version()?),
            );
        }
        let role = args.role;
        let iteration = args.iteration;
        let (since, until) = (args.since, args.until);
        if let (Some(role), Some(obj)) = (role, value.as_object_mut()) {
            let in_window = |rec: &serde_json::Value| {
                iter_match(rec, iteration) && rec_window(rec, since, until)
            };
            let filter_runs = |runs: &serde_json::Value| -> Vec<serde_json::Value> {
                runs.as_array()
                    .into_iter()
                    .flatten()
                    .filter(|r| r["role"] == role && in_window(r))
                    .cloned()
                    .collect()
            };
            obj.insert(
                "runs".into(),
                serde_json::Value::Array(filter_runs(&obj["runs"])),
            );
            obj.insert(
                "notes".into(),
                serde_json::Value::Array(
                    obj["notes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|n| {
                            (n["from_role"] == role || n["to_role"] == role) && in_window(n)
                        })
                        .cloned()
                        .collect(),
                ),
            );
            obj.insert(
                "scores".into(),
                serde_json::Value::Array(
                    obj["scores"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|s| s["role"] == role && in_window(s))
                        .cloned()
                        .collect(),
                ),
            );
        } else if let Some(obj) = value.as_object_mut() {
            // Window-only narrowing (no --role): filter every body section.
            let in_window = |rec: &serde_json::Value| {
                iter_match(rec, iteration) && rec_window(rec, since, until)
            };
            for section in ["runs", "notes", "scores"] {
                let kept: Vec<serde_json::Value> = obj[section]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|r| in_window(r))
                    .cloned()
                    .collect();
                obj.insert(section.into(), serde_json::Value::Array(kept));
            }
        }
        let text = serde_json::to_string_pretty(&value)?;
        return write_export_out(args.out, &text);
    }
    if args.markdown || args.summary || args.stats {
        // Same filtering as the text overview, rendered as a digest,
        // per-section counts, or counts + per-recipient note summary.
        let mut runs = db.all_runs()?;
        if let Some(role) = args.role {
            runs.retain(|r| r.role == role);
        }
        runs.retain(|r| {
            iter_match_u32(r.iteration, args.iteration)
                && window_match(r.iteration, args.since, args.until)
        });
        let in_set = |iteration: u32, from: &str, to: &str| {
            (args.role.is_none_or(|role| from == role || to == role))
                && iter_match_u32(iteration, args.iteration)
                && window_match(iteration, args.since, args.until)
        };
        let notes: Vec<_> = db
            .all_notes()?
            .into_iter()
            .filter(|n| in_set(n.iteration, &n.from_role, &n.to_role))
            .collect();
        let scores: Vec<_> = db
            .all_scores()?
            .into_iter()
            .filter(|s| in_set(s.iteration, &s.role, &s.role))
            .collect();
        if args.summary && args.json {
            // `show --summary --json`: machine-readable counts (a small CI
            // health probe), honoring the same filters and `--out`.
            let counts = serde_json::json!({
                "runs_ok": runs.iter().filter(|r| r.ok).count(),
                "runs_failed": runs.iter().filter(|r| !r.ok).count(),
                "notes": notes.len(),
                "scores": scores.len(),
            });
            let text = serde_json::to_string_pretty(&counts)?;
            return write_export_out(args.out, &text);
        }
        if args.stats {
            // Counts first, then the per-recipient note digest.
            print!("{}", show_summary(&runs, &notes, &scores));
            if notes.is_empty() {
                println!("notes: no recipients match the filters");
            }
            for (to, count, newest) in notes_stats(&notes) {
                println!("  {to}: {count} notes (newest iter {newest})");
            }
        } else if args.summary {
            print!("{}", show_summary(&runs, &notes, &scores));
        } else {
            let text = show_markdown(&runs, &notes, &scores, args.tokens);
            return match args.out {
                Some(path) => write_export_out(Some(path), &text),
                None => {
                    print!("{text}");
                    Ok(())
                }
            };
        }
        return Ok(());
    }
    println!("== runs ==");
    let mut runs = db.all_runs()?;
    if let Some(role) = args.role {
        runs.retain(|r| r.role == role);
    }
    runs.retain(|r| {
        iter_match_u32(r.iteration, args.iteration)
            && window_match(r.iteration, args.since, args.until)
    });
    for r in &runs {
        println!("{}", format_run_line(r, args.tokens));
    }
    if args.tokens && !runs.is_empty() {
        let total_p: u64 = runs
            .iter()
            .filter_map(|r| r.prompt_tokens)
            .map(u64::from)
            .sum();
        let total_c: u64 = runs
            .iter()
            .filter_map(|r| r.completion_tokens)
            .map(u64::from)
            .sum();
        println!("  total tokens: {total_p} prompt / {total_c} completion");
    }
    println!("== notes ==");
    for n in db.all_notes()? {
        if let Some(role) = args.role {
            if n.from_role != role && n.to_role != role {
                continue;
            }
        }
        if !iter_match_u32(n.iteration, args.iteration)
            || !window_match(n.iteration, args.since, args.until)
        {
            continue;
        }
        println!(
            "  #{} iter{} {} -> {}: {}",
            n.id,
            n.iteration,
            n.from_role,
            if n.to_role.is_empty() {
                "team".into()
            } else {
                n.to_role.clone()
            },
            n.body
        );
    }
    println!("== scores ==");
    // Score trend: each score (newest first) is compared against the
    // previous score of the same role, printed as a delta.
    let scores = db.all_scores()?;
    for (i, s) in scores.iter().enumerate() {
        if let Some(role) = args.role {
            if s.role != role {
                continue;
            }
        }
        if !iter_match_u32(s.iteration, args.iteration)
            || !window_match(s.iteration, args.since, args.until)
        {
            continue;
        }
        let prev = scores[i + 1..].iter().find(|p| p.role == s.role);
        let trend = match prev {
            Some(p) => format!(" ({:+.2} vs iter{})", s.score - p.score, p.iteration),
            None => String::new(),
        };
        println!(
            "  #{} iter{} {}: {:.2}{trend}",
            s.id, s.iteration, s.role, s.score
        );
    }
    Ok(())
}

/// `true` when a JSON record matches an optional `--iteration` filter.
fn iter_match(record: &serde_json::Value, iteration: Option<u32>) -> bool {
    iteration.is_none_or(|i| record["iteration"].as_u64() == Some(u64::from(i)))
}

/// `true` when a typed record's iteration matches an optional
/// `--iteration` filter (the [`iter_match`] twin for non-JSON records).
fn iter_match_u32(iteration: u32, filter: Option<u32>) -> bool {
    filter.is_none_or(|i| iteration == i)
}

/// `true` when a JSON record's iteration is inside the `--since`/`--until`
/// window (see [`window_match`]).
fn rec_window(record: &serde_json::Value, since: Option<u32>, until: Option<u32>) -> bool {
    record["iteration"]
        .as_u64()
        .and_then(|i| u32::try_from(i).ok())
        .is_some_and(|i| window_match(i, since, until))
}

/// One human-readable line for a run record (shared by `show` and `runs`).
/// `tokens` controls whether per-run token usage is appended (opt-in via
/// `runs --tokens` / `show --tokens`; off by default for a short line).
fn format_run_line(r: &mad_orchestra::db::Run, tokens: bool) -> String {
    let token_suffix = if tokens {
        format!(
            " (tok {}/{})",
            r.prompt_tokens.unwrap_or(0),
            r.completion_tokens.unwrap_or(0)
        )
    } else {
        String::new()
    };
    format!(
        "  #{} iter{} stage{} {} [{}]{}{}{}{}",
        r.id,
        r.iteration,
        r.stage,
        r.role,
        if r.ok { "ok" } else { "FAIL" },
        r.variant
            .as_deref()
            .map(|v| format!(" ({v})"))
            .unwrap_or_default(),
        r.error
            .as_deref()
            .map(|e| format!(" — {e}"))
            .unwrap_or_default(),
        r.label
            .as_deref()
            .map(|l| format!(" label={l}"))
            .unwrap_or_default(),
        token_suffix
    )
}

/// One Markdown bullet line for a run (shared by `runs --markdown` and
/// `show --markdown`): id, role, status, variant, and the summary (or the
/// error for failed runs) flattened to one line; `tokens` appends the
/// per-run token usage.
fn run_bullet(r: &mad_orchestra::db::Run, tokens: bool) -> String {
    let mut line = format!(
        "- `#{}` **{}** [{}]",
        r.id,
        r.role,
        if r.ok { "ok" } else { "FAIL" }
    );
    if let Some(v) = r.variant.as_deref() {
        line.push_str(&format!(" ({v})"));
    }
    let detail = if r.ok {
        r.summary.as_str()
    } else {
        r.error.as_deref().unwrap_or_default()
    };
    if !detail.is_empty() {
        line.push_str(&format!(" — {}", detail.replace('\n', " ")));
    }
    if tokens {
        line.push_str(&format!(
            " (tok {}/{})",
            r.prompt_tokens.unwrap_or(0),
            r.completion_tokens.unwrap_or(0)
        ));
    }
    line.push('\n');
    line
}

/// Markdown digest for `runs --markdown`: a heading, then one
/// `## Iteration N` section per iteration (in the order the runs were
/// given) with one bullet per run. Mirrors [`notes_markdown`]; `tokens`
/// appends per-run usage and a total-tokens line.
fn runs_markdown(runs: &[mad_orchestra::db::Run], tokens: bool) -> String {
    let mut out = String::from("# Runs\n\n");
    if runs.is_empty() {
        out.push_str("_No runs match the filters._\n");
        return out;
    }
    let mut current: Option<u32> = None;
    for r in runs {
        if current != Some(r.iteration) {
            out.push_str(&format!("## Iteration {}\n\n", r.iteration));
            current = Some(r.iteration);
        }
        out.push_str(&run_bullet(r, tokens));
    }
    if tokens {
        let total_p: u64 = runs
            .iter()
            .filter_map(|r| r.prompt_tokens)
            .map(u64::from)
            .sum();
        let total_c: u64 = runs
            .iter()
            .filter_map(|r| r.completion_tokens)
            .map(u64::from)
            .sum();
        out.push_str(&format!(
            "\nTotal tokens: {total_p} prompt / {total_c} completion\n"
        ));
    }
    out
}

/// Per-role run digest for `runs --stats`: `(role, runs, failures, prompt
/// tokens, completion tokens, newest iteration)`, most-runs role first
/// then alphabetical; mirrors [`notes_stats`]/[`scores_stats`].
fn runs_stats(runs: &[mad_orchestra::db::Run]) -> Vec<(String, u64, u64, u64, u64, u32)> {
    use std::collections::BTreeMap;
    let mut map: BTreeMap<String, (u64, u64, u64, u64, u32)> = BTreeMap::new();
    for r in runs {
        let entry = map.entry(r.role.clone()).or_insert((0, 0, 0, 0, 0));
        entry.0 += 1;
        if !r.ok {
            entry.1 += 1;
        }
        entry.2 += u64::from(r.prompt_tokens.unwrap_or(0));
        entry.3 += u64::from(r.completion_tokens.unwrap_or(0));
        entry.4 = entry.4.max(r.iteration);
    }
    let mut out: Vec<(String, u64, u64, u64, u64, u32)> = map
        .into_iter()
        .map(|(role, (runs, failed, prompt, completion, latest))| {
            (role, runs, failed, prompt, completion, latest)
        })
        .collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// Count lines for `show --summary`: one line per section (runs with the
/// failure count, notes, scores), no listing.
fn show_summary(
    runs: &[mad_orchestra::db::Run],
    notes: &[mad_orchestra::db::StoredNote],
    scores: &[mad_orchestra::db::Score],
) -> String {
    let failed = runs.iter().filter(|r| !r.ok).count();
    format!(
        "runs: {} ({} failed)\nnotes: {}\nscores: {}\n",
        runs.len(),
        failed,
        notes.len(),
        scores.len()
    )
}

/// Markdown digest for `show --markdown`: one `## Runs`/`## Notes`/
/// `## Scores` section with the already-filtered records as bullets (same
/// bullets as the per-listing digests); empty sections list a placeholder.
fn show_markdown(
    runs: &[mad_orchestra::db::Run],
    notes: &[mad_orchestra::db::StoredNote],
    scores: &[mad_orchestra::db::Score],
    tokens: bool,
) -> String {
    let placeholder = |name: &str| format!("_No {name} match the filters._\n");
    let mut out = String::from("# Overview\n");
    out.push_str("\n## Runs\n\n");
    if runs.is_empty() {
        out.push_str(&placeholder("runs"));
    } else {
        for r in runs {
            out.push_str(&run_bullet(r, tokens));
        }
        if tokens {
            let total_p: u64 = runs
                .iter()
                .filter_map(|r| r.prompt_tokens)
                .map(u64::from)
                .sum();
            let total_c: u64 = runs
                .iter()
                .filter_map(|r| r.completion_tokens)
                .map(u64::from)
                .sum();
            out.push_str(&format!(
                "\nTotal tokens: {total_p} prompt / {total_c} completion\n"
            ));
        }
    }
    out.push_str("\n## Notes\n\n");
    if notes.is_empty() {
        out.push_str(&placeholder("notes"));
    } else {
        for n in notes {
            out.push_str(&note_bullet(n));
        }
    }
    out.push_str("\n## Scores\n\n");
    if scores.is_empty() {
        out.push_str(&placeholder("scores"));
    } else {
        for s in scores {
            out.push_str(&score_bullet(s));
        }
    }
    out
}

/// Argument bundle for [`cmd_runs`] (kept in a struct to stay under the
/// clippy argument-count limit).
struct RunsArgs<'a> {
    role: Option<&'a str>,
    iteration: Option<u32>,
    failed: bool,
    ever_failed: bool,
    since: Option<u32>,
    until: Option<u32>,
    sort: RunSort,
    search: Option<&'a str>,
    failed_with_reason: Option<&'a str>,
    error_kind: Option<&'a str>,
    tokens_gt: Option<u64>,
    tokens_lt: Option<u64>,
    older_than: Option<u64>,
    label: Option<&'a str>,
    last_failure: bool,
    limit: Option<usize>,
    offset: Option<usize>,
    json: bool,
    total: bool,
    tokens: bool,
    markdown: bool,
    stats: bool,
    out: Option<PathBuf>,
}

fn cmd_runs(project: &Path, args: &RunsArgs<'_>) -> Result<()> {
    use mad_orchestra::db::RunFilter;

    ensure_iteration_window(args.since, args.until)?;
    if args.out.is_some() && !args.json && !args.markdown {
        anyhow::bail!("--out requires --json or --markdown");
    }
    if let Some(kind) = args.error_kind {
        anyhow::ensure!(
            matches!(kind, "timeout" | "output" | "engine"),
            "--error-kind must be one of timeout/output/engine, got `{kind}`"
        );
    }
    let db = mad_orchestra::Db::open(&db_path_best_effort(project)?)?;
    let filter = RunFilter {
        role: args.role,
        iteration: args.iteration,
        failed: if args.failed { Some(true) } else { None },
        ever_failed: args.ever_failed,
        since: args.since,
        until: args.until,
        search: args.search,
        failed_with_reason: args.failed_with_reason,
        error_kind: args.error_kind,
        tokens_gt: args.tokens_gt,
        tokens_lt: args.tokens_lt,
        older_than: args.older_than,
        limit: args.limit,
        offset: args.offset,
        label: args.label,
    };
    if args.last_failure {
        // One-shot digest of the newest failed run for CI alerting hooks:
        // ignores the other filters' pagination, honours the narrowing ones
        // (role/iteration/windows) so a per-role alert is possible.
        let newest = db.query_runs(&RunFilter {
            failed: Some(true),
            limit: Some(1),
            ..filter
        })?;
        match newest.first() {
            None => {
                if args.json {
                    let text = serde_json::to_string_pretty(&serde_json::json!({
                        "failed": null,
                    }))?;
                    return write_export_out(args.out.as_deref(), &text);
                }
                println!("no failed runs match the filters");
            }
            Some(r) => {
                let kind = mad_orchestra::db::run_error_kind(r.ok, r.error.as_deref());
                if args.json {
                    let text = serde_json::to_string_pretty(&serde_json::json!({
                        "failed": {
                            "id": r.id,
                            "iteration": r.iteration,
                            "stage": r.stage,
                            "role": r.role,
                            "error": r.error,
                            "error_kind": kind,
                            "label": r.label,
                        },
                    }))?;
                    return write_export_out(args.out.as_deref(), &text);
                } else {
                    println!(
                        "last failure: #{} iter{} stage{} {} [{}]{}",
                        r.id,
                        r.iteration,
                        r.stage,
                        r.role,
                        kind.unwrap_or("engine"),
                        r.label
                            .as_deref()
                            .map(|l| format!(" label={l}"))
                            .unwrap_or_default()
                    );
                    if let Some(e) = r.error.as_deref() {
                        println!("  error: {e}");
                    }
                }
            }
        }
        return Ok(());
    }
    if args.stats {
        // Stats cover every matching run, so ignore pagination.
        let all = db.query_runs(&RunFilter {
            limit: None,
            offset: None,
            ..filter
        })?;
        let stats = runs_stats(&all);
        if args.json {
            // Machine-readable shape for automation: per-role entries in
            // the same order as the text output.
            let value = serde_json::json!({
                "stats": stats.iter().map(|(role, runs, failed, prompt, completion, latest)| serde_json::json!({
                    "role": role, "runs": runs, "failed": failed,
                    "prompt_tokens": prompt, "completion_tokens": completion,
                    "latest_iteration": latest,
                })).collect::<Vec<_>>(),
            });
            let text = serde_json::to_string_pretty(&value)?;
            return write_export_out(args.out.as_deref(), &text);
        }
        if stats.is_empty() {
            println!("no runs match the filters");
        }
        for (role, runs, failed, prompt, completion, latest) in stats {
            println!(
                "  {role}: {runs} runs ({failed} failed), {prompt}/{completion} tokens, latest iter {latest}"
            );
        }
        return Ok(());
    }
    let mut runs = db.query_runs(&filter)?;
    mad_orchestra::db::sort_runs(&mut runs, args.sort);
    if args.json {
        // Each run carries a stable `error_kind` slug (null for successes)
        // so CI can chart failure modes without matching message text.
        let items: Vec<serde_json::Value> = runs
            .iter()
            .map(|r| {
                let mut value = serde_json::to_value(r)?;
                if let Some(obj) = value.as_object_mut() {
                    obj.insert(
                        "error_kind".to_string(),
                        serde_json::json!(mad_orchestra::db::run_error_kind(
                            r.ok,
                            r.error.as_deref()
                        )),
                    );
                }
                Ok(value)
            })
            .collect::<Result<Vec<_>>>()?;
        let text = if args.total {
            let total = db.count_runs(&filter)?;
            serde_json::to_string_pretty(&serde_json::json!({
                "total": total,
                "items": items,
            }))?
        } else {
            serde_json::to_string_pretty(&items)?
        };
        return write_export_out(args.out.as_deref(), &text);
    }
    if args.markdown {
        let text = runs_markdown(&runs, args.tokens);
        return match args.out.as_deref() {
            Some(path) => write_export_out(Some(path), &text),
            None => {
                print!("{text}");
                Ok(())
            }
        };
    }
    for r in &runs {
        println!("{}", format_run_line(r, args.tokens));
    }
    if runs.is_empty() {
        println!("no runs match the filters");
    }
    if args.tokens && !runs.is_empty() {
        let total_p: u64 = runs
            .iter()
            .filter_map(|r| r.prompt_tokens)
            .map(u64::from)
            .sum();
        let total_c: u64 = runs
            .iter()
            .filter_map(|r| r.completion_tokens)
            .map(u64::from)
            .sum();
        println!("  total tokens: {total_p} prompt / {total_c} completion");
    }
    Ok(())
}

/// Argument bundle for [`cmd_notes`] (kept in a struct to stay under the
/// clippy argument-count limit).
struct NotesArgs<'a> {
    to: Option<&'a str>,
    from: Option<&'a str>,
    iteration: Option<u32>,
    since: Option<u32>,
    until: Option<u32>,
    search: Option<&'a str>,
    sort: NoteSort,
    limit: Option<usize>,
    offset: Option<usize>,
    json: bool,
    total: bool,
    markdown: bool,
    stats: bool,
    out: Option<PathBuf>,
    unread: bool,
    mark_read: bool,
}

/// State-table key for the `notes --mark-read` watermark (the newest note id
/// the caller has processed; `notes --unread` lists everything above it).
const READ_MARKER_KEY: &str = "notes.read_marker";

fn cmd_notes(project: &Path, args: &NotesArgs<'_>) -> Result<()> {
    use mad_orchestra::db::NoteFilter;

    ensure_iteration_window(args.since, args.until)?;
    if args.out.is_some() && !args.json && !args.markdown {
        anyhow::bail!("--out requires --json or --markdown");
    }
    let db = mad_orchestra::Db::open(&db_path_best_effort(project)?)?;
    if args.mark_read {
        // Poller bookkeeping: advance the marker to the newest note id.
        let marker = db.max_note_id()?;
        db.set_state(READ_MARKER_KEY, &marker.to_string())?;
        if args.json {
            let text = serde_json::to_string_pretty(&serde_json::json!({
                "marker": marker,
            }))?;
            return write_export_out(args.out.as_deref(), &text);
        }
        println!("read marker set to note #{marker}");
        return Ok(());
    }
    let min_id = if args.unread {
        db.get_state(READ_MARKER_KEY)?
            .map(|v| {
                v.parse::<i64>()
                    .with_context(|| format!("corrupt {READ_MARKER_KEY} state: `{v}`"))
            })
            .transpose()?
            .map(|id| id + 1)
    } else {
        None
    };
    let filter = NoteFilter {
        to: args.to,
        from: args.from,
        iteration: args.iteration,
        since: args.since,
        until: args.until,
        search: args.search,
        limit: args.limit,
        offset: args.offset,
        min_id,
    };
    if args.stats {
        // Stats cover every matching note, so ignore pagination.
        let all = db.query_notes(&NoteFilter {
            limit: None,
            offset: None,
            ..filter
        })?;
        let stats = notes_stats(&all);
        if args.json {
            // Machine-readable shape for automation: an array of per-
            // recipient entries, newest-recipient first (same order).
            let value = serde_json::json!({
                "stats": stats.iter().map(|(to, count, newest)| serde_json::json!({
                    "to": to, "count": count, "newest_iteration": newest,
                })).collect::<Vec<_>>(),
            });
            let text = serde_json::to_string_pretty(&value)?;
            return write_export_out(args.out.as_deref(), &text);
        }
        if stats.is_empty() {
            println!("no notes match the filters");
        }
        for (to, count, newest) in stats {
            println!("  {to}: {count} notes (newest iter {newest})");
        }
        return Ok(());
    }
    let mut notes = db.query_notes(&filter)?;
    mad_orchestra::db::sort_notes(&mut notes, args.sort);
    if args.json {
        let text = if args.total {
            let total = db.count_notes(&filter)?;
            serde_json::to_string_pretty(&serde_json::json!({
                "total": total,
                "items": notes,
            }))?
        } else {
            serde_json::to_string_pretty(&notes)?
        };
        return write_export_out(args.out.as_deref(), &text);
    }
    if args.markdown {
        let text = notes_markdown(&notes);
        return match args.out.as_deref() {
            Some(path) => write_export_out(Some(path), &text),
            None => {
                print!("{text}");
                Ok(())
            }
        };
    }
    for n in &notes {
        println!(
            "  #{} iter{} {} -> {}: {}",
            n.id,
            n.iteration,
            n.from_role,
            if n.to_role.is_empty() {
                "team".into()
            } else {
                n.to_role.clone()
            },
            n.body
        );
    }
    if notes.is_empty() {
        println!("no notes match the filters");
    }
    Ok(())
}

/// Per-recipient note summary for `notes --stats`: `(recipient, count,
/// newest iteration)`, most notes first then alphabetical by recipient;
/// broadcasts (empty recipient) render as `team`.
fn notes_stats(notes: &[mad_orchestra::db::StoredNote]) -> Vec<(String, u64, u32)> {
    use std::collections::BTreeMap;
    let mut map: BTreeMap<String, (u64, u32)> = BTreeMap::new();
    for n in notes {
        let to = if n.to_role.is_empty() {
            "team".to_string()
        } else {
            n.to_role.clone()
        };
        let entry = map.entry(to).or_insert((0, 0));
        entry.0 += 1;
        entry.1 = entry.1.max(n.iteration);
    }
    let mut out: Vec<(String, u64, u32)> = map.into_iter().map(|(k, (c, m))| (k, c, m)).collect();
    out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    out
}

/// One Markdown bullet line for a note (shared by `notes --markdown` and
/// `show --markdown`): id, author, recipient (`team` for broadcasts), and
/// the body flattened to one line.
fn note_bullet(n: &mad_orchestra::db::StoredNote) -> String {
    let to = if n.to_role.is_empty() {
        "team"
    } else {
        &n.to_role
    };
    let body = n.body.replace('\n', " ");
    format!("- `#{}` **{}** -> {to}: {body}\n", n.id, n.from_role)
}

/// Render notes as a Markdown digest: a heading, then one `## Iteration N`
/// section per iteration (in the order the notes were given) with bullet
/// lines `- **from** -> to: body`. Broadcasts render as `-> team`. Multi-line
/// bodies are flattened so each note stays one bullet.
fn notes_markdown(notes: &[mad_orchestra::db::StoredNote]) -> String {
    let mut out = String::from("# Notes\n\n");
    if notes.is_empty() {
        out.push_str("_No notes match the filters._\n");
        return out;
    }
    let mut current: Option<u32> = None;
    for n in notes {
        if current != Some(n.iteration) {
            out.push_str(&format!("## Iteration {}\n\n", n.iteration));
            current = Some(n.iteration);
        }
        out.push_str(&note_bullet(n));
    }
    out
}

/// Argument bundle for [`cmd_scores`] (kept in a struct to stay under the
/// clippy argument-count limit).
struct ScoresArgs<'a> {
    role: Option<&'a str>,
    iteration: Option<u32>,
    since: Option<u32>,
    until: Option<u32>,
    search: Option<&'a str>,
    min: Option<f64>,
    max: Option<f64>,
    sort: ScoreSort,
    limit: Option<usize>,
    offset: Option<usize>,
    json: bool,
    total: bool,
    markdown: bool,
    stats: bool,
    out: Option<PathBuf>,
}

fn cmd_scores(project: &Path, args: &ScoresArgs<'_>) -> Result<()> {
    use mad_orchestra::db::ScoreFilter;

    ensure_iteration_window(args.since, args.until)?;
    if args.out.is_some() && !args.json && !args.markdown {
        anyhow::bail!("--out requires --json or --markdown");
    }
    let db = mad_orchestra::Db::open(&db_path_best_effort(project)?)?;
    let filter = ScoreFilter {
        role: args.role,
        iteration: args.iteration,
        since: args.since,
        until: args.until,
        search: args.search,
        min: args.min,
        max: args.max,
        limit: args.limit,
        offset: args.offset,
    };
    if args.stats {
        // Stats cover every matching score, so ignore pagination.
        let all = db.query_scores(&ScoreFilter {
            limit: None,
            offset: None,
            ..filter
        })?;
        let stats = mad_orchestra::db::scores_stats(&all);
        if args.json {
            // Machine-readable shape for automation: per-role entries in
            // the same order as the text output.
            let value = serde_json::json!({
                "stats": stats.iter().map(|(role, latest, best, avg, count)| serde_json::json!({
                    "role": role, "latest_score": latest, "best_score": best,
                    "average_score": avg, "count": count,
                })).collect::<Vec<_>>(),
            });
            let text = serde_json::to_string_pretty(&value)?;
            return write_export_out(args.out.as_deref(), &text);
        }
        if stats.is_empty() {
            println!("no scores match the filters");
        }
        for (role, latest, best, avg, count) in stats {
            println!("  {role}: latest {latest:.2} best {best:.2} avg {avg:.2} ({count} scores)");
        }
        return Ok(());
    }
    let mut scores = db.query_scores(&filter)?;
    mad_orchestra::db::sort_scores(&mut scores, args.sort);
    if args.json {
        let text = if args.total {
            let total = db.count_scores(&filter)?;
            serde_json::to_string_pretty(&serde_json::json!({
                "total": total,
                "items": scores,
            }))?
        } else {
            serde_json::to_string_pretty(&scores)?
        };
        return write_export_out(args.out.as_deref(), &text);
    }
    if args.markdown {
        let text = scores_markdown(&scores);
        return match args.out.as_deref() {
            Some(path) => write_export_out(Some(path), &text),
            None => {
                print!("{text}");
                Ok(())
            }
        };
    }
    for s in &scores {
        println!(
            "  #{} iter{} {} score: {:.2}",
            s.id, s.iteration, s.role, s.score
        );
    }
    if scores.is_empty() {
        println!("no scores match the filters");
    }
    Ok(())
}

/// One Markdown bullet line for a score (shared by `scores --markdown` and
/// `show --markdown`).
fn score_bullet(s: &mad_orchestra::db::Score) -> String {
    format!("- `#{}` **{}**: {:.2}\n", s.id, s.role, s.score)
}

/// Markdown digest for `scores --markdown`: a heading, then one
/// `## Iteration N` section per iteration (in the order the scores were
/// given) with one bullet per score. Mirrors [`notes_markdown`].
fn scores_markdown(scores: &[mad_orchestra::db::Score]) -> String {
    let mut out = String::from("# Scores\n\n");
    if scores.is_empty() {
        out.push_str("_No scores match the filters._\n");
        return out;
    }
    let mut current: Option<u32> = None;
    for s in scores {
        if current != Some(s.iteration) {
            out.push_str(&format!("## Iteration {}\n\n", s.iteration));
            current = Some(s.iteration);
        }
        out.push_str(&score_bullet(s));
    }
    out
}

/// Argument bundle for [`cmd_export`] (kept in a struct to stay under the
/// clippy argument-count limit).
struct ExportArgs<'a> {
    project: &'a Path,
    compact: bool,
    markdown: bool,
    role: Option<&'a str>,
    iteration: Option<u32>,
    since: Option<u32>,
    until: Option<u32>,
    out: Option<&'a Path>,
    tokens_only: bool,
    notes_only: bool,
    runs_only: bool,
    failed_only: bool,
    runs_fields: Option<&'a str>,
    notes_fields: Option<&'a str>,
    scores_fields: Option<&'a str>,
    scores_only: bool,
    schema_only: bool,
    include_state: bool,
    state_only: bool,
    generated_at: Option<&'a str>,
}

/// The fields a serialized [`mad_orchestra::db::Run`] carries — the valid
/// targets of `export --runs-fields`.
const RUN_FIELDS: &[&str] = &[
    "id",
    "iteration",
    "stage",
    "role",
    "variant",
    "ok",
    "summary",
    "error",
    "prompt_tokens",
    "completion_tokens",
    "label",
];

/// The fields a serialized [`mad_orchestra::db::StoredNote`] carries — the
/// valid targets of `export --notes-fields`.
const NOTE_FIELDS: &[&str] = &["id", "iteration", "from_role", "to_role", "body"];

/// Parse `export --runs-fields <csv>` (shared [`parse_field_projection`]
/// helper lives in `mad_orchestra::db` with the `?fields=` API params).
fn parse_runs_fields(csv: &str) -> Result<Vec<String>> {
    mad_orchestra::db::parse_field_projection(csv, RUN_FIELDS, "--runs-fields")
}

/// Parse `export --notes-fields <csv>`.
fn parse_notes_fields(csv: &str) -> Result<Vec<String>> {
    mad_orchestra::db::parse_field_projection(csv, NOTE_FIELDS, "--notes-fields")
}

/// The fields a serialized [`mad_orchestra::db::Score`] carries — the valid
/// targets of `export --scores-fields`.
const SCORE_FIELDS: &[&str] = &["id", "iteration", "role", "score"];

/// Parse `export --scores-fields <csv>`.
fn parse_scores_fields(csv: &str) -> Result<Vec<String>> {
    mad_orchestra::db::parse_field_projection(csv, SCORE_FIELDS, "--scores-fields")
}

/// The `state` key/value pairs of a db as a JSON object (sorted keys).
fn state_section(db: &mad_orchestra::Db) -> Result<serde_json::Value> {
    let pairs: serde_json::Map<String, serde_json::Value> = db
        .state_pairs()?
        .into_iter()
        .map(|(k, v)| (k, serde_json::Value::String(v)))
        .collect();
    Ok(serde_json::Value::Object(pairs))
}

fn cmd_export(args: &ExportArgs<'_>) -> Result<()> {
    // Validate a pinned stamp up front so `--generated-at` typos fail fast.
    if let Some(s) = args.generated_at {
        anyhow::ensure!(
            mad_orchestra::timestamp::is_rfc3339_utc(s),
            "--generated-at must be RFC 3339 UTC like 2026-01-01T00:00:00Z, got `{s}`"
        );
    }
    // An inverted iteration window would silently dump nothing.
    ensure_iteration_window(args.since, args.until)?;
    let project = args.project;
    // The data dump works even when project.toml is missing or invalid —
    // only the `pipeline` section is then omitted (with a warning below).
    // Fall back to the db next to the project file for db-path resolution.
    let db_path = match mad_orchestra::config::ProjectConfig::load(project) {
        Ok(_) => db_path_for(project)?,
        Err(_) => project_dir_fallback(project).join("orchestra.db"),
    };
    let db = mad_orchestra::Db::open(&db_path)?;
    if args.schema_only {
        // Cheap compatibility probe: stamp only, no run/note/score reads and
        // no pipeline section (the point is to stay fast on large dbs).
        let mut value = serde_json::json!({
            "schema_version": db.schema_version()?,
        });
        let stamp = args
            .generated_at
            .map(str::to_string)
            .unwrap_or_else(mad_orchestra::timestamp::now_rfc3339_utc);
        value
            .as_object_mut()
            .expect("json object")
            .insert("generated_at".to_string(), serde_json::json!(stamp));
        let text = if args.markdown {
            export_markdown(&value)
        } else if args.compact {
            serde_json::to_string(&value)?
        } else {
            serde_json::to_string_pretty(&value)?
        };
        return write_export_out(args.out, &text);
    }
    let mut value = if let Some(role) = args.role {
        db.export_json_role(role)?
    } else if let Some(iteration) = args.iteration {
        db.export_json_iteration(iteration)?
    } else if args.since.is_some() || args.until.is_some() {
        // Iteration window: `--since` alone is the cumulative dump, `--until`
        // alone caps from the start, both together bound the range.
        db.export_json_range(args.since.unwrap_or(0), args.until.unwrap_or(u32::MAX))?
    } else {
        db.export_json()?
    };
    // Section filters (mutually exclusive per the CLI): `--tokens-only` keeps
    // just token_totals; `--notes-only`/`--runs-only`/`--scores-only` keep one
    // body section; `--state-only` keeps just the `state` section.
    let drop: &[&str] = if args.tokens_only {
        &["runs", "notes", "scores"]
    } else if args.notes_only {
        &["runs", "scores"]
    } else if args.runs_only {
        &["notes", "scores"]
    } else if args.scores_only {
        &["runs", "notes"]
    } else if args.state_only {
        &["runs", "notes", "scores", "token_totals"]
    } else {
        &[]
    };
    if !drop.is_empty() {
        if let Some(obj) = value.as_object_mut() {
            for key in drop {
                obj.remove(*key);
            }
        }
    }
    if args.failed_only {
        // Triage dump: keep only terminal failures in the runs section.
        if let Some(obj) = value.as_object_mut() {
            if let Some(runs) = obj.get_mut("runs").and_then(|r| r.as_array_mut()) {
                runs.retain(|r| r.get("ok").and_then(|ok| ok.as_bool()) == Some(false));
            }
        }
    }
    if let Some(csv) = args.runs_fields {
        // Field projection: trim each run object to the requested fields
        // (validated + ordered by the parse, so every key exists).
        let fields = parse_runs_fields(csv)?;
        if let Some(obj) = value.as_object_mut() {
            if let Some(runs) = obj.get_mut("runs").and_then(|r| r.as_array_mut()) {
                for run in runs.iter_mut() {
                    if let Some(map) = run.as_object() {
                        let kept: serde_json::Map<String, serde_json::Value> = fields
                            .iter()
                            .filter_map(|f| {
                                map.get_key_value(f.as_str())
                                    .map(|(k, v)| (k.clone(), v.clone()))
                            })
                            .collect();
                        *run = serde_json::Value::Object(kept);
                    }
                }
            }
        }
    }
    if let Some(csv) = args.notes_fields {
        // Field projection: trim each note object to the requested fields
        // (validated + ordered by the parse, so every key exists).
        let fields = parse_notes_fields(csv)?;
        if let Some(obj) = value.as_object_mut() {
            if let Some(notes) = obj.get_mut("notes").and_then(|n| n.as_array_mut()) {
                for note in notes.iter_mut() {
                    if let Some(map) = note.as_object() {
                        let kept: serde_json::Map<String, serde_json::Value> = fields
                            .iter()
                            .filter_map(|f| {
                                map.get_key_value(f.as_str())
                                    .map(|(k, v)| (k.clone(), v.clone()))
                            })
                            .collect();
                        *note = serde_json::Value::Object(kept);
                    }
                }
            }
        }
    }
    if let Some(csv) = args.scores_fields {
        // Field projection: trim each score object to the requested fields
        // (validated + ordered by the parse, so every key exists).
        let fields = parse_scores_fields(csv)?;
        if let Some(obj) = value.as_object_mut() {
            if let Some(scores) = obj.get_mut("scores").and_then(|s| s.as_array_mut()) {
                for score in scores.iter_mut() {
                    if let Some(map) = score.as_object() {
                        let kept: serde_json::Map<String, serde_json::Value> = fields
                            .iter()
                            .filter_map(|f| {
                                map.get_key_value(f.as_str())
                                    .map(|(k, v)| (k.clone(), v.clone()))
                            })
                            .collect();
                        *score = serde_json::Value::Object(kept);
                    }
                }
            }
        }
    }
    // The state table rides along with `--include-state`/`--state-only`.
    if args.include_state || args.state_only {
        if let Some(obj) = value.as_object_mut() {
            obj.insert("state".to_string(), state_section(&db)?);
        }
    }
    // Tie the dump to its db schema so external tools can detect a dump
    // written against a different schema version than they expect, and stamp
    // when it was generated so repeated dumps can be told apart.
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "schema_version".to_string(),
            serde_json::json!(db.schema_version()?),
        );
        // A pinned stamp (reproducible dumps) wins over the wall clock.
        let stamp = args
            .generated_at
            .map(str::to_string)
            .unwrap_or_else(mad_orchestra::timestamp::now_rfc3339_utc);
        obj.insert("generated_at".to_string(), serde_json::json!(stamp));
    }
    // Make the dump self-describing: when project.toml loads, record the
    // resolved pipeline (stage roles + iteration count) alongside the data.
    match mad_orchestra::config::ProjectConfig::load(project) {
        Ok(cfg) => {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("pipeline".to_string(), pipeline_section(&cfg));
            }
        }
        Err(err) => {
            eprintln!("warning: cannot read pipeline config, omitting `pipeline` section: {err}");
        }
    }
    let text = if args.markdown {
        export_markdown(&value)
    } else if args.compact {
        serde_json::to_string(&value)?
    } else {
        serde_json::to_string_pretty(&value)?
    };
    write_export_out(args.out, &text)
}

/// Render the export dump as a human-readable Markdown digest. Sections
/// absent from `value` (dropped by the `--tokens-only`/`--runs-only`/…
/// filters or never dumped) are skipped entirely; present-but-empty sections
/// get a placeholder line. Field projections (`--runs-fields`/`--notes-fields`)
/// may have trimmed keys, so every field read is optional.
fn export_markdown(value: &serde_json::Value) -> String {
    let mut out = String::from("# MAD-Orchestra Export\n\n");
    // Stamps first, so a digest can always be told apart from another.
    let mut stamps = Vec::new();
    if let Some(v) = value.get("schema_version") {
        stamps.push(format!("schema v{}", v));
    }
    if let Some(v) = value.get("generated_at").and_then(|v| v.as_str()) {
        stamps.push(format!("generated {v}"));
    }
    if !stamps.is_empty() {
        out.push_str(&format!("{}  \n", stamps.join(" · ")));
    }
    // Resolved pipeline (only present when project.toml loaded).
    if let Some(p) = value.get("pipeline") {
        out.push_str("\n## Pipeline\n\n");
        if let Some(iterations) = p.get("iterations").and_then(|v| v.as_u64()) {
            out.push_str(&format!("- {iterations} iteration(s)\n"));
        }
        if let Some(stages) = p.get("stages").and_then(|v| v.as_array()) {
            let rendered: Vec<String> = stages
                .iter()
                .map(|s| match s {
                    serde_json::Value::String(role) => role.clone(),
                    serde_json::Value::Array(group) => group
                        .iter()
                        .filter_map(|r| r.as_str())
                        .collect::<Vec<_>>()
                        .join(" + "),
                    _ => "?".to_string(),
                })
                .map(|s| format!("`{s}`"))
                .collect();
            out.push_str(&format!("- chain: {}\n", rendered.join(" → ")));
        }
    }
    // Runs: one bullet per run object, tolerant of projected fields.
    if let Some(runs) = value.get("runs").and_then(|v| v.as_array()) {
        out.push_str("\n## Runs\n\n");
        if runs.is_empty() {
            out.push_str("_No runs in this dump._\n");
        }
        for r in runs {
            let id = r.get("id").map(|v| v.to_string()).unwrap_or_default();
            let role = r.get("role").and_then(|v| v.as_str()).unwrap_or("?");
            let status = match r.get("ok").and_then(|v| v.as_bool()) {
                Some(true) => "ok",
                Some(false) => "FAIL",
                None => "?",
            };
            let mut line = format!("- `#{id}` **{role}** [{status}]");
            if let Some(it) = r.get("iteration").and_then(|v| v.as_u64()) {
                line.push_str(&format!(" (iter {it})"));
            }
            // Failed runs carry an empty summary, so fall through to `error`
            // when the summary is missing OR blank.
            let detail = r
                .get("summary")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| r.get("error").and_then(|v| v.as_str()))
                .unwrap_or("");
            if !detail.is_empty() {
                line.push_str(&format!(" — {}", detail.replace('\n', " ")));
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    // Notes: one bullet per note, broadcast addressed notes as `-> team`.
    if let Some(notes) = value.get("notes").and_then(|v| v.as_array()) {
        out.push_str("\n## Notes\n\n");
        if notes.is_empty() {
            out.push_str("_No notes in this dump._\n");
        }
        for n in notes {
            let id = n.get("id").map(|v| v.to_string()).unwrap_or_default();
            let from = n.get("from_role").and_then(|v| v.as_str()).unwrap_or("?");
            let to = n.get("to_role").and_then(|v| v.as_str()).unwrap_or("");
            let to = if to.is_empty() { "team" } else { to };
            let body = n.get("body").and_then(|v| v.as_str()).unwrap_or("");
            let mut line = format!("- `#{id}` **{from}** -> {to}");
            if let Some(it) = n.get("iteration").and_then(|v| v.as_u64()) {
                line.push_str(&format!(" (iter {it})"));
            }
            if !body.is_empty() {
                line.push_str(&format!(": {}", body.replace('\n', " ")));
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    // Scores: one bullet per score.
    if let Some(scores) = value.get("scores").and_then(|v| v.as_array()) {
        out.push_str("\n## Scores\n\n");
        if scores.is_empty() {
            out.push_str("_No scores in this dump._\n");
        }
        for s in scores {
            let id = s.get("id").map(|v| v.to_string()).unwrap_or_default();
            let role = s.get("role").and_then(|v| v.as_str()).unwrap_or("?");
            let score = s.get("score").and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
            let mut line = format!("- `#{id}` **{role}**: {score:.2}");
            if let Some(it) = s.get("iteration").and_then(|v| v.as_u64()) {
                line.push_str(&format!(" (iter {it})"));
            }
            out.push_str(&line);
            out.push('\n');
        }
    }
    // Token totals: a table plus a total row.
    if let Some(totals) = value.get("token_totals").and_then(|v| v.as_array()) {
        out.push_str("\n## Token totals\n\n");
        if totals.is_empty() {
            out.push_str("_No token usage in this dump._\n");
        } else {
            out.push_str("| Iter | Role | Runs | Prompt | Completion |\n");
            out.push_str("|---:|---|---:|---:|---:|\n");
            let mut tp = 0u64;
            let mut tc = 0u64;
            for t in totals {
                let it = t.get("iteration").and_then(|v| v.as_u64()).unwrap_or(0);
                let role = t.get("role").and_then(|v| v.as_str()).unwrap_or("?");
                let runs = t.get("runs").and_then(|v| v.as_u64()).unwrap_or(0);
                let p = t.get("prompt_tokens").and_then(|v| v.as_u64()).unwrap_or(0);
                let c = t
                    .get("completion_tokens")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                tp += p;
                tc += c;
                out.push_str(&format!("| {it} | {role} | {runs} | {p} | {c} |\n"));
            }
            out.push_str(&format!("| **total** | | | **{tp}** | **{tc}** |\n"));
        }
    }
    // State key/values, when included.
    if let Some(state) = value.get("state") {
        out.push_str("\n## State\n\n");
        if let Some(obj) = state.as_object() {
            if obj.is_empty() {
                out.push_str("_No state recorded._\n");
            }
            for (k, v) in obj {
                let vs = match v {
                    serde_json::Value::String(s) => s.clone(),
                    other => other.to_string(),
                };
                out.push_str(&format!("- `{k}`: {vs}\n"));
            }
        }
    }
    out
}

/// Write an export dump to `--out <file>` (creating missing parent dirs) or
/// to stdout when no path is given.
fn write_export_out(out: Option<&Path>, text: &str) -> Result<()> {
    match out {
        Some(path) => {
            // Create missing parent directories so a dump path into a
            // not-yet-existing dir doesn't fail with a raw io error.
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("creating export directory {}", parent.display()))?;
            }
            std::fs::write(path, format!("{text}\n"))
                .with_context(|| format!("writing export to {}", path.display()))?;
        }
        None => println!("{text}"),
    }
    Ok(())
}

/// Gzip-copy `src` into `dst` at the default compression level — powers
/// `db backup --compress` so rotated archives of large dbs stay cheap.
/// `GzEncoder::finish` flushes the trailing gzip CRC, so a fully-written
/// `dst` is a valid archive.
fn gzip_file(src: &Path, dst: &Path) -> Result<()> {
    use flate2::write::GzEncoder;
    use flate2::Compression;
    use std::io::BufWriter;
    let input = std::fs::File::open(src).with_context(|| format!("opening {}", src.display()))?;
    let output =
        std::fs::File::create(dst).with_context(|| format!("creating {}", dst.display()))?;
    let mut encoder = GzEncoder::new(BufWriter::new(output), Compression::default());
    std::io::copy(&mut std::io::BufReader::new(input), &mut encoder)
        .with_context(|| format!("compressing {} into {}", src.display(), dst.display()))?;
    encoder.finish()?;
    Ok(())
}

/// The `pipeline` section of an export: resolved chain stages (each a role
/// string or a parallel group) and the configured iteration count.
fn pipeline_section(cfg: &mad_orchestra::config::ProjectConfig) -> serde_json::Value {
    use mad_orchestra::config::Stage;
    let stages: Vec<serde_json::Value> = cfg
        .chain
        .stages()
        .iter()
        .map(|stage| match stage {
            Stage::One(role) => serde_json::Value::String(role.clone()),
            Stage::Group(roles) => serde_json::Value::Array(
                roles
                    .iter()
                    .cloned()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        })
        .collect();
    serde_json::json!({
        "iterations": cfg.chain.iterations,
        "stages": stages,
    })
}

fn cmd_doctor(
    project: &Path,
    check_engine: bool,
    engine_timeout: std::time::Duration,
    skip_db: bool,
    json: bool,
    strict: bool,
    out: Option<&Path>,
) -> Result<()> {
    let checks =
        mad_orchestra::doctor::doctor_opts(project, check_engine, engine_timeout, skip_db)?;
    report_checks(&checks, json, strict, project, out)
}

/// One-shot project health snapshot (see [`mad_orchestra::status`]): db
/// counts, newest runs/scores, STATE.md stamp, engine probe. `--json` emits
/// the full snapshot for automation; the text form is a human glance.
fn cmd_status(project: &Path, probe_engine: bool, json: bool) -> Result<()> {
    let cfg = load_cfg_with_overrides(project, None)?;
    let workspace = workspace_for(project)?;
    let db = mad_orchestra::Db::open(&db_path_for(project)?)?;
    let status = mad_orchestra::status::build_status(
        &db,
        Some(workspace.as_path()),
        Some(cfg.model.base_url.as_str()),
        probe_engine,
    )?;
    if json {
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }
    let counts = status
        .db
        .counts
        .iter()
        .map(|(table, n)| format!("{table}={n}"))
        .collect::<Vec<_>>()
        .join(" ");
    println!("project:  {}", project.display());
    println!(
        "db:       {counts} (max iteration {})",
        status.db.max_iteration
    );
    match status.state_md_iteration {
        Some(n) if n == status.db.max_iteration => {
            println!("state.md: iteration {n} (matches db)")
        }
        Some(n) => println!(
            "state.md: iteration {n} — db only holds {} (crashed-run residue?)",
            status.db.max_iteration
        ),
        None => println!("state.md: no iteration stamp"),
    }
    match &status.engine {
        Some(e) => println!(
            "engine:   {} ({})",
            if e.reachable {
                "reachable"
            } else {
                "UNREACHABLE"
            },
            e.base_url
        ),
        None => println!("engine:   probe skipped"),
    }
    if status.latest_runs.is_empty() {
        println!("runs:     none recorded");
    } else {
        println!("runs:");
        for r in &status.latest_runs {
            println!(
                "  #{} iter {} {} {}",
                r.id,
                r.iteration,
                r.role,
                if r.ok { "ok" } else { "FAILED" }
            );
        }
    }
    if status.latest_scores.is_empty() {
        println!("scores:   none recorded");
    } else {
        let list = status
            .latest_scores
            .iter()
            .map(|(role, score)| format!("{role} {score:.2}"))
            .collect::<Vec<_>>()
            .join(", ");
        println!("scores:   {list}");
    }
    Ok(())
}

fn cmd_validate(project: &Path, json: bool, strict: bool, out: Option<&Path>) -> Result<()> {
    let checks = mad_orchestra::doctor::validate(project)?;
    report_checks(&checks, json, strict, project, out)
}

/// Print a check list (with `fix` hints under warnings); fail if any check is
/// an error — or, with `--strict`, a warning. `--json` emits a machine-readable
/// report for CI dashboards instead of the text listing; the report carries
/// the resolved `project` path (a `--project` directory is resolved to the
/// `project.toml` inside it) so CI logs show exactly what was checked.
fn report_checks(
    checks: &[mad_orchestra::doctor::Check],
    json: bool,
    strict: bool,
    project: &Path,
    out: Option<&Path>,
) -> Result<()> {
    use mad_orchestra::doctor::Severity;

    let mut problems = 0;
    let mut warnings = 0;
    for c in checks {
        match c.severity {
            Severity::Error => problems += 1,
            Severity::Warn => warnings += 1,
            Severity::Ok => {}
        }
        if json {
            continue;
        }
        let tag = match c.severity {
            Severity::Ok => "ok  ",
            Severity::Warn => "warn",
            Severity::Error => "FAIL",
        };
        println!("[{tag}] {}", c.message);
        if let Some(fix) = &c.fix {
            println!("      hint: {fix}");
        }
    }
    if json {
        let text = serde_json::to_string_pretty(&serde_json::json!({
            "project": project.display().to_string(),
            "checks": checks,
            "problems": problems,
            "warnings": warnings,
            "strict": strict,
        }))?;
        // Written (or printed) first, so the exit code below still gates CI.
        write_export_out(out, &text)?;
    }
    let failing = problems + if strict { warnings } else { 0 };
    if failing > 0 {
        anyhow::bail!("{failing} problem(s) found");
    }
    if !json {
        println!("all checks passed");
    }
    Ok(())
}

/// Run database maintenance: VACUUM (report file size before/after) or
/// PRAGMA integrity_check (exit non-zero when the db reports a problem).
/// Argument bundle for [`cmd_db`] (kept in a struct to stay under the
/// clippy argument-count limit).
struct DbArgs<'a> {
    project: &'a Path,
    action: DbAction,
    json: bool,
    older_than: Option<u32>,
    keep_latest: Option<u32>,
    dry_run: bool,
    force: bool,
    out: Option<&'a Path>,
    verify: bool,
    compress: bool,
    rotate: Option<u32>,
}

fn cmd_db(args: &DbArgs<'_>) -> Result<()> {
    let project = args.project;
    let action = args.action;
    let json = args.json;
    let older_than = args.older_than;
    let keep_latest = args.keep_latest;
    let dry_run = args.dry_run;
    let force = args.force;
    let verify = args.verify;
    let compress = args.compress;
    let rotate = args.rotate;
    if action == DbAction::Prune && older_than.is_none() && keep_latest.is_none() {
        anyhow::bail!("`db prune` requires --older-than <n> or --keep-latest <n>");
    }
    if action != DbAction::Prune && older_than.is_some() {
        anyhow::bail!("--older-than is only supported for `db prune`");
    }
    if action != DbAction::Prune && keep_latest.is_some() {
        anyhow::bail!("--keep-latest is only supported for `db prune`");
    }
    if action != DbAction::Prune && dry_run {
        anyhow::bail!("--dry-run is only supported for `db prune`");
    }
    if action != DbAction::Prune && force {
        anyhow::bail!("--force is only supported for `db prune`");
    }
    if action == DbAction::Backup && args.out.is_none() {
        anyhow::bail!("`db backup` requires --out <path>");
    }
    if action != DbAction::Backup && args.out.is_some() {
        anyhow::bail!("--out is only supported for `db backup`");
    }
    if action != DbAction::Backup && verify {
        anyhow::bail!("--verify is only supported for `db backup`");
    }
    if action != DbAction::Backup && rotate.is_some() {
        anyhow::bail!("--rotate is only supported for `db backup`");
    }
    if action != DbAction::Backup && compress {
        anyhow::bail!("--compress is only supported for `db backup`");
    }
    if rotate == Some(0) {
        anyhow::bail!("--rotate must be >= 1 (0 would delete the backup just written)");
    }
    let db_path = db_path_for(project)?;
    let db = mad_orchestra::Db::open(&db_path)?;
    match action {
        DbAction::Backup => {
            let out = args.out.expect("validated above");
            // Create missing parent directories (parity with `export --out`)
            // so a backup into a fresh archive dir doesn't fail with a raw
            // io error.
            if let Some(parent) = out.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)
                        .with_context(|| format!("creating backup dir {}", parent.display()))?;
                }
            }
            db.backup_to(out)?;
            // `--verify` re-opens the copy and runs integrity_check, so a
            // corrupt backup fails loudly instead of archiving silently.
            if verify {
                let copy = mad_orchestra::Db::open(out)
                    .with_context(|| format!("opening backup copy {}", out.display()))?;
                let result = copy.integrity_check()?;
                if result != "ok" {
                    anyhow::bail!("backup verification failed: {result}");
                }
            }
            // `--compress` gzip-wraps the backup: the plain copy is written
            // first (so `--verify` can integrity-check it), then gzipped to
            // `out` (a `.gz` suffix is appended when not already present)
            // and the plain file removed.
            let final_out = if compress {
                let gz = match out.extension().and_then(|e| e.to_str()) {
                    Some("gz") => out.to_path_buf(),
                    _ => {
                        let mut p = out.as_os_str().to_os_string();
                        p.push(".gz");
                        p.into()
                    }
                };
                // Compress via a `.tmp` sibling and rename into place: the
                // source can BE the destination when `--out` already ends in
                // `.gz`, and the rename also makes the archive atomic.
                let mut tmp = gz.as_os_str().to_os_string();
                tmp.push(".tmp");
                let tmp = std::path::PathBuf::from(tmp);
                gzip_file(out, &tmp)
                    .with_context(|| format!("compressing backup into {}", gz.display()))?;
                std::fs::rename(&tmp, &gz)
                    .with_context(|| format!("installing compressed backup {}", gz.display()))?;
                if gz != out {
                    std::fs::remove_file(out).with_context(|| {
                        format!("removing uncompressed backup {}", out.display())
                    })?;
                }
                gz
            } else {
                out.to_path_buf()
            };
            // `--rotate <n>` keeps only the newest n files sharing the
            // backup's filename prefix in its directory, so a cron-driven
            // archive dir doesn't grow unbounded.
            let rotated = if let Some(keep) = rotate {
                let dir = match final_out.parent().filter(|p| !p.as_os_str().is_empty()) {
                    Some(parent) => parent.to_path_buf(),
                    None => std::env::current_dir().context("resolving cwd")?,
                };
                // Group numbered variants (`snap-1.db`, `snap-2.db`, …) under
                // one prefix: strip the trailing digit run from the backup's
                // filename. A fixed name has no digits and matches itself.
                let name = final_out
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .context("backup dest has no filename")?;
                let prefix = match name.rfind(|c: char| c.is_ascii_digit()) {
                    Some(i) => name[..name[..i]
                        .rfind(|c: char| !c.is_ascii_digit())
                        .map_or(0, |j| j + 1)]
                        .to_string(),
                    None => name,
                };
                mad_orchestra::Db::rotate_backups(&dir, &prefix, keep as usize)?
            } else {
                Vec::new()
            };
            let size = std::fs::metadata(&final_out).map(|m| m.len()).unwrap_or(0);
            if json {
                // Machine-readable result for cron/automation, mirroring
                // `db maintain --json`.
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "src": db_path,
                        "dest": final_out,
                        "bytes": size,
                        "verified": verify,
                        "compressed": compress,
                        "rotated_removed": rotated,
                    }))?
                );
                return Ok(());
            }
            println!(
                "backup complete: {} -> {} ({}{}{}{})",
                db_path.display(),
                final_out.display(),
                human_bytes(size),
                if verify { ", verified" } else { "" },
                if compress { ", compressed" } else { "" },
                if rotated.is_empty() {
                    String::new()
                } else {
                    format!(", rotated {} old backup(s)", rotated.len())
                }
            );
        }
        DbAction::Prune => {
            // Resolve either cutoff style to an absolute iteration cutoff;
            // --keep-latest keeps the newest N iterations present in the db.
            let (cutoff, cutoff_desc) = if let Some(keep) = keep_latest {
                let cutoff = db.keep_latest_cutoff(keep)?;
                (
                    cutoff,
                    format!("keep latest {keep} (iteration >= {cutoff})"),
                )
            } else {
                let before = older_than.expect("validated above");
                (before, format!("iteration < {before}"))
            };
            // The `state` iteration anchor, reported in --json output and
            // guarding the prune: reaching it would drop the data the run
            // is anchored to, so it is refused without an explicit --force.
            let anchor = db.state_iteration()?;
            if !dry_run && !force {
                if let Some(anchor) = anchor {
                    if cutoff <= anchor {
                        anyhow::bail!(
                            "refusing to prune iteration < {cutoff}: the state anchor \
                             is iteration {anchor} (pass --force to override)"
                        );
                    }
                }
            }
            if dry_run {
                let (runs, notes, scores) = db.count_older_than(cutoff)?;
                if json {
                    println!(
                        "{}",
                        serde_json::to_string(&serde_json::json!({
                            "older_than": older_than,
                            "keep_latest": keep_latest,
                            "cutoff": cutoff,
                            "dry_run": true,
                            "state_iteration": anchor,
                            "forced": force,
                            "state_reset": false,
                            "pruned": {"runs": runs, "notes": notes, "scores": scores},
                        }))?
                    );
                } else {
                    println!(
                        "would prune {runs} runs, {notes} notes, {scores} scores ({cutoff_desc})"
                    );
                }
            } else {
                let (runs, notes, scores) = db.prune_older_than(cutoff)?;
                // A prune deletes iterations < cutoff, so the `state` anchor
                // goes stale exactly when its iteration was among them
                // (`anchor < cutoff` — the guard permits this even without
                // --force). Retire the stale anchor instead of leaving it to
                // guard (and misreport) the next prune; when the cutoff stays
                // at or below the anchor the anchored iteration survives.
                let state_reset = anchor.is_some_and(|a| a < cutoff);
                if state_reset {
                    db.clear_state_key("iteration")?;
                }
                if json {
                    println!(
                        "{}",
                        serde_json::to_string(&serde_json::json!({
                            "older_than": older_than,
                            "keep_latest": keep_latest,
                            "cutoff": cutoff,
                            "dry_run": false,
                            "state_iteration": anchor,
                            "forced": force,
                            "state_reset": state_reset,
                            "pruned": {"runs": runs, "notes": notes, "scores": scores},
                        }))?
                    );
                } else {
                    println!("pruned {runs} runs, {notes} notes, {scores} scores ({cutoff_desc})");
                    if state_reset {
                        println!(
                            "reset the state iteration anchor (it pointed at pruned iteration {})",
                            anchor.unwrap_or(cutoff)
                        );
                    }
                }
            }
        }
        DbAction::Vacuum => {
            let before = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            db.vacuum()?;
            let after = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            if json {
                // Machine-readable result for cron jobs (parity with
                // `db maintain --json`).
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({
                        "before_bytes": before,
                        "after_bytes": after,
                        "freed_bytes": before.saturating_sub(after),
                    }))?
                );
            } else {
                println!(
                    "vacuum complete ({} -> {} bytes)",
                    human_bytes(before),
                    human_bytes(after)
                );
            }
        }
        DbAction::IntegrityCheck => {
            let result = db.integrity_check()?;
            if result != "ok" {
                anyhow::bail!("integrity check reported problems: {result}");
            }
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({"status": "ok"}))?
                );
            } else {
                println!("integrity check: ok");
            }
        }
        DbAction::Analyze => {
            db.analyze()?;
            if json {
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({"status": "ok"}))?
                );
            } else {
                println!("analyze complete (planner statistics refreshed)");
            }
        }
        DbAction::Maintain => {
            let result = db.integrity_check()?;
            if result != "ok" {
                anyhow::bail!("integrity check reported problems, aborting maintain: {result}");
            }
            if !json {
                println!("integrity check: ok");
            }
            let before = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            db.vacuum()?;
            let after = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            if !json {
                println!(
                    "vacuum complete ({} -> {} bytes)",
                    human_bytes(before),
                    human_bytes(after)
                );
            }
            db.analyze()?;
            if !json {
                println!("analyze complete (planner statistics refreshed)");
            }
            let size = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            let (wal_bytes, shm_bytes) = sidecar_file_bytes(&db_path);
            let pages = db.page_info()?;
            if json {
                let mut tables = serde_json::Map::new();
                for (table, count) in db.table_counts()? {
                    tables.insert(table.to_string(), serde_json::json!(count));
                }
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({
                        "db_path": db_path.display().to_string(),
                        "integrity": "ok",
                        "vacuum_before_bytes": before,
                        "vacuum_after_bytes": after,
                        "db_file_bytes": size,
                        "wal_file_bytes": wal_bytes,
                        "shm_file_bytes": shm_bytes,
                        "page_size": pages.page_size,
                        "page_count": pages.page_count,
                        "freelist_count": pages.freelist_count,
                        "freelist_bytes": pages.freelist_bytes,
                        "tables": tables,
                    }))?
                );
            } else {
                println!("db file: {}", human_bytes(size));
                for (table, count) in db.table_counts()? {
                    println!("{table}: {count}");
                }
                println!(
                    "pages: {} ({} free, {} reclaimable)",
                    pages.page_count,
                    pages.freelist_count,
                    human_bytes(pages.freelist_bytes.max(0) as u64)
                );
            }
        }
        DbAction::Stats => {
            let size = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            let (wal_bytes, shm_bytes) = sidecar_file_bytes(&db_path);
            let pages = db.page_info()?;
            if json {
                let mut tables = serde_json::Map::new();
                for (table, count) in db.table_counts()? {
                    tables.insert(table.to_string(), serde_json::json!(count));
                }
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({
                        "db_path": db_path.display().to_string(),
                        "db_file_bytes": size,
                        "wal_file_bytes": wal_bytes,
                        "shm_file_bytes": shm_bytes,
                        "page_size": pages.page_size,
                        "page_count": pages.page_count,
                        "freelist_count": pages.freelist_count,
                        "freelist_bytes": pages.freelist_bytes,
                        "tables": tables,
                    }))?
                );
            } else {
                println!("db file: {}", human_bytes(size));
                for (table, count) in db.table_counts()? {
                    println!("{table}: {count}");
                }
                println!(
                    "pages: {} ({} free, {} reclaimable)",
                    pages.page_count,
                    pages.freelist_count,
                    human_bytes(pages.freelist_bytes.max(0) as u64)
                );
            }
        }
    }
    Ok(())
}

/// Reject an inverted iteration window (`--since > --until`) up front: the
/// filter would silently match nothing, which reads like a data bug rather
/// than a typo. Shared by the `runs`/`notes`/`scores`/`show` listings and
/// `export` (which has had the check since its inverted-dump lint).
fn ensure_iteration_window(since: Option<u32>, until: Option<u32>) -> Result<()> {
    if let (Some(since), Some(until)) = (since, until) {
        anyhow::ensure!(
            since <= until,
            "--since ({since}) must be <= --until ({until})"
        );
    }
    Ok(())
}

/// Sizes of the SQLite sidecar files (`<db>-wal` and `<db>-shm`) next to the
/// db file, as `null` when the file does not exist. `db stats --json` reports
/// them so a WAL-starvation check has a data source without stat'ing the
/// directory.
fn sidecar_file_bytes(db_path: &std::path::Path) -> (Option<u64>, Option<u64>) {
    // The suffix is appended to the full file name (`orchestra.db-wal`),
    // since `with_extension` would mangle extension-less paths.
    let named = |suffix: &str| {
        let mut name = db_path.as_os_str().to_os_string();
        name.push(suffix);
        std::fs::metadata(std::path::Path::new(&name))
            .ok()
            .map(|m| m.len())
    };
    (named("-wal"), named("-shm"))
}

/// Format a byte count for human output (B/KiB/MiB/GiB).
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[0])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn cmd_reset(project: &Path, json: bool) -> Result<()> {
    let workspace = workspace_for(project)?;
    let mut removed = Vec::new();
    for suffix in ["orchestra.db", "orchestra.db-wal", "orchestra.db-shm"] {
        let path = workspace.join(suffix);
        if std::fs::remove_file(&path).is_ok() {
            removed.push(suffix.to_string());
        }
    }
    let state = workspace.join("STATE.md");
    if std::fs::remove_file(&state).is_ok() {
        removed.push("STATE.md".to_string());
    }
    if json {
        // Machine-readable result for automation: what was wiped, and the
        // files deliberately kept (PLAN.md, agents/, project.toml).
        println!(
            "{}",
            serde_json::to_string(&serde_json::json!({
                "workspace": workspace.display().to_string(),
                "removed": removed,
                "kept": ["PLAN.md"],
            }))?
        );
    } else {
        println!(
            "reset {} (db + STATE.md removed; PLAN.md kept)",
            workspace.display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{
        apply_variant_override, heartbeat_line, heartbeat_record, load_iterations_file,
        min_score_violations, parse_notes_fields, parse_runs_fields, parse_scores_fields,
        show_compare, stage_failure_exit_code, write_json_summary, IterationSlice,
    };
    use mad_orchestra::pipeline::PipelineReport;

    fn run(id: i64, iteration: u32, role: &str, ok: bool) -> mad_orchestra::db::Run {
        mad_orchestra::db::Run {
            id,
            iteration,
            stage: 0,
            role: role.into(),
            variant: None,
            ok,
            summary: String::new(),
            error: None,
            prompt_tokens: Some(10),
            completion_tokens: Some(5),
            started_ts: None,
            label: None,
        }
    }

    fn score(iteration: u32, role: &str, score: f64) -> mad_orchestra::db::Score {
        mad_orchestra::db::Score {
            id: 0,
            iteration,
            role: role.into(),
            score,
        }
    }

    #[test]
    fn show_compare_text_digest_covers_deltas_and_status() {
        let a = IterationSlice {
            iteration: 1,
            runs: vec![run(1, 1, "manager", true), run(2, 1, "tester", false)],
            notes: vec![],
            scores: vec![score(1, "scorer", 0.70)],
        };
        let b = IterationSlice {
            iteration: 2,
            runs: vec![run(3, 2, "manager", true), run(4, 2, "tester", true)],
            notes: vec![],
            scores: vec![score(2, "scorer", 0.80), score(2, "verifyer", 0.50)],
        };
        let text = show_compare(&a, &b, false, false).unwrap();
        assert!(text.contains("== compare iter1 vs iter2 =="), "{text}");
        assert!(text.contains("iter1: 2 (1 failed)"), "{text}");
        assert!(text.contains("iter2: 2 (0 failed)"), "{text}");
        assert!(text.contains("scorer: 0.70 -> 0.80 (+0.10)"), "{text}");
        assert!(text.contains("verifyer: (new) 0.50"), "{text}");
        assert!(text.contains("manager: ok -> ok"), "{text}");
        assert!(text.contains("tester: FAIL -> ok"), "{text}");
        // Token totals only with --tokens.
        let with_tok = show_compare(&a, &b, true, false).unwrap();
        assert!(
            with_tok.contains("20 prompt / 10 completion tokens"),
            "{with_tok}"
        );
        assert!(!text.contains("prompt"), "{text}");
    }

    #[test]
    fn show_compare_json_shape_and_missing_roles() {
        let a = IterationSlice {
            iteration: 1,
            runs: vec![run(1, 1, "manager", true)],
            notes: vec![],
            scores: vec![score(1, "scorer", 0.70)],
        };
        let b = IterationSlice {
            iteration: 3,
            runs: vec![],
            notes: vec![],
            scores: vec![],
        };
        let text = show_compare(&a, &b, false, true).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["iterations"], serde_json::json!([1, 3]));
        assert_eq!(value["runs"]["a"]["count"], 1);
        assert_eq!(value["runs"]["b"]["failed"], 0);
        assert_eq!(value["scores"]["scorer"]["delta"], serde_json::json!(null));
        assert_eq!(value["roles"]["manager"]["a"], "ok");
        assert_eq!(value["roles"]["manager"]["b"], "absent");
        // Empty-either-side text digest names the absence.
        let empty = show_compare(&b, &b, false, false).unwrap();
        assert!(empty.contains("(none in either iteration)"), "{empty}");
    }

    #[test]
    fn parse_scores_fields_validates_and_orders() {
        assert_eq!(
            parse_scores_fields("score, id, score").unwrap(),
            vec!["score", "id"]
        );
        let err = parse_scores_fields("id,nosuch").unwrap_err().to_string();
        assert!(err.contains("nosuch"), "{err}");
        assert!(err.contains("iteration"), "{err}");
        assert!(parse_scores_fields("").is_err());
    }

    #[test]
    fn parse_runs_fields_validates_orders_and_dedupes() {
        // Requested order wins; duplicates collapse.
        assert_eq!(
            parse_runs_fields("ok, id ,ok,role").unwrap(),
            vec!["ok", "id", "role"]
        );
        assert_eq!(parse_runs_fields("summary").unwrap(), vec!["summary"]);
        // Unknown fields are rejected with the valid set named.
        let err = parse_runs_fields("id,nosuch").unwrap_err().to_string();
        assert!(err.contains("nosuch"), "{err}");
        assert!(err.contains("prompt_tokens"), "{err}");
        // Empty entries and an empty list are rejected.
        assert!(parse_runs_fields("id,,").is_err());
        assert!(parse_runs_fields("").is_err());
    }

    #[test]
    fn parse_notes_fields_validates_orders_and_dedupes() {
        assert_eq!(
            parse_notes_fields("id, from_role ,id,to_role").unwrap(),
            vec!["id", "from_role", "to_role"]
        );
        let err = parse_notes_fields("id,nosuch").unwrap_err().to_string();
        assert!(err.contains("nosuch"), "{err}");
        // The valid note set is named in the error.
        assert!(err.contains("from_role"), "{err}");
        assert!(parse_notes_fields("body,,").is_err());
        assert!(parse_notes_fields("").is_err());
    }

    #[test]
    fn variant_override_parses_and_sets_selection() {
        let cfg = mad_orchestra::config::ProjectConfig::parse_validated(
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 1\n\
             [agents.manager]\nvariant = \"default\"\n",
        )
        .unwrap();
        let mut cfg = cfg;
        // An existing selection is replaced.
        apply_variant_override(&mut cfg, "manager=task-driven").unwrap();
        assert_eq!(
            cfg.agents["manager"].variant.as_deref(),
            Some("task-driven")
        );
        // A role without a selection gets one created.
        apply_variant_override(&mut cfg, "tester=strict").unwrap();
        assert_eq!(cfg.agents["tester"].variant.as_deref(), Some("strict"));
        // Malformed specs are rejected up front.
        for bad in ["manager", "=x", "manager=", ""] {
            assert!(apply_variant_override(&mut cfg, bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn load_iterations_file_parses_and_rejects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("iters.txt");
        // Surrounding whitespace/newlines are tolerated.
        std::fs::write(&path, " 3\n").unwrap();
        assert_eq!(load_iterations_file(&path).unwrap(), 3);
        // Garbage content names the file and the expectation.
        std::fs::write(&path, "lots\n").unwrap();
        let err = load_iterations_file(&path).unwrap_err().to_string();
        assert!(err.contains("expected a single number"), "{err}");
        // A missing file is a contextual io error, not a panic.
        let err = load_iterations_file(&dir.path().join("nope.txt"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("nope.txt"), "{err}");
    }

    #[test]
    fn exit_code_on_failure_only_fires_with_flag_and_failures() {
        let ok = PipelineReport::default();
        assert_eq!(stage_failure_exit_code(&ok, true), 0);
        assert_eq!(stage_failure_exit_code(&ok, false), 0);
        let failed = PipelineReport {
            stages_failed: 2,
            ..Default::default()
        };
        assert_eq!(stage_failure_exit_code(&failed, true), 2);
        // Without the flag, stage failures stay a zero exit (back-compat).
        assert_eq!(stage_failure_exit_code(&failed, false), 0);
    }

    #[test]
    fn min_score_gate_lists_roles_below_threshold() {
        let latest = vec![
            ("manager".to_string(), 0.9),
            ("scorer".to_string(), 0.82),
            ("critic".to_string(), 0.4),
        ];
        // Scores exactly at the threshold pass (the gate is `<`).
        let at_threshold = vec![("manager".to_string(), 0.9), ("scorer".to_string(), 0.82)];
        assert!(min_score_violations(&at_threshold, 0.82).is_empty());
        let violations = min_score_violations(&latest, 0.85);
        assert_eq!(violations.len(), 2);
        assert_eq!(violations[0], ("scorer".to_string(), 0.82));
        assert_eq!(violations[1], ("critic".to_string(), 0.4));
        // No scores at all → no violations (the gate has nothing to judge).
        assert!(min_score_violations(&[], 0.5).is_empty());
    }

    #[test]
    fn json_summary_writes_report_with_created_parents() {
        let dir = tempfile::tempdir().unwrap();
        // A nested path exercises the parent-directory creation.
        let out = dir.path().join("artifacts").join("summary.json");
        let report = PipelineReport {
            iterations_run: 2,
            stages_ok: 3,
            stages_failed: 1,
            stages_skipped: 0,
            benchmarks: vec![],
            max_runtime_abort: false,
        };
        write_json_summary(&report, &out).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&out).unwrap()).unwrap();
        assert_eq!(value["iterations_run"], 2);
        assert_eq!(value["stages_ok"], 3);
        assert_eq!(value["stages_failed"], 1);
        assert_eq!(value["stages_skipped"], 0);
        assert_eq!(value["benchmarks"], serde_json::json!([]));
    }

    #[test]
    fn heartbeat_line_reports_stage_and_idle() {
        let started = std::time::Instant::now();
        let idle = heartbeat_line(None, started);
        assert!(idle.starts_with("heartbeat: no stage running"), "{idle}");
        let stage = heartbeat_line(Some(&(2, "developer".to_string(), started)), started);
        assert!(
            stage.contains("heartbeat: iteration 2 stage developer running"),
            "{stage}"
        );
    }

    #[test]
    fn heartbeat_record_wraps_json_when_logs_are_json() {
        let started = std::time::Instant::now();
        // Plain mode: the raw text line, unchanged.
        let plain = heartbeat_record(None, started, false);
        assert!(plain.starts_with("heartbeat: no stage running"), "{plain}");
        // JSON mode: a parseable record carrying the same liveness text.
        let json = heartbeat_record(Some(&(3, "tester".to_string(), started)), started, true);
        let value: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
        assert_eq!(value["level"], "INFO");
        assert_eq!(value["target"], "mad_orchestra::heartbeat");
        let msg = value["fields"]["message"].as_str().expect("message string");
        assert!(
            msg.contains("heartbeat: iteration 3 stage tester running"),
            "{msg}"
        );
    }
}
