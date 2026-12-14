//! One-shot project health summary — the core of `mad-orchestra status`:
//! db row counts, newest runs and per-role scores, the STATE.md iteration
//! stamp, and an optional engine reachability probe, in one snapshot
//! instead of chaining `doctor` + `db stats` + `show`.

use std::collections::BTreeMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::Path;
use std::time::Duration;

use anyhow::Result;
use serde::Serialize;

/// How many of the newest runs the snapshot carries.
pub const LATEST_RUNS: usize = 5;

/// One newest-run entry in [`ProjectStatus`].
#[derive(Debug, Serialize)]
pub struct LatestRun {
    pub id: i64,
    pub iteration: u32,
    pub role: String,
    pub ok: bool,
}

/// Engine reachability probe result (present only when probing is on).
#[derive(Debug, Serialize)]
pub struct EngineStatus {
    /// The `[model] base_url` that was probed.
    pub base_url: String,
    /// `true` when a TCP connection to host:port succeeded in time.
    pub reachable: bool,
}

/// db section of [`ProjectStatus`].
#[derive(Debug, Serialize)]
pub struct DbSummary {
    /// Per-table row counts, in a stable (alphabetical) order.
    pub counts: BTreeMap<&'static str, i64>,
    /// Highest iteration present in the db (0 when empty).
    pub max_iteration: u32,
}

/// Snapshot summary of a project (serde-friendly for `status --json`).
#[derive(Debug, Serialize)]
pub struct ProjectStatus {
    pub db: DbSummary,
    /// The newest [`LATEST_RUNS`] runs, newest first.
    pub latest_runs: Vec<LatestRun>,
    /// Newest score per role, in db order.
    pub latest_scores: Vec<(String, f64)>,
    /// `_Last iteration: N_` stamp of STATE.md, when present/parseable.
    pub state_md_iteration: Option<u32>,
    /// Engine probe result; `None` when probing is disabled or no base_url.
    pub engine: Option<EngineStatus>,
}

/// Build the snapshot from an open db plus optional workspace/config
/// context. `workspace` drives the STATE.md stamp read; `base_url`/
/// `probe_engine` drive the TCP reachability probe.
pub fn build_status(
    db: &crate::Db,
    workspace: Option<&Path>,
    base_url: Option<&str>,
    probe_engine: bool,
) -> Result<ProjectStatus> {
    let counts: BTreeMap<&'static str, i64> = db.table_counts()?.into_iter().collect();
    let max_iteration = db.max_iteration()?;
    let latest_runs = db
        .query_runs(&crate::db::RunFilter {
            limit: Some(LATEST_RUNS),
            ..Default::default()
        })?
        .into_iter()
        .map(|r| LatestRun {
            id: r.id,
            iteration: r.iteration,
            role: r.role,
            ok: r.ok,
        })
        .collect();
    let latest_scores = db.latest_scores()?;
    let state_md_iteration = workspace.and_then(crate::doctor::state_md_iteration);
    let engine = match (probe_engine, base_url) {
        (true, Some(url)) => Some(EngineStatus {
            base_url: url.to_string(),
            reachable: engine_reachable(url, DEFAULT_PROBE_TIMEOUT),
        }),
        _ => None,
    };
    Ok(ProjectStatus {
        db: DbSummary {
            counts,
            max_iteration,
        },
        latest_runs,
        latest_scores,
        state_md_iteration,
        engine,
    })
}

/// Timeout for the reachability probe (a local engine answers instantly;
/// this only bounds the pathological "no route" case).
pub const DEFAULT_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// TCP reachability probe for an OpenAI-style `base_url`: connect to the
/// host:port embedded in it within the timeout. Pure best-effort — any
/// parse/connect failure is `false`, never an error.
pub fn engine_reachable(base_url: &str, timeout: Duration) -> bool {
    let Some(rest) = base_url.split_once("://").map(|(_, r)| r) else {
        return false;
    };
    // Strip any path/query: "host:port/v1" -> "host:port".
    let hostport = rest.split(['/', '?']).next().unwrap_or("");
    #[allow(clippy::let_and_return)]
    let Ok(mut addrs) = hostport.to_socket_addrs() else {
        return false;
    };
    addrs.any(|addr| TcpStream::connect_timeout(&addr, timeout).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::AgentResult;

    fn ok_result(summary: &str) -> AgentResult {
        AgentResult {
            summary: summary.to_string(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        }
    }

    #[test]
    fn build_status_summarizes_db_state_and_scores() {
        let db = crate::Db::open_memory().unwrap();
        let r = ok_result("done");
        db.insert_run(1, 0, "manager", None, Ok(&r), None).unwrap();
        db.insert_run(2, 0, "scorer", None, Err("boom"), None)
            .unwrap();
        db.insert_score(2, "scorer", 0.75).unwrap();

        let status = build_status(&db, None, None, false).unwrap();
        assert_eq!(status.db.counts.get("runs"), Some(&2));
        assert_eq!(status.db.max_iteration, 2);
        // Newest first.
        assert_eq!(status.latest_runs.len(), 2);
        assert_eq!(status.latest_runs[0].role, "scorer");
        assert!(!status.latest_runs[0].ok);
        assert_eq!(status.latest_runs[1].role, "manager");
        assert_eq!(status.latest_scores, vec![("scorer".to_string(), 0.75)]);
        assert_eq!(status.state_md_iteration, None);
        // Probing off (and with no base_url) leaves the engine section out.
        assert!(status.engine.is_none());
    }

    #[test]
    fn build_status_reads_the_state_md_stamp() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("STATE.md"),
            "# State\n\n_Last iteration: 7_\n",
        )
        .unwrap();
        let db = crate::Db::open_memory().unwrap();
        let status = build_status(&db, Some(dir.path()), None, false).unwrap();
        assert_eq!(status.state_md_iteration, Some(7));
    }

    #[test]
    fn engine_probe_survives_garbage_and_dead_addresses() {
        // Garbage URLs are `false`, never panics/errors.
        assert!(!engine_reachable("not a url", Duration::from_millis(50)));
        assert!(!engine_reachable("http:///v1", Duration::from_millis(50)));
        // Port 1 on loopback refuses fast (nothing listens there).
        assert!(!engine_reachable(
            "http://127.0.0.1:1/v1",
            Duration::from_millis(200)
        ));
        // A live listener answers `true`.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert!(engine_reachable(
            &format!("http://127.0.0.1:{port}/v1"),
            Duration::from_secs(1)
        ));
    }
}
