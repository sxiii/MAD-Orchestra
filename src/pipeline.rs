//! The deterministic chain scheduler. Runs the configured chain sequentially
//! (stage groups run concurrently), resetting context every run (built fresh
//! from the DB each time), persisting results, and maintaining the
//! Git-tracked PLAN.md / STATE.md digests.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use anyhow::{anyhow, Context, Result};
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

/// Per-stage benchmark row: how long the stage took and (when the engine
/// reported usage) its completion throughput.
#[derive(Debug, Clone, serde::Serialize)]
pub struct StageBench {
    pub iteration: u32,
    pub role: String,
    pub duration_ms: u64,
    pub prompt_tokens: Option<u32>,
    pub completion_tokens: Option<u32>,
}

impl StageBench {
    /// Completion tokens per second, when usage was reported and the stage
    /// took measurable time.
    pub fn tok_per_sec(&self) -> Option<f64> {
        let tokens = self.completion_tokens?;
        if self.duration_ms == 0 {
            return None;
        }
        Some(f64::from(tokens) / (self.duration_ms as f64 / 1000.0))
    }
}

/// Lifecycle event emitted by a running pipeline — the control center's
/// live view consumes these over SSE instead of polling the runs table.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum RunEvent {
    IterationStarted {
        iteration: u32,
    },
    StageStarted {
        iteration: u32,
        role: String,
    },
    StageFinished {
        iteration: u32,
        role: String,
        ok: bool,
        duration_ms: u64,
    },
}

/// How many recent events the replay buffer keeps (SSE reconnect support).
const REPLAY_BUFFER: usize = 512;

/// Event sink: broadcasts lifecycle events live **and** keeps a bounded,
/// sequence-numbered buffer so reconnecting SSE clients (`Last-Event-ID` or
/// `?last_id=`) can replay what they missed.
/// Replay buffer state: next sequence id + the buffered events.
#[derive(Default)]
struct BufferState {
    seq: u64,
    events: std::collections::VecDeque<(u64, RunEvent)>,
}

#[derive(Clone)]
pub struct EventHub {
    tx: tokio::sync::broadcast::Sender<(u64, RunEvent)>,
    buffer: Arc<std::sync::Mutex<BufferState>>,
}

impl Default for EventHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventHub {
    pub fn new() -> Self {
        let (tx, _) = tokio::sync::broadcast::channel(256);
        Self {
            tx,
            buffer: Arc::default(),
        }
    }

    /// Emit an event: assign a sequence id, buffer it for replay, and
    /// broadcast (lagging subscribers are the consumer's problem).
    pub fn emit(&self, event: RunEvent) {
        let mut buf = self.buffer.lock().unwrap();
        buf.seq += 1;
        let id = buf.seq;
        buf.events.push_back((id, event.clone()));
        while buf.events.len() > REPLAY_BUFFER {
            buf.events.pop_front();
        }
        drop(buf);
        let _ = self.tx.send((id, event));
    }

    /// Subscribe to live events (each carries its sequence id).
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<(u64, RunEvent)> {
        self.tx.subscribe()
    }

    /// Buffered events with id > `after`, oldest first — the SSE replay set.
    pub fn replay_since(&self, after: u64) -> Vec<(u64, RunEvent)> {
        self.buffer
            .lock()
            .unwrap()
            .events
            .iter()
            .filter(|(id, _)| *id > after)
            .cloned()
            .collect()
    }
}

/// Report of a full pipeline run.
///
/// Serializes with [`serde_json`] for `run --json-summary <file>` (CI
/// artifacts: iteration count, stage outcomes, per-stage benchmarks).
#[derive(Debug, Default, serde::Serialize)]
pub struct PipelineReport {
    pub iterations_run: u32,
    pub stages_ok: usize,
    pub stages_failed: usize,
    pub stages_skipped: usize,
    /// One row per stage that ran (in execution order).
    pub benchmarks: Vec<StageBench>,
    /// True when the `--max-runtime` wall-clock budget cut the chain short
    /// (committed state is kept either way).
    #[serde(default)]
    pub max_runtime_abort: bool,
}

