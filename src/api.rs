//! Minimal read-only Axum API over the project database (architecture:
//! API-first; UI optional). Serves health, runs, and notes.
//!
//! SQLite's `Connection` is not `Sync`, so a mutex serializes the read-only
//! handlers; contention is negligible at this scale.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use axum::{
    extract::Path,
    extract::Query,
    extract::State,
    http::StatusCode,
    middleware::Next,
    response::sse::Event,
    response::IntoResponse,
    routing::{get, post},
    Json, Router,
};

use crate::db::{Db, NoteFilter, RunFilter};
use crate::runner::{RunOptions, Runner, StartError};

/// Shared state for the read-only endpoints plus the control API.
/// `project`/`workspace` are `None` for read-only states; the control
/// endpoints then answer 501.
pub struct ApiState {
    pub db: Mutex<Db>,
    /// Path to the project.toml being served (control endpoints).
    pub project: Option<PathBuf>,
    /// Resolved workspace directory (agents/, db, PLAN/STATE).
    pub workspace: Option<PathBuf>,
    /// In-process pipeline runner (`POST /api/run`).
    pub runner: Runner,
    /// Built UI site root (cargo-leptos output); when set, `/` serves the
    /// site's index.html and static files instead of the embedded page.
    pub site: Option<PathBuf>,
    /// Bearer token required by `/api/*` when set (`MAD_UI_TOKEN` or
    /// `serve --token-file`). Behind a lock so `serve --reload-token` can
    /// rotate it on SIGHUP without restarting an active serve.
    pub token: Arc<std::sync::RwLock<Option<String>>>,
    /// Opt-in `Access-Control-Allow-Origin` value (`serve --cors`), so a
    /// separately-hosted UI can call the API without a proxy.
    pub cors: Option<String>,
    /// When `serve` bound (reported by `/health` as `started_at`, so uptime
    /// probes don't need the pid file); `None` for in-process test states.
    pub started_at: Option<std::time::SystemTime>,
    /// `serve --read-only`: every `/api/*` write (non-GET/HEAD) is rejected
    /// with 403 — monitor-only deployments.
    pub read_only: bool,
    /// `serve --access-log`: emit the structured one-line access log for
    /// `/api/*` calls (method, path, status, duration ms) in addition to the
    /// per-request trace.
    pub access_log: bool,
    /// `serve --rate-limit`: per-token (or per-anon-client) sliding-window
    /// cap on `/api/*` write requests; excess gets 429.
    pub rate_limiter: Option<Arc<RateLimiter>>,
}

impl ApiState {
    /// Read-only state (tests and pure-query serving).
    pub fn read_only(db: Db) -> Arc<ApiState> {
        Arc::new(ApiState {
            db: Mutex::new(db),
            project: None,
            workspace: None,
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        })
    }
}

/// Constant-time comparison of a provided credential against the expected
/// one (timing-safe: no early exit on the first differing byte).
fn token_matches(expected: &str, provided: &str) -> bool {
    use subtle::ConstantTimeEq;
    expected.as_bytes().ct_eq(provided.as_bytes()).into()
}

/// Auth for the control API: when a token is configured, `/api/*` requests
/// must carry it as `Authorization: Bearer <token>` (or `?token=` for
/// EventSource clients, which cannot set headers). Comparison is
/// constant-time.
async fn require_token(
    State(state): State<Arc<ApiState>>,
    req: axum::extract::Request,
    next: Next,
) -> axum::response::Response {
    // Snapshot under the lock: `--reload-token` may swap it on SIGHUP.
    let expected = state.token.read().unwrap().clone();
    let Some(expected) = expected else {
        return next.run(req).await;
    };
    let header_ok = req
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| token_matches(&format!("Bearer {expected}"), v));
    let query_ok = req.uri().query().is_some_and(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('='))
            .any(|(k, v)| k == "token" && token_matches(&expected, v))
    });
    if header_ok || query_ok {
        next.run(req).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(serde_json::json!({ "error": "missing or invalid token" })),
        )
            .into_response()
    }
}

/// Sliding-window per-key request limiter (`serve --rate-limit <N>`): at
/// most `max_per_minute` requests per key inside a one-minute window; the
/// key is the caller's token (or the shared anonymous bucket when no token
/// is configured), so one abusive client can't exhaust another's budget.
#[derive(Debug)]
pub struct RateLimiter {
    max_per_minute: u64,
    window: std::time::Duration,
    hits: std::sync::Mutex<std::collections::HashMap<String, Vec<std::time::Instant>>>,
}

impl RateLimiter {
    /// Limiter allowing `max_per_minute` requests per key per minute.
    pub fn new(max_per_minute: u64) -> Self {
        Self::with_window(max_per_minute, std::time::Duration::from_secs(60))
    }

    /// Limiter with an explicit window (tests use a short one).
    pub fn with_window(max_per_minute: u64, window: std::time::Duration) -> Self {
        Self {
            max_per_minute,
            window,
            hits: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Requests per minute allowed per key.
    pub fn max_per_minute(&self) -> u64 {
        self.max_per_minute
    }

    /// Record one request for `key`; `true` when it is within the budget,
    /// `false` when the window is already full (the caller answers 429).
    pub fn permit(&self, key: &str) -> bool {
        let now = std::time::Instant::now();
        let mut hits = self.hits.lock().unwrap();
        let entry = hits.entry(key.to_string()).or_default();
        entry.retain(|t| now.duration_since(*t) < self.window);
        if entry.len() as u64 >= self.max_per_minute {
            return false;
        }
        entry.push(now);
        true
    }
}

/// Rate-limit bucket key for a request: the bearer token, the `?token=`
/// query value, or the shared `"anon"` bucket. The key never reaches the
/// logs (it is only a HashMap key inside the limiter).
fn auth_key(headers: &axum::http::HeaderMap, query: Option<&str>) -> String {
    if let Some(v) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        return format!("t:{v}");
    }
    if let Some(key) = query.and_then(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('='))
            .find(|(k, _)| *k == "token")
            .map(|(_, v)| v)
    }) {
        return format!("t:{key}");
    }
    "anon".to_string()
}

/// Whether a method mutates state (everything but safe reads): the guard
/// applies to these on `/api/*` for `--read-only` and `--rate-limit`.
fn is_write_method(method: &axum::http::Method) -> bool {
    method != axum::http::Method::GET && method != axum::http::Method::HEAD
}

/// `/api/*` write guard (`serve --read-only` + `--rate-limit`): in read-only
/// mode every write is rejected with 403 before auth (the mode is a property
/// of the deployment, not of the caller); otherwise write requests pass
/// through the per-token sliding-window rate limiter (429 + `Retry-After`
/// when the bucket is full).
async fn write_guard(
    State(state): State<Arc<ApiState>>,
    req: axum::extract::Request,
    next: Next,
) -> axum::response::Response {
    if !is_write_method(req.method()) {
        return next.run(req).await;
    }
    if state.read_only {
        return (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": "server is in read-only mode (--read-only)"
            })),
        )
            .into_response();
    }
    if let Some(limiter) = &state.rate_limiter {
        let key = auth_key(req.headers(), req.uri().query());
        if !limiter.permit(&key) {
            let mut res = (
                StatusCode::TOO_MANY_REQUESTS,
                Json(serde_json::json!({
                    "error": format!(
                        "rate limit exceeded ({} writes/minute per token)",
                        limiter.max_per_minute()
                    )
                })),
            )
                .into_response();
            res.headers_mut().insert(
                axum::http::header::RETRY_AFTER,
                axum::http::HeaderValue::from_static("60"),
            );
            return res;
        }
    }
    next.run(req).await
}

/// One-line access-log record for `serve --access-log` (pure formatter so
/// the shape is unit-testable): `METHOD /path -> STATUS 12ms`.
fn access_log_line(method: &str, path: &str, status: u16, duration_ms: u128) -> String {
    format!("{method} {path} -> {status} {duration_ms}ms")
}

/// Whether a query string carries a `token=` pair (presence only — never
/// the value), so access logs can explain EventSource auth failures without
/// leaking secrets into journald.
fn query_has_token(query: Option<&str>) -> bool {
    query.is_some_and(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('='))
            .any(|(k, _)| k == "token")
    })
}

/// Log every API request (method, path, status, duration, and whether the
/// URL carried a `?token=` — presence only, never the value) via tracing.
/// With `serve --access-log`, `/api/*` calls additionally get the structured
/// one-line access record (`METHOD /path -> STATUS 12ms`) on the
/// `mad_orchestra::access` target — request visibility on exposed binds
/// without a reverse proxy.
async fn log_requests(
    State(state): State<Arc<ApiState>>,
    req: axum::extract::Request,
    next: Next,
) -> impl IntoResponse {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let token_in_query = query_has_token(req.uri().query());
    let started = std::time::Instant::now();
    let res = next.run(req).await;
    let duration_ms = started.elapsed().as_millis();
    tracing::info!(
        method = %method,
        path = %path,
        status = res.status().as_u16(),
        duration_ms = duration_ms,
        token_in_query = token_in_query,
        "api request"
    );
    if state.access_log && path.starts_with("/api") {
        tracing::info!(
            target: "mad_orchestra::access",
            "{}",
            access_log_line(method.as_str(), &path, res.status().as_u16(), duration_ms)
        );
    }
    res
}

/// Minimal embedded UI: fetches the read-only JSON endpoints and renders
/// runs, notes, and scores. No build step — served from `GET /`.
const UI_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>MAD-Orchestra</title>
<style>
body{font-family:system-ui,sans-serif;margin:2rem;max-width:60rem}
h2{margin-top:1.5rem;border-bottom:1px solid #ccc}
table{border-collapse:collapse;width:100%}
td,th{padding:.2rem .5rem;border-bottom:1px solid #eee;text-align:left;
vertical-align:top;font-size:.9rem}
.fail{color:#c00;font-weight:bold}
.ok{color:#0a0}
</style>
</head>
<body>
<h1>MAD-Orchestra</h1>
<h2>Runs</h2><table id="runs"></table>
<h2>Notes</h2><table id="notes"></table>
<h2>Scores</h2><table id="scores"></table>
<script>
async function load(){
  const runs = await (await fetch('/runs')).json();
  document.getElementById('runs').innerHTML =
    '<tr><th>id</th><th>iter</th><th>role</th><th>status</th><th>summary</th></tr>' +
    runs.runs.map(r => `<tr><td>${r.id}</td><td>${r.iteration}</td><td>${r.role}</td>` +
      `<td class="${r.ok?'ok':'fail'}">${r.ok?'ok':'FAIL'}</td>` +
      `<td>${r.error || r.summary}</td></tr>`).join('');
  const notes = await (await fetch('/notes')).json();
  document.getElementById('notes').innerHTML =
    '<tr><th>id</th><th>iter</th><th>from</th><th>to</th><th>body</th></tr>' +
    notes.notes.map(n => `<tr><td>${n.id}</td><td>${n.iteration}</td><td>${n.from}</td>` +
      `<td>${n.to || 'team'}</td><td>${n.body}</td></tr>`).join('');
  const scores = await (await fetch('/scores')).json();
  document.getElementById('scores').innerHTML =
    '<tr><th>id</th><th>iter</th><th>role</th><th>score</th></tr>' +
    scores.scores.map(s => `<tr><td>${s.id}</td><td>${s.iteration}</td>` +
      `<td>${s.role}</td><td>${s.score.toFixed(2)}</td></tr>`).join('');
}
load().catch(e => document.body.innerHTML += `<p class="fail">${e}</p>`);
</script>
</body>
</html>
"#;

/// Query parameters for `GET /notes`, mirroring [`NoteFilter`].
#[derive(Debug, Default, serde::Deserialize)]
pub struct NoteQuery {
    /// Recipient role; matches addressed notes and broadcasts.
    pub to: Option<String>,
    /// Author role (exact match).
    #[serde(rename = "from")]
    pub from_role: Option<String>,
    /// Exact iteration.
    pub iteration: Option<u32>,
    /// Keep only the newest N matches.
    pub limit: Option<usize>,
    /// Skip the newest N matches before `limit` applies (pagination).
    pub offset: Option<usize>,
    /// Cumulative window: notes from this iteration onward.
    pub since: Option<u32>,
    /// Inclusive upper bound: notes up to this iteration (pairs with `since`
    /// for a range window; an inverted window matches nothing).
    pub until: Option<u32>,
    /// Case-insensitive substring of the note body or recipient role.
    pub search: Option<String>,
    /// Listing sort order (mirrors the CLI `notes --sort`): `id` (default,
    /// chronological), `iteration`, or `to`. Applied after limit/offset.
    pub sort: Option<crate::db::NoteSort>,
    /// Comma-separated list of item keys to keep in the `notes` section
    /// (`id,iteration,from,to,body`); unknown fields are rejected with 400.
    pub fields: Option<String>,
    /// `true` adds a `total` field: the unpaginated match count for paging
    /// consumers (same semantics as the CLI `notes --total`).
    pub total: Option<bool>,
    /// Machine-readable per-recipient digest instead of the listing (parity
    /// with the CLI `notes --stats --json`; pagination is ignored, other
    /// filters honored).
    pub stats: Option<bool>,
}

/// Query parameters for `GET /runs`, mirroring [`RunFilter`].
#[derive(Debug, Default, serde::Deserialize)]
pub struct RunQuery {
    /// Role name (exact match).
    pub role: Option<String>,
    /// Exact iteration.
    pub iteration: Option<u32>,
    /// `true` keeps failed runs only, `false` keeps ok runs only.
    pub failed: Option<bool>,
    /// `true` additionally keeps runs that *ever* failed: terminal failures
    /// plus successes that followed an earlier failure of the same
    /// (iteration, role) — mirrors the CLI `runs --ever-failed`.
    pub ever_failed: Option<bool>,
    /// Keep only the newest N matches.
    pub limit: Option<usize>,
    /// Skip the newest N matches before `limit` applies (pagination).
    pub offset: Option<usize>,
    /// Cumulative window: runs from this iteration onward.
    pub since: Option<u32>,
    /// Inclusive upper bound: runs up to this iteration (pairs with `since`
    /// for a range window; an inverted window matches nothing).
    pub until: Option<u32>,
    /// Case-insensitive substring of the run summary or error message.
    pub search: Option<String>,
    /// Case-insensitive substring of the run error message only (mirrors
    /// the CLI `runs --failed-with-reason`).
    pub failed_with_reason: Option<String>,
    /// Failure-mode slug filter (`timeout`/`output`/`engine`; mirrors the
    /// CLI `runs --error-kind`). An unknown slug matches nothing.
    pub error_kind: Option<String>,
    /// Keep only runs whose total token usage exceeds this bound (strictly
    /// greater; mirrors the CLI `runs --tokens-gt`).
    pub tokens_gt: Option<u64>,
    /// Keep only runs whose total token usage is below this bound (strictly
    /// less; mirrors the CLI `runs --tokens-lt`).
    pub tokens_lt: Option<u64>,
    /// Keep only runs recorded at least this many wall-clock minutes ago
    /// (mirrors the CLI `runs --older-than`).
    pub older_than: Option<u64>,
    /// Listing sort order (mirrors the CLI `runs --sort`): `id` (default,
    /// newest first), `tokens`, or `role`. Applied after limit/offset.
    pub sort: Option<crate::db::RunSort>,
    /// Comma-separated list of item keys to keep in the `runs` section
    /// (e.g. `id,iteration,role`); unknown fields are rejected with 400.
    pub fields: Option<String>,
    /// `true` adds a `total` field: the unpaginated match count for paging
    /// consumers (same semantics as the CLI `runs --total`).
    pub total: Option<bool>,
    /// Keep only runs carrying this exact experiment label
    /// (`run --label` bookkeeping; exact match).
    pub label: Option<String>,
    /// Machine-readable per-role digest instead of the listing (parity with
    /// the CLI `runs --stats --json`; pagination is ignored, other filters
    /// honored).
    pub stats: Option<bool>,
}

/// Query parameters for `GET /scores`, mirroring [`crate::db::ScoreFilter`].
#[derive(Debug, Default, serde::Deserialize)]
pub struct ScoreQuery {
    /// Role name (exact match).
    pub role: Option<String>,
    /// Exact iteration.
    pub iteration: Option<u32>,
    /// Cumulative window: scores from this iteration onward.
    pub since: Option<u32>,
    /// Inclusive upper bound: scores up to this iteration (pairs with `since`
    /// for a range window; an inverted window matches nothing).
    pub until: Option<u32>,
    /// Keep only the newest N matches.
    pub limit: Option<usize>,
    /// Skip the newest N matches before `limit` applies (pagination).
    pub offset: Option<usize>,
    /// Case-insensitive substring of the role name.
    pub search: Option<String>,
    /// Keep only scores with a value >= this bound (inclusive; mirrors the
    /// CLI `scores --min`).
    pub min: Option<f64>,
    /// Keep only scores with a value <= this bound (inclusive; pairs with
    /// `min` for a range; mirrors the CLI `scores --max`).
    pub max: Option<f64>,
    /// Listing sort order (mirrors the CLI `scores --sort`): `id` (default,
    /// newest first), `iteration`, or `score`. Applied after limit/offset.
    pub sort: Option<crate::db::ScoreSort>,
    /// Comma-separated list of item keys to keep in the `scores` section
    /// (`id,iteration,role,score`); unknown fields are rejected with 400.
    pub fields: Option<String>,
    /// Machine-readable per-role score digest instead of the listing
    /// (parity with the CLI `scores --stats --json`; pagination is ignored).
    pub stats: Option<bool>,
}

/// Query parameters for `GET /export`, mirroring the CLI `export` filters.
#[derive(Debug, Default, serde::Deserialize)]
pub struct ExportQuery {
    /// Narrow the dump to one agent role.
    pub role: Option<String>,
    /// Narrow the dump to one iteration.
    pub iteration: Option<u32>,
    /// Cumulative dump from this iteration onward.
    pub since: Option<u32>,
    /// Inclusive upper bound for the dump; pairs with `since` for a range
    /// window (`?since=a&until=b`) or caps from the start (`?until=b`).
    pub until: Option<u32>,
    /// Skip runs/notes/scores bodies; dump just `token_totals` (fast cost
    /// audit, mirrors the CLI `--tokens-only`).
    pub tokens_only: Option<bool>,
    /// Keep just the `notes` body section (mirrors the CLI `--notes-only`).
    pub notes_only: Option<bool>,
    /// Keep just the `runs` body section (mirrors the CLI `--runs-only`).
    pub runs_only: Option<bool>,
    /// Keep just the `scores` body section (mirrors the CLI `--scores-only`).
    pub scores_only: Option<bool>,
    /// Add the `state` key/value pairs to the dump (mirrors the CLI
    /// `--include-state`).
    pub include_state: Option<bool>,
    /// Keep just the `state` section (mirrors the CLI `--state-only`).
    pub state_only: Option<bool>,
    /// Pin the `generated_at` stamp (RFC 3339 UTC) for reproducible dumps
    /// (mirrors the CLI `--generated-at`); invalid shapes get a 400.
    pub generated_at: Option<String>,
    /// Pretty-print the JSON body (mirrors the CLI's default indented dump;
    /// the default here is the compact single-line form).
    pub pretty: Option<bool>,
}

pub fn router(state: Arc<ApiState>) -> Router {
    router_with_body_limit(state, None)
}

/// [`router`] plus the optional global request-body cap (`serve
/// --max-body-bytes`): request bodies larger than the limit are rejected
/// with 413 before any handler sees them (bounds memory on exposed binds).
pub fn router_with_body_limit(state: Arc<ApiState>, max_body_bytes: Option<usize>) -> Router {
    // Control API (write endpoints + run control), token-gated when configured.
    let api = Router::new()
        .route("/run", post(run_start).get(run_status))
        .route("/run/stop", post(run_stop))
        .route("/run/events", get(run_events))
        .route("/config", get(config_get).put(config_put))
        .route("/agents", get(agents_list))
        .route(
            "/agents/{role}",
            get(agent_get).put(agent_put).delete(agent_delete),
        )
        .route("/config/schema", get(config_schema))
        .route("/db/maintenance", post(db_maintenance))
        .route("/db/stats", get(db_stats))
        .route("/doctor", get(doctor_api))
        .route("/reset", post(api_reset))
        .route("/files/{name}", get(files_get))
        .route("/notes", post(api_create_note))
        .route("/agents/{role}/variants", post(agent_variants_bulk))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_token,
        ))
        // Outermost: read-only rejection and rate limiting apply before the
        // token check, so neither depends on knowing the credential.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            write_guard,
        ))
        .with_state(state.clone());
    let mut app = Router::new()
        .route("/health", get(health).head(health_head))
        .route("/runs", get(runs).head(list_head))
        .route("/runs/{id}", get(run_detail))
        .route("/notes", get(notes).head(list_head))
        .route("/scores", get(scores).head(list_head))
        .route("/export", get(export))
        .nest("/api", api);
    if state.site.is_some() {
        // Built UI: index at /, static files under any other path.
        app = app
            .route("/", get(site_root))
            .route("/{*path}", get(site_file));
    } else {
        app = app.route("/", get(index));
    }
    let mut app = app
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            log_requests,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            cors_headers,
        ));
    if let Some(max) = max_body_bytes {
        app = app.layer(axum::extract::DefaultBodyLimit::max(max));
    }
    app.with_state(state)
}

