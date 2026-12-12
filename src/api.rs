//! Minimal read-only Axum API over the project database (architecture:
//! API-first; UI optional). Serves health, runs, and notes.
//!
//! SQLite's `Connection` is not `Sync`, so a mutex serializes the read-only
//! handlers; contention is negligible at this scale.

use std::sync::Mutex;

use anyhow::{Context, Result};
use axum::{extract::State, routing::get, Json, Router};

use crate::db::Db;

pub struct ApiState {
    pub db: Mutex<Db>,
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

async fn runs(State(state): State<std::sync::Arc<ApiState>>) -> Json<serde_json::Value> {
    let runs = state.db.lock().unwrap().all_runs().unwrap_or_default();
    Json(serde_json::json!({
        "runs": runs.iter().map(|r| serde_json::json!({
            "id": r.id, "iteration": r.iteration, "stage": r.stage, "role": r.role,
            "variant": r.variant, "ok": r.ok, "summary": r.summary, "error": r.error,
        })).collect::<Vec<_>>(),
    }))
}

async fn notes(State(state): State<std::sync::Arc<ApiState>>) -> Json<serde_json::Value> {
    let notes = state.db.lock().unwrap().all_notes().unwrap_or_default();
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
}
