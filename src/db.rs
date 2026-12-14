//! SQLite (WAL) persistence: runs, notes, scores, and key-value pipeline
//! state. One connection per process; the daemon is the single writer while
//! the read-only API can share the same file in WAL mode.

use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension};

use crate::types::Note;

/// Page-level metrics for `db stats` (see `Db::page_info`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct PageInfo {
    pub page_size: i64,
    pub page_count: i64,
    pub freelist_count: i64,
    pub freelist_bytes: i64,
}

/// A stored run record.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Run {
    pub id: i64,
    pub iteration: u32,
    pub stage: u32,
    pub role: String,
    pub variant: Option<String>,
    pub ok: bool,
    pub summary: String,
    pub error: Option<String>,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
    /// Unix seconds when the run was recorded (`NULL` on rows written before
    /// schema v2); backs the wall-clock age filters (`runs --older-than`).
    pub started_ts: Option<i64>,
    /// Experiment label (`run --label <text>`; `NULL` when unlabeled): tags
    /// every run of one invocation so A/B bookkeeping across experiments can
    /// filter with `runs --label`. Added in schema v3.
    pub label: Option<String>,
}

/// Stable failure-mode slug for a run record (`runs --json` / `/runs`
/// consumers chart failure modes without matching message text): `None`
/// for successful runs, `timeout` when the error mentions a timeout,
/// `output` for unparseable agent output, `engine` for everything else
/// (transport/engine errors).
pub fn run_error_kind(ok: bool, error: Option<&str>) -> Option<&'static str> {
    if ok {
        return None;
    }
    let lower = error.unwrap_or("").to_ascii_lowercase();
    if lower.contains("timeout") || lower.contains("timed out") {
        Some("timeout")
    } else if lower.contains("bad agent output") {
        Some("output")
    } else {
        Some("engine")
    }
}

/// Token usage aggregated per (iteration, role) for `export`.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct TokenTotal {
    pub iteration: u32,
    pub role: String,
    pub runs: u32,
    pub prompt_tokens: u32,
    pub completion_tokens: u32,
}

/// A stored score.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Score {
    pub id: i64,
    pub iteration: u32,
    pub role: String,
    pub score: f64,
}

/// A stored note with provenance.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct StoredNote {
    pub id: i64,
    pub iteration: u32,
    pub from_role: String,
    pub to_role: String,
    pub body: String,
}

/// Filters for [`Db::query_notes`] — all optional, combined with AND.
#[derive(Debug, Default)]
pub struct NoteFilter<'a> {
    /// Recipient role; matches addressed notes and broadcasts.
    pub to: Option<&'a str>,
    /// Author role (exact match).
    pub from: Option<&'a str>,
    /// Exact iteration.
    pub iteration: Option<u32>,
    /// Cumulative window: keep notes from this iteration onward
    /// (`iteration >= since`).
    pub since: Option<u32>,
    /// Inclusive upper bound: keep notes up to this iteration
    /// (`iteration <= until`). An inverted window (`since > until`) simply
    /// matches nothing.
    pub until: Option<u32>,
    /// Keep only the newest N matches.
    pub limit: Option<usize>,
    /// Skip the newest N matches before `limit` applies (pagination).
    pub offset: Option<usize>,
    /// Case-insensitive substring of the note body or recipient role
    /// (ASCII case-insensitivity; LIKE wildcards in the needle are escaped).
    pub search: Option<&'a str>,
    /// Keep only notes with an id strictly greater than this (the
    /// `notes --unread` marker; ids are monotonic).
    pub min_id: Option<i64>,
}

/// Escape LIKE wildcards (`%`, `_`, `\`) so a user-supplied `--search` needle
/// matches literally instead of acting as a pattern.
fn escape_like(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Per-role score digest shared by the CLI `scores --stats` and the API
/// `/scores?stats=true`: `(role, latest score, best score, average score,
/// count)`, most-scored role first then alphabetical; "latest" is the score
/// of the highest iteration (ties broken by the newest id).
pub fn scores_stats(scores: &[Score]) -> Vec<(String, f64, f64, f64, u64)> {
    use std::collections::BTreeMap;
    // Per role: (sum, best, latest, count, newest (iteration, id)).
    type Acc = (f64, f64, f64, u64, (u32, i64));
    let mut map: BTreeMap<String, Acc> = BTreeMap::new();
    for s in scores {
        let entry = map
            .entry(s.role.clone())
            .or_insert((0.0, 0.0, 0.0, 0, (0, 0)));
        entry.0 += s.score; // sum
        entry.1 = entry.1.max(s.score); // best
        entry.3 += 1; // count
        if (s.iteration, s.id) >= entry.4 {
            entry.4 = (s.iteration, s.id); // newest position
            entry.2 = s.score; // latest score
        }
    }
    let mut out: Vec<(String, f64, f64, f64, u64)> = map
        .into_iter()
        .map(|(role, (sum, best, latest, count, _))| {
            let avg = if count > 0 { sum / count as f64 } else { 0.0 };
            (role, latest, best, avg, count)
        })
        .collect();
    out.sort_by(|a, b| b.4.cmp(&a.4).then(a.0.cmp(&b.0)));
    out
}

/// Per-role run digest shared by the CLI `runs --stats` and the API
/// `/runs?stats=true`: `(role, run count, failed count, prompt tokens,
/// completion tokens, latest iteration)`, most-runs role first then
/// alphabetical (same ordering as the CLI text output).
pub fn runs_stats(runs: &[Run]) -> Vec<(String, u64, u64, u64, u64, u32)> {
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

/// Per-recipient note digest shared by the CLI `notes --stats` and the API
/// `/notes?stats=true`: `(recipient, count, newest iteration)`; broadcasts
/// (empty recipient) count as `team`. Most-noted recipient first, then
/// alphabetical (same ordering as the CLI text output).
pub fn notes_stats(notes: &[StoredNote]) -> Vec<(String, u64, u32)> {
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

/// Filters for [`Db::query_scores`] — all optional, combined with AND.
#[derive(Debug, Default)]
pub struct ScoreFilter<'a> {
    /// Role name (exact match).
    pub role: Option<&'a str>,
    /// Exact iteration.
    pub iteration: Option<u32>,
    /// Cumulative window: keep scores from this iteration onward
    /// (`iteration >= since`).
    pub since: Option<u32>,
    /// Inclusive upper bound: keep scores up to this iteration
    /// (`iteration <= until`). An inverted window (`since > until`) simply
    /// matches nothing.
    pub until: Option<u32>,
    /// Keep only the newest N matches.
    pub limit: Option<usize>,
    /// Skip the newest N matches before `limit` applies (pagination).
    pub offset: Option<usize>,
    /// Case-insensitive substring of the role name (ASCII case-insensitivity;
    /// LIKE wildcards in the needle are escaped).
    pub search: Option<&'a str>,
    /// Inclusive lower bound: keep scores with `score >= min`.
    pub min: Option<f64>,
    /// Inclusive upper bound: keep scores with `score <= max`. Pairs with
    /// `min` for a range; an inverted range matches nothing.
    pub max: Option<f64>,
}

/// Filters for [`Db::query_runs`] — all optional, combined with AND.
#[derive(Debug, Default)]
pub struct RunFilter<'a> {
    /// Role name (exact match).
    pub role: Option<&'a str>,
    /// Exact iteration.
    pub iteration: Option<u32>,
    /// Outcome filter: `Some(true)` keeps failed runs only, `Some(false)`
    /// keeps ok runs only.
    pub failed: Option<bool>,
    /// `true` additionally keeps runs that *ever* failed: terminal failures
    /// plus runs that succeeded after an earlier failure of the same
    /// (iteration, role) — i.e. retries that eventually succeeded.
    pub ever_failed: bool,
    /// Cumulative window: keep runs from this iteration onward
    /// (`iteration >= since`).
    pub since: Option<u32>,
    /// Inclusive upper bound: keep runs up to this iteration
    /// (`iteration <= until`). An inverted window (`since > until`) simply
    /// matches nothing.
    pub until: Option<u32>,
    /// Keep only the newest N matches.
    pub limit: Option<usize>,
    /// Skip the newest N matches before `limit` applies (pagination).
    pub offset: Option<usize>,
    /// Case-insensitive substring of the run summary or error message
    /// (ASCII case-insensitivity; LIKE wildcards in the needle are escaped).
    pub search: Option<&'a str>,
    /// Keep only runs whose error message contains this case-insensitive
    /// substring (LIKE wildcards escaped); complements `search`, which also
    /// matches summaries.
    pub failed_with_reason: Option<&'a str>,
    /// Keep only runs whose total token usage (prompt + completion,
    /// `NULL` counted as 0) exceeds this bound (strictly greater).
    pub tokens_gt: Option<u64>,
    /// Keep only runs whose total token usage is below this bound
    /// (strictly less).
    pub tokens_lt: Option<u64>,
    /// Keep only runs whose [`run_error_kind`] slug is one of
    /// `timeout`/`output`/`engine` (failure modes only; SQL-side, so
    /// `--limit` applies after the filter).
    pub error_kind: Option<&'a str>,
    /// Keep only runs recorded at least this many wall-clock minutes ago
    /// (`started_ts <= now - minutes*60`); rows without a timestamp (pre-v2)
    /// are dropped.
    pub older_than: Option<u64>,
    /// Keep only runs carrying this exact experiment label (`run --label`);
    /// unlabeled rows never match (SQL-side, `--limit` applies after).
    pub label: Option<&'a str>,
}

/// WHERE-clause builder shared by [`Db::query_runs`] and
/// [`Db::count_runs`], so counts and listings never disagree.
fn run_conds(filter: &RunFilter<'_>) -> (Vec<String>, Vec<String>) {
    let mut conds: Vec<String> = vec!["1=1".to_string()];
    let mut params: Vec<String> = Vec::new();
    if let Some(role) = filter.role {
        conds.push("role = ?".to_string());
        params.push(role.to_string());
    }
    if let Some(iteration) = filter.iteration {
        conds.push("iteration = ?".to_string());
        params.push(iteration.to_string());
    }
    if let Some(failed) = filter.failed {
        conds.push("ok = ?".to_string());
        // failed=true keeps ok=0 rows; failed=false keeps ok=1 rows.
        params.push(u8::from(!failed).to_string());
    }
    if filter.ever_failed {
        // Terminal failures, plus successes that followed an earlier failure
        // of the same (iteration, role) — retries that eventually succeeded.
        conds.push(
            "(ok = 0 OR (ok = 1 AND EXISTS (SELECT 1 FROM runs r2 \
             WHERE r2.iteration = runs.iteration AND r2.role = runs.role \
               AND r2.ok = 0 AND r2.id < runs.id)))"
                .to_string(),
        );
    }
    if let Some(since) = filter.since {
        conds.push("iteration >= ?".to_string());
        params.push(since.to_string());
    }
    if let Some(until) = filter.until {
        conds.push("iteration <= ?".to_string());
        params.push(until.to_string());
    }
    if let Some(search) = filter.search.filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", escape_like(search));
        conds.push("(summary LIKE ? ESCAPE '\\' OR error LIKE ? ESCAPE '\\')".to_string());
        params.push(pattern.clone());
        params.push(pattern);
    }
    if let Some(reason) = filter.failed_with_reason.filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", escape_like(reason));
        conds.push("error LIKE ? ESCAPE '\\'".to_string());
        params.push(pattern);
    }
    let token_sum = "(COALESCE(prompt_tokens, 0) + COALESCE(completion_tokens, 0))";
    // CAST keeps the comparison numeric: filter params bind as TEXT and a
    // bare text operand would lose to every number in SQLite ordering.
    if let Some(gt) = filter.tokens_gt {
        conds.push(format!("{token_sum} > CAST(? AS INTEGER)"));
        params.push(gt.to_string());
    }
    if let Some(lt) = filter.tokens_lt {
        conds.push(format!("{token_sum} < CAST(? AS INTEGER)"));
        params.push(lt.to_string());
    }
    // Failure-mode slug filter, mirroring `run_error_kind` exactly: LIKE is
    // ASCII-case-insensitive in SQLite, matching the Rust `to_ascii_lowercase`
    // check, and the precedence (timeout > output > engine) is baked in.
    if let Some(kind) = filter.error_kind {
        let timeout = "(error LIKE '%timeout%' OR error LIKE '%timed out%')";
        let output = "error LIKE '%bad agent output%'";
        let cond = match kind {
            "timeout" => format!("(ok = 0 AND {timeout})"),
            "output" => format!("(ok = 0 AND NOT {timeout} AND {output})"),
            "engine" => format!("(ok = 0 AND NOT {timeout} AND NOT {output})"),
            // Unknown slug: match nothing rather than error, so API callers
            // get an empty list; the CLI validates up front.
            _ => "1=0".to_string(),
        };
        conds.push(cond);
    }
    if let Some(mins) = filter.older_than {
        // Wall-clock age gate: SQLite's strftime('%s','now') is plain UTC
        // epoch seconds, directly comparable to the stored `started_ts`.
        conds.push(
            "started_ts IS NOT NULL AND started_ts <= CAST(strftime('%s','now') AS INTEGER) - CAST(? AS INTEGER) * 60"
                .to_string(),
        );
        params.push(mins.to_string());
    }
    if let Some(label) = filter.label.filter(|l| !l.is_empty()) {
        // Exact experiment-label match (`run --label` bookkeeping).
        conds.push("label = ?".to_string());
        params.push(label.to_string());
    }
    (conds, params)
}

