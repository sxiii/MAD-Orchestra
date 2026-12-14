//! In-process pipeline runner for the API (`serve`): start/stop runs over
//! HTTP while the same process keeps serving the read endpoints. The runner
//! owns its own `Db` connection and pipeline task; the API's connection stays
//! free for queries (WAL allows one writer + many readers).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use serde::Deserialize;

use crate::config::{AgentStore, ProjectConfig};
use crate::db::Db;
use crate::engine::{EngineRegistry, RigEngine};
use crate::pipeline::{ensure_plan_md, EventHub, Pipeline, RunEvent};

/// Options for a controlled run (JSON body of `POST /api/run`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunOptions {
    /// Override the model base URL for this run.
    pub base_url: Option<String>,
    /// Cap the iteration count for this run.
    pub max_iterations: Option<u32>,
    /// Halt on the first failed stage.
    pub stop_on_error: Option<bool>,
    /// Experiment label stamped on every run row of this invocation
    /// (`runs --label` filters on it afterwards).
    pub label: Option<String>,
    /// Resolve and return the run plan without starting (`POST /api/run`
    /// dry-run preview): the handler answers with the resolved plan JSON;
    /// the runner never sees `dry_run: true`.
    #[serde(default)]
    pub dry_run: bool,
}

/// Snapshot of the runner state (`GET /api/run/status` and SSE events).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct RunStatus {
    /// A pipeline run is currently in progress.
    pub running: bool,
    /// A graceful stop was requested (the current stage is finishing).
    pub stop_requested: bool,
    /// Unix seconds when the run started.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_unix: Option<u64>,
    /// Iteration count the run was started with.
    pub iterations: u32,
    /// Final report counts, set when the run finished successfully.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<serde_json::Value>,
    /// Fatal error text when the run task failed (bad config, no engines).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Why [`Runner::start`] refused.
#[derive(Debug)]
pub enum StartError {
    /// Another run is already in progress.
    AlreadyRunning,
    /// `project.toml` could not be loaded or validated.
    Config(anyhow::Error),
    /// The run thread could not be spawned.
    Thread(anyhow::Error),
}

#[derive(Default)]
struct Ctl {
    stop: Option<Arc<AtomicBool>>,
    status: RunStatus,
}

/// Start/stop handle for the pipeline, shared by the API handlers.
#[derive(Clone, Default)]
pub struct Runner {
    ctl: Arc<Mutex<Ctl>>,
    /// Live lifecycle events (the SSE endpoint subscribes instead of
    /// polling the runs table; the hub also buffers for replay).
    events: EventHub,
}

impl Runner {
    /// Current status snapshot.
    pub fn status(&self) -> RunStatus {
        self.ctl.lock().unwrap().status.clone()
    }