/// Opt-in CORS headers for `serve --cors <origin>`: every response carries
/// `Access-Control-Allow-Origin`, and preflight (OPTIONS) requests are
/// answered directly so a separately-hosted UI can call the API without a
/// proxy. Without the flag no headers are added at all.
async fn cors_headers(
    axum::extract::State(state): axum::extract::State<std::sync::Arc<ApiState>>,
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let Some(origin) = state.cors.clone() else {
        return next.run(req).await;
    };
    let Ok(origin) = axum::http::HeaderValue::from_str(&origin) else {
        // An unrepresentable origin disables the header rather than failing
        // every request; startup already logged the configured value.
        return next.run(req).await;
    };
    if req.method() == axum::http::Method::OPTIONS {
        // Answer preflight directly (no route matched OPTIONS). The
        // max-age lets the browser cache the preflight answer for 10
        // minutes, cutting preflight traffic for busy dashboards.
        let mut res = (axum::http::StatusCode::NO_CONTENT).into_response();
        apply_cors_headers(res.headers_mut(), &origin);
        res.headers_mut().insert(
            axum::http::header::ACCESS_CONTROL_MAX_AGE,
            axum::http::HeaderValue::from_static("600"),
        );
        return res;
    }
    let mut res = next.run(req).await;
    apply_cors_headers(res.headers_mut(), &origin);
    res
}

/// Set the CORS response headers for an allowed origin.
fn apply_cors_headers(headers: &mut axum::http::HeaderMap, origin: &axum::http::HeaderValue) {
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN,
        origin.clone(),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_METHODS,
        axum::http::HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
    );
    headers.insert(
        axum::http::header::ACCESS_CONTROL_ALLOW_HEADERS,
        axum::http::HeaderValue::from_static("Authorization, Content-Type"),
    );
}

/// Content type for a static asset, by extension.
fn content_type(path: &str) -> &'static str {
    match path.rsplit_once('.').map(|(_, ext)| ext) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("wasm") => "application/wasm",
        Some("css") => "text/css; charset=utf-8",
        Some("json") | Some("map") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("ico") => "image/x-icon",
        _ => "application/octet-stream",
    }
}

/// Weak ETag for a static file: FNV-1a over the bytes, so the same content
/// always yields the same tag and `If-None-Match` revalidation can turn a
/// refetch into a cheap 304 (the built UI's assets are content-stable).
fn site_etag(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in bytes {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("W/\"{hash:016x}\"")
}

/// Serve a file from the site root; every path segment must be
/// filesystem-safe (no traversal). Caching: every response carries an ETag
/// (honoring `If-None-Match` with a 304); `index.html` is revalidated
/// (`no-cache`) while other assets may be cached for an hour.
fn serve_site_file(
    state: &Arc<ApiState>,
    rel: &str,
    if_none_match: Option<&str>,
) -> axum::response::Response {
    let Some(site) = &state.site else {
        return not_served();
    };
    let safe = !rel.is_empty()
        && rel.split('/').all(|seg| {
            !seg.is_empty()
                && seg != ".."
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
        });
    if !safe {
        return (StatusCode::BAD_REQUEST, "bad path").into_response();
    }
    match std::fs::read(site.join(rel)) {
        Ok(bytes) => {
            let etag = site_etag(&bytes);
            if if_none_match.is_some_and(|v| v == etag) {
                return (
                    StatusCode::NOT_MODIFIED,
                    [
                        (axum::http::header::ETAG, etag.as_str()),
                        (axum::http::header::VARY, "If-None-Match"),
                    ],
                )
                    .into_response();
            }
            let cache_control = if rel == "index.html" {
                "no-cache"
            } else {
                "public, max-age=3600"
            };
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                content_type(rel).parse().unwrap(),
            );
            headers.insert(axum::http::header::ETAG, etag.parse().unwrap());
            headers.insert(
                axum::http::header::CACHE_CONTROL,
                cache_control.parse().unwrap(),
            );
            // The response varies by the request's `If-None-Match` (304 vs
            // 200), so shared caches must key on it.
            headers.insert(axum::http::header::VARY, "If-None-Match".parse().unwrap());
            (StatusCode::OK, headers, bytes).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "not found").into_response(),
    }
}

/// `GET /` — the site's index.html (when a built site is configured).
async fn site_root(
    State(state): State<Arc<ApiState>>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    let inm = headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok());
    serve_site_file(&state, "index.html", inm)
}

/// `GET /{*path}` — static assets from the site root.
async fn site_file(
    State(state): State<Arc<ApiState>>,
    Path(rel): Path<String>,
    headers: axum::http::HeaderMap,
) -> axum::response::Response {
    let inm = headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok());
    serve_site_file(&state, &rel, inm)
}

/// The embedded read-only UI (runs timeline, notes, scores).
async fn index() -> axum::response::Html<&'static str> {
    axum::response::Html(UI_HTML)
}

async fn health(State(state): State<Arc<ApiState>>) -> Json<serde_json::Value> {
    // Best-effort db file size so monitoring dashboards can watch db
    // growth without a separate stats call (0 when no workspace is known).
    let db_file_bytes = state
        .workspace
        .as_ref()
        .and_then(|w| std::fs::metadata(w.join("orchestra.db")).ok())
        .map(|m| m.len())
        .unwrap_or(0);
    // Same best-effort stat for the WAL sidecar (`null` when absent) so the
    // db-growth trend also covers WAL growth from long-running/checkpoint-
    // starved writers.
    let wal_file_bytes = state
        .workspace
        .as_ref()
        .and_then(|w| std::fs::metadata(w.join("orchestra.db-wal")).ok())
        .map(|m| m.len());
    // Uptime info so probes don't need to read the pid file: the server
    // process id and (for `serve`) the bind-time stamp; `null` when this
    // state wasn't created by `serve`.
    let started_at = state
        .started_at
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| crate::timestamp::unix_secs_to_rfc3339_utc(d.as_secs() as i64));
    // Best-effort schema stamp so remote probes can spot a db/schema mismatch
    // without a separate `/export?schema-only` call (`null` on read failure).
    let schema_version = state.db.lock().ok().and_then(|db| db.schema_version().ok());
    Json(serde_json::json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "running": state.runner.status().running,
        "db_file_bytes": db_file_bytes,
        "wal_file_bytes": wal_file_bytes,
        "schema_version": schema_version,
        "pid": std::process::id(),
        "started_at": started_at,
    }))
}

/// `HEAD /health` — lightweight liveness probe for load balancers that
/// dislike response bodies: same status as GET, no body.
async fn health_head() -> (
    StatusCode,
    [(axum::http::header::HeaderName, &'static str); 1],
) {
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
    )
}

/// `HEAD /runs|/notes|/scores` — lightweight liveness probes for load
/// balancers: same status as the GET (the listings only ever answer 200,
/// bad params fall back to empty results), no body.
async fn list_head() -> (
    StatusCode,
    [(axum::http::header::HeaderName, &'static str); 1],
) {
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
    )
}

/// `GET /export` — mirrors the CLI `export` JSON for remote tooling;
/// optional `?role=`, `?iteration=`, `?since=`, `?until=` narrow the dump
/// (`since`/`until` bound an inclusive iteration window), and
/// `?tokens_only=`/`?notes_only=`/`?runs_only=`/`?scores_only=` filter the
/// body sections (same precedence as the CLI flags), `?generated_at=`
/// pins the stamp (invalid shapes get a 400), and `?pretty=true`
/// indents the dump like the CLI default. All include a
/// `schema_version` stamp from `schema_meta` and a `generated_at` UTC
/// timestamp.
async fn export(
    State(state): State<std::sync::Arc<ApiState>>,
    Query(q): Query<ExportQuery>,
) -> axum::response::Response {
    // Validate a pinned stamp up front so a dump never carries garbage.
    if let Some(s) = q.generated_at.as_deref() {
        if !crate::timestamp::is_rfc3339_utc(s) {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "generated_at must be RFC 3339 UTC like 2026-01-01T00:00:00Z"
                })),
            )
                .into_response();
        }
    }
    let db = state.db.lock().unwrap();
    // An inverted iteration window is a client error, like a bad stamp.
    if let (Some(since), Some(until)) = (q.since, q.until) {
        if since > until {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": "since must be <= until"
                })),
            )
                .into_response();
        }
    }
    let value = if let Some(role) = q.role.as_deref() {
        db.export_json_role(role)
    } else if let Some(iteration) = q.iteration {
        db.export_json_iteration(iteration)
    } else if q.since.is_some() || q.until.is_some() {
        // Iteration window: `since` alone is cumulative, `until` alone caps
        // from the start, both bound the range.
        db.export_json_range(q.since.unwrap_or(0), q.until.unwrap_or(u32::MAX))
    } else {
        db.export_json()
    };
    let mut value = value.unwrap_or_else(|_| serde_json::json!({}));
    // Section filters, same precedence as the CLI flags (tokens > notes >
    // runs > scores) when several are combined.
    let drop: &[&str] = if q.tokens_only.unwrap_or(false) {
        &["runs", "notes", "scores"]
    } else if q.notes_only.unwrap_or(false) {
        &["runs", "scores"]
    } else if q.runs_only.unwrap_or(false) {
        &["notes", "scores"]
    } else if q.scores_only.unwrap_or(false) {
        &["runs", "notes"]
    } else if q.state_only.unwrap_or(false) {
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
    // The state table rides along with `include_state`/`state_only`.
    if q.include_state.unwrap_or(false) || q.state_only.unwrap_or(false) {
        if let Some(obj) = value.as_object_mut() {
            let pairs: serde_json::Map<String, serde_json::Value> = db
                .state_pairs()
                .unwrap_or_default()
                .into_iter()
                .map(|(k, v)| (k, serde_json::Value::String(v)))
                .collect();
            obj.insert("state".to_string(), serde_json::Value::Object(pairs));
        }
    }
    // Tie the dump to its db schema and stamp when it was generated, like
    // the CLI export.
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            "schema_version".to_string(),
            serde_json::json!(db.schema_version().unwrap_or_default()),
        );
        // A pinned stamp (reproducible dumps) wins over the wall clock.
        let stamp = q
            .generated_at
            .clone()
            .unwrap_or_else(crate::timestamp::now_rfc3339_utc);
        obj.insert("generated_at".to_string(), serde_json::json!(stamp));
    }
    // `?pretty=true` mirrors the CLI's default indented dump; the default
    // here stays the compact single-line form (cheaper for tooling).
    if q.pretty.unwrap_or(false) {
        let text = serde_json::to_string_pretty(&value).unwrap_or_default();
        return (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/json")],
            text,
        )
            .into_response();
    }
    Json(value).into_response()
}

/// Keys a `/runs` listing item carries — the valid `?fields=` targets.
const RUN_LIST_FIELDS: &[&str] = &[
    "id",
    "iteration",
    "stage",
    "role",
    "variant",
    "ok",
    "summary",
    "error",
    "label",
    "error_kind",
];

/// Keys a `/notes` listing item carries — the valid `?fields=` targets.
const NOTE_LIST_FIELDS: &[&str] = &["id", "iteration", "from", "to", "body"];

/// Keys a `/scores` listing item carries — the valid `?fields=` targets.
const SCORE_LIST_FIELDS: &[&str] = &["id", "iteration", "role", "score"];

/// 400 JSON error body for a bad `?fields=` (or similar) query parameter.
fn bad_query(msg: String) -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({ "error": msg })),
    )
        .into_response()
}

async fn runs(
    State(state): State<std::sync::Arc<ApiState>>,
    Query(q): Query<RunQuery>,
) -> axum::response::Response {
    let filter = RunFilter {
        role: q.role.as_deref(),
        iteration: q.iteration,
        failed: q.failed,
        ever_failed: q.ever_failed.unwrap_or(false),
        limit: q.limit,
        offset: q.offset,
        since: q.since,
        until: q.until,
        search: q.search.as_deref(),
        failed_with_reason: q.failed_with_reason.as_deref(),
        error_kind: q.error_kind.as_deref(),
        tokens_gt: q.tokens_gt,
        tokens_lt: q.tokens_lt,
        older_than: q.older_than,
        label: q.label.as_deref(),
    };
    if q.stats.unwrap_or(false) {
        // Per-role digest over every matching run (pagination ignored),
        // mirroring the CLI `runs --stats --json` shape.
        let all = state
            .db
            .lock()
            .unwrap()
            .query_runs(&RunFilter {
                limit: None,
                offset: None,
                ..filter
            })
            .unwrap_or_default();
        return Json(serde_json::json!({
            "stats": crate::db::runs_stats(&all)
                .iter()
                .map(|(role, runs, failed, prompt, completion, latest)| serde_json::json!({
                    "role": role, "runs": runs, "failed": failed,
                    "prompt_tokens": prompt, "completion_tokens": completion,
                    "latest_iteration": latest,
                }))
                .collect::<Vec<_>>(),
        }))
        .into_response();
    }
    let mut runs = state
        .db
        .lock()
        .unwrap()
        .query_runs(&filter)
        .unwrap_or_default();
    crate::db::sort_runs(&mut runs, q.sort.unwrap_or_default());
    let mut items: Vec<serde_json::Value> = runs
        .iter()
        .map(|r| {
            serde_json::json!({
                "id": r.id, "iteration": r.iteration, "stage": r.stage, "role": r.role,
                "variant": r.variant, "ok": r.ok, "summary": r.summary, "error": r.error,
                "label": r.label,
                "error_kind": crate::db::run_error_kind(r.ok, r.error.as_deref()),
            })
        })
        .collect();
    if let Some(csv) = q.fields.as_deref() {
        match crate::db::parse_field_projection(csv, RUN_LIST_FIELDS, "fields") {
            Ok(fields) => items = crate::db::project_json_fields(&items, &fields),
            Err(e) => return bad_query(e.to_string()),
        }
    }
    let mut body = serde_json::json!({ "runs": items });
    if q.total.unwrap_or(false) {
        // count_* ignores limit/offset: the unpaginated match count.
        if let Ok(total) = state.db.lock().unwrap().count_runs(&filter) {
            body["total"] = serde_json::json!(total);
        }
    }
    Json(body).into_response()
}