/// Outcome of a single stage run: validity plus benchmark data.
struct StageOutcome {
    ok: bool,
    bench: StageBench,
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
    /// Set by the SIGINT handler; the pipeline finishes the current stage and
    /// then stops with all committed state intact.
    stop_flag: Option<Arc<AtomicBool>>,
    /// `run --stop-file <path>`: sentinel file — while it exists, the
    /// pipeline stops at the next stage/iteration boundary like SIGINT
    /// (committed state kept). Checked in [`Self::stopped`].
    stop_file: Option<PathBuf>,
    /// Halt the whole pipeline on the first failed stage (debugging aid).
    stop_on_error: bool,
    /// Wall-clock budget (`run --max-runtime`); the chain stops once the
    /// elapsed time exceeds it (current stage finishes, state is kept).
    max_runtime: Option<std::time::Duration>,
    /// Commit PLAN.md/STATE.md to git after each iteration (opt-in).
    git_snapshot: bool,
    /// Live event sink (control center); send failures (no/lagging
    /// subscribers) are ignored.
    event_tx: Option<EventHub>,
    /// `run --dump-prompts <dir>`: write every constructed prompt (system +
    /// user) to a file before sending it to the engine, for debugging prompt
    /// assembly without touching the engine.
    prompt_dump: Option<PathBuf>,
    /// `run --only-iteration <n>`: execute exactly this one iteration (the
    /// chain's skip flags and state anchor still apply to it) instead of the
    /// full `1..=iterations` loop — re-run debugging without rewinding.
    only_iteration: Option<u32>,
    /// `run --stage-timeout <secs>`: per-engine-call wall-clock budget. A
    /// stage that exceeds it is recorded as a failed run (error kind
    /// `timeout`) instead of hanging the whole chain; the timeout is not
    /// retried (a hung engine stays hung).
    stage_timeout: Option<std::time::Duration>,
    /// `run --stop-after-failures <n>`: halt the chain once any single role
    /// has failed `n` consecutive stages (crash-loop guard beyond
    /// `--stop-on-error`, which stops on the very first failure).
    stop_after_failures: Option<usize>,
    /// Consecutive-failure streak per role for [`Self::stop_after_failures`].
    fail_streaks: std::collections::BTreeMap<String, usize>,
    /// `run --label <text>`: experiment tag stamped on every run row of the
    /// invocation (`runs --label` filters on it); `None` leaves runs
    /// unlabeled.
    label: Option<String>,
    /// `run --resume`: continue from the `state` iteration anchor (the last
    /// committed iteration) instead of restarting at 1 — crashed-run recovery
    /// without a full replay. The anchor is read at run start; a missing or
    /// unparseable anchor falls back to a full run.
    resume: bool,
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
            stop_flag: None,
            stop_file: None,
            stop_on_error: false,
            max_runtime: None,
            git_snapshot: false,
            event_tx: None,
            prompt_dump: None,
            only_iteration: None,
            stage_timeout: None,
            stop_after_failures: None,
            fail_streaks: Default::default(),
            label: None,
            resume: false,
        }
    }

    /// Emit lifecycle events to `hub` (control-center live view + replay).
    pub fn with_event_tx(mut self, hub: EventHub) -> Self {
        self.event_tx = Some(hub);
        self
    }

    fn emit(&self, event: RunEvent) {
        if let Some(hub) = &self.event_tx {
            hub.emit(event);
        }
    }

    /// Register the SIGINT stop flag (graceful shutdown: the current stage
    /// finishes, committed state is kept).
    pub fn with_stop_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.stop_flag = Some(flag);
        self
    }

    /// Register the `--stop-file` sentinel: while the file exists, the chain
    /// halts at the next stage/iteration boundary (graceful, like SIGINT).
    pub fn with_stop_file(mut self, path: PathBuf) -> Self {
        self.stop_file = Some(path);
        self
    }

    /// Halt the pipeline on the first failed stage instead of continuing.
    ///
    /// Group semantics: a parallel stage group runs its members to
    /// completion together (`join_all`) — a failing member does **not**
    /// cancel in-flight siblings, and the group's outcomes are all recorded
    /// before the halt takes effect. The chain then stops before the next
    /// stage (or the next iteration); nothing after the failing group runs.
    pub fn with_stop_on_error(mut self, yes: bool) -> Self {
        self.stop_on_error = yes;
        self
    }

    /// Abort the chain once total wall-clock exceeds this budget
    /// (`run --max-runtime`); the current stage finishes and committed
    /// state is kept.
    pub fn with_max_runtime(mut self, budget: std::time::Duration) -> Self {
        self.max_runtime = Some(budget);
        self
    }

    /// `git commit` PLAN.md/STATE.md after each iteration (needs a git repo).
    /// Write each constructed agent prompt to files under `dir` before the
    /// engine call (`run --dump-prompts`).
    pub fn with_prompt_dump(mut self, dir: Option<PathBuf>) -> Self {
        self.prompt_dump = dir;
        self
    }

    /// Execute only iteration `n` (`run --only-iteration`): the loop runs
    /// exactly `n..=n`, keeping the iteration's skip flags and state anchor
    /// semantics; the chain is not rewound or replayed.
    pub fn with_only_iteration(mut self, n: u32) -> Self {
        self.only_iteration = Some(n);
        self
    }

    /// Per-stage wall-clock budget (`run --stage-timeout`): a stage whose
    /// engine call exceeds it fails with a `timeout` error (recorded in the
    /// db like any other stage failure) instead of stalling the chain.
    pub fn with_stage_timeout(mut self, budget: std::time::Duration) -> Self {
        self.stage_timeout = Some(budget);
        self
    }

    /// Halt the chain once any role fails this many consecutive stages
    /// (`run --stop-after-failures`); a success resets that role's streak.
    pub fn with_stop_after_failures(mut self, n: usize) -> Self {
        self.stop_after_failures = Some(n);
        self
    }

    /// Stamp an experiment label on every run row of the invocation
    /// (`run --label`); `runs --label <text>` filters on it afterwards.
    pub fn with_label(mut self, label: Option<String>) -> Self {
        self.label = label.filter(|l| !l.is_empty());
        self
    }

    /// Continue from the `state` iteration anchor instead of iteration 1
    /// (`run --resume`): iterations `anchor+1..=iterations` run; a missing
    /// anchor (fresh db) runs the full chain, and an anchor at or beyond the
    /// resolved chain runs nothing (the chain is already complete).
    pub fn with_resume(mut self, yes: bool) -> Self {
        self.resume = yes;
        self
    }

    pub fn with_git_snapshot(mut self, yes: bool) -> Self {
        self.git_snapshot = yes;
        self
    }

    /// True when a stop was requested (SIGINT handler set the flag, or the
    /// `--stop-file` sentinel exists).
    fn stopped(&self) -> bool {
        self.stop_flag
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Relaxed))
            || self
                .stop_file
                .as_ref()
                .is_some_and(|p| p.try_exists().unwrap_or(false))
    }

    /// True when the `--max-runtime` wall-clock budget is exhausted.
    fn over_max_runtime(&self, started: Instant) -> bool {
        self.max_runtime.is_some_and(|b| started.elapsed() >= b)
    }

    /// Run the chain for `iterations` full loops.
    pub async fn run(&mut self) -> Result<PipelineReport> {
        let mut report = PipelineReport::default();
        let started = Instant::now();
        // `--only-iteration <n>` collapses the loop to the single iteration
        // `n` (debugging aid); `--resume` continues from the `state` anchor
        // (the last committed iteration) instead of replaying from 1;
        // otherwise the full `1..=iterations` chain.
        let chain = match (self.only_iteration, self.resume) {
            (Some(n), _) => n..=n,
            (None, true) => {
                let anchor = self
                    .db
                    .get_state("iteration")
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse::<u32>().ok());
                match anchor {
                    Some(a) if a >= self.iterations => {
                        warn!(
                            anchor = a,
                            iterations = self.iterations,
                            "resume anchor is at or beyond the resolved chain — nothing to run"
                        );
                        // `a+1 > iterations` makes the range empty.
                        (a + 1)..=self.iterations
                    }
                    Some(a) => (a + 1)..=self.iterations,
                    None => {
                        info!("resume: no iteration anchor in state — running the full chain");
                        1..=self.iterations
                    }
                }
            }
            (None, false) => 1..=self.iterations,
        };
        'outer: for iteration in chain {
            if self.stopped() {
                warn!(iteration, "stop requested; keeping committed state");
                break;
            }
            if self.over_max_runtime(started) {
                warn!(
                    iteration,
                    "max-runtime budget exceeded; keeping committed state"
                );
                report.max_runtime_abort = true;
                break;
            }
            self.db.set_state("iteration", &iteration.to_string())?;
            let skip = self.skip_set(iteration)?;
            self.db.clear_state_keys(FLAG_PREFIX)?;
            info!(iteration, "starting chain iteration");
            self.emit(RunEvent::IterationStarted { iteration });
            for stage in self.stages {
                if self.stopped() {
                    warn!(iteration, "stop requested after current stage");
                    break 'outer;
                }
                if self.over_max_runtime(started) {
                    warn!(iteration, "max-runtime budget exceeded after current stage");
                    report.max_runtime_abort = true;
                    break 'outer;
                }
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
                    self.emit(RunEvent::StageStarted {
                        iteration,
                        role: one.clone(),
                    });
                    match self
                        .run_stage(
                            iteration,
                            roles.iter().enumerate().next().unwrap().0 as u32,
                            one,
                        )
                        .await
                    {
                        Ok(out) => {
                            self.emit(RunEvent::StageFinished {
                                iteration,
                                role: one.clone(),
                                ok: out.ok,
                                duration_ms: out.bench.duration_ms,
                            });
                            report.benchmarks.push(out.bench);
                            if out.ok {
                                report.stages_ok += 1;
                            } else {
                                report.stages_failed += 1;
                                if self.stop_on_error {
                                    warn!(iteration, role = %one, "stage failed, stopping (--stop-on-error)");
                                    break 'outer;
                                }
                            }
                            if self.note_stage_outcome(one, out.ok) {
                                warn!(iteration, role = %one, "stage failed repeatedly, stopping (--stop-after-failures)");
                                break 'outer;
                            }
                        }
                        Err(e) => {
                            report.stages_failed += 1;
                            warn!(iteration, role = %one, error = %e, "stage crashed");
                            if self.stop_on_error {
                                break 'outer;
                            }
                            if self.note_stage_outcome(one, false) {
                                warn!(iteration, role = %one, "stage crashed repeatedly, stopping (--stop-after-failures)");
                                break 'outer;
                            }
                        }
                    }
                } else {
                    // Group: run concurrently against a shared context
                    // snapshot. join_all (not JoinSet) keeps the futures on
                    // one task: they borrow &Db, which is single-threaded.
                    let mut started_roles: Vec<String> = Vec::new();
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
                            self.emit(RunEvent::StageStarted {
                                iteration,
                                role: role.clone(),
                            });
                            started_roles.push(role.clone());
                            Some(self.run_stage(iteration, idx as u32, role))
                        }
                    });
                    // Materialize before moving `started_roles` (the lazy
                    // filter_map borrows it while the futures run).
                    let results = futures_util::future::join_all(futs).await;
                    let mut failed_here = false;
                    let mut halted_here = false;
                    for (role, result) in started_roles.into_iter().zip(results) {
                        let ok = match &result {
                            Ok(out) => out.ok,
                            Err(_) => false,
                        };
                        match result {
                            Ok(out) => {
                                self.emit(RunEvent::StageFinished {
                                    iteration,
                                    role: role.clone(),
                                    ok: out.ok,
                                    duration_ms: out.bench.duration_ms,
                                });
                                report.benchmarks.push(out.bench);
                                if out.ok {
                                    report.stages_ok += 1;
                                } else {
                                    report.stages_failed += 1;
                                    failed_here = true;
                                }
                            }
                            Err(e) => {
                                report.stages_failed += 1;
                                failed_here = true;
                                warn!(iteration, error = %e, "group stage crashed");
                            }
                        }
                        if self.note_stage_outcome(&role, ok) {
                            warn!(iteration, role = %role, "stage failed repeatedly, stopping (--stop-after-failures)");
                            halted_here = true;
                        }
                    }
                    if halted_here {
                        break 'outer;
                    }
                    if failed_here && self.stop_on_error {
                        warn!(iteration, "group stage failed, stopping (--stop-on-error)");
                        break 'outer;
                    }
                }
            }
            // Count completed iterations (not the iteration number) so
            // `--only-iteration <n>` reports 1, not n.
            report.iterations_run += 1;
            self.write_state_md()?;
            self.write_plan_md()?;
            if self.git_snapshot {
                self.git_snapshot_commit(iteration)?;
            }
        }
        Ok(report)
    }

    /// Commit PLAN.md/STATE.md as an iteration snapshot (opt-in; a non-repo
    /// workspace or an empty diff is not an error).
    fn git_snapshot_commit(&self, iteration: u32) -> Result<()> {
        if !self.workspace.join(".git").exists() {
            return Ok(());
        }
        // Snapshot only the files that exist (PLAN.md is optional).
        let files: Vec<&str> = ["PLAN.md", "STATE.md"]
            .into_iter()
            .filter(|f| self.workspace.join(f).exists())
            .collect();
        if files.is_empty() {
            return Ok(());
        }
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.workspace)
            .arg("add")
            .args(&files)
            .output()
            .context("git add for iteration snapshot")?;
        if !out.status.success() {
            warn!(iteration, "git add failed for snapshot");
            return Ok(());
        }
        let commit = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.workspace)
            .args([
                "-c",
                "user.name=mad-orchestra",
                "-c",
                "user.email=mad-orchestra@localhost",
                "commit",
                "--quiet",
                "-m",
                &format!("iteration {iteration} snapshot"),
            ])
            .output()
            .context("git commit for iteration snapshot")?;
        if !commit.status.success() {
            // Nothing changed (or git missing) — snapshots are best-effort.
            tracing::debug!(
                iteration,
                "iteration snapshot commit skipped (nothing to commit?)"
            );
        } else {
            info!(iteration, "iteration snapshot committed");
        }
        Ok(())
    }

    /// Track one stage outcome for the `--stop-after-failures` guard: a
    /// success resets the role's streak, a failure extends it. Returns
    /// `true` when the streak reached the configured limit and the chain
    /// should halt (a crash-loop guard: one role failing repeatedly stops
    /// the run instead of burning iterations).
    fn note_stage_outcome(&mut self, role: &str, ok: bool) -> bool {
        let Some(limit) = self.stop_after_failures else {
            return false;
        };
        let streak = self.fail_streaks.entry(role.to_string()).or_default();
        if ok {
            *streak = 0;
            return false;
        }
        *streak += 1;
        if *streak >= limit {
            warn!(
                role,
                streak = *streak,
                limit,
                "consecutive stage failures reached limit"
            );
            return true;
        }
        false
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

    /// Write the constructed system/user prompts for one stage to
    /// `<dir>/it<NNN>_st<NN>_<role>.{system,user}.txt` (`--dump-prompts`).
    /// The directory is created on demand; write failures are fatal so a
    /// bad path surfaces immediately instead of silently losing dumps.
    fn dump_prompt(
        &self,
        dir: &Path,
        iteration: u32,
        stage: u32,
        role: &str,
        system: &str,
        user: &str,
    ) -> Result<()> {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("creating prompt dump dir {}", dir.display()))?;
        let stem = dir.join(format!("it{iteration:03}_st{stage:02}_{role}"));
        std::fs::write(stem.with_extension("system.txt"), system)
            .with_context(|| format!("writing {}", stem.display()))?;
        std::fs::write(stem.with_extension("user.txt"), user)
            .with_context(|| format!("writing {}.user.txt", stem.display()))?;
        tracing::debug!(iteration, role, "prompt dumped to {}", dir.display());
        Ok(())
    }

    /// Runs the stage (with retries) and returns its validity plus benchmark
    /// data (wall time + engine-reported token usage, when available).
    async fn run_stage(&self, iteration: u32, stage: u32, role: &str) -> Result<StageOutcome> {
        let (system, user) = self.ctx.build(
            self.store,
            self.db,
            &self.context_cfg,
            role,
            iteration,
            NOTE_LIMIT,
        )?;
        if let Some(dir) = &self.prompt_dump {
            self.dump_prompt(dir, iteration, stage, role, &system, &user)?;
        }
        let selection = self.storeselection(role);
        let engine = self
            .engines
            .get(selection.and_then(|s| s.node.as_deref()))?;
        info!(iteration, role, "running stage");
        let started = Instant::now();
        let bench = |usage: Option<(u32, u32)>| StageBench {
            iteration,
            role: role.to_string(),
            duration_ms: started.elapsed().as_millis() as u64,
            prompt_tokens: usage.map(|u| u.0),
            completion_tokens: usage.map(|u| u.1),
        };

        // Retry loop for transient engine failures.
        let mut attempt = 0;
        let last_err = loop {
            attempt += 1;
            let call = engine.complete(Completion {
                system: &system,
                user: &user,
                temperature: selection.and_then(|s| s.temperature),
                max_tokens: selection.and_then(|s| s.max_tokens),
            });
            // `--stage-timeout`: bound each engine call so one hung agent
            // cannot stall the whole chain. The timeout is recorded as a
            // failure (error kind `timeout`) and is *not* retried — a hung
            // engine stays hung.
            let result = match self.stage_timeout {
                Some(budget) => match tokio::time::timeout(budget, call).await {
                    Ok(res) => res,
                    Err(_) => {
                        break anyhow!(
                            "stage timed out after {}s (--stage-timeout)",
                            budget.as_secs()
                        )
                    }
                },
                None => call.await,
            };
            match result {
                Ok(out) => match AgentResult::parse(&out.text) {
                    Ok(result) => {
                        let usage = match (out.prompt_tokens, out.completion_tokens) {
                            (Some(p), Some(c)) => Some((p, c)),
                            _ => None,
                        };
                        let run_id = self.db.insert_run(
                            iteration,
                            stage,
                            role,
                            variant_of(self.store, role),
                            Ok(&result),
                            usage,
                        )?;
                        self.stamp_run_label(run_id)?;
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
                        return Ok(StageOutcome {
                            ok: true,
                            bench: bench(usage),
                        });
                    }
                    Err(e) => {
                        warn!(iteration, role, error = %e, "unparseable agent output");
                        let run_id = self.db.insert_run(
                            iteration,
                            stage,
                            role,
                            variant_of(self.store, role),
                            Err("bad agent output"),
                            None,
                        )?;
                        self.stamp_run_label(run_id)?;
                        return Ok(StageOutcome {
                            ok: false,
                            bench: bench(None),
                        });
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
        let run_id = self.db.insert_run(
            iteration,
            stage,
            role,
            variant_of(self.store, role),
            Err(&last_err.to_string()),
            None,
        )?;
        self.stamp_run_label(run_id)?;
        Ok(StageOutcome {
            ok: false,
            bench: bench(None),
        })
    }

    fn storeselection(&self, role: &str) -> Option<&crate::config::AgentSelection> {
        self.selections.get(role)
    }

    /// Stamp the invocation's `--label` on a freshly inserted run row (a
    /// no-op when the run is unlabeled).
    fn stamp_run_label(&self, run_id: i64) -> Result<()> {
        if let Some(label) = &self.label {
            self.db.set_run_label(run_id, label)?;
        }
        Ok(())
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
    use crate::engine::{CompletionOut, FlakyEngine, MockEngine};
    use std::future::Future;
    use std::pin::Pin;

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
    async fn stop_on_error_halts_after_first_failure() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(crate::engine::FailingEngine);
        let stages = vec![Stage::One("manager".into()), Stage::One("developer".into())];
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
        )
        .with_stop_on_error(true);
        let report = p.run().await.unwrap();
        // Manager fails; developer never runs (a run would have been
        // recorded for it by the failing engine).
        assert_eq!(report.stages_failed, 1);
        assert_eq!(db.all_runs().unwrap().len(), 1);
        assert_eq!(report.iterations_run, 0);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn only_iteration_runs_just_that_iteration() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::default());
        let stages = vec![Stage::One("manager".into())];
        // A 3-iteration chain collapsed to iteration 2 only: one stage runs,
        // the run row and the state anchor land on iteration 2, and the
        // report counts a single iteration (not 2).
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            3,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        )
        .with_only_iteration(2);
        let report = p.run().await.unwrap();
        assert_eq!(report.iterations_run, 1);
        assert_eq!(report.stages_ok, 1);
        assert_eq!(engine.local().call_count(), 1);
        let runs = db.all_runs().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].iteration, 2);
        assert_eq!(db.state_iteration().unwrap(), Some(2));
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn max_runtime_budget_aborts_chain() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::default());
        let stages = vec![Stage::One("manager".into())];
        // A zero budget is already exceeded before the first stage: the
        // chain aborts without touching the engine, keeping state intact.
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            3,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        )
        .with_max_runtime(std::time::Duration::ZERO);
        let report = p.run().await.unwrap();
        assert!(report.max_runtime_abort);
        assert_eq!(report.iterations_run, 0);
        assert_eq!(engine.local().call_count(), 0);
        // A generous budget never aborts: the full chain runs to completion.
        let engine2 = registry(MockEngine::default());
        let mut p2 = Pipeline::new(
            &db,
            &engine2,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        )
        .with_max_runtime(std::time::Duration::from_secs(3600));
        let report2 = p2.run().await.unwrap();
        assert!(!report2.max_runtime_abort);
        assert_eq!(report2.stages_ok, 1);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn stage_timeout_fails_slow_stage_without_retry() {
        use crate::engine::SlowEngine;
        let f = fixture();
        let db = Db::open_memory().unwrap();
        // The engine takes 10s per call; the 1ms stage budget must cut it
        // short — recorded as a timeout failure, chain keeps going.
        let engine = registry(SlowEngine::new(std::time::Duration::from_secs(10)));
        let stages = vec![Stage::One("manager".into())];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            2,
            f.dir.clone(),
            ContextConfig::default(),
            // Generous retries: the timeout must NOT consume them.
            RetryConfig {
                attempts: 5,
                delay_ms: 1,
            },
        )
        .with_stage_timeout(std::time::Duration::from_millis(1));
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_failed, 2, "both iterations timed out");
        assert_eq!(report.stages_ok, 0);
        // Exactly one engine call per stage: the timeout is not retried.
        assert_eq!(engine.local().call_count(), 2);
        // The failure is recorded with a timeout error kind.
        let runs = db.all_runs().unwrap();
        assert_eq!(runs.len(), 2);
        for r in &runs {
            assert!(!r.ok);
            assert_eq!(
                crate::db::run_error_kind(r.ok, r.error.as_deref()),
                Some("timeout"),
                "{r:?}"
            );
        }
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn stop_after_failures_halts_on_repeated_role_failures() {
        use crate::engine::FailingEngine;
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(FailingEngine);
        let stages = vec![Stage::One("manager".into())];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            5,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        )
        .with_stop_after_failures(2);
        let report = p.run().await.unwrap();
        // Iteration 1 completes (failure recorded but under the limit);
        // iteration 2 fails twice in a row for `manager` -> halt.
        assert_eq!(report.iterations_run, 1);
        assert_eq!(report.stages_failed, 2);
        // Without the guard the full 5-iteration chain would run.
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn stop_after_failures_resets_streak_on_success() {
        use crate::engine::FlakyEngine;
        let f = fixture();
        let db = Db::open_memory().unwrap();
        // One early failure, then successes: the streak resets, so the
        // whole 3-iteration chain runs to completion.
        let engine = registry(FlakyEngine::new(1));
        let stages = vec![Stage::One("manager".into())];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            3,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        )
        .with_stop_after_failures(3);
        let report = p.run().await.unwrap();
        assert_eq!(report.iterations_run, 3, "streak reset on success");
        assert_eq!(report.stages_failed, 1);
        assert_eq!(report.stages_ok, 2);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn prompt_dump_writes_system_and_user_files() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::default());
        let stages = vec![Stage::One("manager".into())];
        let dump_dir = f.dir.join("prompts");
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
        )
        .with_prompt_dump(Some(dump_dir.clone()));
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_ok, 1);
        // Both prompt halves landed on disk, keyed by iteration/stage/role.
        let system = std::fs::read_to_string(dump_dir.join("it001_st00_manager.system.txt"));
        let user = std::fs::read_to_string(dump_dir.join("it001_st00_manager.user.txt"));
        assert!(system.is_ok(), "system prompt dump missing: {system:?}");
        assert!(!user.unwrap().is_empty(), "user prompt dump is empty");
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn stop_flag_finishes_current_stage_then_stops() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let engine = registry(crate::engine::StoppingEngine::new(flag.clone()));
        let stages = vec![Stage::One("manager".into())];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            3,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        )
        .with_stop_flag(flag);
        let report = p.run().await.unwrap();
        // First stage completed and committed; the flag stopped iteration 2.
        assert_eq!(report.stages_ok, 1);
        assert_eq!(report.iterations_run, 1);
        assert_eq!(engine.local().call_count(), 1);
        // Committed state survived the graceful stop.
        assert_eq!(db.all_runs().unwrap().len(), 1);
        assert!(f.dir.join("STATE.md").exists());
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn stop_file_halts_at_the_next_boundary() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        // The sentinel already exists: the chain stops at the first
        // iteration boundary, before any stage runs (graceful, like SIGINT).
        let stop_file = f.dir.join("STOP");
        std::fs::write(&stop_file, "").unwrap();
        let engine = registry(MockEngine::with_responses(vec![result_json("a")]));
        let stages = vec![Stage::One("manager".into())];
        let mut p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            3,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        )
        .with_stop_file(stop_file.clone());
        let report = p.run().await.unwrap();
        assert_eq!(report.stages_ok, 0);
        assert_eq!(report.iterations_run, 0);
        assert_eq!(engine.local().call_count(), 0);
        assert!(db.all_runs().unwrap().is_empty());
        // Removing the sentinel would let the next invocation proceed.
        std::fs::remove_file(&stop_file).unwrap();
        assert!(!stop_file.exists());
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn benchmarks_record_per_stage_timing() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            result_json("a"),
            result_json("b"),
        ]));
        let stages = vec![Stage::One("manager".into()), Stage::One("developer".into())];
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
        assert_eq!(report.benchmarks.len(), 2);
        assert_eq!(report.benchmarks[0].role, "manager");
        assert_eq!(report.benchmarks[0].iteration, 1);
        // MockEngine reports no usage; tok/s stays None.
        assert!(report.benchmarks[0].tok_per_sec().is_none());
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[test]
    fn event_hub_buffers_and_replays() {
        let hub = EventHub::new();
        let mut rx = hub.subscribe();
        hub.emit(RunEvent::IterationStarted { iteration: 1 });
        hub.emit(RunEvent::StageStarted {
            iteration: 1,
            role: "manager".into(),
        });
        hub.emit(RunEvent::StageFinished {
            iteration: 1,
            role: "manager".into(),
            ok: true,
            duration_ms: 5,
        });

        // Live subscribers saw all three, in order, with increasing ids.
        let mut ids = Vec::new();
        while let Ok((id, _)) = rx.try_recv() {
            ids.push(id);
        }
        assert_eq!(ids, [1, 2, 3]);

        // Replay: everything after id 1, oldest first.
        let replay = hub.replay_since(1);
        assert_eq!(replay.len(), 2);
        assert_eq!(replay[0].0, 2);
        // Replay from 0 returns everything; beyond the end is empty.
        assert_eq!(hub.replay_since(0).len(), 3);
        assert!(hub.replay_since(3).is_empty());
    }

    #[test]
    fn event_hub_buffer_is_bounded() {
        let hub = EventHub::new();
        for i in 0..(REPLAY_BUFFER as u64 + 50) {
            hub.emit(RunEvent::IterationStarted {
                iteration: i as u32,
            });
        }
        // Only the newest REPLAY_BUFFER events survive; the oldest were dropped.
        let replay = hub.replay_since(0);
        assert_eq!(replay.len(), REPLAY_BUFFER);
        assert_eq!(replay[0].0, 51); // ids 1..=50 were trimmed
        assert_eq!(replay.last().unwrap().0, REPLAY_BUFFER as u64 + 50);
    }

    #[tokio::test]
    async fn lifecycle_events_are_emitted() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            result_json("a"),
            result_json("b"),
        ]));
        let stages = vec![Stage::One("manager".into()), Stage::One("developer".into())];
        let hub = EventHub::new();
        let mut rx = hub.subscribe();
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
        )
        .with_event_tx(hub);
        p.run().await.unwrap();

        let mut kinds: Vec<String> = Vec::new();
        while let Ok((_id, ev)) = rx.try_recv() {
            kinds.push(match ev {
                RunEvent::IterationStarted { .. } => "iteration".to_string(),
                RunEvent::StageStarted { role, .. } => format!("start:{role}"),
                RunEvent::StageFinished { role, ok, .. } => {
                    format!("finish:{role}:{ok}")
                }
            });
        }
        assert_eq!(
            kinds,
            [
                "iteration",
                "start:manager",
                "finish:manager:true",
                "start:developer",
                "finish:developer:true",
            ]
        );
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn git_snapshot_commits_each_iteration() {
        let f = fixture();
        // Make the workspace a git repo with an identity.
        let git = |args: &[&str]| {
            let mut c = std::process::Command::new("git");
            c.arg("-C").arg(&f.dir).args(args);
            c.output().unwrap()
        };
        git(&["init", "--quiet"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "t"]);
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            result_json("i1"),
            result_json("i2"),
        ]));
        let stages = vec![Stage::One("manager".into())];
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
        )
        .with_git_snapshot(true);
        p.run().await.unwrap();
        let log = git(&["log", "--format=%s"]);
        let log = String::from_utf8_lossy(&log.stdout).into_owned();
        assert!(
            log.contains("iteration 1 snapshot") && log.contains("iteration 2 snapshot"),
            "git log: {log}"
        );
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn git_snapshot_disabled_commits_nothing() {
        let f = fixture();
        let git = |args: &[&str]| {
            let mut c = std::process::Command::new("git");
            c.arg("-C").arg(&f.dir).args(args);
            c.output().unwrap()
        };
        git(&["init", "--quiet"]);
        git(&["config", "user.email", "t@t"]);
        git(&["config", "user.name", "t"]);
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::with_responses(vec![
            result_json("i1"),
            result_json("i2"),
        ]));
        let stages = vec![Stage::One("manager".into())];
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
        )
        .with_git_snapshot(false);
        p.run().await.unwrap();
        let log = git(&["log", "--format=%s"]);
        let log = String::from_utf8_lossy(&log.stdout).into_owned();
        assert!(
            !log.contains("snapshot"),
            "no snapshot commits expected, git log: {log}"
        );
        // STATE.md is still written — only the git commit is skipped.
        assert!(f.dir.join("STATE.md").exists());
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
    /// Engine that fails (engine error) when the system prompt contains
    /// `needle` — the fixture AGENT.md files carry "`<role>` role.", so this
    /// fails exactly one role deterministically (group-semantics tests).
    #[derive(Debug)]
    struct RoleFailingEngine {
        needle: String,
    }

    impl Engine for RoleFailingEngine {
        fn complete<'a>(
            &'a self,
            req: Completion<'a>,
        ) -> Pin<Box<dyn Future<Output = Result<CompletionOut>> + Send + 'a>> {
            let failing = req.system.contains(&self.needle);
            if failing {
                Box::pin(async { Err(anyhow!("role failure for testing")) })
            } else {
                Box::pin(async {
                    Ok(CompletionOut {
                        text: r#"{"summary":"ok"}"#.into(),
                        prompt_tokens: None,
                        completion_tokens: None,
                    })
                })
            }
        }
    }

    #[tokio::test]
    async fn label_tags_every_run_of_the_invocation() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let engine = registry(MockEngine::default());
        let stages = vec![Stage::One("manager".into()), Stage::One("developer".into())];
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
        p = p.with_label(Some("exp-a".to_string()));
        p.run().await.unwrap();
        let runs = db.all_runs().unwrap();
        assert_eq!(runs.len(), 2);
        for r in &runs {
            assert_eq!(r.label.as_deref(), Some("exp-a"), "{r:?}");
        }
        // No label: runs stay unlabeled.
        let db2 = Db::open_memory().unwrap();
        let engine2 = registry(MockEngine::default());
        let mut p2 = Pipeline::new(
            &db2,
            &engine2,
            &f.store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        p2 = p2.with_label(None);
        p2.run().await.unwrap();
        assert!(db2.all_runs().unwrap().iter().all(|r| r.label.is_none()));
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn resume_continues_from_state_anchor() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        // A crashed run left the anchor at iteration 1 of a 3-iteration chain.
        db.set_state("iteration", "1").unwrap();
        let stages = vec![Stage::One("manager".into())];
        let engine = registry(MockEngine::default());
        let p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            3,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.with_resume(true).run().await.unwrap();
        assert_eq!(report.iterations_run, 2, "{report:?}");
        let mut iters: Vec<u32> = db.all_runs().unwrap().iter().map(|r| r.iteration).collect();
        iters.sort();
        assert_eq!(iters, vec![2, 3], "{iters:?}");
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn resume_without_anchor_runs_the_full_chain() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        let stages = vec![Stage::One("manager".into())];
        let engine = registry(MockEngine::default());
        let p = Pipeline::new(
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
        let report = p.with_resume(true).run().await.unwrap();
        assert_eq!(report.iterations_run, 2);
        std::fs::remove_dir_all(&f.dir).ok();
    }

    #[tokio::test]
    async fn resume_beyond_the_chain_runs_nothing() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        db.set_state("iteration", "3").unwrap();
        let stages = vec![Stage::One("manager".into())];
        let engine = registry(MockEngine::default());
        let p = Pipeline::new(
            &db,
            &engine,
            &f.store,
            empty_sel(),
            &stages,
            3,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.with_resume(true).run().await.unwrap();
        assert_eq!(report.iterations_run, 0);
        assert!(db.all_runs().unwrap().is_empty());
        std::fs::remove_dir_all(&f.dir).ok();
    }

    /// `--stop-on-error` with a parallel stage group: the failing member
    /// does not cancel its in-flight sibling (both outcomes are recorded),
    /// and nothing after the group runs.
    #[tokio::test]
    async fn stop_on_error_lets_group_members_finish_then_halts() {
        let f = fixture();
        let db = Db::open_memory().unwrap();
        // The system prompt opens with "You are the <role> agent" (the team
        // roster lists bare role names, so the full phrase is unambiguous).
        let engine = registry(RoleFailingEngine {
            needle: "You are the developer agent".into(),
        });
        let stages = vec![
            Stage::Group(vec!["manager".into(), "developer".into()]),
            Stage::One("tester".into()),
        ];
        // The fixture has no `tester` agent dir; add one so "did it run?" is
        // answerable (an unknown role would be skipped either way).
        std::fs::create_dir_all(f.dir.join("agents").join("tester")).unwrap();
        std::fs::write(
            f.dir.join("agents").join("tester").join("AGENT.md"),
            "tester role.",
        )
        .unwrap();
        let cfg: ProjectConfig = toml::from_str(
            r#"
[model]
base_url = "u"
model = "m"
[chain]
stages = ["manager", "developer", "tester"]
"#,
        )
        .unwrap();
        let store = AgentStore::load(&f.dir.join("agents"), &cfg).unwrap();
        let p = Pipeline::new(
            &db,
            &engine,
            &store,
            empty_sel(),
            &stages,
            1,
            f.dir.clone(),
            ContextConfig::default(),
            no_retry(),
        );
        let report = p.with_stop_on_error(true).run().await.unwrap();
        // Both group members completed and were recorded: one ok, one failed.
        assert_eq!(report.stages_ok, 1, "{report:?}");
        assert_eq!(report.stages_failed, 1, "{report:?}");
        // The stage after the group never ran, and the iteration did not
        // complete (no iterations counted).
        assert_eq!(report.iterations_run, 0, "{report:?}");
        let runs = db.all_runs().unwrap();
        let mut roles: Vec<&str> = runs.iter().map(|r| r.role.as_str()).collect();
        roles.sort();
        assert_eq!(roles, vec!["developer", "manager"], "{runs:?}");
        std::fs::remove_dir_all(&f.dir).ok();
    }
}
