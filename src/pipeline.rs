//! The deterministic chain scheduler. Runs the configured chain sequentially
//! (stage groups run concurrently), resetting context every run (built fresh
//! from the DB each time), persisting results, and maintaining the
//! Git-tracked PLAN.md / STATE.md digests.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;

use anyhow::Result;
use tracing::{info, warn};

use crate::config::{AgentStore, ContextConfig, RetryConfig, Stage};
use crate::context::ContextBuilder;
use crate::db::Db;
use crate::engine::{Completion, Engine, EngineRegistry};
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
    engines: &'a EngineRegistry<E>,
    store: &'a AgentStore,
    selections: &'a std::collections::BTreeMap<String, crate::config::AgentSelection>,
    stages: &'a [Stage],
    iterations: u32,
    workspace: PathBuf,
    ctx: ContextBuilder,
    context_cfg: ContextConfig,
    retry: RetryConfig,
}

impl<'a, E: Engine> Pipeline<'a, E> {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: &'a Db,
        engines: &'a EngineRegistry<E>,
        store: &'a AgentStore,
        selections: &'a std::collections::BTreeMap<String, crate::config::AgentSelection>,
        stages: &'a [Stage],
        iterations: u32,
        workspace: PathBuf,
        context_cfg: ContextConfig,
        retry: RetryConfig,
    ) -> Self {
        Self {
            db,
            engines,
            store,
            selections,
            stages,
            iterations,
            workspace,
            ctx: ContextBuilder::default(),
            context_cfg,
            retry,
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
            for stage in self.stages {
                let roles = stage.roles();
                if let [one] = roles.as_slice() {
                    if self.store.get(one).is_none() {
                        warn!(iteration, role = %one, "unknown agent role, skipping stage");
                        report.stages_skipped += 1;
                        continue;
                    }
                    if skip.contains(one) {
                        warn!(iteration, role = %one, "stage skipped by flag");
                        report.stages_skipped += 1;
                        continue;
                    }
                    match self
                        .run_stage(
                            iteration,
                            roles.iter().enumerate().next().unwrap().0 as u32,
                            one,
                        )
                        .await
                    {
                        Ok(true) => report.stages_ok += 1,
                        Ok(false) => report.stages_failed += 1,
                        Err(e) => {
                            report.stages_failed += 1;
                            warn!(iteration, role = %one, error = %e, "stage crashed");
                        }
                    }
                } else {
                    // Group: run concurrently against a shared context
                    // snapshot. join_all (not JoinSet) keeps the futures on
                    // one task: they borrow &Db, which is single-threaded.
                    let futs = roles.iter().enumerate().filter_map(|(idx, role)| {
                        if self.store.get(role).is_none() {
                            warn!(iteration, role = %role, "unknown agent role, skipping stage");
                            report.stages_skipped += 1;
                            None
                        } else if skip.contains(role) {
                            warn!(iteration, role = %role, "stage skipped by flag");
                            report.stages_skipped += 1;
                            None
                        } else {
                            Some(self.run_stage(iteration, idx as u32, role))
                        }
                    });
                    for result in futures_util::future::join_all(futs).await {
                        match result {
                            Ok(true) => report.stages_ok += 1,
                            Ok(false) => report.stages_failed += 1,
                            Err(e) => {
                                report.stages_failed += 1;
                                warn!(iteration, error = %e, "group stage crashed");
                            }
                        }
                    }
                }
            }
            report.iterations_run = iteration;
            self.write_state_md()?;
            self.write_plan_md()?;
        }
        Ok(report)
    }

    /// Roles flagged for skipping at this iteration (set by a previous stage
    /// via `skip_next`, stored under `flag.skip`).
    fn skip_set(&self, iteration: u32) -> Result<BTreeSet<String>> {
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
        let (system, user) = self.ctx.build(
            self.store,
            self.db,
            &self.context_cfg,
            role,
            iteration,
            NOTE_LIMIT,
        )?;
        let selection = self.storeselection(role);
        let engine = self
            .engines
            .get(selection.and_then(|s| s.node.as_deref()))?;
        info!(iteration, role, "running stage");

        // Retry loop for transient engine failures.
        let mut attempt = 0;
        let last_err = loop {
            attempt += 1;
            match engine
                .complete(Completion {
                    system: &system,
                    user: &user,
                    temperature: selection.and_then(|s| s.temperature),
                    max_tokens: selection.and_then(|s| s.max_tokens),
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
                        if let Some(prop) = &result.propose_agent {
                            self.write_proposal(prop)?;
                        }
                        return Ok(true);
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
                        return Ok(false);
                    }
                },
                Err(e) => {
                    if attempt >= self.retry.attempts.max(1) {
                        break e;
                    }
                    let delay = std::time::Duration::from_millis(
                        self.retry.delay_ms * 2u64.pow(attempt - 1),
                    );
                    warn!(iteration, role, attempt, ?delay, "engine error, retrying");
                    tokio::time::sleep(delay).await;
                }
            }
        };
        warn!(iteration, role, error = %last_err, "engine error");
        self.db.insert_run(
            iteration,
            stage,
            role,
            variant_of(self.store, role),
            Err(&last_err.to_string()),
            None,
        )?;
        Ok(false)
    }

    fn storeselection(&self, role: &str) -> Option<&crate::config::AgentSelection> {
        self.selections.get(role)
    }

    /// Write a role proposal as a draft for human review (never auto-added).
    fn write_proposal(&self, prop: &crate::types::ProposedAgent) -> Result<()> {
        let dir = self.workspace.join("proposals");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.md", prop.name));
        std::fs::write(
            &path,
            format!(
                "# PROPOSED ROLE: {} (draft — review before use)\n\n{}\n\n\
                 To activate: create agents/{}/AGENT.md with this content and \
                 add the role to chain.stages in project.toml.\n",
                prop.name, prop.description, prop.name
            ),
        )?;
        info!(path = %path.display(), "agent proposal written");
        Ok(())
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
        let scores = self.db.latest_scores()?;
        if !scores.is_empty() {
            text.push_str("\n## Latest scores\n\n");
            for (role, score) in scores {
                text.push_str(&format!("- **{role}**: {score:.2}\n"));
            }
        }
        std::fs::write(self.workspace.join("STATE.md"), text)?;
        Ok(())
    }

    /// Tick PLAN.md checkboxes for roles whose latest run succeeded.
    fn write_plan_md(&self) -> Result<()> {
        let path = self.workspace.join("PLAN.md");
        if !path.exists() {
            return Ok(());
        }
        let text = std::fs::read_to_string(&path)?;
        let done: HashSet<String> = self
            .db
            .latest_state()?
            .into_iter()
            .map(|(role, _)| role)
            .collect();
        let mut out = String::with_capacity(text.len());
        for line in text.lines() {
            if let Some(rest) = line.strip_prefix("- [ ] ") {
                if done.contains(rest.trim()) {
                    out.push_str(&line.replace("- [ ] ", "- [x] "));
                } else {
                    out.push_str(line);
                }
            } else {
                out.push_str(line);
            }
            out.push('\n');
        }
        std::fs::write(path, out)?;
        Ok(())
    }
}

