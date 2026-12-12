//! Minimal read-only Axum API over the project database (architecture:
//! API-first; UI optional). Serves health, runs, and notes.
//!
//! SQLite's `Connection` is not `Sync`, so a mutex serializes the read-only
//! handlers; contention is negligible at this scale.

use std::sync::Mutex;

use anyhow::{Context, Result};
use axum::{extract::Query, extract::State, routing::get, Json, Router};

use crate::db::{Db, NoteFilter, RunFilter};

pub struct ApiState {
    pub db: Mutex<Db>,
}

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
}

pub fn router(state: std::sync::Arc<ApiState>) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/runs", get(runs))
        .route("/notes", get(notes))
        .route("/scores", get(scores))
        .with_state(state)
}

async fn health() -> Json<serde_json::Value> {
    Json(serde_json::json!({ "status": "ok" }))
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
