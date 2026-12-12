//! Minimal read-only Axum API over the project database (architecture:
//! API-first; UI optional). Serves health, runs, and notes.
//!
//! SQLite's `Connection` is not `Sync`, so a mutex serializes the read-only
//! handlers; contention is negligible at this scale.

use std::sync::Mutex;

use anyhow::{Context, Result};
use axum::{
    extract::Query, extract::State, middleware::Next, response::IntoResponse, routing::get, Json,
    Router,
};

use crate::db::{Db, NoteFilter, RunFilter};

pub struct ApiState {
    pub db: Mutex<Db>,
}

/// Log every API request (method, path, status) via tracing.
async fn log_requests(req: axum::extract::Request, next: Next) -> impl IntoResponse {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let res = next.run(req).await;
    tracing::info!(
        method = %method,
        path = %path,
        status = res.status().as_u16(),
        "api request"
    );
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
    /// Keep only the newest N matches.
    pub limit: Option<usize>,
    /// Skip the newest N matches before `limit` applies (pagination).
    pub offset: Option<usize>,
    /// Cumulative window: runs from this iteration onward.
    pub since: Option<u32>,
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
}

pub fn router(state: std::sync::Arc<ApiState>) -> Router {
    Router::new()
        .route("/", get(index))
        .route("/health", get(health))
        .route("/runs", get(runs))
        .route("/notes", get(notes))
        .route("/scores", get(scores))
        .route("/export", get(export))
        .layer(axum::middleware::from_fn(log_requests))
        .with_state(state)
}

/// The embedded read-only UI (runs timeline, notes, scores).
async fn index() -> axum::response::Html<&'static str> {
    axum::response::Html(UI_HTML)
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
}

/// `GET /export` — mirrors the CLI `export` JSON for remote tooling;
/// optional `?role=`, `?iteration=`, `?since=` narrow the dump.
async fn export(
    State(state): State<std::sync::Arc<ApiState>>,
    Query(q): Query<ExportQuery>,
) -> Json<serde_json::Value> {
    let db = state.db.lock().unwrap();
    let value = if let Some(role) = q.role.as_deref() {
        db.export_json_role(role)
    } else if let Some(iteration) = q.iteration {
        db.export_json_iteration(iteration)
    } else if let Some(since) = q.since {
        db.export_json_since(since)
    } else {
        db.export_json()
    };
    Json(value.unwrap_or_else(|_| serde_json::json!({})))
}

async fn runs(
    State(state): State<std::sync::Arc<ApiState>>,
    Query(q): Query<RunQuery>,
) -> Json<serde_json::Value> {
    let filter = RunFilter {
        role: q.role.as_deref(),
        iteration: q.iteration,
        failed: q.failed,
        limit: q.limit,
        offset: q.offset,
        since: q.since,
        ..Default::default()
    };
    let runs = state
        .db
        .lock()
        .unwrap()
        .query_runs(&filter)
        .unwrap_or_default();
    Json(serde_json::json!({
        "runs": runs.iter().map(|r| serde_json::json!({
            "id": r.id, "iteration": r.iteration, "stage": r.stage, "role": r.role,
            "variant": r.variant, "ok": r.ok, "summary": r.summary, "error": r.error,
        })).collect::<Vec<_>>(),
    }))
}

async fn notes(
    State(state): State<std::sync::Arc<ApiState>>,
    Query(q): Query<NoteQuery>,
) -> Json<serde_json::Value> {
    let filter = NoteFilter {
        to: q.to.as_deref(),
        from: q.from_role.as_deref(),
        iteration: q.iteration,
        limit: q.limit,
        offset: q.offset,
        since: q.since,
    };
    let notes = state
        .db
        .lock()
        .unwrap()
        .query_notes(&filter)
        .unwrap_or_default();
    Json(serde_json::json!({
        "notes": notes.iter().map(|n| serde_json::json!({
            "id": n.id, "iteration": n.iteration, "from": n.from_role,
            "to": n.to_role, "body": n.body,
        })).collect::<Vec<_>>(),
    }))
}

async fn scores(State(state): State<std::sync::Arc<ApiState>>) -> Json<serde_json::Value> {
    let scores = state.db.lock().unwrap().all_scores().unwrap_or_default();
    Json(serde_json::json!({
        "scores": scores.iter().map(|s| serde_json::json!({
            "id": s.id, "iteration": s.iteration, "role": s.role, "score": s.score,
        })).collect::<Vec<_>>(),
    }))
}

/// Bind and serve until the process is signalled.
pub async fn serve(db_path: &std::path::Path, addr: &str) -> Result<()> {
    let db = Db::open(db_path).context("opening db for api")?;
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    let app = router(std::sync::Arc::new(ApiState { db: Mutex::new(db) }));
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await
        .context("api server")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let state = std::sync::Arc::new(ApiState { db: Mutex::new(db) });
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
        std::sync::Arc::new(ApiState { db: Mutex::new(db) })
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
    async fn export_endpoint_mirrors_cli_shape() {
        let (status, body) = get_json(seeded_state(), "/export").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert_eq!(body["runs"].as_array().unwrap().len(), 2);
        assert_eq!(body["notes"].as_array().unwrap().len(), 1);
        assert!(body["token_totals"].is_array());

        // Role narrowing works like the CLI `export --role`.
        let (_, body) = get_json(seeded_state(), "/export?role=developer").await;
        assert_eq!(body["runs"].as_array().unwrap().len(), 1);
        assert_eq!(body["runs"][0]["role"], "developer");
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
        let state = std::sync::Arc::new(ApiState { db: Mutex::new(db) });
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
}