/// WHERE-clause builder shared by [`Db::query_notes`] and [`Db::count_notes`].
fn note_conds(filter: &NoteFilter<'_>) -> (Vec<String>, Vec<String>) {
    let mut conds: Vec<String> = vec!["1=1".to_string()];
    let mut params: Vec<String> = Vec::new();
    if filter.to.is_some() {
        conds.push("(to_role = ? OR to_role = '')".to_string());
        params.push(filter.to.unwrap_or("").to_string());
    }
    if let Some(from) = filter.from {
        conds.push("from_role = ?".to_string());
        params.push(from.to_string());
    }
    if let Some(iteration) = filter.iteration {
        conds.push("iteration = ?".to_string());
        params.push(iteration.to_string());
    }
    if let Some(since) = filter.since {
        conds.push("iteration >= ?".to_string());
        params.push(since.to_string());
    }
    if let Some(until) = filter.until {
        conds.push("iteration <= ?".to_string());
        params.push(until.to_string());
    }
    if let Some(search) = filter.search.filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", escape_like(search));
        conds.push("(body LIKE ? ESCAPE '\\' OR to_role LIKE ? ESCAPE '\\')".to_string());
        params.push(pattern.clone());
        params.push(pattern);
    }
    if let Some(min_id) = filter.min_id {
        conds.push("id > ?".to_string());
        params.push(min_id.to_string());
    }
    (conds, params)
}

/// WHERE-clause builder shared by [`Db::query_scores`] and
/// [`Db::count_scores`], so counts and listings never disagree.
fn score_conds(filter: &ScoreFilter<'_>) -> (Vec<String>, Vec<String>) {
    let mut conds: Vec<String> = vec!["1=1".to_string()];
    let mut params: Vec<String> = Vec::new();
    if let Some(role) = filter.role {
        conds.push("role = ?".to_string());
        params.push(role.to_string());
    }
    if let Some(iteration) = filter.iteration {
        conds.push("iteration = ?".to_string());
        params.push(iteration.to_string());
    }
    if let Some(since) = filter.since {
        conds.push("iteration >= ?".to_string());
        params.push(since.to_string());
    }
    if let Some(until) = filter.until {
        conds.push("iteration <= ?".to_string());
        params.push(until.to_string());
    }
    if let Some(search) = filter.search.filter(|s| !s.is_empty()) {
        let pattern = format!("%{}%", escape_like(search));
        conds.push("role LIKE ? ESCAPE '\\'".to_string());
        params.push(pattern);
    }
    // CAST keeps the comparison numeric: filter params bind as TEXT and a
    // bare text/number comparison would lean on column affinity, so the cast
    // makes the intent explicit (mirrors `run_conds` token bounds).
    if let Some(min) = filter.min {
        conds.push("score >= CAST(? AS REAL)".to_string());
        params.push(min.to_string());
    }
    if let Some(max) = filter.max {
        conds.push("score <= CAST(? AS REAL)".to_string());
        params.push(max.to_string());
    }
    (conds, params)
}

/// SQL `LIMIT`/`OFFSET` clause for a paginated query, newest-match ordering
/// semantics: `offset` skips the newest rows first. `LIMIT -1` means "no cap"
/// in SQLite, so `offset` alone still works.
fn page_clause(limit: Option<usize>, offset: Option<usize>) -> Option<String> {
    match (limit, offset) {
        (Some(n), Some(o)) => Some(format!("LIMIT {n} OFFSET {o}")),
        (None, Some(o)) => Some(format!("LIMIT -1 OFFSET {o}")),
        (Some(n), None) => Some(format!("LIMIT {n}")),
        (None, None) => None,
    }
}

/// Sort order for the `runs` listing (shared by the CLI `runs --sort` and
/// the `/runs?sort=` API param). Applied after `limit`/`offset`, matching
/// the CLI semantics.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    clap::ValueEnum,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum RunSort {
    /// Default: newest first (by run id — the db listing order).
    #[default]
    Id,
    /// Most tokens first (prompt + completion per run).
    Tokens,
    /// Alphabetical by role, then newest first.
    Role,
}

/// Sort order for the `scores` listing (CLI `scores --sort` and
/// `/scores?sort=`).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    clap::ValueEnum,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum ScoreSort {
    /// Default: newest first (matches the db listing order).
    #[default]
    Id,
    /// Oldest iteration first; newest score first within an iteration.
    Iteration,
    /// Highest score first; newest first on ties.
    Score,
}

/// Sort order for the `notes` listing (CLI `notes --sort` and
/// `/notes?sort=`).
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    clap::ValueEnum,
    serde::Serialize,
    serde::Deserialize,
)]
#[serde(rename_all = "lowercase")]
pub enum NoteSort {
    /// Default: chronological (oldest first — the db listing order).
    #[default]
    Id,
    /// Reverse-chronological: newest iteration first.
    Iteration,
    /// Alphabetical by recipient role (broadcasts first), then newest first.
    To,
}

/// Re-order a run listing per [`RunSort`] (in place; the `Id` order is the
/// db listing order and needs no work).
pub fn sort_runs(runs: &mut [Run], sort: RunSort) {
    match sort {
        RunSort::Id => {}
        RunSort::Tokens => runs.sort_by(|a, b| {
            let ta = u64::from(a.prompt_tokens.unwrap_or(0))
                + u64::from(a.completion_tokens.unwrap_or(0));
            let tb = u64::from(b.prompt_tokens.unwrap_or(0))
                + u64::from(b.completion_tokens.unwrap_or(0));
            tb.cmp(&ta).then(b.id.cmp(&a.id))
        }),
        RunSort::Role => runs.sort_by(|a, b| a.role.cmp(&b.role).then(b.id.cmp(&a.id))),
    }
}

/// Re-order a score listing per [`ScoreSort`] (in place).
pub fn sort_scores(scores: &mut [Score], sort: ScoreSort) {
    match sort {
        ScoreSort::Id => {}
        ScoreSort::Iteration => {
            scores.sort_by(|a, b| a.iteration.cmp(&b.iteration).then(b.id.cmp(&a.id)))
        }
        ScoreSort::Score => {
            scores.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.id.cmp(&a.id)))
        }
    }
}

/// Re-order a note listing per [`NoteSort`] (in place).
pub fn sort_notes(notes: &mut [StoredNote], sort: NoteSort) {
    match sort {
        NoteSort::Id => {}
        NoteSort::Iteration => {
            notes.sort_by(|a, b| b.iteration.cmp(&a.iteration).then(b.id.cmp(&a.id)))
        }
        NoteSort::To => notes.sort_by(|a, b| a.to_role.cmp(&b.to_role).then(b.id.cmp(&a.id))),
    }
}

/// Parse a field-projection CSV (shared by the CLI `export --runs-fields`/
/// `--notes-fields` and the `?fields=` list-endpoint params): trim/split on
/// commas, reject empty entries and unknown fields (with the valid set
/// named), dedupe while keeping the requested order.
pub fn parse_field_projection(
    csv: &str,
    valid: &[&str],
    flag: &str,
) -> anyhow::Result<Vec<String>> {
    let mut fields: Vec<String> = Vec::new();
    for part in csv.split(',') {
        let f = part.trim();
        anyhow::ensure!(!f.is_empty(), "{flag} has an empty entry in `{csv}`");
        anyhow::ensure!(
            valid.contains(&f),
            "{flag}: unknown field `{f}` (valid: {})",
            valid.join(", ")
        );
        if !fields.iter().any(|x| x == f) {
            fields.push(f.to_string());
        }
    }
    anyhow::ensure!(!fields.is_empty(), "{flag} must name at least one field");
    Ok(fields)
}

/// Keep only the requested keys of each JSON object in `items` (the payload
/// projection behind `?fields=` list params and
/// `export --runs-fields`/`--notes-fields`). Non-object items pass through
/// untouched. (Object key order in the output follows serde_json's map
/// ordering, not the requested order.)
pub fn project_json_fields(
    items: &[serde_json::Value],
    fields: &[String],
) -> Vec<serde_json::Value> {
    items
        .iter()
        .map(|item| {
            let Some(obj) = item.as_object() else {
                return item.clone();
            };
            let mut out = serde_json::Map::new();
            for f in fields {
                if let Some(v) = obj.get(f) {
                    out.insert(f.clone(), v.clone());
                }
            }
            serde_json::Value::Object(out)
        })
        .collect()
}

/// Schema version this build expects and stamps into `schema_meta`. Databases
/// carrying a different version were written by another mad-orchestra build;
/// `doctor` warns on the mismatch (future migrations will read the stamp and
/// upgrade step by step).
pub const SCHEMA_VERSION: i64 = 3;

/// Persisted pipeline state (skip flags, iteration markers, digests).
#[derive(Debug)]
pub struct Db {
    conn: Connection,
}