fn variant_of<'s>(store: &'s AgentStore, role: &str) -> Option<&'s str> {
    store.get(role).and_then(|a| a.variant.as_deref())
}

/// PLAN.md bootstrap: create a stage checklist if absent (architecture:
/// plans are human-readable and Git-tracked).
pub fn ensure_plan_md(workspace: &std::path::Path, stages: &[Stage]) -> Result<()> {
    let path = workspace.join("PLAN.md");
    if path.exists() {
        return Ok(());
    }
    let mut text = String::from("# Plan\n\nStages (checked when last run succeeded):\n\n");
    for stage in stages {
        for role in stage.roles() {
            text.push_str(&format!("- [ ] {role}\n"));
        }
    }
    std::fs::write(path, text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProjectConfig;
    use crate::engine::{FlakyEngine, MockEngine};

    struct Fixture {
        dir: std::path::PathBuf,
        store: AgentStore,
    }

    fn fixture() -> Fixture {
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "mad-pipe-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos(),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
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

    fn result_json(summary: &str) -> String {
        format!(r#"{{"summary":"{summary}"}}"#)
    }

    fn registry<E: Engine>(e: E) -> EngineRegistry<E> {
        EngineRegistry::new(e, Default::default())
    }

    static EMPTY_SEL: std::sync::OnceLock<
        std::collections::BTreeMap<String, crate::config::AgentSelection>,
    > = std::sync::OnceLock::new();
    fn empty_sel() -> &'static std::collections::BTreeMap<String, crate::config::AgentSelection> {
        EMPTY_SEL.get_or_init(Default::default)
    }

    fn no_retry() -> RetryConfig {
        RetryConfig {
            attempts: 1,
            delay_ms: 1,
        }
    }

    #[tokio::test]
    async fn runs_chain_in_order_and_writes_state() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            result_json("plan set"),
            result_json("code written"),
            result_json("all good"),
        ]));
        let stages = vec![
            Stage::One("manager".into()),
            Stage::One("developer".into()),
            Stage::One("verifyer".into()),
        ];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_ok, 3);
        assert_eq!(engine.local().call_count(), 3);
        let text = std::fs::read_to_string(f.dir.join("STATE.md")).unwrap();
        assert!(text.contains("manager"));
        assert!(text.contains("verifyer"));
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn notes_flow_between_stages() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            r#"{"summary":"plan","notes":[{"to":"developer","body":"focus on module X"}]}"#.into(),
            result_json("done"),
            result_json("ok"),
        ]));
        let stages = vec![
            Stage::One("manager".into()),
            Stage::One("developer".into()),
            Stage::One("verifyer".into()),
        ];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        p.run().await.unwrap();
        let notes = db.notes_for("developer", 1, 10, None).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].body, "focus on module X");
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn verifyer_skip_flag_applies_next_iteration() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            result_json("i1 manager"),
            result_json("i1 developer"),
            r#"{"summary":"i1 verify","skip_next":["developer"]}"#.into(),
            result_json("i2 manager"),
            result_json("i2 verify"),
        ]));
        let stages = vec![
            Stage::One("manager".into()),
            Stage::One("developer".into()),
            Stage::One("verifyer".into()),
        ];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            2,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_skipped, 1);
        assert_eq!(report.stages_ok, 5);
        assert_eq!(engine.local().call_count(), 5);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn engine_errors_retry_then_fail() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        // attempts=2 with a permanently failing engine: 2 calls per stage.
        let engine = registry(crate::engine::FailingEngine);
        let stages = vec![Stage::One("manager".into())];
        let retry = RetryConfig {
            attempts: 2,
            delay_ms: 1,
        };
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            retry,
        );
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_failed, 1);
        let runs = db.all_runs().unwrap();
        assert_eq!(runs.len(), 1);
        assert!(!runs[0].ok);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn flaky_engine_recovers_with_retry() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(FlakyEngine::new(1)); // first call fails
        let stages = vec![Stage::One("manager".into())];
        let retry = RetryConfig {
            attempts: 2,
            delay_ms: 1,
        };
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            retry,
        );
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_ok, 1);
        let runs = db.all_runs().unwrap();
        assert_eq!(runs[0].summary, "recovered");
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn engine_errors_are_recorded_and_chain_continues() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(crate::engine::FailingEngine);
        let stages = vec![
            Stage::One("manager".into()),
            Stage::One("developer".into()),
            Stage::One("verifyer".into()),
        ];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_failed, 3);
        assert_eq!(db.all_runs().unwrap().len(), 3);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn bad_output_recorded_as_failed() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec!["not json".into()]));
        let stages = vec![Stage::One("manager".into())];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_failed, 1);
        assert_eq!(
            db.all_runs().unwrap()[0].error.as_deref(),
            Some("bad agent output")
        );
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn group_stages_run_concurrently() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            result_json("g1"),
            result_json("g2"),
        ]));
        let stages = vec![Stage::Group(vec!["manager".into(), "developer".into()])];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_ok, 2);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn proposal_written_for_review() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            r#"{"summary":"idea","propose_agent":{"name":"security","description":"Hunts vulns."}}"#
                .into(),
        ]));
        let stages = vec![Stage::One("manager".into())];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        p.run().await.unwrap();
        let draft = std::fs::read_to_string(f.dir.join("proposals/security.md")).unwrap();
        assert!(draft.contains("Hunts vulns."));
        assert!(draft.contains("review before use"));
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn plan_checkoff_and_scores_in_state() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        ensure_plan_md(&f.dir, &[Stage::One("manager".into())]).unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            r#"{"summary":"ok","score":0.9}"#.into(),
        ]));
        let stages = vec![Stage::One("manager".into())];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        p.run().await.unwrap();
        let plan = std::fs::read_to_string(f.dir.join("PLAN.md")).unwrap();
        assert!(plan.contains("- [x] manager"));
        let state = std::fs::read_to_string(f.dir.join("STATE.md")).unwrap();
        assert!(state.contains("0.90"));
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn unknown_role_stages_warn_and_are_skipped() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            result_json("plan"),
            result_json("code"),
            result_json("g1"),
            result_json("g2"),
        ]));
        let stages = vec![
            Stage::One("manager".into()),
            Stage::One("ghost".into()),
            Stage::Group(vec!["phantom".into(), "developer".into()]),
        ];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_ok, 2);
        assert_eq!(report.stages_skipped, 2);
        assert_eq!(report.stages_failed, 0);
        // Only the two known roles actually hit the engine.
        assert_eq!(engine.local().call_count(), 2);
        std::fs::remove_dir_all(&f.dir).ok();
    }
}