/// `GET /runs/{id}` — a single run by primary key with the same field shape
/// as the `/runs` listing (plus `error_kind`), so UI detail views don't
/// filter-and-hope. 404 when the id does not exist.
async fn run_detail(
    State(state): State<std::sync::Arc<ApiState>>,
    Path(id): Path<i64>,
) -> axum::response::Response {
    let run = match state.db.lock().unwrap().run_by_id(id) {
        Ok(Some(run)) => run,
        Ok(None) => {
            return (
                StatusCode::NOT_FOUND,
                Json(serde_json::json!({"error": format!("run {id} not found")})),
            )
                .into_response();
        }
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({"error": e.to_string()})),
            )
                .into_response();
        }
    };
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "id": run.id, "iteration": run.iteration, "stage": run.stage,
            "role": run.role, "variant": run.variant, "ok": run.ok,
            "summary": run.summary, "error": run.error,
            "error_kind": crate::db::run_error_kind(run.ok, run.error.as_deref()),
        })),
    )
        .into_response()
}

async fn notes(
    State(state): State<std::sync::Arc<ApiState>>,
    Query(q): Query<NoteQuery>,
) -> axum::response::Response {
    let filter = NoteFilter {
        to: q.to.as_deref(),
        from: q.from_role.as_deref(),
        iteration: q.iteration,
        limit: q.limit,
        offset: q.offset,
        since: q.since,
        until: q.until,
        search: q.search.as_deref(),
        min_id: None,
    };
    if q.stats.unwrap_or(false) {
        // Per-recipient digest over every matching note (pagination
        // ignored), mirroring the CLI `notes --stats --json` shape.
        let all = state
            .db
            .lock()
            .unwrap()
            .query_notes(&NoteFilter {
                limit: None,
                offset: None,
                ..filter
            })
            .unwrap_or_default();
        return Json(serde_json::json!({
            "stats": crate::db::notes_stats(&all)
                .iter()
                .map(|(to, count, newest)| serde_json::json!({
                    "to": to, "count": count, "newest_iteration": newest,
                }))
                .collect::<Vec<_>>(),
        }))
        .into_response();
    }
    let mut notes = state
        .db
        .lock()
        .unwrap()
        .query_notes(&filter)
        .unwrap_or_default();
    crate::db::sort_notes(&mut notes, q.sort.unwrap_or_default());
    let mut items: Vec<serde_json::Value> = notes
        .iter()
        .map(|n| {
            serde_json::json!({
                "id": n.id, "iteration": n.iteration, "from": n.from_role,
                "to": n.to_role, "body": n.body,
            })
        })
        .collect();
    if let Some(csv) = q.fields.as_deref() {
        match crate::db::parse_field_projection(csv, NOTE_LIST_FIELDS, "fields") {
            Ok(fields) => items = crate::db::project_json_fields(&items, &fields),
            Err(e) => return bad_query(e.to_string()),
        }
    }
    let mut body = serde_json::json!({ "notes": items });
    if q.total.unwrap_or(false) {
        if let Ok(total) = state.db.lock().unwrap().count_notes(&filter) {
            body["total"] = serde_json::json!(total);
        }
    }
    Json(body).into_response()
}

async fn scores(
    State(state): State<Arc<ApiState>>,
    Query(q): Query<ScoreQuery>,
) -> axum::response::Response {
    let filter = crate::db::ScoreFilter {
        role: q.role.as_deref(),
        iteration: q.iteration,
        since: q.since,
        until: q.until,
        search: q.search.as_deref(),
        min: q.min,
        max: q.max,
        limit: q.limit,
        offset: q.offset,
    };
    if q.stats.unwrap_or(false) {
        // Per-role digest over every matching score (pagination ignored),
        // mirroring the CLI `scores --stats --json` shape.
        let all = state
            .db
            .lock()
            .unwrap()
            .query_scores(&crate::db::ScoreFilter {
                limit: None,
                offset: None,
                ..filter
            })
            .unwrap_or_default();
        return Json(serde_json::json!({
            "stats": crate::db::scores_stats(&all)
                .iter()
                .map(|(role, latest, best, avg, count)| serde_json::json!({
                    "role": role, "latest_score": latest, "best_score": best,
                    "average_score": avg, "count": count,
                }))
                .collect::<Vec<_>>(),
        }))
        .into_response();
    }
    let mut scores = state
        .db
        .lock()
        .unwrap()
        .query_scores(&filter)
        .unwrap_or_default();
    crate::db::sort_scores(&mut scores, q.sort.unwrap_or_default());
    let mut items: Vec<serde_json::Value> = scores
        .iter()
        .map(|s| {
            serde_json::json!({
                "id": s.id, "iteration": s.iteration, "role": s.role, "score": s.score,
            })
        })
        .collect();
    if let Some(csv) = q.fields.as_deref() {
        match crate::db::parse_field_projection(csv, SCORE_LIST_FIELDS, "fields") {
            Ok(fields) => items = crate::db::project_json_fields(&items, &fields),
            Err(e) => return bad_query(e.to_string()),
        }
    }
    Json(serde_json::json!({ "scores": items })).into_response()
}

// ---------------------------------------------------------------------------
// Control API (token-gated via `require_token`)
// ---------------------------------------------------------------------------

/// `POST /api/run` — start a pipeline run in-process (409 when one is active,
/// 400 on invalid config, 501 when served without a project).
async fn run_start(
    State(state): State<Arc<ApiState>>,
    Json(opts): Json<RunOptions>,
) -> axum::response::Response {
    let Some(project) = &state.project else {
        return (
            StatusCode::NOT_IMPLEMENTED,
            Json(serde_json::json!({ "error": "served without a project" })),
        )
            .into_response();
    };
    if opts.dry_run {
        // Preview mode: resolve the plan and answer without starting.
        return dry_run_preview(project, &opts);
    }
    match state.runner.start(project, opts) {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "status": "started" })),
        )
            .into_response(),
        Err(StartError::AlreadyRunning) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "a run is already in progress" })),
        )
            .into_response(),
        Err(StartError::Config(e)) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
        Err(StartError::Thread(e)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// `POST /api/run` with `"dry_run": true`: the resolved run plan as JSON
/// (same shape as the CLI `run --dry-run --json`) without starting anything.
/// Config errors answer 400 like a real start; the effective (capped)
/// iteration count is reported alongside the plan.
fn dry_run_preview(
    project: &std::path::Path,
    opts: &crate::runner::RunOptions,
) -> axum::response::Response {
    let mut cfg = match crate::config::ProjectConfig::load(project) {
        Ok(cfg) => cfg,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": format!("{e:#}") })),
            )
                .into_response()
        }
    };
    if let Some(url) = &opts.base_url {
        cfg.model.base_url = url.clone();
    }
    if let Err(e) = cfg.validate() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response();
    }
    let iterations = opts
        .max_iterations
        .unwrap_or(cfg.chain.iterations)
        .min(cfg.chain.iterations);
    let dir = project
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let workspace = match &cfg.root {
        Some(root) => dir.join(root),
        None => dir.to_path_buf(),
    };
    match crate::plan::plan_json(&workspace, &cfg) {
        Ok(mut plan) => {
            plan["iterations"] = serde_json::json!(iterations);
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "dry_run": true,
                    "iterations": iterations,
                    "plan": plan,
                })),
            )
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// `GET /api/config/schema` — the JSON schema of `project.toml` (generated
/// from the config types with schemars), so a UI config editor can validate
/// input client-side instead of round-tripping through `PUT /api/config`.
async fn config_schema() -> axum::response::Response {
    let schema = schemars::schema_for!(crate::config::ProjectConfig);
    match serde_json::to_value(&schema) {
        Ok(value) => Json(value).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// `GET /api/run/status` — runner snapshot (running, stop_requested, summary).
async fn run_status(State(state): State<Arc<ApiState>>) -> Json<serde_json::Value> {
    Json(serde_json::to_value(state.runner.status()).unwrap())
}

/// `POST /api/run/stop` — graceful stop request (409 when idle).
async fn run_stop(State(state): State<Arc<ApiState>>) -> axum::response::Response {
    if state.runner.stop() {
        (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "stop_requested": true })),
        )
            .into_response()
    } else {
        (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "no run in progress" })),
        )
            .into_response()
    }
}

/// Query parameters for `GET /api/run/events`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct EventsQuery {
    /// Replay buffered events after this sequence id (the standard
    /// `Last-Event-ID` header takes precedence when present).
    pub last_id: Option<u64>,
}

/// SSE event for a pipeline lifecycle event, tagged by kind and carrying
/// its sequence id (browsers echo it back as `Last-Event-ID` on reconnect).
fn sse_event(id: u64, ev: &crate::pipeline::RunEvent) -> Event {
    let name = match ev {
        crate::pipeline::RunEvent::IterationStarted { .. } => "iteration",
        crate::pipeline::RunEvent::StageStarted { .. }
        | crate::pipeline::RunEvent::StageFinished { .. } => "stage",
    };
    Event::default()
        .id(id.to_string())
        .event(name)
        .data(serde_json::to_string(ev).unwrap_or_default())
}

/// `GET /api/run/events` — SSE stream of live pipeline events (broadcast
/// from the runner, no db polling). Reconnect-safe: buffered events after
/// the resume point (`Last-Event-ID` header or `?last_id=`) are replayed
/// before going live, and a lagged subscriber catches up from the replay
/// buffer instead of dropping the gap. Closes with a final `done` status
/// event when the runner is idle.
async fn run_events(
    State(state): State<Arc<ApiState>>,
    headers: axum::http::HeaderMap,
    Query(q): Query<EventsQuery>,
) -> axum::response::Sse<impl futures_util::Stream<Item = Result<Event, std::convert::Infallible>>>
{
    use axum::response::sse::{KeepAlive, Sse};
    use std::collections::VecDeque;
    use tokio::sync::broadcast::error::RecvError;
    let state = state.clone();
    // Resume point: the standard Last-Event-ID header wins over the query.
    let last_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok())
        .or(q.last_id)
        .unwrap_or(0);
    let rx = state.runner.subscribe();
    // Replay anything buffered after the resume point before going live.
    let replay = state.runner.replay_since(last_id);
    let last_seen = replay.iter().map(|(id, _)| *id).max().unwrap_or(last_id);
    let pending: VecDeque<Event> = replay
        .into_iter()
        .map(|(id, ev)| sse_event(id, &ev))
        .collect();
    let stream = futures_util::stream::unfold(
        (rx, false, pending, last_seen),
        move |(mut rx, done_sent, mut pending, mut last_seen)| {
            let state = state.clone();
            async move {
                loop {
                    // Drain replayed/queued events first.
                    if let Some(ev) = pending.pop_front() {
                        return Some((Ok(ev), (rx, done_sent, pending, last_seen)));
                    }
                    match tokio::time::timeout(std::time::Duration::from_millis(300), rx.recv())
                        .await
                    {
                        // Live pipeline event: forward it with its id.
                        Ok(Ok((id, ev))) => {
                            last_seen = id;
                            return Some((
                                Ok(sse_event(id, &ev)),
                                (rx, done_sent, pending, last_seen),
                            ));
                        }
                        // Lagged: the replay buffer covers the gap — replace
                        // the queue with everything after the last seen id.
                        Ok(Err(RecvError::Lagged(_))) => {
                            pending.clear();
                            for (id, ev) in state.runner.replay_since(last_seen) {
                                if id > last_seen {
                                    last_seen = id;
                                    pending.push_back(sse_event(id, &ev));
                                }
                            }
                        }
                        // Channel closed: end the stream.
                        Ok(Err(RecvError::Closed)) => return None,
                        // Quiet tick: when idle, emit the final status once,
                        // then close on the next quiet tick.
                        Err(_) => {
                            if state.runner.status().running {
                                continue;
                            }
                            if done_sent {
                                return None;
                            }
                            let payload =
                                serde_json::to_string(&state.runner.status()).unwrap_or_default();
                            return Some((
                                Ok(Event::default().event("done").data(payload)),
                                (rx, true, pending, last_seen),
                            ));
                        }
                    }
                }
            }
        },
    );
    Sse::new(stream).keep_alive(KeepAlive::default())
}

/// `GET /api/config` — raw project.toml text (404 when missing).
async fn config_get(State(state): State<Arc<ApiState>>) -> axum::response::Response {
    let Some(project) = &state.project else {
        return not_served();
    };
    match std::fs::read_to_string(project) {
        Ok(text) => (
            StatusCode::OK,
            [("content-type", "text/plain; charset=utf-8")],
            text,
        )
            .into_response(),
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// `PUT /api/config` — replace project.toml; validated (parse + lint, with
/// line/column hints) before writing. Invalid text is rejected with 400.
async fn config_put(State(state): State<Arc<ApiState>>, body: String) -> axum::response::Response {
    let Some(project) = &state.project else {
        return not_served();
    };
    match crate::config::ProjectConfig::parse_validated(&body) {
        Ok(_) => {}
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": format!("{e:#}") })),
            )
                .into_response()
        }
    }
    match std::fs::write(project, body) {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "saved": true }))).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// Role/variant names must be filesystem-safe (no path traversal).
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn not_served() -> axum::response::Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(serde_json::json!({ "error": "served without a project" })),
    )
        .into_response()
}

fn agents_dir(state: &ApiState) -> Option<PathBuf> {
    state.workspace.as_ref().map(|ws| ws.join("agents"))
}

/// `GET /api/agents` — all roles on disk with their variants and the
/// variant selected in project.toml.
async fn agents_list(State(state): State<Arc<ApiState>>) -> axum::response::Response {
    let Some(dir) = agents_dir(&state) else {
        return not_served();
    };
    let cfg = state
        .project
        .as_deref()
        .and_then(|p| crate::config::ProjectConfig::load(p).ok());
    let mut roles = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        let mut names: Vec<String> = entries
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir())
            .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .collect();
        names.sort();
        for name in names {
            let role_dir = dir.join(&name);
            let variants = std::fs::read_dir(role_dir.join("variants"))
                .map(|entries| {
                    let mut v: Vec<String> = entries
                        .filter_map(|e| e.ok())
                        .filter(|e| e.path().extension().is_some_and(|x| x == "md"))
                        .filter_map(|e| {
                            e.path()
                                .file_stem()
                                .map(|s| s.to_string_lossy().into_owned())
                        })
                        .collect();
                    v.sort();
                    v
                })
                .unwrap_or_default();
            let selected = cfg
                .as_ref()
                .and_then(|c| c.variant_of(&name).map(str::to_string));
            roles.push(serde_json::json!({
                "name": name, "variants": variants, "selected": selected,
            }));
        }
    }
    Json(serde_json::json!({ "roles": roles })).into_response()
}

/// `GET /api/agents/{role}` — AGENT.md text plus every variant's content.
async fn agent_get(
    State(state): State<Arc<ApiState>>,
    Path(role): Path<String>,
) -> axum::response::Response {
    if !valid_name(&role) {
        return bad_name();
    }
    let Some(dir) = agents_dir(&state) else {
        return not_served();
    };
    let role_dir = dir.join(&role);
    if !role_dir.is_dir() {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("no agent `{role}`") })),
        )
            .into_response();
    }
    let description = std::fs::read_to_string(role_dir.join("AGENT.md")).unwrap_or_default();
    let mut variants = serde_json::Map::new();
    if let Ok(entries) = std::fs::read_dir(role_dir.join("variants")) {
        for e in entries.filter_map(|e| e.ok()) {
            if e.path().extension().is_some_and(|x| x == "md") {
                if let Ok(text) = std::fs::read_to_string(e.path()) {
                    let name = e
                        .path()
                        .file_stem()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    variants.insert(name, serde_json::Value::String(text));
                }
            }
        }
    }
    Json(serde_json::json!({
        "name": role, "description": description, "variants": variants,
    }))
    .into_response()
}

/// Body of `PUT /api/agents/{role}`.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentPutBody {
    /// Replace AGENT.md (creates the role when missing).
    description: Option<String>,
    /// Write/replace these variants.
    set_variants: Option<std::collections::BTreeMap<String, String>>,
    /// Delete these variants.
    delete_variants: Option<Vec<String>>,
}

/// `PUT /api/agents/{role}` — update AGENT.md and/or variants.
async fn agent_put(
    State(state): State<Arc<ApiState>>,
    Path(role): Path<String>,
    Json(body): Json<AgentPutBody>,
) -> axum::response::Response {
    if !valid_name(&role) {
        return bad_name();
    }
    if body
        .set_variants
        .as_ref()
        .into_iter()
        .flat_map(|m| m.keys())
        .chain(body.delete_variants.iter().flatten())
        .any(|name| !valid_name(name))
    {
        return bad_name();
    }
    let Some(dir) = agents_dir(&state) else {
        return not_served();
    };
    let role_dir = dir.join(&role);
    if let Err(e) = std::fs::create_dir_all(role_dir.join("variants")) {
        return server_error(e);
    }
    if let Some(description) = &body.description {
        if let Err(e) = std::fs::write(role_dir.join("AGENT.md"), description) {
            return server_error(e);
        }
    }
    if let Some(variants) = &body.set_variants {
        for (name, text) in variants {
            if let Err(e) =
                std::fs::write(role_dir.join("variants").join(format!("{name}.md")), text)
            {
                return server_error(e);
            }
        }
    }
    if let Some(delete) = &body.delete_variants {
        for name in delete {
            let _ = std::fs::remove_file(role_dir.join("variants").join(format!("{name}.md")));
        }
    }
    agent_get(State(state), Path(role)).await
}