    /// Subscribe to live run events (SSE endpoint).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<(u64, RunEvent)> {
        self.events.subscribe()
    }

    /// Buffered events with id > `after` — the SSE replay set.
    pub fn replay_since(&self, after: u64) -> Vec<(u64, RunEvent)> {
        self.events.replay_since(after)
    }

    /// Start a run of `project` unless one is active. Config errors surface
    /// eagerly (callers map them to HTTP 400/409); engine work happens in a
    /// spawned task.
    pub fn start(&self, project: &std::path::Path, opts: RunOptions) -> Result<(), StartError> {
        let mut ctl = self.ctl.lock().unwrap();
        if ctl.status.running {
            return Err(StartError::AlreadyRunning);
        }
        let cfg = ProjectConfig::load(project).map_err(StartError::Config)?;
        let iterations = opts
            .max_iterations
            .unwrap_or(cfg.chain.iterations)
            .min(cfg.chain.iterations);
        let stop = Arc::new(AtomicBool::new(false));
        ctl.stop = Some(stop.clone());
        ctl.status = RunStatus {
            running: true,
            stop_requested: false,
            started_unix: Some(now_unix()),
            iterations,
            summary: None,
            error: None,
        };
        // The pipeline borrows `&Db` across awaits (rusqlite is !Sync), so
        // the run task cannot be `tokio::spawn`ed. Give it a dedicated
        // thread with a current-thread runtime; the control state stays in
        // the shared (Send) mutex.
        let project = project.to_path_buf();
        let task_ctl = self.ctl.clone();
        let events = self.events.clone();
        std::thread::Builder::new()
            .name("mad-run".into())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .context("building run runtime")
                    .unwrap();
                let result = rt.block_on(run_project(&project, &opts, &stop, &events));
                let mut ctl = task_ctl.lock().unwrap();
                ctl.stop = None;
                ctl.status.running = false;
                ctl.status.stop_requested = stop.load(Ordering::Relaxed);
                match result {
                    Ok(report) => ctl.status.summary = Some(report_summary(&report)),
                    Err(e) => ctl.status.error = Some(format!("{e:#}")),
                }
            })
            .context("spawning run thread")
            .map_err(StartError::Thread)?;
        Ok(())
    }

    /// Wait until no run is active (or `timeout` elapses); returns whether
    /// the runner went idle. Used by `serve`'s graceful shutdown.
    pub async fn wait_until_idle(&self, timeout: std::time::Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if !self.status().running {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }

    /// Request a graceful stop (finish the current stage, keep state).
    /// Returns whether a run was active.
    pub fn stop(&self) -> bool {
        let mut ctl = self.ctl.lock().unwrap();
        let flag = ctl.stop.clone();
        match flag {
            Some(flag) => {
                ctl.status.stop_requested = true;
                flag.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }
}

/// Run the project's chain to completion on a dedicated db connection.
async fn run_project(
    project: &std::path::Path,
    opts: &RunOptions,
    stop: &Arc<AtomicBool>,
    events: &EventHub,
) -> Result<crate::pipeline::PipelineReport> {
    let mut cfg = ProjectConfig::load(project)?;
    if let Some(url) = &opts.base_url {
        cfg.model.base_url = url.clone();
    }
    cfg.validate()?;
    let dir = project
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(std::path::Path::new("."));
    let workspace = match &cfg.root {
        Some(root) => dir.join(root),
        None => dir.to_path_buf(),
    };
    let store = AgentStore::load(&workspace.join("agents"), &cfg)?;
    let db = Db::open(&workspace.join("orchestra.db"))?;
    let stages = cfg.chain.stages();
    ensure_plan_md(&workspace, &stages)?;
    let engines = EngineRegistry::<RigEngine>::from_config(&cfg.model, &cfg.nodes)?;
    let iterations = opts
        .max_iterations
        .unwrap_or(cfg.chain.iterations)
        .min(cfg.chain.iterations);
    let mut pipeline = Pipeline::new(
        &db,
        &engines,
        &store,
        &cfg.agents,
        &stages,
        iterations,
        workspace,
        cfg.context.clone(),
        cfg.retry.clone(),
    )
    .with_stop_flag(stop.clone())
    .with_stop_on_error(opts.stop_on_error.unwrap_or(false))
    .with_label(opts.label.clone())
    .with_git_snapshot(cfg.snapshot.git)
    .with_event_tx(events.clone());
    // `[model] timeout_secs`: per-stage engine-call budget from config
    // (the CLI `run --stage-timeout` overrides it for one invocation).
    if let Some(secs) = cfg.model.timeout_secs.filter(|s| *s >= 1) {
        pipeline = pipeline.with_stage_timeout(std::time::Duration::from_secs(secs));
    }
    pipeline.run().await
}

/// JSON summary of a finished run (status endpoint + SSE `done` event).
/// Includes per-stage benchmarks (latency + token usage when reported).
fn report_summary(report: &crate::pipeline::PipelineReport) -> serde_json::Value {
    serde_json::json!({
        "iterations_run": report.iterations_run,
        "stages_ok": report.stages_ok,
        "stages_failed": report.stages_failed,
        "stages_skipped": report.stages_skipped,
        "benchmarks": report.benchmarks,
    })
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn wait_until_idle_returns_for_idle_and_running_runs() {
        let runner = Runner::default();
        // Idle runner: immediate.
        assert!(
            runner
                .wait_until_idle(std::time::Duration::from_millis(50))
                .await
        );
        // A fast run: the wait drains it instead of timing out.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 1\n",
        )
        .unwrap();
        runner
            .start(&dir.path().join("project.toml"), RunOptions::default())
            .unwrap();
        assert!(
            runner
                .wait_until_idle(std::time::Duration::from_secs(10))
                .await
        );
        assert!(!runner.status().running);
    }

    #[tokio::test]
    async fn runner_emits_live_events_and_completes() {
        let dir = tempfile::tempdir().unwrap();
        // Empty agents/ dir: the stage is skipped, the run finishes fast.
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 1\n",
        )
        .unwrap();
        let runner = Runner::default();
        let mut rx = runner.subscribe();
        runner
            .start(&dir.path().join("project.toml"), RunOptions::default())
            .unwrap();
        for _ in 0..200 {
            if !runner.status().running {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(!runner.status().running);
        assert!(runner.status().summary.is_some());
        let mut saw_iteration = false;
        while let Ok((_id, ev)) = rx.try_recv() {
            if matches!(ev, RunEvent::IterationStarted { .. }) {
                saw_iteration = true;
            }
        }
        assert!(saw_iteration, "iteration event was never broadcast");
    }

    #[test]
    fn idle_runner_reports_not_running() {
        let runner = Runner::default();
        let status = runner.status();
        assert!(!status.running);
        assert!(!status.stop_requested);
        assert!(status.summary.is_none());
        // Stopping an idle runner is a no-op.
        assert!(!runner.stop());
    }
}