impl Db {
    /// Open (creating if needed) with performance-oriented pragmas:
    /// WAL journal, NORMAL sync (durable across process crashes, the threat
    /// model here), memory-mapped I/O, foreign keys on.
    pub fn open(path: &Path) -> Result<Self> {
        let conn =
            Connection::open(path).with_context(|| format!("opening db {}", path.display()))?;
        conn.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA mmap_size = 67108864;
             PRAGMA temp_store = MEMORY;
             PRAGMA foreign_keys = ON;",
        )?;
        let db = Self { conn };
        db.migrate()?;
        Ok(db)
    }

    /// Open a private in-memory database (tests).
    pub fn open_memory() -> Result<Self> {
        let db = Self {
            conn: Connection::open_in_memory()?,
        };
        db.migrate()?;
        Ok(db)
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS runs (
                 id INTEGER PRIMARY KEY,
                 iteration INTEGER NOT NULL,
                 stage INTEGER NOT NULL,
                 role TEXT NOT NULL,
                 variant TEXT,
                 ok INTEGER NOT NULL,
                 summary TEXT NOT NULL DEFAULT '',
                 error TEXT,
                 prompt_tokens INTEGER,
                 completion_tokens INTEGER,
                 started_ts INTEGER,
                 label TEXT
             );
             CREATE INDEX IF NOT EXISTS idx_runs_iter ON runs(iteration, stage);
             CREATE TABLE IF NOT EXISTS notes (
                 id INTEGER PRIMARY KEY,
                 iteration INTEGER NOT NULL,
                 from_role TEXT NOT NULL,
                 to_role TEXT NOT NULL,
                 body TEXT NOT NULL
             );
             CREATE INDEX IF NOT EXISTS idx_notes_to ON notes(to_role, iteration);
             CREATE TABLE IF NOT EXISTS scores (
                 id INTEGER PRIMARY KEY,
                 iteration INTEGER NOT NULL,
                 role TEXT NOT NULL,
                 score REAL NOT NULL
             );
             CREATE TABLE IF NOT EXISTS state (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS schema_meta (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );",
        )?;
        // Schema versioning: stamp the current version; migrations below
        // upgrade older stamps step by step. `INSERT OR IGNORE` keeps an
        // existing stamp (even a drifted one) so doctor can flag the mismatch.
        self.conn.execute(
            "INSERT OR IGNORE INTO schema_meta (key, value) VALUES ('version', ?1)",
            [SCHEMA_VERSION.to_string()],
        )?;
        self.migrate_from_v1()?;
        Ok(())
    }

    /// v1 -> v2: add `runs.started_ts` (unix seconds, wall-clock age of each
    /// run row) and move the version stamp forward. Idempotent: the column
    /// probe makes it a no-op on v2+ databases, and a stamp *ahead* of this
    /// build (a db written by a newer version) is left untouched so doctor
    /// can still flag the mismatch.
    fn migrate_from_v1(&self) -> Result<()> {
        let version = self.schema_version()?;
        if version == 0 || version > SCHEMA_VERSION {
            return Ok(());
        }
        let has_col: bool = self
            .conn
            .prepare_cached("SELECT 1 FROM pragma_table_info('runs') WHERE name = 'started_ts'")
            .context("preparing column probe")?
            .exists([])
            .context("probing runs.started_ts")?;
        if !has_col {
            self.conn
                .execute_batch("ALTER TABLE runs ADD COLUMN started_ts INTEGER")
                .context("migrating runs.started_ts")?;
        }
        // v2 -> v3: add `runs.label` (experiment tag from `run --label`).
        // Same idempotent probe as the v1 step: a no-op on v3+ databases.
        let has_label: bool = self
            .conn
            .prepare_cached("SELECT 1 FROM pragma_table_info('runs') WHERE name = 'label'")
            .context("preparing label column probe")?
            .exists([])
            .context("probing runs.label")?;
        if !has_label {
            self.conn
                .execute_batch("ALTER TABLE runs ADD COLUMN label TEXT")
                .context("migrating runs.label")?;
        }
        self.conn
            .execute(
                "UPDATE schema_meta SET value = ?1 WHERE key = 'version'",
                [SCHEMA_VERSION.to_string()],
            )
            .context("stamping schema version")?;
        Ok(())
    }

    /// Insert a run record; returns its id.
    pub fn insert_run(
        &self,
        iteration: u32,
        stage: u32,
        role: &str,
        variant: Option<&str>,
        result: Result<&crate::types::AgentResult, &str>,
        usage: Option<(u32, u32)>,
    ) -> Result<i64> {
        let (ok, summary, error) = match result {
            Ok(r) => (true, r.summary.clone(), None),
            Err(e) => (false, String::new(), Some(e.to_string())),
        };
        self.conn
            .execute(
                "INSERT INTO runs (iteration, stage, role, variant, ok, summary, error,
                                   prompt_tokens, completion_tokens, started_ts)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, strftime('%s','now'))",
                rusqlite::params![
                    iteration,
                    stage,
                    role,
                    variant,
                    ok,
                    summary,
                    error,
                    usage.map(|u| u.0 as i64),
                    usage.map(|u| u.1 as i64)
                ],
            )
            .context("inserting run")?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Stamp an experiment label on an existing run row (`run --label`):
    /// called right after [`Db::insert_run`] when the invocation carries a
    /// label; a no-op for an empty label. Unknown ids are not an error
    /// (nothing to tag).
    pub fn set_run_label(&self, run_id: i64, label: &str) -> Result<()> {
        if label.is_empty() {
            return Ok(());
        }
        self.conn
            .execute(
                "UPDATE runs SET label = ?1 WHERE id = ?2",
                rusqlite::params![label, run_id],
            )
            .context("updating run label")?;
        Ok(())
    }

    /// Insert notes left by `from_role` during `iteration`.
    pub fn insert_notes(&self, iteration: u32, from_role: &str, notes: &[Note]) -> Result<()> {
        for n in notes {
            self.conn.execute(
                "INSERT INTO notes (iteration, from_role, to_role, body) VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![iteration, from_role, n.to, n.body],
            )?;
        }
        Ok(())
    }

    /// Newest-note watermark for the `notes --mark-read` marker: the highest
    /// note id currently stored (0 when no notes exist). Ids are monotonic,
    /// so `id > watermark` is exactly "notes added since".
    pub fn max_note_id(&self) -> Result<i64> {
        self.conn
            .query_row("SELECT COALESCE(MAX(id), 0) FROM notes", [], |r| r.get(0))
            .context("taking max_note_id")
    }

    /// Insert a score for `role` at `iteration`.
    pub fn insert_score(&self, iteration: u32, role: &str, score: f64) -> Result<()> {
        self.conn.execute(
            "INSERT INTO scores (iteration, role, score) VALUES (?1, ?2, ?3)",
            rusqlite::params![iteration, role, score],
        )?;
        Ok(())
    }

    /// Notes addressed to `to_role` (plus broadcasts) up to and including
    /// `iteration`, oldest first, capped at `limit` (newest kept). When
    /// `max_age` is set, notes older than that many iterations are dropped
    /// before the cap is applied.
    pub fn notes_for(
        &self,
        to_role: &str,
        iteration: u32,
        limit: usize,
        max_age: Option<u32>,
    ) -> Result<Vec<StoredNote>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, iteration, from_role, to_role, body FROM notes
                 WHERE (to_role = ?1 OR to_role = '') AND iteration <= ?2
                   AND (?4 IS NULL OR iteration >= ?2 - ?4)
                 ORDER BY iteration DESC, id DESC LIMIT ?3",
            )
            .context("preparing notes_for")?;
        let rows = stmt
            .query_map(
                rusqlite::params![to_role, iteration, limit as i64, max_age],
                |r| {
                    Ok(StoredNote {
                        id: r.get(0)?,
                        iteration: r.get(1)?,
                        from_role: r.get(2)?,
                        to_role: r.get(3)?,
                        body: r.get(4)?,
                    })
                },
            )?
            .filter_map(Result::ok)
            .collect::<Vec<_>>();
        let mut rows = rows;
        rows.reverse();
        Ok(rows)
    }

    /// Latest summary per role, in stage order of first appearance — the
    /// human/model-facing pipeline state.
    pub fn latest_state(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT role, summary FROM runs r
                 WHERE ok = 1 AND id = (SELECT MAX(id) FROM runs r2
                                        WHERE r2.role = r.role AND r2.ok = 1)
                 ORDER BY (SELECT MIN(id) FROM runs r3 WHERE r3.role = r.role)",
            )
            .context("preparing latest_state")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// All scores, newest first.
    pub fn all_scores(&self) -> Result<Vec<Score>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT id, iteration, role, score FROM scores ORDER BY id DESC")
            .context("preparing all_scores")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Score {
                    id: r.get(0)?,
                    iteration: r.get(1)?,
                    role: r.get(2)?,
                    score: r.get(3)?,
                })
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// Latest score per role, in first-appearance order.
    pub fn latest_scores(&self) -> Result<Vec<(String, f64)>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT role, score FROM scores s
                 WHERE id = (SELECT MAX(id) FROM scores s2 WHERE s2.role = s.role)
                 ORDER BY (SELECT MIN(id) FROM scores s3 WHERE s3.role = s.role)",
            )
            .context("preparing latest_scores")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// Schema version stamp.
    pub fn schema_version(&self) -> Result<i64> {
        self.conn
            .query_row(
                "SELECT value FROM schema_meta WHERE key = 'version'",
                [],
                |r| r.get::<_, String>(0),
            )
            .map(|v| v.parse().unwrap_or(0))
            .context("reading schema version")
    }

    /// `PRAGMA integrity_check` — returns the first result row ("ok" when the
    /// database is healthy, otherwise a description of the first problem).
    pub fn integrity_check(&self) -> Result<String> {
        self.conn
            .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .context("running integrity check")
    }

    /// `VACUUM` — rebuild the database file to reclaim free pages after
    /// deletes/rewrites. Cannot run inside a transaction (rusqlite's plain
    /// `execute` satisfies that).
    pub fn vacuum(&self) -> Result<()> {
        self.conn
            .execute_batch("VACUUM;")
            .context("vacuuming database")
    }

    /// Row counts for the main tables, in a stable order
    /// (runs, notes, scores, state, schema_meta).
    pub fn table_counts(&self) -> Result<Vec<(&'static str, i64)>> {
        const TABLES: [&str; 5] = ["runs", "notes", "scores", "state", "schema_meta"];
        TABLES
            .iter()
            .map(|table| {
                let count = self
                    .conn
                    .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .with_context(|| format!("counting rows in {table}"))?;
                Ok((*table, count))
            })
            .collect()
    }

    /// Page-level db metrics from `PRAGMA page_size`/`page_count`/
    /// `freelist_count`. `freelist_bytes` is the reclaimable amount
    /// (`freelist_count * page_size`) — useful to judge when `vacuum` pays off.
    pub fn page_info(&self) -> Result<PageInfo> {
        let page_size: i64 = self
            .conn
            .query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))
            .context("reading page size")?;
        let page_count: i64 = self
            .conn
            .query_row("PRAGMA page_count", [], |r| r.get::<_, i64>(0))
            .context("reading page count")?;
        let freelist_count: i64 = self
            .conn
            .query_row("PRAGMA freelist_count", [], |r| r.get::<_, i64>(0))
            .context("reading freelist count")?;
        Ok(PageInfo {
            page_size,
            page_count,
            freelist_count,
            freelist_bytes: page_size.saturating_mul(freelist_count),
        })
    }

    /// `ANALYZE` — refresh SQLite's query-planner statistics so plans stay
    /// good after large data changes (a cheap companion to `vacuum`/`stats`).
    pub fn analyze(&self) -> Result<()> {
        self.conn
            .execute_batch("ANALYZE;")
            .context("analyzing database")?;
        Ok(())
    }

    /// Set a state key.
    pub fn set_state(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO state (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            rusqlite::params![key, value],
        )?;
        Ok(())
    }

    /// Get a state key.
    pub fn get_state(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM state WHERE key = ?1", [key], |r| {
                r.get::<_, String>(0)
            })
            .optional()
            .context("getting state")
    }

    /// Clear a single state key (exact match; used when a forced `db prune`
    /// retires the `iteration` anchor).
    pub fn clear_state_key(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM state WHERE key = ?1", [key])
            .context("clearing state key")?;
        Ok(())
    }

    /// Clear all state keys (used between iterations for transient flags).
    pub fn clear_state_keys(&self, prefix: &str) -> Result<()> {
        self.conn.execute(
            "DELETE FROM state WHERE key LIKE ?1",
            [format!("{prefix}%")],
        )?;
        Ok(())
    }

    /// The iteration recorded in the `state` table's `iteration` key (the
    /// pipeline's current anchor); `None` when unset or unparsable. Used by
    /// the `db prune` guard to protect the active iteration.
    pub fn state_iteration(&self) -> Result<Option<u32>> {
        Ok(self
            .get_state("iteration")?
            .and_then(|v| v.trim().parse().ok()))
    }

    /// All `state` key/value pairs, sorted by key — the machine-readable
    /// pipeline state (skip flags, iteration anchors). Used by the
    /// `export --include-state`/`--state-only` dumps.
    pub fn state_pairs(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT key, value FROM state ORDER BY key")
            .context("preparing state_pairs")?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// Copy this database to `path` using SQLite's online backup API — a
    /// consistent snapshot even while other connections write (WAL data
    /// included), for safe archiving before maintenance. A best-effort
    /// `wal_checkpoint(TRUNCATE)` runs first so committed WAL frames are
    /// merged into the main db before the copy starts.
    pub fn backup_to(&self, path: &Path) -> Result<()> {
        // Best-effort: in-memory dbs have no WAL, and a busy writer can
        // only get a partial checkpoint — the backup API is consistent
        // either way.
        let _ = self
            .conn
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
            .ok();
        self.conn
            .backup("main", path, rusqlite::backup::NO_PROGRESS)
            .with_context(|| format!("backing up database to {}", path.display()))
    }

    /// Keep only the newest `keep` regular files in `dir` whose names start
    /// with `prefix`; delete the rest and return the removed paths, oldest
    /// first. Powers `db backup --rotate <n>` so a cron-driven archive dir
    /// doesn't grow unbounded. Ties in mtime break by name (newest name
    /// first) so the outcome is deterministic.
    pub fn rotate_backups(
        dir: &Path,
        prefix: &str,
        keep: usize,
    ) -> Result<Vec<std::path::PathBuf>> {
        let mut files: Vec<(std::path::PathBuf, std::time::SystemTime)> = Vec::new();
        for entry in std::fs::read_dir(dir)
            .with_context(|| format!("reading backup dir {}", dir.display()))?
        {
            let entry = entry?;
            let path = entry.path();
            let matches_prefix = path
                .file_name()
                .map(|n| n.to_string_lossy().starts_with(prefix))
                .unwrap_or(false);
            if !path.is_file() || !matches_prefix {
                continue;
            }
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            files.push((path, mtime));
        }
        files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let mut removed: Vec<_> = files.into_iter().skip(keep).map(|(p, _)| p).collect();
        removed.reverse(); // oldest first, per the doc comment
        for path in &removed {
            std::fs::remove_file(path)
                .with_context(|| format!("removing rotated backup {}", path.display()))?;
        }
        Ok(removed)
    }

    /// All runs, newest first.
    pub fn all_runs(&self) -> Result<Vec<Run>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, iteration, stage, role, variant, ok, summary, error,
                                    prompt_tokens, completion_tokens, started_ts, label
                             FROM runs ORDER BY id DESC",
            )
            .context("preparing all_runs")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(Run {
                    id: r.get(0)?,
                    iteration: r.get(1)?,
                    stage: r.get(2)?,
                    role: r.get(3)?,
                    variant: r.get(4)?,
                    ok: r.get::<_, bool>(5)?,
                    summary: r.get(6)?,
                    error: r.get(7)?,
                    prompt_tokens: r.get(8)?,
                    completion_tokens: r.get(9)?,
                    started_ts: r.get(10)?,
                    label: r.get(11)?,
                })
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// Single run by primary key — `None` when the id does not exist.
    pub fn run_by_id(&self, id: i64) -> Result<Option<Run>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, iteration, stage, role, variant, ok, summary, error,
                                prompt_tokens, completion_tokens, started_ts, label
                         FROM runs WHERE id = ?",
            )
            .context("preparing run_by_id")?;
        stmt.query_row([id], |r| {
            Ok(Run {
                id: r.get(0)?,
                iteration: r.get(1)?,
                stage: r.get(2)?,
                role: r.get(3)?,
                variant: r.get(4)?,
                ok: r.get::<_, bool>(5)?,
                summary: r.get(6)?,
                error: r.get(7)?,
                prompt_tokens: r.get(8)?,
                completion_tokens: r.get(9)?,
                started_ts: r.get(10)?,
                label: r.get(11)?,
            })
        })
        .optional()
        .context("querying run_by_id")
    }

    /// Filtered score listing (read-only). Newest first, same pagination
    /// semantics as [`Db::query_runs`].
    pub fn query_scores(&self, filter: &ScoreFilter<'_>) -> Result<Vec<Score>> {
        let (conds, params) = score_conds(filter);
        let page = page_clause(filter.limit, filter.offset);
        let sql = format!(
            "SELECT id, iteration, role, score FROM scores WHERE {} ORDER BY id DESC{}",
            conds.join(" AND "),
            page.as_deref().map(|c| format!(" {c}")).unwrap_or_default()
        );
        let mut stmt = self.conn.prepare(&sql).context("preparing query_scores")?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> = params
            .iter()
            .map(|p| p as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt
            .query_map(param_refs.as_slice(), |r| {
                Ok(Score {
                    id: r.get(0)?,
                    iteration: r.get(1)?,
                    role: r.get(2)?,
                    score: r.get(3)?,
                })
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// Filtered run listing for `mad-orchestra runs` (read-only). Newest
    /// first (same ordering as [`Db::all_runs`]); when `limit` is set, only
    /// the newest `limit` matches are kept, and `offset` skips the newest
    /// matches before that (pagination).
    pub fn query_runs(&self, filter: &RunFilter<'_>) -> Result<Vec<Run>> {
        let (conds, params) = run_conds(filter);
        let page = page_clause(filter.limit, filter.offset);
        let sql = format!(
            "SELECT id, iteration, stage, role, variant, ok, summary, error,
                            prompt_tokens, completion_tokens, started_ts, label
                     FROM runs WHERE {} ORDER BY id DESC{}",
            conds.join(" AND "),
            page.as_deref().map(|c| format!(" {c}")).unwrap_or_default()
        );
        let mut stmt = self.conn.prepare(&sql).context("preparing query_runs")?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> = params
            .iter()
            .map(|p| p as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt
            .query_map(param_refs.as_slice(), |r| {
                Ok(Run {
                    id: r.get(0)?,
                    iteration: r.get(1)?,
                    stage: r.get(2)?,
                    role: r.get(3)?,
                    variant: r.get(4)?,
                    ok: r.get::<_, bool>(5)?,
                    summary: r.get(6)?,
                    error: r.get(7)?,
                    prompt_tokens: r.get(8)?,
                    completion_tokens: r.get(9)?,
                    started_ts: r.get(10)?,
                    label: r.get(11)?,
                })
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// Full export of runs, notes, scores, and per-stage token usage as
    /// JSON — for external tooling (`mad-orchestra export`). Newest first,
    /// same ordering as the individual `all_*` queries.
    pub fn export_json(&self) -> Result<serde_json::Value> {
        Ok(serde_json::json!({
            "runs": self.all_runs()?,
            "notes": self.all_notes()?,
            "scores": self.all_scores()?,
            "token_totals": self.token_totals()?,
        }))
    }

    /// Export narrowed to a single agent role — same shape and newest-first
    /// ordering as [`Db::export_json`], but limited to that role: runs it
    /// performed, notes it authored, scores it earned, and its token totals.
    pub fn export_json_role(&self, role: &str) -> Result<serde_json::Value> {
        Ok(serde_json::json!({
            "runs": self.query_runs(&RunFilter { role: Some(role), ..Default::default() })?,
            "notes": self.all_notes()?.into_iter()
                .filter(|n| n.from_role == role).collect::<Vec<_>>(),
            "scores": self.all_scores()?.into_iter()
                .filter(|s| s.role == role).collect::<Vec<_>>(),
            "token_totals": self.token_totals()?.into_iter()
                .filter(|t| t.role == role).collect::<Vec<_>>(),
        }))
    }

    /// Export narrowed to a single iteration — same shape and newest-first
    /// ordering as [`Db::export_json`], but limited to runs, notes, scores,
    /// and token totals from that iteration only.
    pub fn export_json_iteration(&self, iteration: u32) -> Result<serde_json::Value> {
        Ok(serde_json::json!({
            "runs": self.query_runs(&RunFilter { iteration: Some(iteration), ..Default::default() })?,
            "notes": self.query_notes(&NoteFilter { iteration: Some(iteration), ..Default::default() })?,
            "scores": self.all_scores()?.into_iter()
                .filter(|s| s.iteration == iteration).collect::<Vec<_>>(),
            "token_totals": self.token_totals()?.into_iter()
                .filter(|t| t.iteration == iteration).collect::<Vec<_>>(),
        }))
    }

    /// Export narrowed to an iteration onward — same shape and newest-first
    /// ordering as [`Db::export_json`], but limited to runs, notes, scores,
    /// and token totals with `iteration >= since` (cumulative dump).
    pub fn export_json_since(&self, since: u32) -> Result<serde_json::Value> {
        self.export_json_range(since, u32::MAX)
    }

    /// Export narrowed to an iteration window — same shape and newest-first
    /// ordering as [`Db::export_json`], but limited to runs, notes, scores,
    /// and token totals with `since <= iteration <= until` (inclusive range
    /// dump). An empty window (`since > until`) is not an error here; the
    /// callers validate and produce an empty dump.
    pub fn export_json_range(&self, since: u32, until: u32) -> Result<serde_json::Value> {
        Ok(serde_json::json!({
            "runs": self.all_runs()?.into_iter()
                .filter(|r| r.iteration >= since && r.iteration <= until).collect::<Vec<_>>(),
            "notes": self.all_notes()?.into_iter()
                .filter(|n| n.iteration >= since && n.iteration <= until).collect::<Vec<_>>(),
            "scores": self.all_scores()?.into_iter()
                .filter(|s| s.iteration >= since && s.iteration <= until).collect::<Vec<_>>(),
            "token_totals": self.token_totals()?.into_iter()
                .filter(|t| t.iteration >= since && t.iteration <= until).collect::<Vec<_>>(),
        }))
    }

    /// Token usage aggregated per (iteration, role) — one row per stage that
    /// ran. NULL token counts count as 0; ordered by iteration then role.
    pub fn token_totals(&self) -> Result<Vec<TokenTotal>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT iteration, role, COUNT(*), COALESCE(SUM(prompt_tokens), 0),
                        COALESCE(SUM(completion_tokens), 0)
                 FROM runs
                 GROUP BY iteration, role
                 ORDER BY iteration ASC, role ASC",
            )
            .context("preparing token_totals")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(TokenTotal {
                    iteration: r.get(0)?,
                    role: r.get(1)?,
                    runs: r.get(2)?,
                    prompt_tokens: r.get(3)?,
                    completion_tokens: r.get(4)?,
                })
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// Filtered note listing for `mad-orchestra notes` (read-only). Chronological
    /// order; when `limit` is set, the newest `limit` matches are kept, and
    /// `offset` skips the newest matches before that (pagination).
    /// `to` matches notes addressed to the role plus broadcasts (`to_role = ''`),
    /// same delivery semantics as [`Db::notes_for`].
    pub fn query_notes(&self, filter: &NoteFilter<'_>) -> Result<Vec<StoredNote>> {
        let (conds, params) = note_conds(filter);
        let inner = format!(
            "SELECT id, iteration, from_role, to_role, body FROM notes WHERE {}",
            conds.join(" AND ")
        );
        let page = page_clause(filter.limit, filter.offset);
        let sql = if let Some(page) = &page {
            format!(
                "SELECT * FROM ({inner} ORDER BY iteration DESC, id DESC {page})
                 ORDER BY iteration ASC, id ASC"
            )
        } else {
            format!("{inner} ORDER BY iteration ASC, id ASC")
        };
        let mut stmt = self.conn.prepare(&sql).context("preparing query_notes")?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> = params
            .iter()
            .map(|p| p as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt
            .query_map(param_refs.as_slice(), |r| {
                Ok(StoredNote {
                    id: r.get(0)?,
                    iteration: r.get(1)?,
                    from_role: r.get(2)?,
                    to_role: r.get(3)?,
                    body: r.get(4)?,
                })
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }

    /// Total matches for a run filter, ignoring `limit`/`offset` — lets
    /// paginated `--json` consumers know how many pages exist.
    pub fn count_runs(&self, filter: &RunFilter<'_>) -> Result<i64> {
        let (conds, params) = run_conds(filter);
        let sql = format!("SELECT COUNT(*) FROM runs WHERE {}", conds.join(" AND "));
        let mut stmt = self.conn.prepare(&sql).context("preparing count_runs")?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> = params
            .iter()
            .map(|p| p as &dyn rusqlite::types::ToSql)
            .collect();
        stmt.query_row(param_refs.as_slice(), |r| r.get::<_, i64>(0))
            .context("counting runs")
    }

    /// Total matches for a note filter, ignoring `limit`/`offset` — lets
    /// paginated `--json` consumers know how many pages exist.
    pub fn count_notes(&self, filter: &NoteFilter<'_>) -> Result<i64> {
        let (conds, params) = note_conds(filter);
        let sql = format!("SELECT COUNT(*) FROM notes WHERE {}", conds.join(" AND "));
        let mut stmt = self.conn.prepare(&sql).context("preparing count_notes")?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> = params
            .iter()
            .map(|p| p as &dyn rusqlite::types::ToSql)
            .collect();
        stmt.query_row(param_refs.as_slice(), |r| r.get::<_, i64>(0))
            .context("counting notes")
    }

    /// Total matches for a score filter, ignoring `limit`/`offset` — same
    /// semantics as [`Db::count_notes`], for paginated `--json` consumers.
    pub fn count_scores(&self, filter: &ScoreFilter<'_>) -> Result<i64> {
        let (conds, params) = score_conds(filter);
        let sql = format!("SELECT COUNT(*) FROM scores WHERE {}", conds.join(" AND "));
        let mut stmt = self.conn.prepare(&sql).context("preparing count_scores")?;
        let param_refs: Vec<&dyn rusqlite::types::ToSql> = params
            .iter()
            .map(|p| p as &dyn rusqlite::types::ToSql)
            .collect();
        stmt.query_row(param_refs.as_slice(), |r| r.get::<_, i64>(0))
            .context("counting scores")
    }

    /// Wipe all pipeline data (runs, notes, scores, state) but keep the db
    /// file and connection valid — the API-safe counterpart of the CLI
    /// `reset` (which deletes the file while no server holds it).
    pub fn wipe(&self) -> Result<()> {
        for table in ["runs", "notes", "scores", "state"] {
            self.conn
                .execute(&format!("DELETE FROM {table}"), [])
                .with_context(|| format!("wiping {table}"))?;
        }
        Ok(())
    }

    /// Count the runs, notes, and scores that `prune_older_than` would
    /// delete (`db prune --dry-run`); returns the counts in
    /// (runs, notes, scores) order without removing anything.
    pub fn count_older_than(&self, before: u32) -> Result<(u64, u64, u64)> {
        let count = |conn: &rusqlite::Connection, table: &str| -> Result<u64> {
            conn.query_row(
                &format!("SELECT COUNT(*) FROM {table} WHERE iteration < ?1"),
                [before],
                |r| r.get::<_, i64>(0),
            )
            .with_context(|| format!("counting {table}"))
            .map(|n| n as u64)
        };
        Ok((
            count(&self.conn, "runs")?,
            count(&self.conn, "notes")?,
            count(&self.conn, "scores")?,
        ))
    }

    /// Delete runs, notes, and scores from iterations strictly before
    /// `before` (`db prune --older-than`); returns the number of rows removed
    /// from each table, in (runs, notes, scores) order.
    pub fn prune_older_than(&self, before: u32) -> Result<(u64, u64, u64)> {
        let runs = self
            .conn
            .execute("DELETE FROM runs WHERE iteration < ?1", [before])
            .context("pruning runs")? as u64;
        let notes = self
            .conn
            .execute("DELETE FROM notes WHERE iteration < ?1", [before])
            .context("pruning notes")? as u64;
        let scores = self
            .conn
            .execute("DELETE FROM scores WHERE iteration < ?1", [before])
            .context("pruning scores")? as u64;
        Ok((runs, notes, scores))
    }

    /// Highest iteration present in runs/notes/scores, or 0 when all three
    /// tables are empty. Public so `doctor` can cross-check it against the
    /// iteration stamp in STATE.md (crashed-run residue detection).
    pub fn max_iteration(&self) -> Result<u32> {
        let max_of = |table: &str| -> Result<u32> {
            self.conn
                .query_row(&format!("SELECT MAX(iteration) FROM {table}"), [], |r| {
                    r.get::<_, Option<i64>>(0)
                })
                .with_context(|| format!("reading max iteration from {table}"))
                .map(|m| m.unwrap_or(0) as u32)
        };
        Ok(max_of("runs")?.max(max_of("notes")?).max(max_of("scores")?))
    }

    /// Cutoff iteration for a "keep the newest N iterations" prune
    /// (`db prune --keep-latest <n>`): everything with `iteration < cutoff`
    /// goes, so feeding the result to [`Db::prune_older_than`] keeps exactly
    /// the newest `n` iterations present in the db. `n = 0` yields a cutoff
    /// above the newest iteration (wipe everything); an empty db yields 0
    /// (nothing to prune).
    pub fn keep_latest_cutoff(&self, keep: u32) -> Result<u32> {
        let max = self.max_iteration()?;
        if max == 0 {
            return Ok(0);
        }
        Ok(max.saturating_add(1).saturating_sub(keep))
    }

    /// All notes, newest first.
    pub fn all_notes(&self) -> Result<Vec<StoredNote>> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT id, iteration, from_role, to_role, body FROM notes ORDER BY id DESC",
            )
            .context("preparing all_notes")?;
        let rows = stmt
            .query_map([], |r| {
                Ok(StoredNote {
                    id: r.get(0)?,
                    iteration: r.get(1)?,
                    from_role: r.get(2)?,
                    to_role: r.get(3)?,
                    body: r.get(4)?,
                })
            })?
            .filter_map(Result::ok)
            .collect();
        Ok(rows)
    }
}

/// VACUUM the db file when it grew past `threshold_bytes` (the
/// `[maintenance] auto_vacuum_mb` option). Returns whether a vacuum ran.
pub fn auto_vacuum_if_larger(db_path: &Path, threshold_bytes: u64) -> Result<bool> {
    let size = std::fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);
    if size <= threshold_bytes {
        return Ok(false);
    }
    Db::open(db_path)?.vacuum()?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::AgentResult;

    fn run(id: i64, role: &str, tokens: Option<u32>) -> Run {
        Run {
            id,
            iteration: 1,
            stage: 0,
            role: role.to_string(),
            variant: None,
            ok: true,
            summary: String::new(),
            error: None,
            prompt_tokens: tokens,
            completion_tokens: None,
            started_ts: None,
            label: None,
        }
    }

    #[test]
    fn sort_runs_reorders_by_tokens_and_role() {
        let mut runs = vec![
            run(1, "manager", Some(10)),
            run(2, "developer", Some(100)),
            run(3, "manager", None),
        ];
        sort_runs(&mut runs, RunSort::Id); // default: untouched
        assert_eq!(runs.iter().map(|r| r.id).collect::<Vec<_>>(), vec![1, 2, 3]);
        sort_runs(&mut runs, RunSort::Tokens); // most tokens first, NULL counts as 0
        assert_eq!(runs.iter().map(|r| r.id).collect::<Vec<_>>(), vec![2, 1, 3]);
        sort_runs(&mut runs, RunSort::Role); // alphabetical, newest first within a role
        assert_eq!(runs.iter().map(|r| r.id).collect::<Vec<_>>(), vec![2, 3, 1]);
    }

    #[test]
    fn sort_notes_and_scores_cover_every_ordering() {
        let mut notes = vec![
            StoredNote {
                id: 1,
                iteration: 2,
                from_role: "a".into(),
                to_role: "manager".into(),
                body: String::new(),
            },
            StoredNote {
                id: 2,
                iteration: 1,
                from_role: "a".into(),
                to_role: "developer".into(),
                body: String::new(),
            },
        ];
        sort_notes(&mut notes, NoteSort::Iteration);
        assert_eq!(notes[0].id, 1);
        sort_notes(&mut notes, NoteSort::To);
        assert_eq!(notes[0].to_role, "developer");

        let mut scores = vec![
            Score {
                id: 1,
                iteration: 1,
                role: "a".into(),
                score: 0.2,
            },
            Score {
                id: 2,
                iteration: 2,
                role: "b".into(),
                score: 0.9,
            },
        ];
        sort_scores(&mut scores, ScoreSort::Iteration);
        assert_eq!(scores[0].iteration, 1);
        sort_scores(&mut scores, ScoreSort::Score);
        assert_eq!(scores[0].score, 0.9);
    }

    #[test]
    fn runs_stats_digests_per_role_counts_tokens_and_ordering() {
        // One failure and tokens on the manager role; iteration 2 present.
        let runs = vec![
            Run {
                id: 1,
                iteration: 1,
                stage: 0,
                role: "manager".into(),
                variant: None,
                ok: false,
                summary: String::new(),
                error: Some("boom".into()),
                prompt_tokens: Some(100),
                completion_tokens: Some(20),
                started_ts: None,
                label: None,
            },
            Run {
                id: 2,
                iteration: 2,
                stage: 0,
                role: "manager".into(),
                variant: None,
                ok: true,
                summary: String::new(),
                error: None,
                prompt_tokens: None, // NULL counts as 0
                completion_tokens: Some(5),
                started_ts: None,
                label: None,
            },
            Run {
                id: 3,
                iteration: 1,
                stage: 0,
                role: "developer".into(),
                variant: None,
                ok: true,
                summary: String::new(),
                error: None,
                prompt_tokens: Some(1),
                completion_tokens: None,
                started_ts: None,
                label: None,
            },
        ];
        let stats = runs_stats(&runs);
        // Most runs first; the tied manager/developer pair stays alphabetical.
        assert_eq!(stats[0].0, "manager");
        assert_eq!(stats[0], ("manager".into(), 2, 1, 100, 25, 2));
        assert_eq!(stats[1], ("developer".into(), 1, 0, 1, 0, 1));
        assert!(runs_stats(&[]).is_empty());
    }

    #[test]
    fn notes_stats_groups_recipients_with_broadcast_bucket() {
        let note = |id: i64, iteration: u32, to: &str| StoredNote {
            id,
            iteration,
            from_role: "a".into(),
            to_role: to.into(),
            body: String::new(),
        };
        let notes = vec![
            note(1, 1, ""), // broadcast counts as "team"
            note(2, 3, "manager"),
            note(3, 2, "manager"),
            note(4, 2, "developer"),
        ];
        let stats = notes_stats(&notes);
        assert_eq!(stats[0], ("manager".into(), 2, 3));
        // Tied count: alphabetical, then broadcast last.
        assert_eq!(stats[1], ("developer".into(), 1, 2));
        assert_eq!(stats[2], ("team".into(), 1, 1));
        assert!(notes_stats(&[]).is_empty());
    }

    #[test]
    fn field_projection_parses_and_projects() {
        // Ordered dedupe + trim.
        let fields =
            parse_field_projection(" id , role,id ", &["id", "role", "ok"], "fields").unwrap();
        assert_eq!(fields, vec!["id".to_string(), "role".to_string()]);
        // Unknown field / empty entry / empty list are all rejected.
        assert!(parse_field_projection("nope", &["id"], "fields").is_err());
        assert!(parse_field_projection("id,", &["id"], "fields").is_err());
        assert!(parse_field_projection("", &["id"], "fields").is_err());

        let items = vec![serde_json::json!({"id": 1, "role": "manager", "ok": true})];
        let projected = project_json_fields(&items, &["role".to_string(), "id".to_string()]);
        assert_eq!(projected.len(), 1);
        let mut keys: Vec<&str> = projected[0]
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["id", "role"]); // only the requested keys survive
    }

    #[test]
    fn since_window_filters_runs_and_notes() {
        let db = Db::open_memory().unwrap();
        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_run(3, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_run(5, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_notes(
            1,
            "manager",
            &[Note {
                to: "x".into(),
                body: "a".into(),
            }],
        )
        .unwrap();
        db.insert_notes(
            4,
            "manager",
            &[Note {
                to: "x".into(),
                body: "b".into(),
            }],
        )
        .unwrap();

        let runs = db
            .query_runs(&RunFilter {
                since: Some(3),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(runs.iter().map(|r| r.iteration).collect::<Vec<_>>(), [5, 3]);
        let notes = db
            .query_notes(&NoteFilter {
                since: Some(2),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            notes.iter().map(|n| n.body.as_str()).collect::<Vec<_>>(),
            ["b"]
        );
        // since=0 keeps everything.
        assert_eq!(db.count_runs(&RunFilter::default()).unwrap(), 3);
        assert_eq!(
            db.count_runs(&RunFilter {
                since: Some(3),
                ..Default::default()
            })
            .unwrap(),
            2
        );

        // `until` is the inclusive upper bound: iterations 1 and 3 only.
        let runs = db
            .query_runs(&RunFilter {
                until: Some(3),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(runs.iter().map(|r| r.iteration).collect::<Vec<_>>(), [3, 1]);
        let notes = db
            .query_notes(&NoteFilter {
                until: Some(3),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            notes.iter().map(|n| n.body.as_str()).collect::<Vec<_>>(),
            ["a"]
        );
        // The bounds combine: `since=3, until=3` is the single iteration 3.
        assert_eq!(
            db.count_runs(&RunFilter {
                since: Some(3),
                until: Some(3),
                ..Default::default()
            })
            .unwrap(),
            1
        );
        // An inverted window matches nothing (no error, just empty).
        assert_eq!(
            db.count_runs(&RunFilter {
                since: Some(4),
                until: Some(3),
                ..Default::default()
            })
            .unwrap(),
            0
        );
        assert!(db
            .query_notes(&NoteFilter {
                since: Some(4),
                until: Some(3),
                ..Default::default()
            })
            .unwrap()
            .is_empty());
    }

    #[test]
    fn ever_failed_includes_recovered_retries() {
        let db = Db::open_memory().unwrap();
        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        // iter 1: developer fails then succeeds (retry recovered).
        db.insert_run(1, 0, "developer", None, Err("boom"), None)
            .unwrap();
        db.insert_run(1, 0, "developer", None, Ok(&ok), None)
            .unwrap();
        // iter 2: manager fails terminally.
        db.insert_run(2, 0, "manager", None, Err("down"), None)
            .unwrap();
        // iter 3: tester always fine.
        db.insert_run(3, 0, "tester", None, Ok(&ok), None).unwrap();

        let ever = db
            .query_runs(&RunFilter {
                ever_failed: true,
                ..Default::default()
            })
            .unwrap();
        // Newest first: manager (terminal), recovered developer, then the
        // original failure. Tester never failed, so it is excluded.
        let roles: Vec<_> = ever.iter().map(|r| r.role.as_str()).collect();
        assert_eq!(roles, ["manager", "developer", "developer"]);
        // Plain --failed keeps only terminal failures.
        let failed = db
            .query_runs(&RunFilter {
                failed: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(failed.len(), 2);
        assert_eq!(
            db.count_runs(&RunFilter {
                ever_failed: true,
                ..Default::default()
            })
            .unwrap(),
            3
        );
    }

    #[test]
    fn query_scores_filters_and_paginates() {
        let db = Db::open_memory().unwrap();
        db.insert_score(1, "manager", 0.5).unwrap();
        db.insert_score(1, "developer", 0.7).unwrap();
        db.insert_score(2, "manager", 0.9).unwrap();

        // No filter: newest first.
        let all = db.query_scores(&ScoreFilter::default()).unwrap();
        assert_eq!(all.iter().map(|s| s.id).collect::<Vec<_>>(), [3, 2, 1]);

        // Role + iteration filters.
        let mgr = db
            .query_scores(&ScoreFilter {
                role: Some("manager"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(mgr.iter().map(|s| s.score).collect::<Vec<_>>(), [0.9, 0.5]);
        let iter1 = db
            .query_scores(&ScoreFilter {
                iteration: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(iter1.len(), 2);

        // Pagination keeps the newest matches first.
        let paged = db
            .query_scores(&ScoreFilter {
                limit: Some(1),
                offset: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(paged.len(), 1);
        assert_eq!(paged[0].role, "developer");

        // Iteration window bounds: `since=2` keeps only the iteration-2
        // score; `until=1` keeps the two iteration-1 scores; the bounds
        // combine; an inverted window matches nothing.
        let since2 = db
            .query_scores(&ScoreFilter {
                since: Some(2),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(since2.iter().map(|s| s.iteration).collect::<Vec<_>>(), [2]);
        let until1 = db
            .query_scores(&ScoreFilter {
                until: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(until1.len(), 2);
        let window = db
            .query_scores(&ScoreFilter {
                since: Some(1),
                until: Some(1),
                role: Some("manager"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(window.iter().map(|s| s.id).collect::<Vec<_>>(), [1]);
        let inverted = db
            .query_scores(&ScoreFilter {
                since: Some(2),
                until: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert!(inverted.is_empty());

        // Counts match the filters but ignore limit/offset.
        assert_eq!(db.count_scores(&ScoreFilter::default()).unwrap(), 3);
        assert_eq!(
            db.count_scores(&ScoreFilter {
                role: Some("manager"),
                ..Default::default()
            })
            .unwrap(),
            2
        );
        assert_eq!(
            db.count_scores(&ScoreFilter {
                limit: Some(1),
                offset: Some(1),
                ..Default::default()
            })
            .unwrap(),
            3
        );
        // Counts honor the iteration window like the listing does.
        assert_eq!(
            db.count_scores(&ScoreFilter {
                since: Some(2),
                ..Default::default()
            })
            .unwrap(),
            1
        );
        assert_eq!(
            db.count_scores(&ScoreFilter {
                until: Some(1),
                ..Default::default()
            })
            .unwrap(),
            2
        );
    }

    #[test]
    fn query_scores_search() {
        let db = Db::open_memory().unwrap();
        db.insert_score(1, "manager", 0.5).unwrap();
        db.insert_score(1, "scorer", 0.8).unwrap();
        db.insert_score(2, "developer", 0.9).unwrap();

        // Case-insensitive role substring.
        let hits = db
            .query_scores(&ScoreFilter {
                search: Some("MAN"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].role, "manager");

        // Substring matches mid-name too ("score" hits "scorer").
        let scorer = db
            .query_scores(&ScoreFilter {
                search: Some("core"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(scorer.len(), 1);
        assert_eq!(scorer[0].role, "scorer");

        // Combines with other filters (AND).
        let combo = db
            .query_scores(&ScoreFilter {
                search: Some("e"),
                iteration: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(combo.len(), 2); // manager + scorer, not developer (iter 2)

        // LIKE wildcards in the needle are literal, not patterns.
        let wild = db
            .query_scores(&ScoreFilter {
                search: Some("%"),
                ..Default::default()
            })
            .unwrap();
        assert!(wild.is_empty());

        // Counts honor the search filter like the listing does.
        assert_eq!(
            db.count_scores(&ScoreFilter {
                search: Some("MAN"),
                ..Default::default()
            })
            .unwrap(),
            1
        );
    }

    #[test]
    fn query_scores_value_bounds() {
        let db = Db::open_memory().unwrap();
        db.insert_score(1, "manager", 0.5).unwrap();
        db.insert_score(1, "scorer", 0.8).unwrap();
        db.insert_score(2, "developer", 0.9).unwrap();

        // Inclusive lower bound.
        let min = db
            .query_scores(&ScoreFilter {
                min: Some(0.8),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(min.iter().map(|s| s.id).collect::<Vec<_>>(), [3, 2]);

        // Inclusive upper bound.
        let max = db
            .query_scores(&ScoreFilter {
                max: Some(0.7),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(max.iter().map(|s| s.id).collect::<Vec<_>>(), [1]);

        // The bounds combine into a range; an inverted range matches nothing.
        let range = db
            .query_scores(&ScoreFilter {
                min: Some(0.6),
                max: Some(0.85),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(range.iter().map(|s| s.id).collect::<Vec<_>>(), [2]);
        let inverted = db
            .query_scores(&ScoreFilter {
                min: Some(0.9),
                max: Some(0.5),
                ..Default::default()
            })
            .unwrap();
        assert!(inverted.is_empty());

        // Bounds combine with other filters (AND).
        let combo = db
            .query_scores(&ScoreFilter {
                min: Some(0.5),
                role: Some("manager"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(combo.iter().map(|s| s.id).collect::<Vec<_>>(), [1]);

        // Counts honor the bounds like the listing does.
        assert_eq!(
            db.count_scores(&ScoreFilter {
                min: Some(0.8),
                ..Default::default()
            })
            .unwrap(),
            2
        );
        assert_eq!(
            db.count_scores(&ScoreFilter {
                max: Some(0.7),
                ..Default::default()
            })
            .unwrap(),
            1
        );
    }

    #[test]
    fn counts_ignore_limit_and_offset() {
        let db = Db::open_memory().unwrap();
        for i in 1..=5 {
            db.insert_run(
                i,
                0,
                "manager",
                None,
                Ok(&AgentResult {
                    summary: "s".into(),
                    next_hint: None,
                    notes: vec![],
                    score: None,
                    skip_next: vec![],
                    propose_agent: None,
                }),
                None,
            )
            .unwrap();
        }
        let f = RunFilter {
            limit: Some(2),
            offset: Some(1),
            ..Default::default()
        };
        assert_eq!(db.count_runs(&f).unwrap(), 5);
        assert_eq!(db.query_runs(&f).unwrap().len(), 2);
    }

    #[test]
    fn prune_removes_old_iterations() {
        let db = Db::open_memory().unwrap();
        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_run(4, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_notes(
            1,
            "manager",
            &[Note {
                to: "x".into(),
                body: "old".into(),
            }],
        )
        .unwrap();
        db.insert_notes(
            4,
            "manager",
            &[Note {
                to: "x".into(),
                body: "new".into(),
            }],
        )
        .unwrap();
        db.insert_score(1, "manager", 0.1).unwrap();
        db.insert_score(4, "manager", 0.9).unwrap();

        // Dry-run counts match what would be deleted, without deleting.
        assert_eq!(db.count_older_than(3).unwrap(), (1, 1, 1));
        assert_eq!(db.count_older_than(0).unwrap(), (0, 0, 0));
        assert_eq!(db.all_runs().unwrap().len(), 2);
        let (runs, notes, scores) = db.prune_older_than(3).unwrap();
        assert_eq!((runs, notes, scores), (1, 1, 1));
        assert_eq!(db.all_runs().unwrap().len(), 1);
        assert_eq!(db.all_runs().unwrap()[0].iteration, 4);
        // Pruning nothing is a no-op.
        assert_eq!(db.prune_older_than(0).unwrap(), (0, 0, 0));
    }

    #[test]
    fn keep_latest_cutoff_keeps_newest_iterations() {
        let db = Db::open_memory().unwrap();
        // Empty db: no iterations to keep, nothing to prune.
        assert_eq!(db.keep_latest_cutoff(2).unwrap(), 0);
        assert_eq!(db.keep_latest_cutoff(0).unwrap(), 0);

        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(2, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_run(5, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_notes(
            3,
            "manager",
            &[Note {
                to: "x".into(),
                body: "n".into(),
            }],
        )
        .unwrap();
        db.insert_score(5, "manager", 0.5).unwrap();

        // Newest iteration is 5: keep-latest 2 → cutoff 4 (keeps 4, 5; the
        // note at 3 goes too since iteration < cutoff).
        assert_eq!(db.keep_latest_cutoff(2).unwrap(), 4);
        assert_eq!(db.count_older_than(4).unwrap(), (1, 1, 0));
        // Keep more than exists → cutoff saturates to 0, nothing pruned.
        assert_eq!(db.keep_latest_cutoff(10).unwrap(), 0);
        assert_eq!(db.count_older_than(0).unwrap(), (0, 0, 0));
        // Keep 0 → cutoff above the newest iteration wipes everything.
        assert_eq!(db.keep_latest_cutoff(0).unwrap(), 6);
        assert_eq!(db.count_older_than(6).unwrap(), (2, 1, 1));
        // The actual prune at cutoff 4 drops iterations 2 and 3 only.
        let (runs, notes, scores) = db.prune_older_than(4).unwrap();
        assert_eq!((runs, notes, scores), (1, 1, 0));
        assert_eq!(db.keep_latest_cutoff(1).unwrap(), 5);
    }

    #[test]
    fn wipe_clears_all_pipeline_data() {
        let db = Db::open_memory().unwrap();
        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_notes(
            1,
            "manager",
            &[Note {
                to: "developer".into(),
                body: "go".into(),
            }],
        )
        .unwrap();
        db.insert_score(1, "manager", 0.5).unwrap();
        db.set_state("iteration", "1").unwrap();

        db.wipe().unwrap();
        assert!(db.all_runs().unwrap().is_empty());
        assert!(db.all_notes().unwrap().is_empty());
        assert!(db.all_scores().unwrap().is_empty());
        assert!(db.get_state("iteration").unwrap().is_none());
        // Schema metadata survives (the db stays valid).
        assert_eq!(db.schema_version().unwrap(), crate::db::SCHEMA_VERSION);
    }

    #[test]
    fn auto_vacuum_respects_threshold() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("p.db");
        {
            let db = Db::open(&path).unwrap();
            let ok = AgentResult {
                summary: "s".into(),
                next_hint: None,
                notes: vec![],
                score: None,
                skip_next: vec![],
                propose_agent: None,
            };
            db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        }
        // A huge threshold never vacuums; a tiny one does.
        assert!(!auto_vacuum_if_larger(&path, u64::from(u32::MAX)).unwrap());
        assert!(auto_vacuum_if_larger(&path, 1).unwrap());
    }

    #[test]
    fn run_and_state_roundtrip() {
        let db = Db::open_memory().unwrap();
        let r = AgentResult {
            summary: "did the thing".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", Some("task-driven"), Ok(&r), Some((10, 20)))
            .unwrap();
        db.set_state("iteration", "1").unwrap();
        assert_eq!(db.get_state("iteration").unwrap().as_deref(), Some("1"));
        assert_eq!(db.state_iteration().unwrap(), Some(1));
        db.set_state("iteration", "not-a-number").unwrap();
        assert_eq!(db.state_iteration().unwrap(), None);
        db.set_state("iteration", "2").unwrap();
        let runs = db.all_runs().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].role, "manager");
        assert!(runs[0].ok);
    }

    #[test]
    fn clear_state_key_removes_only_the_exact_key() {
        let db = Db::open_memory().unwrap();
        db.set_state("iteration", "2").unwrap();
        db.set_state("iteration_extra", "keep").unwrap();
        db.set_state("flag.skip_developer", "true").unwrap();
        db.clear_state_key("iteration").unwrap();
        assert_eq!(db.state_iteration().unwrap(), None);
        assert_eq!(
            db.get_state("iteration_extra").unwrap().as_deref(),
            Some("keep"),
            "exact-match delete must not sweep prefix siblings"
        );
        assert_eq!(
            db.get_state("flag.skip_developer").unwrap().as_deref(),
            Some("true")
        );
        // Clearing an absent key is a no-op, not an error.
        db.clear_state_key("nope").unwrap();
    }

    #[test]
    fn failed_run_records_error() {
        let db = Db::open_memory().unwrap();
        db.insert_run(1, 0, "tester", None, Err("engine down"), None)
            .unwrap();
        let runs = db.all_runs().unwrap();
        assert!(!runs[0].ok);
        assert_eq!(runs[0].error.as_deref(), Some("engine down"));
        assert_eq!(db.latest_state().unwrap().len(), 0);
    }

    #[test]
    fn notes_targeting_and_broadcast() {
        let db = Db::open_memory().unwrap();
        let notes = vec![
            Note {
                to: "developer".into(),
                body: "fix lint".into(),
            },
            Note {
                to: "".into(),
                body: "team heads up".into(),
            },
            Note {
                to: "tester".into(),
                body: "other".into(),
            },
        ];
        db.insert_notes(1, "manager", &notes).unwrap();
        let for_dev = db.notes_for("developer", 1, 10, None).unwrap();
        assert_eq!(for_dev.len(), 2);
        assert_eq!(for_dev[0].body, "fix lint");
        assert_eq!(for_dev[1].body, "team heads up");
        // Cap keeps the newest.
        let capped = db.notes_for("", 1, 1, None).unwrap();
        assert_eq!(capped.len(), 1);
    }

    #[test]
    fn notes_ttl_drops_stale_notes() {
        let db = Db::open_memory().unwrap();
        db.insert_notes(
            1,
            "manager",
            &[Note {
                to: "developer".into(),
                body: "stale".into(),
            }],
        )
        .unwrap();
        db.insert_notes(
            5,
            "manager",
            &[Note {
                to: "developer".into(),
                body: "fresh".into(),
            }],
        )
        .unwrap();
        // max_age 2 at iteration 5: keep iterations 3..=5.
        let kept = db.notes_for("developer", 5, 10, Some(2)).unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].body, "fresh");
        // TTL 0 keeps only the current iteration.
        let only_current = db.notes_for("developer", 5, 10, Some(0)).unwrap();
        assert_eq!(only_current.len(), 1);
        // None keeps everything.
        assert_eq!(db.notes_for("developer", 5, 10, None).unwrap().len(), 2);
    }

    #[test]
    fn scores_roundtrip() {
        let db = Db::open_memory().unwrap();
        db.insert_score(1, "developer", 0.8).unwrap();
        db.insert_score(1, "tester", 0.7).unwrap();
        db.insert_score(2, "developer", 0.9).unwrap();
        let all = db.all_scores().unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].score, 0.9); // newest first
        let latest = db.latest_scores().unwrap();
        assert_eq!(
            latest,
            vec![("developer".to_string(), 0.9), ("tester".to_string(), 0.7)]
        );
    }

    #[test]
    fn export_json_contains_runs_notes_scores() {
        let db = Db::open_memory().unwrap();
        let r = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
            .unwrap();
        db.insert_notes(
            1,
            "manager",
            &[Note {
                to: "developer".into(),
                body: "go".into(),
            }],
        )
        .unwrap();
        db.insert_score(1, "scorer", 0.5).unwrap();

        let v = db.export_json().unwrap();
        assert_eq!(v["runs"].as_array().unwrap().len(), 1);
        assert_eq!(v["notes"].as_array().unwrap().len(), 1);
        assert_eq!(v["scores"].as_array().unwrap().len(), 1);
        assert_eq!(v["runs"][0]["role"], "manager");
        assert_eq!(v["runs"][0]["prompt_tokens"], 5);
        assert_eq!(v["notes"][0]["from_role"], "manager");
        assert_eq!(v["notes"][0]["to_role"], "developer");
        assert_eq!(v["scores"][0]["score"], 0.5);
    }

    #[test]
    fn state_pairs_lists_state_sorted_by_key() {
        let db = Db::open_memory().unwrap();
        db.set_state("iteration", "3").unwrap();
        db.set_state("skip_developer", "true").unwrap();
        let pairs = db.state_pairs().unwrap();
        assert_eq!(
            pairs,
            vec![
                ("iteration".to_string(), "3".to_string()),
                ("skip_developer".to_string(), "true".to_string()),
            ]
        );
    }

    #[test]
    fn rotate_backups_keeps_newest_matching_files() {
        let dir = tempfile::tempdir().unwrap();
        let stamp = |name: &str, secs: u64| {
            let path = dir.path().join(name);
            std::fs::write(&path, name.as_bytes()).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
                .unwrap();
            path
        };
        let old1 = stamp("snap-1.db", 100);
        let old2 = stamp("snap-2.db", 200);
        let new1 = stamp("snap-3.db", 300);
        let new2 = stamp("snap-4.db", 400);
        // Unrelated files must never be touched.
        let other = stamp("other.db", 500);
        let removed = Db::rotate_backups(dir.path(), "snap-", 2).unwrap();
        // Oldest first; the two newest survive.
        assert_eq!(removed, vec![old1.clone(), old2.clone()]);
        assert!(!old1.exists() && !old2.exists());
        assert!(new1.exists() && new2.exists() && other.exists());
        // A no-op when everything already fits.
        assert!(Db::rotate_backups(dir.path(), "snap-", 5)
            .unwrap()
            .is_empty());
    }

    #[test]
    fn backup_to_copies_data_into_a_new_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("src.db")).unwrap();
        let r = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(2, 1, "manager", None, Ok(&r), None).unwrap();
        db.set_state("iteration", "2").unwrap();
        let copy = dir.path().join("copy.db");
        db.backup_to(&copy).unwrap();
        let restored = Db::open(&copy).unwrap();
        let runs = restored.all_runs().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].role, "manager");
        assert_eq!(restored.state_iteration().unwrap(), Some(2));
    }

    #[test]
    fn backup_to_checkpoints_the_wal_before_copying() {
        let dir = tempfile::tempdir().unwrap();
        let src_path = dir.path().join("src.db");
        let db = Db::open(&src_path).unwrap();
        let r = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&r), None).unwrap();
        // The WAL file holds the frames written above; the backup pre-hook
        // must merge them into the main db (leaving a zero-length WAL).
        let wal = dir.path().join("src.db-wal");
        assert!(wal.exists(), "writes should leave a -wal file");
        db.backup_to(&dir.path().join("copy.db")).unwrap();
        let wal_len = std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
        assert_eq!(wal_len, 0, "wal_checkpoint(TRUNCATE) empties the WAL");
    }

    #[test]
    fn export_json_role_narrows_to_one_role() {
        let db = Db::open_memory().unwrap();
        let r = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
            .unwrap();
        db.insert_run(1, 1, "developer", None, Ok(&r), Some((7, 3)))
            .unwrap();
        db.insert_notes(
            1,
            "manager",
            &[Note {
                to: "developer".into(),
                body: "start here".into(),
            }],
        )
        .unwrap();
        db.insert_notes(
            1,
            "developer",
            &[Note {
                to: "manager".into(),
                body: "done".into(),
            }],
        )
        .unwrap();
        db.insert_score(1, "manager", 0.5).unwrap();
        db.insert_score(1, "developer", 0.9).unwrap();

        let v = db.export_json_role("manager").unwrap();
        let runs = v["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["role"], "manager");
        let notes = v["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["from_role"], "manager");
        assert_eq!(notes[0]["to_role"], "developer");
        let scores = v["scores"].as_array().unwrap();
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[0]["role"], "manager");
        let totals = v["token_totals"].as_array().unwrap();
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0]["role"], "manager");
        assert_eq!(totals[0]["prompt_tokens"], 5);

        // Unknown role yields empty sections, same shape.
        let empty = db.export_json_role("nobody").unwrap();
        assert_eq!(empty["runs"].as_array().unwrap().len(), 0);
        assert_eq!(empty["notes"].as_array().unwrap().len(), 0);
        assert_eq!(empty["scores"].as_array().unwrap().len(), 0);
        assert_eq!(empty["token_totals"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn export_json_iteration_narrows_to_one_iteration() {
        let db = Db::open_memory().unwrap();
        let r = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(0, 0, "manager", None, Ok(&r), Some((5, 10)))
            .unwrap();
        db.insert_run(1, 0, "manager", None, Ok(&r), Some((7, 3)))
            .unwrap();
        db.insert_notes(
            0,
            "manager",
            &[Note {
                to: "developer".into(),
                body: "start here".into(),
            }],
        )
        .unwrap();
        db.insert_notes(
            1,
            "manager",
            &[Note {
                to: "developer".into(),
                body: "keep going".into(),
            }],
        )
        .unwrap();
        db.insert_score(0, "manager", 0.5).unwrap();
        db.insert_score(1, "manager", 0.9).unwrap();

        let v = db.export_json_iteration(1).unwrap();
        let runs = v["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["iteration"], 1);
        let notes = v["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["body"], "keep going");
        let scores = v["scores"].as_array().unwrap();
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[0]["score"], 0.9);
        let totals = v["token_totals"].as_array().unwrap();
        assert_eq!(totals.len(), 1);
        assert_eq!(totals[0]["iteration"], 1);
        assert_eq!(totals[0]["prompt_tokens"], 7);

        // Unknown iteration yields empty sections, same shape.
        let empty = db.export_json_iteration(42).unwrap();
        assert_eq!(empty["runs"].as_array().unwrap().len(), 0);
        assert_eq!(empty["notes"].as_array().unwrap().len(), 0);
        assert_eq!(empty["scores"].as_array().unwrap().len(), 0);
        assert_eq!(empty["token_totals"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn export_json_since_is_cumulative() {
        let db = Db::open_memory().unwrap();
        let r = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(0, 0, "manager", None, Ok(&r), Some((5, 10)))
            .unwrap();
        db.insert_run(1, 0, "manager", None, Ok(&r), Some((7, 3)))
            .unwrap();
        db.insert_run(2, 0, "manager", None, Ok(&r), Some((1, 2)))
            .unwrap();
        for (body, iter) in [("a", 0), ("b", 1), ("c", 2)] {
            db.insert_notes(
                iter,
                "manager",
                &[Note {
                    to: "developer".into(),
                    body: body.into(),
                }],
            )
            .unwrap();
        }
        db.insert_score(0, "manager", 0.5).unwrap();
        db.insert_score(2, "manager", 0.9).unwrap();

        let v = db.export_json_since(1).unwrap();
        assert_eq!(v["runs"].as_array().unwrap().len(), 2);
        assert!(v["runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["iteration"].as_u64().unwrap() >= 1));
        let notes = v["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().all(|n| n["iteration"].as_u64().unwrap() >= 1));
        let scores = v["scores"].as_array().unwrap();
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[0]["iteration"], 2);
        let totals = v["token_totals"].as_array().unwrap();
        assert_eq!(totals.len(), 2);
        assert!(totals.iter().all(|t| t["iteration"].as_u64().unwrap() >= 1));

        // since = 0 matches the full export; beyond the last iteration is empty.
        assert_eq!(
            db.export_json_since(0).unwrap()["runs"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let empty = db.export_json_since(42).unwrap();
        assert_eq!(empty["runs"].as_array().unwrap().len(), 0);
        assert_eq!(empty["notes"].as_array().unwrap().len(), 0);
        assert_eq!(empty["scores"].as_array().unwrap().len(), 0);
        assert_eq!(empty["token_totals"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn export_json_range_is_inclusive_window() {
        let db = Db::open_memory().unwrap();
        let r = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        for iter in 0..3 {
            db.insert_run(iter, 0, "manager", None, Ok(&r), Some((1, 1)))
                .unwrap();
            db.insert_notes(
                iter,
                "manager",
                &[Note {
                    to: "developer".into(),
                    body: format!("note-{iter}"),
                }],
            )
            .unwrap();
        }
        db.insert_score(0, "manager", 0.1).unwrap();
        db.insert_score(2, "manager", 0.3).unwrap();

        // Closed window: both bounds inclusive.
        let v = db.export_json_range(1, 2).unwrap();
        assert_eq!(v["runs"].as_array().unwrap().len(), 2);
        assert!(v["runs"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| { (1..=2).contains(&r["iteration"].as_u64().unwrap()) }));
        let notes = v["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 2);
        assert!(notes
            .iter()
            .all(|n| (1..=2).contains(&n["iteration"].as_u64().unwrap())));
        let scores = v["scores"].as_array().unwrap();
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[0]["iteration"], 2);
        assert_eq!(v["token_totals"].as_array().unwrap().len(), 2);

        // A full-range window matches the whole export; until = 0 keeps only
        // iteration 0.
        assert_eq!(
            db.export_json_range(0, u32::MAX).unwrap()["runs"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
        let only_first = db.export_json_range(0, 0).unwrap();
        assert_eq!(only_first["runs"].as_array().unwrap().len(), 1);
        assert_eq!(only_first["scores"].as_array().unwrap().len(), 1);

        // An inverted window is simply empty (callers validate).
        let empty = db.export_json_range(2, 1).unwrap();
        assert_eq!(empty["runs"].as_array().unwrap().len(), 0);
        assert_eq!(empty["notes"].as_array().unwrap().len(), 0);
        assert_eq!(empty["scores"].as_array().unwrap().len(), 0);
        assert_eq!(empty["token_totals"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn token_totals_aggregate_per_stage() {
        let db = Db::open_memory().unwrap();
        let r = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
            .unwrap();
        db.insert_run(1, 1, "developer", None, Ok(&r), Some((7, 3)))
            .unwrap();
        db.insert_run(1, 2, "manager", None, Ok(&r), None).unwrap();
        db.insert_run(2, 0, "manager", None, Ok(&r), Some((2, 4)))
            .unwrap();

        let totals = db.token_totals().unwrap();
        assert_eq!(
            totals,
            vec![
                TokenTotal {
                    iteration: 1,
                    role: "developer".into(),
                    runs: 1,
                    prompt_tokens: 7,
                    completion_tokens: 3,
                },
                TokenTotal {
                    iteration: 1,
                    role: "manager".into(),
                    runs: 2,
                    prompt_tokens: 5,
                    completion_tokens: 10,
                },
                TokenTotal {
                    iteration: 2,
                    role: "manager".into(),
                    runs: 1,
                    prompt_tokens: 2,
                    completion_tokens: 4,
                },
            ]
        );

        let v = db.export_json().unwrap();
        assert_eq!(v["token_totals"].as_array().unwrap().len(), 3);
        assert_eq!(v["token_totals"][0]["role"], "developer");
        assert_eq!(v["token_totals"][1]["runs"], 2);
    }

    #[test]
    fn min_id_watermark_filters_notes_above_marker() {
        let db = Db::open_memory().unwrap();
        db.insert_notes(
            1,
            "manager",
            &[Note {
                to: "".into(),
                body: "old".into(),
            }],
        )
        .unwrap();
        let watermark = db.max_note_id().unwrap();
        db.insert_notes(
            2,
            "developer",
            &[Note {
                to: "".into(),
                body: "new".into(),
            }],
        )
        .unwrap();
        assert_eq!(db.max_note_id().unwrap(), watermark + 1);
        let unread = db
            .query_notes(&NoteFilter {
                min_id: Some(watermark),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(unread.len(), 1, "{unread:?}");
        assert_eq!(unread[0].body, "new");
        // No marker: everything matches.
        assert_eq!(db.query_notes(&NoteFilter::default()).unwrap().len(), 2);
    }

    #[test]
    fn query_notes_filters() {
        let db = Db::open_memory().unwrap();
        db.insert_notes(
            1,
            "manager",
            &[
                Note {
                    to: "developer".into(),
                    body: "a".into(),
                },
                Note {
                    to: "".into(),
                    body: "b".into(),
                },
            ],
        )
        .unwrap();
        db.insert_notes(
            2,
            "tester",
            &[Note {
                to: "developer".into(),
                body: "c".into(),
            }],
        )
        .unwrap();

        // No filter: everything, chronological.
        let all = db.query_notes(&NoteFilter::default()).unwrap();
        assert_eq!(
            all.iter().map(|n| n.body.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );

        // `to` includes broadcasts addressed to the role.
        let to_dev = db
            .query_notes(&NoteFilter {
                to: Some("developer"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(to_dev.len(), 3);
        let to_tester = db
            .query_notes(&NoteFilter {
                to: Some("tester"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(to_tester.len(), 1); // only the broadcast

        // `from` is an exact match.
        let from_tester = db
            .query_notes(&NoteFilter {
                from: Some("tester"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(from_tester.len(), 1);
        assert_eq!(from_tester[0].body, "c");

        // Combined filters.
        let combo = db
            .query_notes(&NoteFilter {
                to: Some("developer"),
                from: Some("manager"),
                iteration: Some(1),
                ..Default::default()
            })
            .unwrap();
        // Matches note "a" plus the broadcast "b" (same iteration/author).
        assert_eq!(
            combo.iter().map(|n| n.body.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );

        // Limit keeps the newest matches, returned chronologically.
        let capped = db
            .query_notes(&NoteFilter {
                limit: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(capped.len(), 1);
        assert_eq!(capped[0].body, "c");

        // Offset skips the newest matches; result stays chronological.
        let paged = db
            .query_notes(&NoteFilter {
                limit: Some(1),
                offset: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(paged.len(), 1);
        assert_eq!(paged[0].body, "b");

        // Offset without limit skips only the newest matches.
        let skipped = db
            .query_notes(&NoteFilter {
                offset: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(
            skipped.iter().map(|n| n.body.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[test]
    fn query_notes_search() {
        let db = Db::open_memory().unwrap();
        db.insert_notes(
            1,
            "manager",
            &[
                Note {
                    to: "developer".into(),
                    body: "start the Build here".into(),
                },
                Note {
                    to: String::new(),
                    body: "team sync at 5".into(),
                },
            ],
        )
        .unwrap();
        db.insert_notes(
            2,
            "developer",
            &[Note {
                to: "tester".into(),
                body: "done".into(),
            }],
        )
        .unwrap();

        // Case-insensitive body substring.
        let hits = db
            .query_notes(&NoteFilter {
                search: Some("BUILD"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].body, "start the Build here");

        // Recipient substring matches too.
        let to_tester = db
            .query_notes(&NoteFilter {
                search: Some("TEST"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(to_tester.len(), 1);
        assert_eq!(to_tester[0].body, "done");

        // Body and recipient needles both work together with other filters.
        let combo = db
            .query_notes(&NoteFilter {
                search: Some("sync"),
                iteration: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(combo.len(), 1);
        assert_eq!(combo[0].body, "team sync at 5");

        // LIKE wildcards in the needle are literal, not patterns.
        let wild = db
            .query_notes(&NoteFilter {
                search: Some("%"),
                ..Default::default()
            })
            .unwrap();
        assert!(wild.is_empty());
        let underscore = db
            .query_notes(&NoteFilter {
                search: Some("_"),
                ..Default::default()
            })
            .unwrap();
        assert!(underscore.is_empty());

        // count_notes honors search the same way.
        let total = db
            .count_notes(&NoteFilter {
                search: Some("e"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 3);

        // Empty needle is a no-op.
        let empty = db
            .query_notes(&NoteFilter {
                search: Some(""),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(empty.len(), 3);
    }

    fn run_result(summary: &str) -> AgentResult {
        AgentResult {
            summary: summary.into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        }
    }

    #[test]
    fn label_column_migrates_v2_and_filters_exactly() {
        // A v2-era db (no `label` column): opening with the current build
        // must add the column, move the stamp to v3, and keep the rows.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orchestra.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE runs (
                     id INTEGER PRIMARY KEY,
                     iteration INTEGER NOT NULL,
                     stage INTEGER NOT NULL,
                     role TEXT NOT NULL,
                     variant TEXT,
                     ok INTEGER NOT NULL,
                     summary TEXT NOT NULL DEFAULT '',
                     error TEXT,
                     prompt_tokens INTEGER,
                     completion_tokens INTEGER,
                     started_ts INTEGER
                 );
                 CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO schema_meta (key, value) VALUES ('version', '2');
                 INSERT INTO runs (iteration, stage, role, ok, summary)
                 VALUES (1, 0, 'manager', 1, 'old row');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), crate::db::SCHEMA_VERSION);
        let ok = run_result("tagged");
        let id = db
            .insert_run(2, 0, "developer", None, Ok(&ok), None)
            .unwrap();
        db.set_run_label(id, "exp-a").unwrap();
        db.insert_run(2, 1, "tester", None, Ok(&ok), None).unwrap();
        // Pre-existing rows keep a NULL label.
        let old = db.run_by_id(1).unwrap().unwrap();
        assert_eq!(old.label, None);
        // Exact-match filter: only the tagged run comes back.
        let labeled = db
            .query_runs(&RunFilter {
                role: None,
                iteration: None,
                failed: None,
                ever_failed: false,
                since: None,
                until: None,
                limit: None,
                offset: None,
                search: None,
                failed_with_reason: None,
                tokens_gt: None,
                tokens_lt: None,
                error_kind: None,
                older_than: None,
                label: Some("exp-a"),
            })
            .unwrap();
        assert_eq!(labeled.len(), 1, "{labeled:?}");
        assert_eq!(labeled[0].role, "developer");
        assert_eq!(labeled[0].label.as_deref(), Some("exp-a"));
        // An empty label filter matches everything (no-op), like `search`.
        let all = db
            .query_runs(&RunFilter {
                role: None,
                iteration: None,
                failed: None,
                ever_failed: false,
                since: None,
                until: None,
                limit: None,
                offset: None,
                search: None,
                failed_with_reason: None,
                tokens_gt: None,
                tokens_lt: None,
                error_kind: None,
                older_than: None,
                label: Some(""),
            })
            .unwrap();
        assert_eq!(all.len(), 3);
        // set_run_label with an empty label is a no-op; unknown ids are fine.
        db.set_run_label(id, "").unwrap();
        assert_eq!(
            db.run_by_id(id).unwrap().unwrap().label,
            Some("exp-a".into())
        );
        db.set_run_label(9999, "x").unwrap();
    }

    #[test]
    fn query_runs_failed_with_reason() {
        let db = Db::open_memory().unwrap();
        db.insert_run(1, 0, "manager", None, Ok(&run_result("ok")), None)
            .unwrap();
        db.insert_run(1, 1, "developer", None, Err("engine unreachable"), None)
            .unwrap();
        db.insert_run(1, 2, "tester", None, Err("bad agent output"), None)
            .unwrap();

        // Error-message substring only (summaries never match).
        let hits = db
            .query_runs(&RunFilter {
                failed_with_reason: Some("UNREACHABLE"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].role, "developer");

        // A needle that only occurs in summaries matches nothing.
        let none = db
            .query_runs(&RunFilter {
                failed_with_reason: Some("ok"),
                ..Default::default()
            })
            .unwrap();
        assert!(none.is_empty());

        // LIKE wildcards in the needle are escaped, not interpreted.
        let wild = db
            .query_runs(&RunFilter {
                failed_with_reason: Some("%"),
                ..Default::default()
            })
            .unwrap();
        assert!(wild.is_empty());
    }

    #[test]
    fn query_runs_older_than_filters_by_wall_clock() {
        let db = Db::open_memory().unwrap();
        db.insert_run(1, 0, "manager", None, Ok(&run_result("ok")), None)
            .unwrap();
        // Recorded just now: `--older-than 0` keeps it (started_ts <= now)...
        let fresh = RunFilter {
            older_than: Some(0),
            ..Default::default()
        };
        assert_eq!(db.query_runs(&fresh).unwrap().len(), 1);
        // ...but any real age bound drops a fresh row.
        let aged = RunFilter {
            older_than: Some(60),
            ..Default::default()
        };
        assert!(db.query_runs(&aged).unwrap().is_empty());
        // Counts and listings never disagree.
        assert_eq!(db.count_runs(&aged).unwrap(), 0);
        assert_eq!(db.count_runs(&fresh).unwrap(), 1);
    }

    #[test]
    fn query_runs_error_kind() {
        let db = Db::open_memory().unwrap();
        db.insert_run(1, 0, "manager", None, Ok(&run_result("ok")), None)
            .unwrap();
        db.insert_run(1, 1, "developer", None, Err("engine unreachable"), None)
            .unwrap();
        db.insert_run(1, 2, "tester", None, Err("bad agent output"), None)
            .unwrap();
        db.insert_run(1, 3, "deployer", None, Err("request timed out"), None)
            .unwrap();

        let hits = |kind: &str| {
            db.query_runs(&RunFilter {
                error_kind: Some(kind),
                ..Default::default()
            })
            .unwrap()
        };
        // SQL-side classification mirrors `run_error_kind` exactly.
        let timeout = hits("timeout");
        assert_eq!(timeout.len(), 1);
        assert_eq!(timeout[0].role, "deployer");
        let output = hits("output");
        assert_eq!(output.len(), 1);
        assert_eq!(output[0].role, "tester");
        let engine = hits("engine");
        assert_eq!(engine.len(), 1);
        assert_eq!(engine[0].role, "developer");
        // Successes never match any failure-mode slug.
        let all_kinds: usize = ["timeout", "output", "engine"]
            .iter()
            .map(|k| hits(k).len())
            .sum();
        assert_eq!(all_kinds, 3);
        // An unknown slug matches nothing rather than erroring.
        assert!(hits("nonsense").is_empty());
        // count_runs agrees with the listing (shared WHERE builder).
        let count = db
            .count_runs(&RunFilter {
                error_kind: Some("engine"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn run_error_kind_classifies_failures() {
        assert_eq!(run_error_kind(true, None), None);
        assert_eq!(
            run_error_kind(false, Some("bad agent output")),
            Some("output")
        );
        assert_eq!(
            run_error_kind(false, Some("request timed out after 30s")),
            Some("timeout")
        );
        assert_eq!(
            run_error_kind(false, Some("connection refused")),
            Some("engine")
        );
        // Failed runs without a message still get a kind.
        assert_eq!(run_error_kind(false, None), Some("engine"));
    }

    #[test]
    fn query_runs_search() {
        let db = Db::open_memory().unwrap();
        db.insert_run(
            1,
            0,
            "manager",
            None,
            Ok(&run_result("planned the build")),
            None,
        )
        .unwrap();
        db.insert_run(1, 1, "developer", None, Err("compile boom"), None)
            .unwrap();
        db.insert_run(
            2,
            0,
            "tester",
            None,
            Ok(&run_result("all tests green")),
            None,
        )
        .unwrap();

        // Case-insensitive substring of the summary.
        let hits = db
            .query_runs(&RunFilter {
                search: Some("BUILD"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].summary, "planned the build");

        // Error messages match too.
        let errs = db
            .query_runs(&RunFilter {
                search: Some("BOOM"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(errs.len(), 1);
        assert_eq!(errs[0].error.as_deref(), Some("compile boom"));

        // Search combines with other filters.
        let combo = db
            .query_runs(&RunFilter {
                search: Some("test"),
                failed: Some(false),
                iteration: Some(2),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(combo.len(), 1);
        assert_eq!(combo[0].role, "tester");

        // LIKE wildcards in the needle are literal, not patterns.
        let wild = db
            .query_runs(&RunFilter {
                search: Some("%"),
                ..Default::default()
            })
            .unwrap();
        assert!(wild.is_empty());

        // count_runs honors search the same way.
        let total = db
            .count_runs(&RunFilter {
                search: Some("e"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(total, 3);

        // Empty needle is a no-op.
        let empty = db
            .query_runs(&RunFilter {
                search: Some(""),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(empty.len(), 3);
    }

    #[test]
    fn query_runs_filters() {
        let db = Db::open_memory().unwrap();
        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), Some((5, 10)))
            .unwrap();
        db.insert_run(1, 1, "developer", Some("strict"), Err("boom"), None)
            .unwrap();
        db.insert_run(2, 0, "manager", None, Ok(&ok), None).unwrap();

        // No filter: everything, newest first.
        let all = db.query_runs(&RunFilter::default()).unwrap();
        assert_eq!(all.iter().map(|r| r.id).collect::<Vec<_>>(), [3, 2, 1]);

        // Role is an exact match.
        let mgr = db
            .query_runs(&RunFilter {
                role: Some("manager"),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(mgr.iter().map(|r| r.id).collect::<Vec<_>>(), [3, 1]);

        // Iteration filter.
        let iter2 = db
            .query_runs(&RunFilter {
                iteration: Some(2),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(iter2.len(), 1);
        assert_eq!(iter2[0].role, "manager");

        // `failed` keeps only failed runs; Some(false) keeps ok runs.
        let failed = db
            .query_runs(&RunFilter {
                failed: Some(true),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(failed.len(), 1);
        assert_eq!(failed[0].role, "developer");
        assert_eq!(failed[0].error.as_deref(), Some("boom"));
        let ok_only = db
            .query_runs(&RunFilter {
                failed: Some(false),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(ok_only.len(), 2);

        // Combined filters.
        let combo = db
            .query_runs(&RunFilter {
                role: Some("manager"),
                iteration: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(combo.len(), 1);
        assert_eq!(combo[0].id, 1);

        // Limit keeps the newest matches (newest first).
        let capped = db
            .query_runs(&RunFilter {
                limit: Some(2),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(capped.iter().map(|r| r.id).collect::<Vec<_>>(), [3, 2]);

        // Offset skips the newest matches; order stays newest first.
        let paged = db
            .query_runs(&RunFilter {
                limit: Some(1),
                offset: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(paged.iter().map(|r| r.id).collect::<Vec<_>>(), [2]);

        // Offset without limit skips only the newest matches.
        let skipped = db
            .query_runs(&RunFilter {
                offset: Some(1),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(skipped.iter().map(|r| r.id).collect::<Vec<_>>(), [2, 1]);
    }

    #[test]
    fn query_runs_token_bounds() {
        let db = Db::open_memory().unwrap();
        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        // Totals: 15, 0 (NULLs count as 0), 100.
        db.insert_run(1, 0, "manager", None, Ok(&ok), Some((5, 10)))
            .unwrap();
        db.insert_run(1, 1, "developer", Some("strict"), Err("boom"), None)
            .unwrap();
        db.insert_run(2, 0, "manager", None, Ok(&ok), Some((60, 40)))
            .unwrap();

        // Strictly-greater keeps only runs above the bound.
        let gt = db
            .query_runs(&RunFilter {
                tokens_gt: Some(15),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(gt.iter().map(|r| r.id).collect::<Vec<_>>(), [3]);
        let gt_eq = db
            .query_runs(&RunFilter {
                tokens_gt: Some(100),
                ..Default::default()
            })
            .unwrap();
        assert!(gt_eq.is_empty(), "strictly greater, so 100 is excluded");

        // Strictly-less keeps the zero-token and small runs.
        let lt = db
            .query_runs(&RunFilter {
                tokens_lt: Some(100),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(lt.iter().map(|r| r.id).collect::<Vec<_>>(), [2, 1]);

        // Combined window, and counts agree with the listing.
        let window = RunFilter {
            tokens_gt: Some(5),
            tokens_lt: Some(50),
            ..Default::default()
        };
        let in_window = db.query_runs(&window).unwrap();
        assert_eq!(in_window.iter().map(|r| r.id).collect::<Vec<_>>(), [1]);
        assert_eq!(db.count_runs(&window).unwrap(), 1);
    }

    #[test]
    fn schema_version_stamped() {
        let db = Db::open_memory().unwrap();
        assert_eq!(db.schema_version().unwrap(), crate::db::SCHEMA_VERSION);
        assert_eq!(crate::db::SCHEMA_VERSION, 3);
    }

    #[test]
    fn v1_db_migrates_started_ts_column_and_stamp() {
        // A file db built with the exact v1 runs schema (no `started_ts`,
        // version stamp 1); opening it with the current build must add the
        // column, move the stamp to the current version, and keep the rows.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("orchestra.db");
        {
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE runs (
                     id INTEGER PRIMARY KEY,
                     iteration INTEGER NOT NULL,
                     stage INTEGER NOT NULL,
                     role TEXT NOT NULL,
                     variant TEXT,
                     ok INTEGER NOT NULL,
                     summary TEXT NOT NULL DEFAULT '',
                     error TEXT,
                     prompt_tokens INTEGER,
                     completion_tokens INTEGER
                 );
                 CREATE TABLE schema_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
                 INSERT INTO schema_meta (key, value) VALUES ('version', '1');
                 INSERT INTO runs (iteration, stage, role, ok, summary)
                 VALUES (1, 0, 'manager', 1, 'old row');",
            )
            .unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), crate::db::SCHEMA_VERSION);
        // Old rows survive with a NULL timestamp; new rows get one.
        let runs = db.all_runs().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].started_ts, None);
        let ok = run_result("new");
        db.insert_run(1, 0, "developer", None, Ok(&ok), None)
            .unwrap();
        let runs = db.all_runs().unwrap();
        assert_eq!(runs.len(), 2);
        let new = runs.iter().find(|r| r.role == "developer").unwrap();
        assert!(new.started_ts.unwrap() > 0);
        // Re-opening is a no-op (idempotent migration).
        drop(db);
        let db = Db::open(&path).unwrap();
        assert_eq!(db.schema_version().unwrap(), crate::db::SCHEMA_VERSION);
        assert_eq!(db.all_runs().unwrap().len(), 2);
    }

    #[test]
    fn older_than_filter_gates_on_wall_clock_age() {
        let db = Db::open_memory().unwrap();
        let ok = run_result("ok");
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        // Age the row two hours into the past; `--older-than 60` keeps it,
        // a fresh insert is excluded.
        db.conn
            .execute("UPDATE runs SET started_ts = started_ts - 7200", [])
            .unwrap();
        db.insert_run(2, 0, "manager", None, Ok(&ok), None).unwrap();
        let old_only = db
            .query_runs(&RunFilter {
                older_than: Some(60),
                ..Default::default()
            })
            .unwrap();
        assert_eq!(old_only.len(), 1);
        assert_eq!(old_only[0].iteration, 1);
        assert_eq!(
            db.count_runs(&RunFilter {
                older_than: Some(60),
                ..Default::default()
            })
            .unwrap(),
            1
        );
        // A zero-minute gate keeps every timestamped row.
        assert_eq!(
            db.query_runs(&RunFilter {
                older_than: Some(0),
                ..Default::default()
            })
            .unwrap()
            .len(),
            2
        );
    }

    #[test]
    fn integrity_check_ok_and_vacuum_runs() {
        let db = Db::open_memory().unwrap();
        assert_eq!(db.integrity_check().unwrap(), "ok");
        // Insert then delete some rows so VACUUM has something to reclaim,
        // then verify both maintenance calls succeed on a used database.
        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        db.conn
            .execute("DELETE FROM runs WHERE id = 1", [])
            .unwrap();
        db.vacuum().unwrap();
        assert_eq!(db.integrity_check().unwrap(), "ok");
    }

    #[test]
    fn table_counts_tracks_rows() {
        let db = Db::open_memory().unwrap();
        let counts: Vec<_> = db.table_counts().unwrap().into_iter().collect();
        assert_eq!(
            counts,
            vec![
                ("runs", 0),
                ("notes", 0),
                ("scores", 0),
                ("state", 0),
                ("schema_meta", 1)
            ]
        );
        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        let counts: Vec<_> = db.table_counts().unwrap().into_iter().collect();
        assert_eq!(counts[0], ("runs", 1));
    }

    #[test]
    fn page_info_tracks_pages_and_freelist() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("p.db")).unwrap();
        let empty = db.page_info().unwrap();
        assert!(empty.page_size > 0);
        assert!(empty.page_count >= 1);
        assert_eq!(empty.freelist_count, 0);
        assert_eq!(empty.freelist_bytes, 0);

        let ok = AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        for id in 1..=5 {
            db.insert_run(id, 0, "manager", None, Ok(&ok), None)
                .unwrap();
        }
        let used = db.page_info().unwrap();
        assert!(used.page_count >= empty.page_count);
        assert_eq!(used.freelist_bytes, 0);

        // Deleting rows leaves free pages behind only once the db is big enough
        // to need them, so grow it first with fat notes.
        let fat: Vec<Note> = (0..400)
            .map(|_| Note {
                to: "developer".into(),
                body: "x".repeat(2000),
            })
            .collect();
        db.insert_notes(0, "manager", &fat).unwrap();
        let grown = db.page_info().unwrap();
        assert!(grown.page_count > used.page_count);
        db.conn.execute("DELETE FROM notes", []).unwrap();
        let freed = db.page_info().unwrap();
        assert!(
            freed.freelist_count > 0,
            "expected free pages, got {freed:?}"
        );
        assert_eq!(freed.freelist_bytes, freed.page_size * freed.freelist_count);
        assert!(freed.page_count >= used.page_count);

        // A vacuum reclaims them.
        db.vacuum().unwrap();
        let vacuumed = db.page_info().unwrap();
        assert_eq!(vacuumed.freelist_count, 0);
        assert!(vacuumed.page_count <= freed.page_count);
    }
}