/// Body of `POST /api/agents/{role}/variants`: several variants at once
/// (`{"variants": {"name": "content", ...}}`) — bulk import without one PUT
/// per variant.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AgentVariantsBody {
    variants: std::collections::BTreeMap<String, String>,
}

/// `POST /api/agents/{role}/variants` — bulk variant import: write every
/// entry of `{"variants": {name: content}}` as `agents/<role>/variants/
/// <name>.md` in one request (the role directory is created when missing;
/// names follow the same rule as `PUT /api/agents/{role}`).
async fn agent_variants_bulk(
    State(state): State<Arc<ApiState>>,
    Path(role): Path<String>,
    Json(body): Json<AgentVariantsBody>,
) -> axum::response::Response {
    if !valid_name(&role) || body.variants.keys().any(|name| !valid_name(name)) {
        return bad_name();
    }
    let Some(dir) = agents_dir(&state) else {
        return not_served();
    };
    let role_dir = dir.join(&role);
    if let Err(e) = std::fs::create_dir_all(role_dir.join("variants")) {
        return server_error(e);
    }
    let mut written = Vec::with_capacity(body.variants.len());
    for (name, text) in &body.variants {
        if let Err(e) = std::fs::write(role_dir.join("variants").join(format!("{name}.md")), text) {
            return server_error(e);
        }
        written.push(name.clone());
    }
    (
        StatusCode::OK,
        Json(serde_json::json!({ "role": role, "written": written })),
    )
        .into_response()
}

/// `DELETE /api/agents/{role}` — remove the role directory.
async fn agent_delete(
    State(state): State<Arc<ApiState>>,
    Path(role): Path<String>,
) -> axum::response::Response {
    if !valid_name(&role) {
        return bad_name();
    }
    let Some(dir) = agents_dir(&state) else {
        return not_served();
    };
    let role_dir = dir.join(&role);
    if !role_dir.is_dir() {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("no agent `{role}`") })),
        )
            .into_response();
    }
    match std::fs::remove_dir_all(&role_dir) {
        Ok(()) => (StatusCode::OK, Json(serde_json::json!({ "deleted": role }))).into_response(),
        Err(e) => server_error(e),
    }
}

fn bad_name() -> axum::response::Response {
    (
        StatusCode::BAD_REQUEST,
        Json(serde_json::json!({
            "error": "invalid name: use letters, digits, '-' or '_'"
        })),
    )
        .into_response()
}

fn server_error(e: std::io::Error) -> axum::response::Response {
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(serde_json::json!({ "error": format!("{e:#}") })),
    )
        .into_response()
}

/// The `db maintain` bundle: integrity check, vacuum, analyze, then a
/// stats summary (mirrors the CLI).
fn maintain_bundle(db: &Db, workspace: Option<&std::path::Path>) -> Result<serde_json::Value> {
    let integrity = db.integrity_check()?;
    anyhow::ensure!(integrity == "ok", "integrity check failed: {integrity}");
    db.vacuum()?;
    db.analyze()?;
    let size = std::fs::metadata(
        workspace
            .unwrap_or(std::path::Path::new("."))
            .join("orchestra.db"),
    )
    .map(|m| m.len())
    .unwrap_or(0);
    let pages = db.page_info()?;
    let mut tables = serde_json::Map::new();
    for (table, count) in db.table_counts()? {
        tables.insert(table.to_string(), serde_json::json!(count));
    }
    Ok(serde_json::json!({
        "maintain": true,
        "integrity": integrity,
        "db_file_bytes": size,
        "page_count": pages.page_count,
        "freelist_count": pages.freelist_count,
        "tables": tables,
    }))
}

/// Body of `POST /api/db/maintenance`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct MaintenanceBody {
    /// One of `vacuum`, `analyze`, `integrity`, `prune`.
    action: String,
    /// Iteration cutoff for `prune` (rows with `iteration < N` are dropped).
    older_than: Option<u32>,
    /// `true` reports what a `prune` would drop without deleting anything
    /// (parity with the CLI `db prune --dry-run`).
    #[serde(default)]
    dry_run: bool,
}

/// `POST /api/db/maintenance` — vacuum/analyze/integrity/prune over the
/// served database.
async fn db_maintenance(
    State(state): State<Arc<ApiState>>,
    Json(body): Json<MaintenanceBody>,
) -> axum::response::Response {
    let db = state.db.lock().unwrap();
    let result = match body.action.as_str() {
        "vacuum" => db.vacuum().map(|()| serde_json::json!({ "vacuum": true })),
        "analyze" => db.analyze().map(|()| serde_json::json!({ "analyze": true })),
        "integrity" => db.integrity_check().map(|r| serde_json::json!({ "integrity": r })),
        "prune" => match body.older_than {
            Some(n) if body.dry_run => db
                .count_older_than(n)
                .map(|(runs, notes, scores)| {
                    serde_json::json!({
                        "dry_run": true,
                        "would_prune": { "runs": runs, "notes": notes, "scores": scores },
                    })
                }),
            Some(n) => db
                .prune_older_than(n)
                .map(|(runs, notes, scores)| {
                    serde_json::json!({ "pruned": { "runs": runs, "notes": notes, "scores": scores } })
                }),
            None => Err(anyhow::anyhow!("prune requires older_than")),
        },
        // The full bundle: integrity check, vacuum, analyze, stats summary
        // (mirrors the CLI `db maintain`).
        "maintain" => maintain_bundle(&db, state.workspace.as_deref()),
        other => Err(anyhow::anyhow!("unknown action `{other}`")),
    };
    match result {
        Ok(value) => (StatusCode::OK, Json(value)).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// `GET /api/db/stats` — db file size, page metrics, and per-table row
/// counts (the `db stats` CLI output, machine-readable).
async fn db_stats(State(state): State<Arc<ApiState>>) -> axum::response::Response {
    let Some(workspace) = &state.workspace else {
        return not_served();
    };
    let db_path = workspace.join("orchestra.db");
    let db = state.db.lock().unwrap();
    let size = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
    let pages = match db.page_info() {
        Ok(p) => p,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": format!("{e:#}") })),
            )
                .into_response()
        }
    };
    let mut tables = serde_json::Map::new();
    for (table, count) in db.table_counts().unwrap_or_default() {
        tables.insert(table.to_string(), serde_json::json!(count));
    }
    Json(serde_json::json!({
        "db_path": db_path.display().to_string(),
        "db_file_bytes": size,
        "page_size": pages.page_size,
        "page_count": pages.page_count,
        "freelist_count": pages.freelist_count,
        "freelist_bytes": pages.freelist_bytes.max(0),
        "tables": tables,
    }))
    .into_response()
}

/// Body of `POST /api/reset`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct ResetBody {
    /// Must be `true` — the reset is destructive and explicitly confirmed.
    confirm: bool,
}

/// `POST /api/reset` — wipe pipeline data (the API-safe counterpart of the
/// CLI `reset`: the db file and open connection stay valid, STATE.md goes
/// away, PLAN.md is kept). Refused while a run is active; requires
/// `{"confirm": true}`.
async fn api_reset(
    State(state): State<Arc<ApiState>>,
    Json(body): Json<ResetBody>,
) -> axum::response::Response {
    if !body.confirm {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "destructive: pass {\"confirm\": true} to reset"
            })),
        )
            .into_response();
    }
    if state.runner.status().running {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": "a run is in progress — stop it first" })),
        )
            .into_response();
    }
    let Some(workspace) = &state.workspace else {
        return not_served();
    };
    if let Err(e) = state.db.lock().unwrap().wipe() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response();
    }
    let _ = std::fs::remove_file(workspace.join("STATE.md"));
    (
        StatusCode::OK,
        Json(serde_json::json!({
            "reset": true,
            "note": "db wiped, STATE.md removed, PLAN.md kept",
        })),
    )
        .into_response()
}

/// `GET /api/files/{name}` — read the human-readable workspace files
/// (allowlist: PLAN.md, STATE.md).
async fn files_get(
    State(state): State<Arc<ApiState>>,
    Path(name): Path<String>,
) -> axum::response::Response {
    if !matches!(name.as_str(), "PLAN.md" | "STATE.md") {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "only PLAN.md and STATE.md are served"
            })),
        )
            .into_response();
    }
    let Some(workspace) = &state.workspace else {
        return not_served();
    };
    match std::fs::read_to_string(workspace.join(&name)) {
        Ok(text) => Json(serde_json::json!({ "name": name, "text": text })).into_response(),
        Err(_) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": format!("no {name} yet") })),
        )
            .into_response(),
    }
}

/// Body of `POST /api/notes`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NoteBody {
    /// Target role; empty string broadcasts to the whole team.
    to: String,
    /// Note content (required, non-empty).
    body: String,
    /// Author role (default: `operator`).
    from: Option<String>,
}

