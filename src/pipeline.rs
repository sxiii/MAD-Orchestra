//! The deterministic chain scheduler. Runs the configured chain sequentially,
//! resetting context every run (built fresh from the DB each time), persisting
//! results, and maintaining the Git-tracked STATE.md digest.

use std::path::{Path, PathBuf};

use anyhow::Result;
use tracing::{info, warn};

use crate::config::AgentStore;
use crate::context::ContextBuilder;
use crate::db::Db;
use crate::engine::{Completion, Engine};
use crate::types::AgentResult;

/// Notes included per agent prompt (newest-first cap).
const NOTE_LIMIT: usize = 20;
/// State-key prefix for transient per-iteration flags.
const FLAG_PREFIX: &str = "flag.";

/// Report of a full pipeline run.
#[derive(Debug, Default)]
pub struct PipelineReport {
    pub iterations_run: u32,
    pub stages_ok: usize,
    pub stages_failed: usize,
    pub stages_skipped: usize,
}

pub struct Pipeline<'a, E: Engine> {
    db: &'a Db,
    engine: &'a E,
    store: &'a AgentStore,
    stages: &'a [String],
    iterations: u32,
    workspace: PathBuf,
    ctx: ContextBuilder,
}

impl<'a, E: Engine> Pipeline<'a, E> {
    pub fn new(
        db: &'a Db,
        engine: &'a E,
        store: &'a AgentStore,
        stages: &'a [String],
        iterations: u32,
        workspace: PathBuf,
    ) -> Self {
        Self {
            db,
            engine,
            store,
            stages,
            iterations,
            workspace,
            ctx: ContextBuilder::default(),
        }
    }

    /// Run the chain for `iterations` full loops.
    pub async fn run(&mut self) -> Result<PipelineReport> {
        let mut report = PipelineReport::default();
        for iteration in 1..=self.iterations {
            self.db.set_state("iteration", &iteration.to_string())?;
            let skip = self.skip_set(iteration)?;
            self.db.clear_state_keys(FLAG_PREFIX)?;
            info!(iteration, "starting chain iteration");
            for (stage, role) in self.stages.iter().enumerate() {
                if skip.contains(role) {
                    warn!(iteration, role, "stage skipped by flag");
                    report.stages_skipped += 1;
                    continue;
                }
                match self.run_stage(iteration, stage as u32, role).await {
                    Ok(true) => report.stages_ok += 1,
                    Ok(false) => report.stages_failed += 1,
                    Err(e) => {
                        report.stages_failed += 1;
                        warn!(iteration, role, error = %e, "stage crashed");
                    }
                }
            }
            report.iterations_run = iteration;
            self.write_state_md()?;
        }
        Ok(report)
    }

    /// Roles flagged for skipping at this iteration (set by a previous stage
    /// via `skip_next`, stored under `flag.skip`).
    fn skip_set(&self, iteration: u32) -> Result<std::collections::HashSet<String>> {
        Ok(match self.db.get_state("flag.skip")? {
            Some(csv) if iteration > 1 => csv
                .split(',')
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect(),
            _ => Default::default(),
        })
    }

    /// Returns `Ok(true)` when the stage produced a valid result.
    async fn run_stage(&self, iteration: u32, stage: u32, role: &str) -> Result<bool> {
        let (system, user) = self
            .ctx
            .build(self.store, self.db, role, iteration, NOTE_LIMIT)?;
        info!(iteration, role, "running stage");
        let outcome = match self
            .engine
            .complete(Completion {
                system: &system,
                user: &user,
            })
            .await
        {
            Ok(out) => match AgentResult::parse(&out.text) {
                Ok(result) => {
                    let usage = match (out.prompt_tokens, out.completion_tokens) {
                        (Some(p), Some(c)) => Some((p, c)),
                        _ => None,
                    };
                    self.db.insert_run(
                        iteration,
                        stage,
                        role,
                        variant_of(self.store, role),
                        Ok(&result),
                        usage,
                    )?;
                    self.db.insert_notes(iteration, role, &result.notes)?;
                    if let Some(score) = result.score {
                        self.db.insert_score(iteration, role, score)?;
                    }
                    if !result.skip_next.is_empty() {
                        self.db
                            .set_state("flag.skip", &result.skip_next.join(","))?;
                    }
                    true
                }
                Err(e) => {
                    warn!(iteration, role, error = %e, "unparseable agent output");
                    self.db.insert_run(
                        iteration,
                        stage,
                        role,
                        variant_of(self.store, role),
                        Err("bad agent output"),
                        None,
                    )?;
                    false
                }
            },
            Err(e) => {
                warn!(iteration, role, error = %e, "engine error");
                self.db.insert_run(
                    iteration,
                    stage,
                    role,
                    variant_of(self.store, role),
                    Err(&e.to_string()),
                    None,
                )?;
                false
            }
        };
        Ok(outcome)
    }

    /// Write the human-readable STATE.md digest (workspace is Git-tracked).
    fn write_state_md(&self) -> Result<()> {
        let mut text = String::from("# Pipeline state\n\n");
        if let Some(iter) = self.db.get_state("iteration")? {
            text.push_str(&format!("_Last iteration: {iter}_\n\n"));
        }
        for (role, summary) in self.db.latest_state()? {
            text.push_str(&format!("- **{role}**: {summary}\n"));
        }
        std::fs::write(self.workspace.join("STATE.md"), text)?;
        Ok(())
    }
}