/// `POST /api/notes` — manually inject a note (steer agents mid-project).
/// The note lands on the current iteration (the `iteration` state key, else
/// the latest run's iteration).
async fn api_create_note(
    State(state): State<Arc<ApiState>>,
    Json(body): Json<NoteBody>,
) -> axum::response::Response {
    if body.body.trim().is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "body must not be empty" })),
        )
            .into_response();
    }
    let db = state.db.lock().unwrap();
    // Current iteration: the pipeline's state key, else the newest run.
    let iteration = db
        .get_state("iteration")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<u32>().ok())
        .or_else(|| {
            db.all_runs()
                .ok()
                .and_then(|runs| runs.first().map(|r| r.iteration))
        })
        .unwrap_or(0);
    let from = body.from.as_deref().unwrap_or("operator");
    let note = crate::types::Note {
        to: body.to.clone(),
        body: body.body.clone(),
    };
    match db.insert_notes(iteration, from, &[note]) {
        Ok(()) => (
            StatusCode::CREATED,
            Json(serde_json::json!({
                "created": true, "iteration": iteration, "from": from, "to": body.to,
            })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// `GET /api/doctor` — preflight checks (config, agents, db) as JSON; the
/// engine probe is skipped, matching `doctor --no-engine`.
async fn doctor_api(State(state): State<Arc<ApiState>>) -> axum::response::Response {
    let Some(project) = &state.project else {
        return not_served();
    };
    match crate::doctor::doctor(project, false) {
        Ok(checks) => {
            let problems = checks
                .iter()
                .filter(|c| c.severity == crate::doctor::Severity::Error)
                .count();
            let warnings = checks
                .iter()
                .filter(|c| c.severity == crate::doctor::Severity::Warn)
                .count();
            Json(serde_json::json!({
                "checks": checks,
                "problems": problems,
                "warnings": warnings,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": format!("{e:#}") })),
        )
            .into_response(),
    }
}

/// Env var carrying the `/api/*` control token (same role as
/// [`ENV_BASE_URL`]/[`ENV_API_KEY`] in config: one named source, no string
/// literals scattered across the code).
pub const ENV_UI_TOKEN: &str = "MAD_UI_TOKEN";

/// Resolve the `/api/*` control token. `token_file` (`serve
/// --token-file`) wins over `MAD_UI_TOKEN`: the file's trimmed contents
/// become the token, and a missing or empty file is an error — an explicit
/// request for a token must not silently disable auth. Without a token
/// file, a non-empty `MAD_UI_TOKEN` env var is used as before.
pub fn resolve_ui_token(token_file: Option<&std::path::Path>) -> Result<Option<String>> {
    if let Some(path) = token_file {
        let raw = std::fs::read_to_string(path)
            .with_context(|| format!("reading token file {}", path.display()))?;
        let token = raw.trim();
        if token.is_empty() {
            anyhow::bail!("token file {} is empty", path.display());
        }
        return Ok(Some(token.to_string()));
    }
    Ok(std::env::var(ENV_UI_TOKEN)
        .ok()
        .filter(|v| !v.trim().is_empty()))
}

/// Advisory warning when a `--token-file` is world-readable: any local user
/// could read the control token. Returns the fix hint when the file's mode
/// has any "other" permission bit set; `None` when owner-only or when the
/// mode can't be read (the file read in [`resolve_ui_token`] would fail
/// loudly there anyway). Best-effort: advisory only, never an error.
#[cfg(unix)]
fn token_file_mode_warning(path: &std::path::Path) -> Option<String> {
    use std::os::unix::fs::PermissionsExt as _;
    let mode = std::fs::metadata(path).ok()?.permissions().mode();
    (mode & 0o007 != 0).then(|| {
        format!(
            "token file {} is world-readable (mode {:o}) — any local user can \
             read the control token; tighten with `chmod 600 {}`",
            path.display(),
            mode & 0o777,
            path.display()
        )
    })
}

/// Non-unix platforms have no permission bits to inspect — never warn.
#[cfg(not(unix))]
fn token_file_mode_warning(_path: &std::path::Path) -> Option<String> {
    None
}

/// Default cap (seconds) for the SIGINT drain of an active run.
pub const DEFAULT_SHUTDOWN_TIMEOUT_SECS: u64 = 30;

/// Largest allowed `--shutdown-timeout` cap (seconds) — one hour.
pub const MAX_SHUTDOWN_TIMEOUT_SECS: u64 = 3600;

/// Resolve the `--shutdown-timeout` option: `None` falls back to the
/// default cap; values above [`MAX_SHUTDOWN_TIMEOUT_SECS`] are rejected
/// so a typo (e.g. `86400` days-by-mistake) can't stall shutdown forever.
pub fn resolve_shutdown_timeout(secs: Option<u64>) -> Result<std::time::Duration> {
    let secs = secs.unwrap_or(DEFAULT_SHUTDOWN_TIMEOUT_SECS);
    if secs > MAX_SHUTDOWN_TIMEOUT_SECS {
        anyhow::bail!(
            "--shutdown-timeout must be at most {MAX_SHUTDOWN_TIMEOUT_SECS} seconds, got {secs}"
        );
    }
    Ok(std::time::Duration::from_secs(secs))
}

/// Resolve the `--probe-engine-timeout` option: `None` falls back to the
/// default engine probe budget; values above
/// [`crate::doctor::MAX_ENGINE_TIMEOUT_SECS`] are rejected so a typo can't
/// stall startup on a dead engine.
pub fn resolve_probe_engine_timeout(secs: Option<u64>) -> Result<std::time::Duration> {
    let secs = secs.unwrap_or(crate::doctor::DEFAULT_ENGINE_TIMEOUT.as_secs());
    if secs == 0 || secs > crate::doctor::MAX_ENGINE_TIMEOUT_SECS {
        anyhow::bail!(
            "--probe-engine-timeout must be between 1 and {} seconds, got {secs}",
            crate::doctor::MAX_ENGINE_TIMEOUT_SECS
        );
    }
    Ok(std::time::Duration::from_secs(secs))
}

/// Bind and serve until the process is signalled. `project` is the
/// project.toml path; the db is resolved from it (best-effort: a broken
/// config still serves, falling back to the db next to the project file).
/// The `/api/*` control endpoints are gated by `MAD_UI_TOKEN` (non-empty)
/// or `token_file` (`--token-file`), which takes precedence. When
/// `port_file` is set, the actually-bound port is written to it after
/// binding (for `--addr ...:0` automation without scraping the log) and
/// removed again on shutdown, so a stale file can't outlive the process.
/// `pid_file` gets the same treatment for the process PID (init-script
/// discovery). `shutdown_timeout_secs` caps the SIGINT drain wait for an
/// active run (`None` → [`DEFAULT_SHUTDOWN_TIMEOUT_SECS`]).
pub async fn serve(
    project: &std::path::Path,
    addr: &str,
    site: Option<&std::path::Path>,
    token_file: Option<&std::path::Path>,
    port_file: Option<&std::path::Path>,
    pid_file: Option<&std::path::Path>,
    shutdown_timeout_secs: Option<u64>,
) -> Result<()> {
    serve_opts(ServeOpts {
        project,
        addr,
        site,
        token_file,
        port_file,
        pid_file,
        shutdown_timeout_secs,
        cors_origin: None,
        max_body_bytes: None,
        probe_engine: false,
        probe_engine_timeout_secs: None,
        open: false,
        read_only: false,
        socket: None,
        tls_cert: None,
        tls_key: None,
        reload_token: false,
        access_log: false,
        rate_limit_per_minute: None,
    })
    .await
}

/// Parameter bundle for [`serve_opts`] (a struct keeps the growing serve
/// surface under the clippy argument-count limit).
pub struct ServeOpts<'a> {
    /// project.toml path (db resolved from its workspace).
    pub project: &'a std::path::Path,
    /// Bind address as `host:port`.
    pub addr: &'a str,
    /// Built UI site root, when set.
    pub site: Option<&'a std::path::Path>,
    /// Control-token file (`--token-file`).
    pub token_file: Option<&'a std::path::Path>,
    /// Bound-port output file (`--port-file`).
    pub port_file: Option<&'a std::path::Path>,
    /// PID output file (`--pid-file`).
    pub pid_file: Option<&'a std::path::Path>,
    /// SIGINT drain cap in seconds (`--shutdown-timeout`).
    pub shutdown_timeout_secs: Option<u64>,
    /// Opt-in `Access-Control-Allow-Origin` value (`--cors`).
    pub cors_origin: Option<&'a str>,
    /// Global request-body cap in bytes (`--max-body-bytes`); `None` leaves
    /// bodies uncapped.
    pub max_body_bytes: Option<usize>,
    /// Probe the `[model] base_url` reachability after startup and log the
    /// outcome (`--probe-engine`); surfaces a misconfigured engine before
    /// the first run instead of failing inside the first stage.
    pub probe_engine: bool,
    /// TCP budget in seconds for the `--probe-engine` startup probe
    /// (`--probe-engine-timeout`); `None` falls back to the default 2s.
    pub probe_engine_timeout_secs: Option<u64>,
    /// Open the UI in the default browser after binding (`--open`; local-use
    /// convenience — the actually-bound address is used, so an ephemeral
    /// `--addr` port still resolves).
    pub open: bool,
    /// Monitor-only mode (`--read-only`): `/api/*` writes get 403.
    pub read_only: bool,
    /// Unix domain socket to listen on instead of TCP (`--socket`).
    pub socket: Option<&'a std::path::Path>,
    /// TLS certificate chain, PEM (`--tls-cert`; requires `tls_key`).
    pub tls_cert: Option<&'a std::path::Path>,
    /// TLS private key, PEM (`--tls-key`).
    pub tls_key: Option<&'a std::path::Path>,
    /// Re-read `--token-file` on SIGHUP (`--reload-token`).
    pub reload_token: bool,
    /// Structured one-line access log for `/api/*` (`--access-log`).
    pub access_log: bool,
    /// Per-token write-request budget per minute (`--rate-limit`).
    pub rate_limit_per_minute: Option<u64>,
}

/// [`serve`] with the full option surface, incl. the `--cors` override.
pub async fn serve_opts(opts: ServeOpts<'_>) -> Result<()> {
    let project = opts.project;
    let addr = opts.addr;
    let site = opts.site;
    let token_file = opts.token_file;
    let port_file = opts.port_file;
    let pid_file = opts.pid_file;
    let shutdown_timeout = resolve_shutdown_timeout(opts.shutdown_timeout_secs)?;
    let dir = project
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let (workspace, model_base_url) = match crate::config::ProjectConfig::load(project) {
        Ok(cfg) => (
            match &cfg.root {
                Some(root) => dir.join(root),
                None => dir.to_path_buf(),
            },
            Some(cfg.model.base_url.clone()),
        ),
        Err(e) => {
            tracing::warn!("serving read-only: cannot load config, using project dir: {e:#}");
            (dir.to_path_buf(), None)
        }
    };
    let db_path = workspace.join("orchestra.db");
    let db = Db::open(&db_path).context("opening db for api")?;
    let token = resolve_ui_token(token_file)?;
    if let Some(path) = token_file {
        if token.is_some() {
            tracing::info!("UI control token loaded from {}", path.display());
        }
        if std::env::var(ENV_UI_TOKEN).is_ok_and(|v| !v.trim().is_empty()) {
            tracing::warn!("--token-file takes precedence over MAD_UI_TOKEN");
        }
        if let Some(msg) = token_file_mode_warning(path) {
            tracing::warn!("{msg}");
        }
    }
    if let Some(site) = site {
        if let Some(msg) = site_dir_warning(site) {
            tracing::warn!("{msg}");
        }
    }
    if opts.probe_engine {
        // Startup reachability probe (same TCP check as `doctor`); the
        // outcome is logged only — serving continues either way.
        let probe_timeout = resolve_probe_engine_timeout(opts.probe_engine_timeout_secs)?;
        match model_base_url.as_deref() {
            Some(url) => match probe_engine_reachability(url, probe_timeout) {
                Ok(addr) => tracing::info!("engine {addr} reachable (--probe-engine)"),
                Err(e) => {
                    tracing::warn!("engine unreachable at startup (--probe-engine): {e:#}")
                }
            },
            None => tracing::warn!("--probe-engine: config unavailable, engine not probed"),
        }
    }
    // Captured before `token`/`workspace` move into the state below.
    let token_set = token.is_some();
    let state = Arc::new(ApiState {
        db: Mutex::new(db),
        project: Some(project.to_path_buf()),
        workspace: Some(workspace.clone()),
        runner: Runner::default(),
        site: site.map(|p| p.to_path_buf()),
        token: Arc::new(std::sync::RwLock::new(token)),
        cors: opts.cors_origin.map(str::to_string),
        started_at: Some(std::time::SystemTime::now()),
        read_only: opts.read_only,
        access_log: opts.access_log,
        rate_limiter: opts
            .rate_limit_per_minute
            .filter(|n| *n >= 1)
            .map(|n| Arc::new(RateLimiter::new(n))),
    });
    if let Some(n) = opts.rate_limit_per_minute {
        if n < 1 {
            anyhow::bail!("--rate-limit must be >= 1 (or unset)");
        }
        tracing::info!(
            "write endpoints rate-limited to {n} requests/minute per token (--rate-limit)"
        );
    }
    if opts.read_only {
        tracing::info!("{}", read_only_info_line());
    }
    // Loud multi-line warning for the easy-misconfiguration combo: an
    // exposed bind with no control token, especially on a fresh workspace
    // (STATE.md/PLAN.md missing) where nobody has run the chain yet.
    for line in exposed_bind_warnings(addr, token_set, &workspace) {
        tracing::warn!("{line}");
    }
    // `--reload-token`: re-read the token file on SIGHUP so the control
    // token can be rotated without restarting an active serve.
    if opts.reload_token {
        spawn_token_reloader(token_file, state.clone());
    }
    // TLS: `--tls-cert`/`--tls-key` wrap every accepted TCP stream, so
    // exposed binds carry the token encrypted without a reverse proxy.
    let tls_config = match (opts.tls_cert, opts.tls_key) {
        (Some(cert), Some(key)) => {
            Some(load_tls_config(cert, key).context("loading --tls-cert/--tls-key")?)
        }
        _ => None,
    };
    // Unix domain socket (`--socket`): local-only deployments need no port
    // and get filesystem-permission access control for free.
    if let Some(path) = opts.socket {
        return serve_unix_socket(path, state, shutdown_timeout).await;
    }
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    let bound = listener.local_addr().context("reading bound address")?;
    tracing::info!("{}", bound_addr_message(addr, bound));
    if tls_config.is_some() {
        tracing::info!("TLS enabled (--tls-cert/--tls-key)");
    }
    if let Some(max) = opts.max_body_bytes {
        tracing::info!("request bodies capped at {max} bytes (--max-body-bytes)");
    }
    if let Some(path) = port_file {
        write_port_file(path, bound)?;
        tracing::info!("wrote bound port {} to {}", bound.port(), path.display());
    }
    if let Some(path) = pid_file {
        write_pid_file(path)?;
        tracing::info!("wrote PID {} to {}", std::process::id(), path.display());
    }
    if opts.open {
        open_browser(&ui_url(bound));
    }
    let shutdown_state = state.clone();
    let router = router_with_body_limit(state, opts.max_body_bytes);
    let shutdown = async move {
        let _ = tokio::signal::ctrl_c().await;
        // Graceful shutdown: ask an active run to stop after its current
        // stage, then give it a moment to drain before exiting.
        if shutdown_state.runner.stop() {
            tracing::info!(
                "shutdown: draining active run (up to {}s)",
                shutdown_timeout.as_secs()
            );
            if !shutdown_state
                .runner
                .wait_until_idle(shutdown_timeout)
                .await
            {
                tracing::warn!(
                    "shutdown: run still active after {}s — exiting anyway",
                    shutdown_timeout.as_secs()
                );
            }
        }
    };
    let served = match tls_config {
        // TLS: manual accept loop wrapping each stream in the rustls
        // acceptor (axum::serve only takes a plain TcpListener).
        Some(acceptor) => {
            let mut shutdown = std::pin::pin!(shutdown);
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        let (stream, peer) = match accepted {
                            Ok(pair) => pair,
                            Err(e) => {
                                tracing::warn!("accept failed: {e}");
                                continue;
                            }
                        };
                        let acceptor = acceptor.clone();
                        let svc = hyper_util::service::TowerToHyperService::new(
                            router.clone(),
                        );
                        tokio::spawn(async move {
                            let tls_stream = match acceptor.accept(stream).await {
                                Ok(s) => s,
                                Err(e) => {
                                    tracing::debug!("TLS handshake failed from {peer}: {e}");
                                    return;
                                }
                            };
                            if let Err(e) = hyper_util::server::conn::auto::Builder::new(
                                hyper_util::rt::TokioExecutor::new(),
                            )
                            .serve_connection(hyper_util::rt::TokioIo::new(tls_stream), svc)
                            .await
                            {
                                tracing::debug!("TLS connection error: {e}");
                            }
                        });
                    }
                    _ = &mut shutdown => break,
                }
            }
            Ok(())
        }
        None => axum::serve(listener, router)
            .with_graceful_shutdown(shutdown)
            .await
            .context("api server"),
    };
    // The port/pid files describe this process; remove them on the way out
    // so stale files can't mislead automation after the process exits.
    if let Some(path) = port_file {
        remove_port_file(path);
    }
    if let Some(path) = pid_file {
        remove_port_file(path);
    }
    served
}

/// URL for `--open`: the actually-bound address, so an ephemeral
/// `--addr 127.0.0.1:0` port still resolves to what was bound.
fn ui_url(bound: std::net::SocketAddr) -> String {
    format!("http://{bound}/")
}

/// Browser launcher for `--open`: `open` on macOS, `cmd /C start` on
/// Windows, `xdg-open` elsewhere. Detached (no stdio inheritance) and
/// best-effort — a missing opener is logged, never fatal.
fn open_browser(url: &str) {
    let mut cmd = if cfg!(target_os = "macos") {
        let mut c = std::process::Command::new("open");
        c.arg(url);
        c
    } else if cfg!(target_os = "windows") {
        let mut c = std::process::Command::new("cmd");
        c.args(["/C", "start", "", url]);
        c
    } else {
        let mut c = std::process::Command::new("xdg-open");
        c.arg(url);
        c
    };
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    match cmd.spawn() {
        Ok(_) => tracing::info!("opened {url} in the default browser (--open)"),
        Err(e) => tracing::warn!("--open: could not launch a browser ({e}) for {url}"),
    }
}

/// Write the process PID to `--pid-file <path>` (hard error when the path
/// is unwritable, mirroring [`write_port_file`]).
fn write_pid_file(path: &std::path::Path) -> Result<()> {
    std::fs::write(path, std::process::id().to_string())
        .with_context(|| format!("writing pid file {}", path.display()))
}

/// Log line for the actually-bound address. When `--addr` requests port 0,
/// the kernel picks an ephemeral port — the bound one is printed so scripts
/// can discover it from the log stream.
fn bound_addr_message(requested: &str, bound: std::net::SocketAddr) -> String {
    let requested_port = requested
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok());
    if requested_port == Some(0) {
        format!("listening on {bound} (ephemeral port for --addr {requested})")
    } else {
        format!("listening on {bound}")
    }
}

/// Warning for a `--site` directory that can't actually serve the UI:
/// missing, not a directory, or missing its `index.html`. Without this, the
/// misconfiguration is silent — every request to `/` just returns 404.
fn site_dir_warning(site: &std::path::Path) -> Option<String> {
    let build_hint = "build it with ui/build.sh, or omit --site to serve \
                      the embedded page";
    match std::fs::metadata(site) {
        Err(_) => Some(format!(
            "--site {} does not exist — GET / will return 404; {build_hint}",
            site.display()
        )),
        Ok(md) if !md.is_dir() => Some(format!(
            "--site {} is not a directory — GET / will return 404; \
             {build_hint}",
            site.display()
        )),
        Ok(_) if !site.join("index.html").is_file() => Some(format!(
            "--site {} has no index.html — GET / will return 404; \
             {build_hint}",
            site.display()
        )),
        Ok(_) => None,
    }
}

/// Write the bound port (decimal, trailing newline) to `path`, replacing
/// any previous contents. Called right after binding so automation can read
/// the kernel-assigned port without parsing the log stream.
fn write_port_file(path: &std::path::Path, bound: std::net::SocketAddr) -> Result<()> {
    std::fs::write(path, format!("{}\n", bound.port()))
        .with_context(|| format!("writing port file {}", path.display()))
}

/// Remove the port file on shutdown (best-effort): the file describes this
/// process's binding, so a leftover would mislead automation reading a
/// dead process's port. A missing file is fine; any other removal error is
/// only a warning — shutdown must not fail because of cleanup.
fn remove_port_file(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) => tracing::info!("removed port file {}", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("removing port file {}: {e}", path.display()),
    }
}

/// True when a bind address targets loopback only.
fn is_loopback_addr(addr: &str) -> bool {
    let host = addr.rsplit_once(':').map(|(h, _)| h).unwrap_or(addr);
    host == "localhost" || host == "127.0.0.1" || host.starts_with("127.") || host == "::1"
}

/// Startup TCP reachability probe for `serve --probe-engine` — the same
/// host:port connect check `doctor` uses. Returns the probed address on
/// success; best-effort (callers only log the outcome).
fn probe_engine_reachability(
    base_url: &str,
    timeout: std::time::Duration,
) -> Result<std::net::SocketAddr> {
    let addr =
        crate::doctor::host_port_of(base_url).context("cannot parse host:port from base_url")?;
    std::net::TcpStream::connect_timeout(&addr, timeout)
        .with_context(|| format!("engine {addr} unreachable"))?;
    Ok(addr)
}

/// Startup info line for `serve --read-only`: which endpoints stay live, so
/// operators see the mode without guessing. Pure helper (unit-tested).
fn read_only_info_line() -> String {
    "read-only mode (--read-only): /api writes are rejected with 403; \
     enabled read endpoints: GET /health, /runs, /runs/{id}, /notes, /scores, \
     /export, /api/run (status), /api/run/events, /api/config, \
     /api/config/schema, /api/agents, /api/agents/{role}, /api/files/{name}, \
     /api/db/stats, /api/doctor"
        .to_string()
}

/// Loud startup warnings for the exposed-bind misconfiguration combo: a
/// non-loopback bind without a control token (the `/api` control endpoints
/// are unauthenticated), escalated when the workspace also lacks STATE.md /
/// PLAN.md (a fresh workspace on an exposed bind is the easy-misconfiguration
/// case). Pure helper (unit-tested); returns the warning lines to log.
fn exposed_bind_warnings(addr: &str, token_set: bool, workspace: &std::path::Path) -> Vec<String> {
    if is_loopback_addr(addr) || token_set {
        return Vec::new();
    }
    let mut lines = vec![format!(
        "!!! WARNING: serving on non-loopback {addr} WITHOUT a control token — \
         /api control endpoints are unauthenticated !!!"
    )];
    let mut missing = Vec::new();
    for name in ["STATE.md", "PLAN.md"] {
        if !workspace.join(name).is_file() {
            missing.push(name);
        }
    }
    if !missing.is_empty() {
        lines.push(format!(
            "!!! WARNING: workspace {} is missing {} — a fresh workspace on an \
             exposed bind with no token is an easy misconfiguration; set \
             --token-file (or MAD_UI_TOKEN) before exposing this serve !!!",
            workspace.display(),
            missing.join(" and ")
        ));
    }
    lines
}

/// Load a TLS server config from PEM `--tls-cert` / `--tls-key` files:
/// the certificate chain plus one private key (PKCS#8, SEC1, or PKCS#1).
fn load_tls_config(
    cert_path: &std::path::Path,
    key_path: &std::path::Path,
) -> Result<tokio_rustls::TlsAcceptor> {
    let cert_pem = std::fs::read(cert_path)
        .with_context(|| format!("reading --tls-cert {}", cert_path.display()))?;
    let key_pem = std::fs::read(key_path)
        .with_context(|| format!("reading --tls-key {}", key_path.display()))?;
    let certs: Vec<_> = rustls_pemfile::certs(&mut cert_pem.as_slice())
        .map(|r| r.map_err(|e| anyhow::anyhow!("parsing --tls-cert PEM: {e}")))
        .collect::<std::result::Result<_, _>>()?;
    anyhow::ensure!(
        !certs.is_empty(),
        "--tls-cert {} holds no certificates",
        cert_path.display()
    );
    let mut reader = key_pem.as_slice();
    let key = rustls_pemfile::private_key(&mut reader)
        .map_err(|e| anyhow::anyhow!("parsing --tls-key PEM: {e}"))?
        .ok_or_else(|| anyhow::anyhow!("--tls-key {} holds no private key", key_path.display()))?;
    // ring: the pure-Rust provider (no C toolchain needed for the daemon);
    // the deprecation note (no post-quantum) is acceptable for a local
    // control-plane token channel.
    #[allow(deprecated)]
    let config = rustls::ServerConfig::builder_with_provider(std::sync::Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .context("selecting TLS protocol versions")?
    .with_no_client_auth()
    .with_single_cert(certs, key)
    .context("building TLS server config")?;
    Ok(tokio_rustls::TlsAcceptor::from(std::sync::Arc::new(config)))
}

/// `serve --reload-token`: re-read the token file on every SIGHUP and swap
/// the control token in place, so rotation needs no restart. Unix-only (the
/// signal stream has no Windows equivalent); other platforms log once and
/// skip. Best-effort: an unreadable file keeps the previous token.
fn spawn_token_reloader(token_file: Option<&std::path::Path>, state: Arc<ApiState>) {
    #[cfg(unix)]
    {
        let Some(path) = token_file.map(|p| p.to_path_buf()) else {
            tracing::warn!("--reload-token without --token-file: nothing to reload");
            return;
        };
        tokio::spawn(async move {
            let mut hup =
                match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()) {
                    Ok(s) => s,
                    Err(e) => {
                        tracing::warn!("--reload-token: cannot watch SIGHUP ({e:#})");
                        return;
                    }
                };
            loop {
                hup.recv().await;
                match std::fs::read_to_string(&path) {
                    Ok(text) => {
                        let trimmed = text.trim();
                        let next = (!trimmed.is_empty()).then(|| trimmed.to_string());
                        let reloaded = next.is_some();
                        *state.token.write().unwrap() = next;
                        tracing::info!(
                            "control token {} from {} on SIGHUP (--reload-token)",
                            if reloaded { "reloaded" } else { "cleared" },
                            path.display()
                        );
                    }
                    Err(e) => tracing::warn!(
                        "--reload-token: cannot re-read {} (keeping the previous token): {e:#}",
                        path.display()
                    ),
                }
            }
        });
    }
    #[cfg(not(unix))]
    {
        let _ = (token_file, state);
        tracing::warn!("--reload-token is only supported on Unix; ignoring");
    }
}

/// `serve --socket <path>`: serve the router over a Unix domain socket
/// (local-only deployments: no port, filesystem-permission access control).
/// A stale socket file is replaced; the socket is removed on shutdown.
async fn serve_unix_socket(
    path: &std::path::Path,
    state: Arc<ApiState>,
    shutdown_timeout: std::time::Duration,
) -> Result<()> {
    if path.exists() {
        std::fs::remove_file(path)
            .with_context(|| format!("removing stale socket {}", path.display()))?;
    }
    let listener = tokio::net::UnixListener::bind(path)
        .with_context(|| format!("binding unix socket {}", path.display()))?;
    tracing::info!("listening on unix socket {}", path.display());
    let router = router_with_body_limit(state.clone(), None);
    let shutdown_state = state.clone();
    let shutdown = async move {
        let _ = tokio::signal::ctrl_c().await;
        if shutdown_state.runner.stop() {
            tracing::info!(
                "shutdown: draining active run (up to {}s)",
                shutdown_timeout.as_secs()
            );
            if !shutdown_state
                .runner
                .wait_until_idle(shutdown_timeout)
                .await
            {
                tracing::warn!(
                    "shutdown: run still active after {}s — exiting anyway",
                    shutdown_timeout.as_secs()
                );
            }
        }
    };
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = match accepted {
                    Ok(pair) => pair,
                    Err(e) => {
                        tracing::warn!("unix accept failed: {e}");
                        continue;
                    }
                };
                let svc = hyper_util::service::TowerToHyperService::new(router.clone());
                tokio::spawn(async move {
                    if let Err(e) = hyper_util::server::conn::auto::Builder::new(
                        hyper_util::rt::TokioExecutor::new(),
                    )
                    .serve_connection(hyper_util::rt::TokioIo::new(stream), svc)
                    .await
                    {
                        tracing::debug!("unix connection error: {e}");
                    }
                });
            }
            _ = &mut shutdown => break,
        }
    }
    let _ = std::fs::remove_file(path);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_engine_reachability_probes_host_port() {
        // Reachable: a listener on an ephemeral port accepts the connect.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let ok = probe_engine_reachability(
            &format!("http://{addr}/v1"),
            std::time::Duration::from_secs(2),
        );
        assert_eq!(ok.unwrap(), addr);

        // Unreachable: nothing listens on the (released) port.
        drop(l);
        let err = probe_engine_reachability(
            &format!("http://127.0.0.1:{}/v1", addr.port()),
            std::time::Duration::from_secs(2),
        );
        assert!(err.is_err());

        // Unparseable base_url fails fast without a probe.
        assert!(probe_engine_reachability("not-a-url", std::time::Duration::from_secs(2)).is_err());
    }

    #[test]
    fn resolve_probe_engine_timeout_defaults_and_bounds() {
        // No flag → the default engine probe budget.
        assert_eq!(
            resolve_probe_engine_timeout(None).unwrap(),
            crate::doctor::DEFAULT_ENGINE_TIMEOUT
        );
        // Explicit values pass through (1s is the minimum useful budget).
        assert_eq!(
            resolve_probe_engine_timeout(Some(1)).unwrap(),
            std::time::Duration::from_secs(1)
        );
        assert_eq!(
            resolve_probe_engine_timeout(Some(30)).unwrap(),
            std::time::Duration::from_secs(30)
        );
        // The max is accepted; 0 and beyond-the-max are rejected.
        assert!(resolve_probe_engine_timeout(Some(crate::doctor::MAX_ENGINE_TIMEOUT_SECS)).is_ok());
        for bad in [0, crate::doctor::MAX_ENGINE_TIMEOUT_SECS + 1] {
            let err = resolve_probe_engine_timeout(Some(bad))
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("probe-engine-timeout"),
                "error should name the flag: {err}"
            );
        }
    }

    #[test]
    fn resolve_shutdown_timeout_defaults_and_bounds() {
        // No flag → the documented default cap.
        assert_eq!(
            resolve_shutdown_timeout(None).unwrap(),
            std::time::Duration::from_secs(DEFAULT_SHUTDOWN_TIMEOUT_SECS)
        );
        // Explicit values pass through (0 = don't wait at all).
        assert_eq!(
            resolve_shutdown_timeout(Some(0)).unwrap(),
            std::time::Duration::from_secs(0)
        );
        assert_eq!(
            resolve_shutdown_timeout(Some(5)).unwrap(),
            std::time::Duration::from_secs(5)
        );
        // The max is accepted; beyond it the typo is rejected.
        assert!(resolve_shutdown_timeout(Some(MAX_SHUTDOWN_TIMEOUT_SECS)).is_ok());
        let err = resolve_shutdown_timeout(Some(MAX_SHUTDOWN_TIMEOUT_SECS + 1))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("shutdown-timeout"),
            "error should name the flag: {err}"
        );
    }

    #[test]
    fn bound_addr_message_marks_ephemeral_port() {
        let bound: std::net::SocketAddr = "127.0.0.1:43211".parse().unwrap();
        let msg = bound_addr_message("127.0.0.1:0", bound);
        assert!(msg.contains("127.0.0.1:43211"), "{msg}");
        assert!(msg.contains("ephemeral"), "{msg}");

        // An explicit port keeps the plain message.
        let msg = bound_addr_message("127.0.0.1:7878", bound);
        assert_eq!(msg, "listening on 127.0.0.1:43211");
    }

    #[test]
    fn open_url_uses_the_bound_address() {
        let bound: std::net::SocketAddr = "127.0.0.1:43211".parse().unwrap();
        // `--open` targets the bound port, so an ephemeral `--addr :0`
        // still resolves to what was actually bound.
        assert_eq!(ui_url(bound), "http://127.0.0.1:43211/");
    }

    #[test]
    fn write_port_file_records_bound_port() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("port");
        let bound: std::net::SocketAddr = "127.0.0.1:43211".parse().unwrap();
        write_port_file(&path, bound).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "43211\n");
        // Overwrites a stale file rather than appending.
        std::fs::write(&path, "12345\n").unwrap();
        write_port_file(&path, bound).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "43211\n");
        // Unwritable location is a hard error.
        assert!(write_port_file(&dir.path().join("no/such/dir/port"), bound).is_err());
    }

    #[test]
    fn remove_port_file_is_best_effort() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("port");
        std::fs::write(&path, "43211\n").unwrap();
        remove_port_file(&path);
        assert!(!path.exists());
        // A missing file is not an error (best-effort cleanup).
        remove_port_file(&path);
    }

    #[test]
    fn site_dir_warning_flags_unusable_dirs() {
        let dir = tempfile::tempdir().unwrap();

        // Missing directory: warned.
        let missing = dir.path().join("nope");
        let msg = site_dir_warning(&missing).expect("missing dir should warn");
        assert!(msg.contains("does not exist"), "{msg}");
        assert!(msg.contains("ui/build.sh"), "{msg}");

        // A regular file is not a site directory.
        let file = dir.path().join("file.txt");
        std::fs::write(&file, "x").unwrap();
        let msg = site_dir_warning(&file).expect("file should warn");
        assert!(msg.contains("not a directory"), "{msg}");

        // An existing directory without index.html still can't serve `/`.
        let empty = dir.path().join("site");
        std::fs::create_dir(&empty).unwrap();
        let msg = site_dir_warning(&empty).expect("index-less dir should warn");
        assert!(msg.contains("index.html"), "{msg}");

        // A proper site directory is silent.
        std::fs::write(empty.join("index.html"), "<html>").unwrap();
        assert!(site_dir_warning(&empty).is_none());
    }

    #[test]
    fn api_state_constructs() {
        let db = Db::open_memory().unwrap();
        db.insert_run(
            1,
            0,
            "manager",
            None,
            Ok(&crate::types::AgentResult {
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
        let state = ApiState::read_only(db);
        assert!(!state.db.lock().unwrap().all_runs().unwrap().is_empty());
    }

    /// Seed an in-memory db with two runs (one failed, iter 0/1) and two
    /// notes; returns the API state ready for router tests.
    fn seeded_state() -> std::sync::Arc<ApiState> {
        let db = Db::open_memory().unwrap();
        let ok = crate::types::AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_run(2, 1, "developer", Some("strict"), Err("boom"), None)
            .unwrap();
        db.insert_notes(
            1,
            "manager",
            &[crate::types::Note {
                to: "developer".into(),
                body: "do this".into(),
            }],
        )
        .unwrap();
        ApiState::read_only(db)
    }

    /// GET `uri` against the router and return the parsed JSON body.
    async fn get_json(
        state: std::sync::Arc<ApiState>,
        uri: &str,
    ) -> (axum::http::StatusCode, serde_json::Value) {
        use axum::body::Body;
        use tower::ServiceExt;

        let req = axum::http::Request::builder()
            .uri(uri)
            .body(Body::empty())
            .unwrap();
        let res = router(state).oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        (status, serde_json::from_slice(&bytes).unwrap())
    }

    #[tokio::test]
    async fn runs_endpoint_without_params_returns_all() {
        let (status, body) = get_json(seeded_state(), "/runs").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["runs"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn runs_endpoint_filters() {
        let state = seeded_state();
        let (_, body) = get_json(state.clone(), "/runs?role=manager").await;
        let runs = body["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["role"], "manager");

        let (_, body) = get_json(state.clone(), "/runs?failed=true").await;
        let runs = body["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["role"], "developer");

        let (_, body) = get_json(state.clone(), "/runs?iteration=1").await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 1);

        let (_, body) = get_json(seeded_state(), "/runs?role=nobody").await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn runs_endpoint_stats_digest() {
        // `?stats=true` is the per-role digest (CLI `runs --stats --json`
        // parity): most-runs role first, then alphabetical.
        let (_, body) = get_json(seeded_state(), "/runs?stats=true").await;
        let stats = body["stats"].as_array().unwrap();
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0]["role"], "developer");
        assert_eq!(stats[0]["runs"], 1);
        assert_eq!(stats[0]["failed"], 1);
        assert_eq!(stats[1]["role"], "manager");
        assert_eq!(stats[1]["runs"], 1);
        assert_eq!(stats[1]["failed"], 0);

        // The digest honors the other filters and ignores pagination.
        let (_, body) = get_json(seeded_state(), "/runs?stats=true&failed=true").await;
        let stats = body["stats"].as_array().unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0]["role"], "developer");
        let (_, body) = get_json(seeded_state(), "/runs?stats=true&limit=1").await;
        assert_eq!(body["stats"].as_array().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn notes_endpoint_stats_digest() {
        // `?stats=true` is the per-recipient digest (CLI `notes --stats
        // --json` parity): most-noted recipient first.
        let (_, body) = get_json(seeded_state(), "/notes?stats=true").await;
        let stats = body["stats"].as_array().unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0]["to"], "developer");
        assert_eq!(stats[0]["count"], 1);
        assert_eq!(stats[0]["newest_iteration"], 1);

        // The digest honors the other filters and ignores pagination.
        let (_, body) = get_json(seeded_state(), "/notes?stats=true&to=nobody").await;
        assert_eq!(body["stats"].as_array().unwrap().len(), 0);
        let (_, body) = get_json(seeded_state(), "/notes?stats=true&limit=1").await;
        assert_eq!(body["stats"].as_array().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn runs_endpoint_older_than_param() {
        // The seeded runs were recorded just now: `older_than=0` keeps them,
        // a real age bound drops them (CLI `runs --older-than` parity).
        let (_, body) = get_json(seeded_state(), "/runs?older_than=0").await;
        assert!(!body["runs"].as_array().unwrap().is_empty());
        let (_, body) = get_json(seeded_state(), "/runs?older_than=60").await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn runs_endpoint_pagination() {
        let (_, body) = get_json(seeded_state(), "/runs?limit=1").await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 1);
        // offset skips the newest match first
        let (_, body) = get_json(seeded_state(), "/runs?limit=1&offset=1").await;
        let runs = body["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0]["role"], "manager");
    }

    #[tokio::test]
    async fn runs_endpoint_sort_param() {
        // Default order is newest first (db listing order).
        let (_, body) = get_json(seeded_state(), "/runs").await;
        let ids: Vec<i64> = body["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_i64().unwrap())
            .collect();
        assert_eq!(ids, vec![2, 1]);

        // `?sort=role` → alphabetical by role (mirrors `runs --sort role`).
        let (_, body) = get_json(seeded_state(), "/runs?sort=role").await;
        let roles: Vec<&str> = body["runs"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["role"].as_str().unwrap())
            .collect();
        assert_eq!(roles, vec!["developer", "manager"]);

        // Unknown sort slug is rejected with 400, not silently ignored
        // (the rejection body is plain text, so probe the status directly).
        use axum::body::Body;
        use tower::ServiceExt;
        let req = axum::http::Request::builder()
            .uri("/runs?sort=bogus")
            .body(Body::empty())
            .unwrap();
        let res = router(seeded_state()).oneshot(req).await.unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn runs_endpoint_fields_projection() {
        // Only the requested keys survive on each item.
        let (_, body) = get_json(seeded_state(), "/runs?fields=role,id").await;
        let first = &body["runs"][0];
        let mut keys: Vec<&str> = first
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["id", "role"]);
        assert_eq!(first["id"], 2);

        // Unknown fields → 400 with the valid set named in the error.
        let (status, body) = get_json(seeded_state(), "/runs?fields=bogus").await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert!(body["error"].as_str().unwrap().contains("error_kind"));
    }

    #[tokio::test]
    async fn notes_and_scores_sort_and_fields() {
        let state = seeded_state();
        {
            // Seed a second recipient note and two scores.
            let db = state.db.lock().unwrap();
            db.insert_notes(
                2,
                "tester",
                &[crate::types::Note {
                    to: "manager".into(),
                    body: "looks good".into(),
                }],
            )
            .unwrap();
            db.insert_score(1, "manager", 0.9).unwrap();
            db.insert_score(2, "developer", 0.4).unwrap();
        }

        // Notes: default chronological, `?sort=to` alphabetical by recipient.
        let (_, body) = get_json(state.clone(), "/notes").await;
        assert_eq!(body["notes"][0]["to"], "developer");
        let (_, body) = get_json(state.clone(), "/notes?sort=iteration").await;
        assert_eq!(body["notes"][0]["to"], "manager"); // newest iteration first

        // Scores: `?sort=score` highest first, `?sort=iteration` oldest first.
        let (_, body) = get_json(state.clone(), "/scores?sort=score").await;
        let scores = body["scores"].as_array().unwrap();
        assert_eq!(scores[0]["score"], 0.9);
        let (_, body) = get_json(state.clone(), "/scores?sort=iteration").await;
        let scores = body["scores"].as_array().unwrap();
        assert_eq!(scores[0]["iteration"], 1);

        // Fields projection on both endpoints; unknown field → 400.
        let (_, body) = get_json(state.clone(), "/notes?fields=id,body").await;
        let mut keys: Vec<&str> = body["notes"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["body", "id"]);
        let (_, body) = get_json(state.clone(), "/scores?fields=score,role").await;
        let mut keys: Vec<&str> = body["scores"][0]
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        keys.sort();
        assert_eq!(keys, vec!["role", "score"]);
        let (status, _) = get_json(state, "/notes?fields=nope").await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        let (status, _) = get_json(seeded_state(), "/scores?fields=nope").await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn notes_endpoint_filters() {
        let (status, body) = get_json(seeded_state(), "/notes?to=developer").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["notes"].as_array().unwrap().len(), 1);

        let (_, body) = get_json(seeded_state(), "/notes?from=manager").await;
        assert_eq!(body["notes"].as_array().unwrap().len(), 1);

        let (_, body) = get_json(seeded_state(), "/notes?to=tester").await;
        assert_eq!(body["notes"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn index_serves_embedded_ui() {
        use axum::body::Body;
        use tower::ServiceExt;

        let req = axum::http::Request::builder()
            .uri("/")
            .body(Body::empty())
            .unwrap();
        let res = router(seeded_state()).oneshot(req).await.unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        let ctype = res
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(ctype.contains("text/html"), "got {ctype}");
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let html = String::from_utf8_lossy(&bytes);
        assert!(html.contains("MAD-Orchestra"));
        assert!(html.contains("/runs"));
    }

    #[tokio::test]
    async fn runs_and_notes_total_param() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let ok = crate::types::AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        for i in 1..=5 {
            db.insert_run(i, 0, "manager", None, Ok(&ok), None).unwrap();
        }
        for i in 1..=3 {
            db.insert_notes(
                i,
                "manager",
                &[crate::types::Note {
                    to: "developer".into(),
                    body: format!("note {i}"),
                }],
            )
            .unwrap();
        }
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // total ignores limit/offset: the unpaginated match count.
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/runs?limit=2&total=true",
            &[],
            "",
        )
        .await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 2);
        assert_eq!(body["total"], 5);

        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/notes?limit=1&offset=1&total=true",
            &[],
            "",
        )
        .await;
        assert_eq!(body["notes"].as_array().unwrap().len(), 1);
        assert_eq!(body["total"], 3);

        // Without the param, no total field.
        let (_, body, _) = req(state.clone(), axum::http::Method::GET, "/runs", &[], "").await;
        assert!(body.get("total").is_none());
    }

    #[tokio::test]
    async fn export_state_filters_mirror_cli() {
        let db = Db::open_memory().unwrap();
        db.set_state("iteration", "1").unwrap();
        let state = ApiState::read_only(db);
        // `state_only` keeps just the state section + stamps.
        let (_, body) = get_json(state.clone(), "/export?state_only=true").await;
        assert_eq!(body["state"]["iteration"], "1", "{body}");
        assert!(body["runs"].is_null() && body["notes"].is_null(), "{body}");
        assert!(body["schema_version"].is_number(), "{body}");
        // `include_state` adds state without dropping bodies.
        let (_, body) = get_json(state, "/export?include_state=true").await;
        assert_eq!(body["state"]["iteration"], "1", "{body}");
        assert!(body["runs"].is_array(), "{body}");
    }

    #[tokio::test]
    async fn export_endpoint_mirrors_cli_shape() {
        let (status, body) = get_json(seeded_state(), "/export").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["runs"].as_array().unwrap().len(), 2);
        assert_eq!(body["notes"].as_array().unwrap().len(), 1);
        assert!(body["token_totals"].is_array());
        assert_eq!(
            body["schema_version"],
            crate::db::SCHEMA_VERSION,
            "dump ties to its db schema"
        );
        let stamp = body["generated_at"].as_str().expect("generated_at stamp");
        assert_eq!(stamp.len(), 20, "RFC 3339 UTC shape: {stamp}");
        assert!(stamp.contains('T') && stamp.ends_with('Z'), "{stamp}");

        // Role narrowing works like the CLI `export --role`.
        let (_, body) = get_json(seeded_state(), "/export?role=developer").await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 1);
        assert_eq!(body["runs"][0]["role"], "developer");
    }

    #[tokio::test]
    async fn export_until_bounds_iteration_window() {
        // `?until=` caps the dump from the start (iterations 1..=2 seeded).
        let (status, body) = get_json(seeded_state(), "/export?until=1").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let runs = body["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 1, "iteration 1 run only");
        assert_eq!(runs[0]["iteration"], 1);
        assert_eq!(body["notes"].as_array().unwrap().len(), 1);

        // `?since=&until=` bounds a range; an inverted window is a 400.
        let (status, body) = get_json(seeded_state(), "/export?since=1&until=1").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["runs"].as_array().unwrap().len(), 1);
        let (status, body) = get_json(seeded_state(), "/export?since=2&until=1").await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(body["error"], "since must be <= until");
    }

    #[tokio::test]
    async fn export_pretty_param_indents_the_dump() {
        use axum::body::Body;
        use tower::ServiceExt;

        // Default: compact single line (no newlines).
        let req = axum::http::Request::builder()
            .uri("/export")
            .body(Body::empty())
            .unwrap();
        let res = router(seeded_state()).oneshot(req).await.unwrap();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(!text.contains('\n'), "default dump should be compact");

        // `?pretty=true`: indented, still valid JSON of the same content.
        let req = axum::http::Request::builder()
            .uri("/export?pretty=true")
            .body(Body::empty())
            .unwrap();
        let res = router(seeded_state()).oneshot(req).await.unwrap();
        assert_eq!(res.status(), axum::http::StatusCode::OK);
        assert_eq!(
            res.headers()
                .get(axum::http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok()),
            Some("application/json")
        );
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        assert!(text.contains('\n'), "pretty dump should be indented");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["runs"]
                .as_array()
                .unwrap()
                .len(),
            2,
            "pretty dump carries the same content"
        );

        // `?pretty=false` (and absent) stay compact.
        let (_, body) = get_json(seeded_state(), "/export?pretty=false").await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn query_has_token_detects_presence_only() {
        // No query at all.
        assert!(!query_has_token(None));
        // Plain token pair.
        assert!(query_has_token(Some("token=abc")));
        // Among other params.
        assert!(query_has_token(Some("role=manager&token=abc")));
        // Empty value still counts as present.
        assert!(query_has_token(Some("token=")));
        // Look-alike keys do not count.
        assert!(!query_has_token(Some("tokens=abc")));
        assert!(!query_has_token(Some("mytoken=abc")));
        assert!(!query_has_token(Some("role=manager")));
    }

    #[tokio::test]
    async fn export_generated_at_can_be_pinned() {
        // A valid pinned stamp shows up verbatim in two consecutive dumps.
        let (status, body) = get_json(
            seeded_state(),
            "/export?generated_at=2026-01-01T00%3A00%3A00Z",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["generated_at"], "2026-01-01T00:00:00Z");
        let (_, again) = get_json(
            seeded_state(),
            "/export?generated_at=2026-01-01T00%3A00%3A00Z",
        )
        .await;
        assert_eq!(
            again["generated_at"], body["generated_at"],
            "pinned dumps carry the same stamp"
        );

        // An invalid stamp is a 400, never a silently wrong dump.
        let (status, body) = get_json(seeded_state(), "/export?generated_at=nope").await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert!(body["error"].is_string());
    }

    #[tokio::test]
    async fn runs_and_notes_accept_since_param() {
        let (_, body) = get_json(seeded_state(), "/runs?since=2").await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 1);
        assert_eq!(body["runs"][0]["iteration"], 2);
        let (_, body) = get_json(seeded_state(), "/notes?since=2").await;
        assert_eq!(body["notes"].as_array().unwrap().len(), 0);
    }

    /// Pagination smoke test over a large seeded db (1k runs): pages through
    /// `/runs?limit=&offset=` to catch slow-scan regressions.
    #[tokio::test]
    async fn pagination_smoke_over_large_db() {
        let db = Db::open_memory().unwrap();
        let ok = crate::types::AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        for i in 0..1000 {
            db.insert_run(i / 100, 0, "manager", None, Ok(&ok), Some((5, 10)))
                .unwrap();
        }
        let state = ApiState::read_only(db);
        let started = std::time::Instant::now();
        let (_, body) = get_json(state, "/runs?limit=100&offset=900").await;
        let elapsed = started.elapsed();
        let runs = body["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 100);
        assert_eq!(runs[0]["id"], 100, "page is the oldest 100, newest first");
        assert!(
            elapsed.as_secs() < 5,
            "pagination too slow: {elapsed:?} over 1k runs"
        );
    }

    // --- control API tests -----------------------------------------------

    #[tokio::test]
    async fn scores_endpoint_filters() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.insert_score(1, "manager", 0.5).unwrap();
        db.insert_score(2, "developer", 0.9).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/scores?role=manager",
            &[],
            "",
        )
        .await;
        let scores = body["scores"].as_array().unwrap();
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[0]["role"], "manager");

        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/scores?iteration=2",
            &[],
            "",
        )
        .await;
        assert_eq!(body["scores"].as_array().unwrap()[0]["role"], "developer");

        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/scores?limit=1&offset=1",
            &[],
            "",
        )
        .await;
        assert_eq!(body["scores"].as_array().unwrap().len(), 1);

        // ?search= is a case-insensitive role-name substring filter.
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/scores?search=MAN",
            &[],
            "",
        )
        .await;
        let scores = body["scores"].as_array().unwrap();
        assert_eq!(scores.len(), 1);
        assert_eq!(scores[0]["role"], "manager");

        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/scores?search=elop",
            &[],
            "",
        )
        .await;
        assert_eq!(body["scores"].as_array().unwrap().len(), 1);

        // ?stats=true is the per-role digest (CLI `scores --stats --json`
        // parity): most-scored role first, latest/best/average per role.
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/scores?stats=true",
            &[],
            "",
        )
        .await;
        let stats = body["stats"].as_array().unwrap();
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0]["role"], "developer");
        assert_eq!(stats[0]["latest_score"], 0.9);
        assert_eq!(stats[0]["best_score"], 0.9);
        assert_eq!(stats[0]["average_score"], 0.9);
        assert_eq!(stats[0]["count"], 1);
        assert_eq!(stats[1]["role"], "manager");
        assert_eq!(stats[1]["latest_score"], 0.5);
        assert_eq!(stats[1]["count"], 1);

        // The digest honors the other filters (role narrows it to one entry).
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/scores?stats=true&role=manager",
            &[],
            "",
        )
        .await;
        let stats = body["stats"].as_array().unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0]["role"], "manager");
    }

    #[test]
    fn token_matches_is_exact_and_constant_time() {
        assert!(token_matches("secret", "secret"));
        assert!(!token_matches("secret", "secrez"));
        assert!(!token_matches("secret", "secrett")); // length differs
        assert!(!token_matches("secret", ""));
        assert!(token_matches("", ""));
    }

    #[test]
    fn resolve_ui_token_reads_file_trimmed_and_rejects_bad_files() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("ui_token");
        // Trailing newline/whitespace in the file is trimmed.
        std::fs::write(&file, "filetoken\n").unwrap();
        assert_eq!(
            super::resolve_ui_token(Some(&file)).unwrap().as_deref(),
            Some("filetoken")
        );
        // An empty (or whitespace-only) token file is an error, not silent.
        std::fs::write(&file, "  \n").unwrap();
        assert!(super::resolve_ui_token(Some(&file)).is_err());
        // A missing token file is an error too.
        assert!(super::resolve_ui_token(Some(&dir.path().join("nope")))
            .unwrap_err()
            .to_string()
            .contains("reading token file"));
    }

    #[test]
    fn resolve_ui_token_without_file_falls_back_to_env() {
        // No token file: the env var is the only source. (MAD_UI_TOKEN is
        // not set in the test environment; a whitespace-only value counts
        // as unset, mirroring `serve`'s historical behaviour.)
        if std::env::var(ENV_UI_TOKEN).is_ok() {
            return; // tolerate a stray env var rather than fail the test
        }
        assert!(super::resolve_ui_token(None).unwrap().is_none());
    }

    #[tokio::test]
    async fn create_note_lands_on_current_iteration() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.set_state("iteration", "3").unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // Empty body is rejected.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/notes",
            &[],
            r#"{"to":"developer","body":"  "}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);

        // A note lands on the current iteration with the default author.
        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/notes",
            &[],
            r#"{"to":"developer","body":"focus on module X"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::CREATED);
        assert_eq!(body["iteration"], 3);
        assert_eq!(body["from"], "operator");

        // It shows up in the read-only listing.
        let (_, body, _) = req(state.clone(), axum::http::Method::GET, "/notes", &[], "").await;
        let notes = body["notes"].as_array().unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["body"], "focus on module X");
        assert_eq!(notes[0]["from"], "operator");
    }

    #[tokio::test]
    async fn health_reports_version_and_run_state() {
        let state = seeded_state();
        let (status, body, _) =
            req(state.clone(), axum::http::Method::GET, "/health", &[], "").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["status"], "ok");
        assert!(body["version"].as_str().is_some());
        assert_eq!(body["running"], false);
        // No workspace behind the in-memory db, so the size probe is 0.
        assert_eq!(body["db_file_bytes"], 0);
        // The schema stamp rides along for remote db/schema mismatch probes.
        assert_eq!(body["schema_version"], crate::db::SCHEMA_VERSION);
        // Uptime info: the pid is this test process; an in-process state
        // has no serve bind time, so `started_at` stays null.
        assert_eq!(body["pid"], std::process::id() as u64);
        assert!(body["started_at"].is_null());
        // A serve-created state stamps the bind time as RFC 3339 UTC.
        let mut state = state;
        Arc::get_mut(&mut state).expect("sole reference").started_at =
            Some(std::time::SystemTime::now());
        let (_, body, _) = req(state.clone(), axum::http::Method::GET, "/health", &[], "").await;
        let stamp = body["started_at"].as_str().expect("started_at stamp");
        assert!(crate::timestamp::is_rfc3339_utc(stamp), "{stamp}");
    }

    #[tokio::test]
    async fn head_on_listings_is_a_body_less_probe() {
        let state = seeded_state();
        for path in ["/runs", "/notes", "/scores"] {
            let (status, _, body) =
                req(state.clone(), axum::http::Method::HEAD, path, &[], "").await;
            assert_eq!(status, axum::http::StatusCode::OK, "{path}");
            assert!(body.is_empty(), "HEAD {path} carried a body: {body}");
        }
    }

    #[tokio::test]
    async fn reset_requires_confirm_and_wipes_data() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        std::fs::write(dir.path().join("STATE.md"), "stale state").unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let ok = crate::types::AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // Without confirm: refused, data untouched.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/reset",
            &[],
            r#"{"confirm": false}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);

        // With confirm: wiped, STATE.md gone.
        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/reset",
            &[],
            r#"{"confirm": true}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["reset"], true);
        let survivor = Db::open(&dir.path().join("orchestra.db")).unwrap();
        assert!(survivor.all_runs().unwrap().is_empty());
        assert!(!dir.path().join("STATE.md").exists());
    }

    #[tokio::test]
    async fn files_endpoint_serves_plan_and_state_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        std::fs::write(dir.path().join("PLAN.md"), "- [x] manager").unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/files/PLAN.md",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["text"], "- [x] manager");

        // STATE.md does not exist yet.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/files/STATE.md",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);

        // Anything else is refused (no arbitrary file reads).
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/files/orchestra.db",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn export_tokens_only_and_maintain_action() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.insert_run(
            1,
            0,
            "manager",
            None,
            Ok(&crate::types::AgentResult {
                summary: "s".into(),
                next_hint: None,
                notes: vec![],
                score: None,
                skip_next: vec![],
                propose_agent: None,
            }),
            Some((5, 10)),
        )
        .unwrap();
        db.insert_score(1, "manager", 0.5).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // tokens_only drops the bodies, keeps token_totals.
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/export?tokens_only=true",
            &[],
            "",
        )
        .await;
        assert!(body.get("runs").is_none());
        assert!(body["token_totals"].is_array());

        // notes_only keeps just the notes section; runs_only just runs.
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/export?notes_only=true",
            &[],
            "",
        )
        .await;
        assert!(body.get("runs").is_none());
        assert!(body.get("scores").is_none());
        assert!(body["notes"].is_array());
        assert!(body["token_totals"].is_array());

        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/export?runs_only=true",
            &[],
            "",
        )
        .await;
        assert!(body.get("notes").is_none());
        assert!(body.get("scores").is_none());
        assert!(body["runs"].is_array());

        // scores_only keeps just the scores section.
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/export?scores_only=true",
            &[],
            "",
        )
        .await;
        assert!(body.get("runs").is_none());
        assert!(body.get("notes").is_none());
        assert!(body["scores"].is_array());
        assert!(body["token_totals"].is_array());

        // tokens_only wins over the section filters, like the CLI precedence.
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/export?runs_only=true&notes_only=true",
            &[],
            "",
        )
        .await;
        assert!(body.get("runs").is_none());
        assert!(body["notes"].is_array());

        // The maintain bundle runs integrity + vacuum + analyze.
        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/db/maintenance",
            &[],
            r#"{"action":"maintain"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["maintain"], true);
        assert_eq!(body["integrity"], "ok");
        assert_eq!(body["tables"]["runs"], 1);
    }

    #[tokio::test]
    async fn db_stats_and_doctor_endpoints() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        // Empty agents dir: the manager stage warns (unknown role) instead
        // of erroring on a missing agents/ directory.
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.insert_run(
            1,
            0,
            "manager",
            None,
            Ok(&crate::types::AgentResult {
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
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // Stats: file size, pages, table counts.
        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/db/stats",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(body["db_file_bytes"].as_u64().unwrap() > 0);
        assert!(body["page_count"].as_u64().unwrap() >= 1);
        assert_eq!(body["tables"]["runs"], 1);

        // Doctor: JSON check list with counts (config is valid; no agents
        // dir means the manager stage warns, not errors).
        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/doctor",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(body["checks"].as_array().unwrap().len() >= 2);
        assert_eq!(body["problems"], 0);
        assert!(body["warnings"].as_u64().unwrap() >= 1);
    }

    /// Method+body request against the router; returns status, parsed JSON
    /// (or null), and the raw text body.
    async fn req(
        state: Arc<ApiState>,
        method: axum::http::Method,
        uri: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (axum::http::StatusCode, serde_json::Value, String) {
        use axum::body::Body;
        use tower::ServiceExt;

        let mut builder = axum::http::Request::builder()
            .method(method)
            .uri(uri)
            .header("content-type", "application/json");
        for (k, v) in headers {
            builder = builder.header(*k, *v);
        }
        let req = builder.body(Body::from(body.to_string())).unwrap();
        let res = router(state).oneshot(req).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), 1 << 20)
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let json = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        (status, json, text)
    }

    const FAST_TOML: &str = "\
[model]
base_url = \"http://127.0.0.1:1/v1\"
model = \"m\"
[chain]
stages = [\"manager\"]
iterations = 1
";

    /// Wait until the runner is idle again (max `tries` polls).
    async fn wait_idle(state: &Arc<ApiState>, tries: u32) -> serde_json::Value {
        for _ in 0..tries {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            let v = serde_json::to_value(state.runner.status()).unwrap();
            if !v["running"].as_bool().unwrap_or(true) {
                return v;
            }
        }
        panic!("run never finished");
    }

    #[tokio::test]
    async fn run_start_completes_and_reports_summary() {
        let dir = tempfile::tempdir().unwrap();
        // Empty agents/ dir: the stage is skipped as unknown, so the run
        // finishes fast and deterministically.
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/run",
            &[],
            "{}",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::ACCEPTED);
        let final_status = wait_idle(&state, 100).await;
        assert_eq!(final_status["summary"]["stages_skipped"], 1);
        assert_eq!(final_status["summary"]["iterations_run"], 1);
    }

    #[tokio::test]
    async fn run_start_honors_max_iterations_and_stop_on_error() {
        let dir = tempfile::tempdir().unwrap();
        // 2-iteration project; the request caps it to 1.
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 2\n",
        )
        .unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/run",
            &[],
            r#"{"max_iterations": 1, "stop_on_error": true}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::ACCEPTED);
        let final_status = wait_idle(&state, 100).await;
        // The cap was applied: one iteration ran (stage skipped, no agents).
        assert_eq!(final_status["iterations"], 1);
        assert_eq!(final_status["summary"]["iterations_run"], 1);
    }

    #[tokio::test]
    async fn run_stop_idle_conflicts_and_graceful_stop_works() {
        let dir = tempfile::tempdir().unwrap();
        // Engine unreachable with a long retry backoff keeps the run alive
        // long enough to observe 409 + a graceful stop.
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 1\n\
             [retry]\nattempts = 2\ndelay_ms = 800\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "Mgr\n").unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // Stopping an idle runner conflicts.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/run/stop",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT);

        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/run",
            &[],
            "{}",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::ACCEPTED);

        // A second start conflicts while the first runs.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/run",
            &[],
            "{}",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT);

        // Graceful stop is accepted; the run finishes with committed state.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/run/stop",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::ACCEPTED);
        let final_status = wait_idle(&state, 100).await;
        assert!(!final_status["running"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn config_roundtrip_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // GET returns the raw text.
        let (status, _, text) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/config",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(text.contains("[model]"));

        // PUT invalid toml: 400 with a line hint, file untouched.
        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::PUT,
            "/api/config",
            &[],
            "[model]\nmodel = \"m\"\nchain = 5\n",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
        assert!(body["error"].as_str().unwrap().contains("line"));
        let text = std::fs::read_to_string(dir.path().join("project.toml")).unwrap();
        assert_eq!(text, FAST_TOML);

        // PUT valid toml: saved and readable back.
        let new_toml = FAST_TOML.replace("iterations = 1", "iterations = 3");
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::PUT,
            "/api/config",
            &[],
            &new_toml,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("project.toml")).unwrap(),
            new_toml
        );
    }

    #[tokio::test]
    async fn agents_crud_and_name_guard() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });
        // PUT creates the role with description + variant.
        let body = r#"{"description":"Dev writes code.","set_variants":{"strict":"Be strict."}}"#;
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::PUT,
            "/api/agents/dev",
            &[],
            body,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(dir.path().join("agents/dev/AGENT.md").exists());

        // GET lists the role; GET detail returns variant content.
        let (status, listed, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/agents",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(listed["roles"][0]["name"], "dev");
        assert_eq!(listed["roles"][0]["variants"][0], "strict");

        let (_, detail, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/agents/dev",
            &[],
            "",
        )
        .await;
        assert_eq!(detail["variants"]["strict"], "Be strict.");

        // Delete one variant, then the role.
        let (_, _, _) = req(
            state.clone(),
            axum::http::Method::PUT,
            "/api/agents/dev",
            &[],
            r#"{"delete_variants":["strict"]}"#,
        )
        .await;
        assert!(!dir.path().join("agents/dev/variants/strict.md").exists());
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::DELETE,
            "/api/agents/dev",
            &[],
            "",
        )
        .await;
        assert_eq!(body["deleted"], "dev");
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/agents/dev",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);

        // Invalid names (traversal attempts) are rejected.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::PUT,
            "/api/agents/evil%3Brm",
            &[],
            r#"{"description":"x"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn db_maintenance_via_api() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let ok = crate::types::AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_run(9, 0, "manager", None, Ok(&ok), None).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/db/maintenance",
            &[],
            r#"{"action":"vacuum"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["vacuum"], true);

        // `dry_run: true` previews the counts and deletes nothing (parity
        // with the CLI `db prune --dry-run`).
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/db/maintenance",
            &[],
            r#"{"action":"prune","older_than":5,"dry_run":true}"#,
        )
        .await;
        assert_eq!(body["dry_run"], true);
        assert_eq!(body["would_prune"]["runs"], 1);
        assert!(body["pruned"].is_null());
        let survivor = Db::open(&dir.path().join("orchestra.db")).unwrap();
        assert_eq!(survivor.all_runs().unwrap().len(), 2);

        // prune requires older_than; with it, old rows go.
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/db/maintenance",
            &[],
            r#"{"action":"prune"}"#,
        )
        .await;
        assert!(body["error"].as_str().unwrap().contains("older_than"));
        let (_, body, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/db/maintenance",
            &[],
            r#"{"action":"prune","older_than":5}"#,
        )
        .await;
        assert_eq!(body["pruned"]["runs"], 1);
        // Verify through a second connection (the first lives in the state).
        let survivor = Db::open(&dir.path().join("orchestra.db")).unwrap();
        assert_eq!(survivor.all_runs().unwrap().len(), 1);

        // Unknown actions are rejected.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/db/maintenance",
            &[],
            r#"{"action":"drop-tables"}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn token_gates_api_but_not_reads() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Arc::new(std::sync::RwLock::new(Some("secret".into()))),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // /api without the token: 401. Read-only routes stay open.
        let (status, _, _) = req(state.clone(), axum::http::Method::GET, "/api/run", &[], "").await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        let (status, _, _) = req(state.clone(), axum::http::Method::GET, "/runs", &[], "").await;
        assert_eq!(status, axum::http::StatusCode::OK);

        // Wrong token: 401. Right header token: allowed.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/run",
            &[("authorization", "Bearer wrong")],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::UNAUTHORIZED);
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/run",
            &[("authorization", "Bearer secret")],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);

        // EventSource-style query token also works.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/run?token=secret",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn events_replay_buffered_events_after_a_run() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n[chain]\nstages = [\"manager\"]\niterations = 1\n",
        )
        .unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });
        state
            .runner
            .start(
                &dir.path().join("project.toml"),
                crate::runner::RunOptions::default(),
            )
            .unwrap();
        // Let the run finish (stage skipped: no agent dirs).
        for _ in 0..100 {
            if !state.runner.status().running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(!state.runner.status().running);

        // Reconnecting with last_id=0 replays the buffered events, then done.
        let (status, _, text) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/run/events?last_id=0",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(text.contains("event: iteration"), "replay missing: {text}");
        assert!(text.contains("id: 1"), "sequence id missing: {text}");
        assert!(text.contains("event: done"), "{text}");

        // A resume point beyond the buffer replays nothing but still closes.
        let (_, _, text) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/run/events?last_id=9999",
            &[],
            "",
        )
        .await;
        assert!(!text.contains("event: iteration"), "{text}");
        assert!(text.contains("event: done"), "{text}");
    }

    #[tokio::test]
    async fn events_stream_closes_when_idle() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });
        let (status, _, text) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/run/events",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(text.contains("event: done"), "got: {text}");
    }

    #[tokio::test]
    async fn site_root_serves_built_ui_and_blocks_traversal() {
        let site = tempfile::tempdir().unwrap();
        std::fs::write(site.path().join("index.html"), "<title>UI</title>").unwrap();
        std::fs::create_dir_all(site.path().join("pkg")).unwrap();
        std::fs::write(site.path().join("pkg/app.js"), "console.log(1)").unwrap();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: Some(site.path().to_path_buf()),
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });

        // / serves the site index.
        let (status, _, text) = req(state.clone(), axum::http::Method::GET, "/", &[], "").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(text.contains("UI"));

        // Static assets with the right content type.
        let (_, _, text) = req(
            state.clone(),
            axum::http::Method::GET,
            "/pkg/app.js",
            &[],
            "",
        )
        .await;
        assert!(text.contains("console.log"));

        // Traversal and unknown paths are rejected.
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/pkg/..%2F..%2Fetc",
            &[],
            "",
        )
        .await;
        assert!(status.is_client_error(), "got {status}");
        let (status, _, _) = req(state.clone(), axum::http::Method::GET, "/nope.js", &[], "").await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn control_endpoints_need_a_project() {
        let state = seeded_state();
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/run",
            &[],
            "{}",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::NOT_IMPLEMENTED);
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::GET,
            "/api/config",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::NOT_IMPLEMENTED);
    }

    #[test]
    fn write_pid_file_records_pid_and_fails_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("serve.pid");
        super::write_pid_file(&path).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            std::process::id().to_string()
        );
        // Unwritable path is a hard error (mirrors write_port_file).
        assert!(super::write_pid_file(&dir.path().join("no/such/dir/p.pid")).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn world_readable_token_file_warns() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("token");
        std::fs::write(&file, "s3cret\n").unwrap();

        // Owner-only mode: silent.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(super::token_file_mode_warning(&file).is_none());

        // World-readable: warning naming the exact fix.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let msg = super::token_file_mode_warning(&file).expect("world-readable should warn");
        assert!(msg.contains("chmod 600"), "{msg}");

        // Other-readable-only bits also count (group-only is fine).
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o640)).unwrap();
        assert!(super::token_file_mode_warning(&file).is_none());

        // Missing file: best-effort, no warning (the read fails loudly earlier).
        assert!(super::token_file_mode_warning(&dir.path().join("nope")).is_none());
    }

    #[tokio::test]
    async fn invalid_query_param_is_rejected() {
        use axum::body::Body;
        use tower::ServiceExt;

        let req = axum::http::Request::builder()
            .uri("/runs?iteration=abc")
            .body(Body::empty())
            .unwrap();
        let res = router(seeded_state()).oneshot(req).await.unwrap();
        // Rejection bodies are plain text, so only the status is checked.
        assert!(res.status().is_client_error(), "got {}", res.status());
    }

    #[test]
    fn rate_limiter_bounds_the_window_per_key() {
        let limiter = RateLimiter::with_window(2, std::time::Duration::from_secs(60));
        assert!(limiter.permit("t:a"));
        assert!(limiter.permit("t:a"));
        assert!(
            !limiter.permit("t:a"),
            "third request in the window is denied"
        );
        // Keys are independent budgets.
        assert!(limiter.permit("t:b"));
        assert_eq!(limiter.max_per_minute(), 2);
    }

    #[test]
    fn auth_key_prefers_bearer_then_query_then_anon() {
        use axum::http::HeaderMap;
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer secret".parse().unwrap());
        assert_eq!(auth_key(&headers, Some("token=q")), "t:secret");
        let empty = HeaderMap::new();
        assert_eq!(auth_key(&empty, Some("a=b&token=q")), "t:q");
        assert_eq!(auth_key(&empty, None), "anon");
        assert_eq!(auth_key(&empty, Some("a=b")), "anon");
    }

    #[test]
    fn write_methods_are_everything_but_safe_reads() {
        use axum::http::Method;
        assert!(!is_write_method(&Method::GET));
        assert!(!is_write_method(&Method::HEAD));
        assert!(is_write_method(&Method::POST));
        assert!(is_write_method(&Method::PUT));
        assert!(is_write_method(&Method::DELETE));
    }

    #[test]
    fn access_log_line_shapes_the_record() {
        assert_eq!(
            access_log_line("POST", "/api/run", 202, 12),
            "POST /api/run -> 202 12ms"
        );
    }

    #[test]
    fn read_only_info_line_lists_the_read_endpoints() {
        let line = read_only_info_line();
        assert!(line.contains("/runs"));
        assert!(line.contains("/export"));
        assert!(line.contains("/api/db/stats"));
        assert!(line.contains("403"));
    }

    #[test]
    fn exposed_bind_warnings_cover_token_and_fresh_workspace() {
        let dir = tempfile::tempdir().unwrap();
        // Loopback: never warned.
        assert!(exposed_bind_warnings("127.0.0.1:7878", false, dir.path()).is_empty());
        // Token set: no warning even when exposed.
        assert!(exposed_bind_warnings("0.0.0.0:7878", true, dir.path()).is_empty());
        // Exposed, no token, no STATE/PLAN: both warning lines.
        let lines = exposed_bind_warnings("0.0.0.0:7878", false, dir.path());
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(lines[0].contains("WITHOUT a control token"));
        assert!(lines[1].contains("STATE.md") && lines[1].contains("PLAN.md"));
        // Exposed, no token, workspace stamped: only the token warning.
        std::fs::write(dir.path().join("STATE.md"), "# s").unwrap();
        std::fs::write(dir.path().join("PLAN.md"), "# p").unwrap();
        let lines = exposed_bind_warnings("0.0.0.0:7878", false, dir.path());
        assert_eq!(lines.len(), 1, "{lines:?}");
    }

    #[tokio::test]
    async fn read_only_mode_rejects_writes_and_keeps_reads() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: true,
            access_log: false,
            rate_limiter: None,
        });
        // Writes: 403 with the mode named.
        let (status, body, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/reset",
            &[],
            r#"{"confirm":true}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::FORBIDDEN);
        assert!(body["error"].as_str().unwrap().contains("read-only"));
        // Reads stay open (the read endpoints live at the top level).
        let (status, _, _) = req(state.clone(), axum::http::Method::GET, "/runs", &[], "").await;
        assert_eq!(status, axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn rate_limit_answers_429_on_write_burst() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: Some(Arc::new(RateLimiter::new(1))),
        });
        // First write passes the limiter (then 404s/400s on its own merits —
        // the point is it is not a 429).
        let (status, _, _) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/reset",
            &[],
            r#"{"confirm":true}"#,
        )
        .await;
        assert_ne!(status, axum::http::StatusCode::TOO_MANY_REQUESTS);
        // Second write in the same minute: 429 with Retry-After.
        let (status, body, text) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/reset",
            &[],
            r#"{"confirm":true}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::TOO_MANY_REQUESTS, "{text}");
        assert!(body["error"].as_str().unwrap().contains("rate limit"));
        // Reads are never rate-limited.
        let (status, _, _) = req(state.clone(), axum::http::Method::GET, "/runs", &[], "").await;
        assert_eq!(status, axum::http::StatusCode::OK);
    }

    #[tokio::test]
    async fn config_schema_endpoint_describes_project_toml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = ApiState::read_only(db);
        let (status, body, text) = req(
            state,
            axum::http::Method::GET,
            "/api/config/schema",
            &[],
            "",
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{text}");
        let props = body["properties"].as_object().unwrap();
        for key in [
            "model",
            "chain",
            "agents",
            "nodes",
            "context",
            "retry",
            "maintenance",
            "snapshot",
        ] {
            assert!(props.contains_key(key), "schema missing `{key}`: {body}");
        }
        // The new `[model] timeout_secs` shows up in the schema (schemars
        // emits nested types under `$defs` with `$ref` pointers).
        let defs = body["$defs"].as_object().expect("$defs present");
        let model_def = defs
            .values()
            .find(|v| v["properties"].get("timeout_secs").is_some())
            .expect("a def carries timeout_secs");
        assert!(
            model_def["properties"]["timeout_secs"].is_object(),
            "{model_def}"
        );
    }

    #[tokio::test]
    async fn run_dry_run_returns_the_plan_without_starting() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });
        let (status, body, text) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/run",
            &[],
            r#"{"dry_run": true, "max_iterations": 1}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{text}");
        assert_eq!(body["dry_run"], true);
        assert_eq!(body["iterations"], 1);
        assert!(body["plan"]["stages"].is_array());
        // Nothing started: the runner is still idle.
        let (_, status_body, _) = req(state, axum::http::Method::GET, "/api/run", &[], "").await;
        assert_eq!(status_body["running"], false);
    }

    #[tokio::test]
    async fn bulk_variant_import_writes_every_variant() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let agents = dir.path().join("agents").join("manager");
        std::fs::create_dir_all(agents.join("variants")).unwrap();
        std::fs::write(agents.join("AGENT.md"), "# manager").unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let state = Arc::new(ApiState {
            db: Mutex::new(db),
            project: Some(dir.path().join("project.toml")),
            workspace: Some(dir.path().to_path_buf()),
            runner: Runner::default(),
            site: None,
            token: Default::default(),
            cors: None,
            started_at: None,
            read_only: false,
            access_log: false,
            rate_limiter: None,
        });
        let (status, body, text) = req(
            state.clone(),
            axum::http::Method::POST,
            "/api/agents/manager/variants",
            &[],
            r#"{"variants": {"terse": "be brief", "verbose": "be thorough"}}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK, "{text}");
        assert_eq!(body["written"].as_array().unwrap().len(), 2);
        assert_eq!(
            std::fs::read_to_string(agents.join("variants").join("terse.md")).unwrap(),
            "be brief"
        );
        assert_eq!(
            std::fs::read_to_string(agents.join("variants").join("verbose.md")).unwrap(),
            "be thorough"
        );
        // Invalid variant name: 400, nothing written.
        let (status, _, _) = req(
            state,
            axum::http::Method::POST,
            "/api/agents/manager/variants",
            &[],
            r#"{"variants": {"bad/name": "x"}}"#,
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn runs_label_param_filters_exactly() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), FAST_TOML).unwrap();
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let ok = crate::types::AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        let id = db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        db.set_run_label(id, "exp-a").unwrap();
        db.insert_run(1, 1, "developer", None, Ok(&ok), None)
            .unwrap();
        let state = ApiState::read_only(db);
        let (status, body, text) =
            req(state, axum::http::Method::GET, "/runs?label=exp-a", &[], "").await;
        assert_eq!(status, axum::http::StatusCode::OK, "{text}");
        let items = body["runs"].as_array().unwrap();
        assert_eq!(items.len(), 1, "{body}");
        assert_eq!(items[0]["label"], "exp-a");
    }
}