fn variant_of<'s>(store: &'s AgentStore, role: &str) -> Option<&'s str> {
    store.get(role).and_then(|a| a.variant.as_deref())
}

/// PLAN.md bootstrap: create a stage checklist if absent (architecture:
/// plans are human-readable and Git-tracked).
pub fn ensure_plan_md(workspace: &Path, stages: &[String]) -> Result<()> {
    let path = workspace.join("PLAN.md");
    if path.exists() {
        return Ok(());
    }
    let mut text = String::from("# Plan\n\nStages (checked when last run succeeded):\n\n");
    for s in stages {
        text.push_str(&format!("- [ ] {s}\n"));
    }
    std::fs::write(path, text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProjectConfig;
    use crate::engine::{FailingEngine, MockEngine};

    struct Fixture {
        dir: std::path::PathBuf,
        store: AgentStore,
    }

    fn fixture() -> Fixture {
        let dir = std::env::temp_dir().join(format!(
            "mad-pipe-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        for role in ["manager", "developer", "verifyer"] {
            std::fs::create_dir_all(dir.join("agents").join(role)).unwrap();
            std::fs::write(
                dir.join("agents").join(role).join("AGENT.md"),
                format!("{role} role."),
            )
            .unwrap();
        }
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager", "developer", "verifyer"]
"#,
        )
        .unwrap();
        let store = AgentStore::load(&dir.join("agents"), &cfg).unwrap();
        Fixture { dir, store }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.dir).ok();
        }
    }

    fn result_json(summary: &str) -> String {
        format!(r#"{{"summary":"{summary}"}}"#)
    }

    #[tokio::test]
    async fn runs_chain_in_order_and_writes_state() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = MockEngine::with_responses(vec![
            result_json("plan set"),
            result_json("code written"),
            result_json("all good"),
        ]);
        let stages = vec![
            "manager".to_string(),
            "developer".to_string(),
            "verifyer".to_string(),
        ];
        let mut p = Pipeline::new(&db, &engine, &f.store, &stages, 1, f.dir.clone());
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_ok, 3);
        assert_eq!(engine.call_count(), 3);
        let state = f.dir.join("STATE.md");
        let text = std::fs::read_to_string(state).unwrap();
        assert!(text.contains("manager"));
        assert!(text.contains("verifyer"));
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn notes_flow_between_stages() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = MockEngine::with_responses(vec![
            r#"{"summary":"plan","notes":[{"to":"developer","body":"focus on module X"}]}"#.into(),
            result_json("done"),
            result_json("ok"),
        ]);
        let stages = vec![
            "manager".to_string(),
            "developer".to_string(),
            "verifyer".to_string(),
        ];
        let mut p = Pipeline::new(&db, &engine, &f.store, &stages, 1, f.dir.clone());
        p.run().await.unwrap();
        let notes = db.notes_for("developer", 1, 10).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].body, "focus on module X");
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn verifyer_skip_flag_applies_next_iteration() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = MockEngine::with_responses(vec![
            result_json("i1 manager"),
            result_json("i1 developer"),
            r#"{"summary":"i1 verify","skip_next":["developer"]}"#.into(),
            // iteration 2: developer skipped -> only manager + verifyer called
            result_json("i2 manager"),
            result_json("i2 verify"),
        ]);
        let stages = vec![
            "manager".to_string(),
            "developer".to_string(),
            "verifyer".to_string(),
        ];
        let mut p = Pipeline::new(&db, &engine, &f.store, &stages, 2, f.dir.clone());
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_skipped, 1);
        assert_eq!(report.stages_ok, 5);
        assert_eq!(engine.call_count(), 5);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn engine_errors_are_recorded_and_chain_continues() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = FailingEngine;
        let stages = vec![
            "manager".to_string(),
            "developer".to_string(),
            "verifyer".to_string(),
        ];
        let mut p = Pipeline::new(&db, &engine, &f.store, &stages, 1, f.dir.clone());
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_failed, 3);
        let runs = db.all_runs().unwrap();
        assert_eq!(runs.len(), 3);
        assert!(runs.iter().all(|r| !r.ok));
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn bad_output_recorded_as_failed() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = MockEngine::with_responses(vec!["not json".into()]);
        let stages = vec!["manager".to_string()];
        let mut p = Pipeline::new(&db, &engine, &f.store, &stages, 1, f.dir.clone());
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_failed, 1);
        let runs = db.all_runs().unwrap();
        assert_eq!(runs[0].error.as_deref(), Some("bad agent output"));
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[test]
    fn plan_md_bootstrap() {
        let dir = std::env::temp_dir().join(format!("mad-plan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        ensure_plan_md(&dir, &["manager".into()]).unwrap();
        let text = std::fs::read_to_string(dir.join("PLAN.md")).unwrap();
        assert!(text.contains("- [ ] manager"));
        // idempotent
        std::fs::write(dir.join("PLAN.md"), "custom").unwrap();
        ensure_plan_md(&dir, &["manager".into()]).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("PLAN.md")).unwrap(),
            "custom"
        );
        std::fs::remove_dir_all(&dir).ok();
    }
}
