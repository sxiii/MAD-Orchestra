//! Preflight checks for a project (`mad-orchestra doctor`): project.toml
//! validity, agent files on disk, and engine reachability. Read-only; engine
//! failures are warnings, only missing/invalid files are errors.

use std::{
    net::{TcpStream, ToSocketAddrs},
    path::Path,
    time::Duration,
};

use anyhow::Result;

use crate::config::{AgentStore, ProjectConfig};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Ok,
    Warn,
    Error,
}

/// One preflight check result; `fix` carries an actionable project.toml edit
/// hint (`doctor --fix`-style guidance printed under the warning). `id` is a
/// stable dotted slug (`config.parse`, `db.open`, ...) that survives message
/// rewording, so CI dashboards can track individual checks across versions
/// instead of matching on message text.
#[derive(Debug, serde::Serialize)]
pub struct Check {
    pub id: &'static str,
    pub severity: Severity,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<String>,
}

impl Check {
    fn ok(id: &'static str, msg: impl Into<String>) -> Self {
        Self {
            id,
            severity: Severity::Ok,
            message: msg.into(),
            fix: None,
        }
    }
    fn warn(id: &'static str, msg: impl Into<String>) -> Self {
        Self {
            id,
            severity: Severity::Warn,
            message: msg.into(),
            fix: None,
        }
    }
    fn error(id: &'static str, msg: impl Into<String>) -> Self {
        Self {
            id,
            severity: Severity::Error,
            message: msg.into(),
            fix: None,
        }
    }
    /// Attach an actionable fix hint (the exact project.toml edit).
    fn with_fix(mut self, fix: impl Into<String>) -> Self {
        self.fix = Some(fix.into());
        self
    }
}

/// Default TCP-probe timeout for the engine reachability check.
pub const DEFAULT_ENGINE_TIMEOUT: Duration = Duration::from_secs(2);

/// Upper bound for the `--engine-timeout` probe budget (seconds), shared by
/// the CLI flag validation and the docs so default/max live in one place.
pub const MAX_ENGINE_TIMEOUT_SECS: u64 = 3600;

/// Run all preflight checks against `project` (a project.toml path), using
/// the default engine probe timeout.
/// Returns the check list; never fails unless the project path itself is
/// unreadable — per-item problems are reported as Error checks.
pub fn doctor(project: &Path, check_engine: bool) -> Result<Vec<Check>> {
    doctor_with_engine_timeout(project, check_engine, DEFAULT_ENGINE_TIMEOUT)
}

/// Like [`doctor`], but with a configurable engine reachability probe
/// timeout (`doctor --engine-timeout <secs>`); slower or remote engines may
/// need more than the default 2s before the probe is called unreachable.
pub fn doctor_with_engine_timeout(
    project: &Path,
    check_engine: bool,
    engine_timeout: Duration,
) -> Result<Vec<Check>> {
    doctor_opts(project, check_engine, engine_timeout, false)
}

/// The full doctor surface: `skip_db` drops every db-related check (open/
/// schema version, the auto-vacuum-without-db warning, db-dir writability,
/// git-tracked db files) — for config-only CI machines that have no
/// (`doctor --no-db`).
pub fn doctor_opts(
    project: &Path,
    check_engine: bool,
    engine_timeout: Duration,
    skip_db: bool,
) -> Result<Vec<Check>> {
    let mut checks = Vec::new();

    let cfg = match ProjectConfig::load(project) {
        Ok(cfg) => {
            checks.push(Check::ok(
                "config.parse",
                format!(
                    "{} parsed and valid ({} stages, {} iterations)",
                    project.display(),
                    cfg.chain.stages().len(),
                    cfg.chain.iterations
                ),
            ));
            cfg
        }
        Err(e) => {
            checks.push(Check::error(
                "config.parse",
                format!("{}: {e:#}", project.display()),
            ));
            return Ok(checks);
        }
    };

    // Resolved-policy surfacing: the retry backoff and the per-stage engine
    // budget are easy to forget once they live in config; report the values
    // doctor resolved so the resolved-config view shows them.
    checks.push(Check::ok(
        "config.retry",
        format!(
            "retry policy: {} attempt(s), {}ms base delay (doubles each retry)",
            cfg.retry.attempts, cfg.retry.delay_ms
        ),
    ));
    checks.push(match cfg.model.timeout_secs {
        Some(secs) => Check::ok(
            "config.model_timeout",
            format!("[model] timeout_secs = {secs}s per-stage engine-call budget"),
        ),
        None => Check::ok(
            "config.model_timeout",
            "[model] timeout_secs unset — engine calls unbounded (set it, \
             or use `run --stage-timeout` per invocation)",
        ),
    });

    let dir = project
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let workspace = match &cfg.root {
        Some(root) => dir.join(root),
        None => dir.to_path_buf(),
    };

    let agents_dir = workspace.join("agents");
    match AgentStore::load(&agents_dir, &cfg) {
        Ok(store) => {
            checks.push(Check::ok(
                "agents.load",
                format!(
                    "agents/ loaded ({} roles) from {}",
                    store.roster().len(),
                    agents_dir.display()
                ),
            ));
            let unknown = store.unknown_stage_roles(&cfg);
            if !unknown.is_empty() {
                checks.push(
                    Check::warn(
                        "agents.unknown_stages",
                        format!(
                            "chain stages with no agent dir (will be skipped): {}",
                            unknown.join(", ")
                        ),
                    )
                    .with_fix(format!(
                        "create agents/<role>/AGENT.md for each of [{}], \
                         or remove them from chain.stages",
                        unknown.join(", ")
                    )),
                );
            }
            let empty = chain_roles_without_variants(&cfg, &agents_dir);
            if !empty.is_empty() {
                checks.push(
                    Check::warn(
                        "agents.missing_variants",
                        format!(
                            "chain roles with no prompt variants (variants/ dir \
                         missing or empty): {}",
                            empty.join(", ")
                        ),
                    )
                    .with_fix(format!(
                        "add at least one agents/<role>/variants/<name>.md \
                         file for each of [{}]",
                        empty.join(", ")
                    )),
                );
            }
            let blank_variants = blank_variant_files(&cfg, &agents_dir);
            if !blank_variants.is_empty() {
                checks.push(
                    Check::warn(
                        "agents.blank_variants",
                        format!(
                            "empty prompt variant files (blank variant content): \
                         {}",
                            blank_variants.join(", ")
                        ),
                    )
                    .with_fix(
                        "write variant content into the empty files listed \
                         above, or remove them",
                    ),
                );
            }
            let dupes = duplicate_variant_files(&cfg, &agents_dir);
            if !dupes.is_empty() {
                checks.push(
                    Check::warn(
                        "agents.duplicate_variants",
                        format!(
                            "byte-identical variant files (a real choice needs \
                         distinct prompts): {}",
                            dupes.join(", ")
                        ),
                    )
                    .with_fix(
                        "differentiate or remove the identical variant files \
                         listed above",
                    ),
                );
            }
            let blank = chain_roles_with_blank_agent_md(&cfg, &agents_dir);
            if !blank.is_empty() {
                checks.push(
                    Check::warn(
                        "agents.blank_agent_md",
                        format!(
                            "chain roles with an empty AGENT.md (blank role \
                         description): {}",
                            blank.join(", ")
                        ),
                    )
                    .with_fix(format!(
                        "write a role description into agents/<role>/AGENT.md \
                         for each of [{}]",
                        blank.join(", ")
                    )),
                );
            }
        }
        Err(e) => checks.push(Check::error("agents.load", format!("agents/: {e:#}"))),
    }

    checks.extend(lint_checks(&cfg));

    if let Some(host) =
        plain_http_remote(&cfg.model.base_url).filter(|_| cfg.model.api_key.is_none())
    {
        checks.push(
            Check::warn(
                "model.plain_http",
                format!(
                    "[model] base_url is plain HTTP on non-loopback host `{host}` \
                 with no api_key — traffic is unencrypted"
                ),
            )
            .with_fix(
                "switch to https:// or set an api_key via [model] api_key \
                 / $MAD_API_KEY",
            ),
        );
    }

    if let Some(root) = &cfg.root {
        if !workspace.exists() {
            checks.push(
                Check::warn(
                    "root.missing",
                    format!(
                        "[root] = \"{}\" points at {} which does not exist — db \
                     and workspace lookups would silently create it \
                     somewhere surprising",
                        root.display(),
                        workspace.display()
                    ),
                )
                .with_fix(format!(
                    "fix the [root] path, or create the directory {}",
                    workspace.display()
                )),
            );
        }
    }

    let db_path = workspace.join("orchestra.db");
    if skip_db {
        checks.push(Check::ok("db.skipped", "db checks skipped (--no-db)"));
    } else if db_path.exists() {
        // Size-only wal inspection, before any db open: a stale `-wal` from
        // a crashed run must be reported even when the db itself no longer
        // opens (a failed open can otherwise discard the wal silently).
        if let Some(check) = wal_starvation_check(&db_path) {
            checks.push(check);
        }
        if let Some(check) = stale_sidecar_check(&db_path) {
            checks.push(check);
        }
        match crate::Db::open(&db_path) {
            Ok(db) => {
                checks.push(Check::ok(
                    "db.open",
                    format!("database {} openable", db_path.display()),
                ));
                match db.schema_version() {
                    Ok(v) if v == crate::db::SCHEMA_VERSION => {}
                    Ok(v) => checks.push(
                        Check::warn(
                            "db.schema",
                            format!(
                                "database schema version {v}, but this build \
                             expects {} — the db was written by another \
                             mad-orchestra version",
                                crate::db::SCHEMA_VERSION
                            ),
                        )
                        .with_fix(
                            "use the mad-orchestra version that owns this db, \
                             or run `mad-orchestra reset` (after backing up) \
                             to recreate it with the current schema",
                        ),
                    ),
                    Err(e) => checks.push(Check::warn(
                        "db.schema",
                        format!("could not read schema version: {e:#}"),
                    )),
                }
                if let Some(check) = db_state_consistency_check(&db, &workspace) {
                    checks.push(check);
                }
            }
            Err(e) => checks.push(Check::error("db.open", format!("database: {e:#}"))),
        }
    } else {
        checks.push(Check::ok(
            "db.not_created",
            format!(
                "database {} not yet created (fine; created on first run)",
                db_path.display()
            ),
        ));
    }

    if !skip_db && cfg.maintenance.auto_vacuum_mb.is_some() && !db_path.exists() {
        checks.push(
            Check::warn(
                "db.autovacuum_without_db",
                format!(
                    "[maintenance] auto_vacuum_mb is set, but the database {} \
                 does not exist yet — the post-run vacuum has nothing to do \
                 (stale or mistyped setting?)",
                    db_path.display()
                ),
            )
            .with_fix(
                "remove the `[maintenance] auto_vacuum_mb` line, or keep it \
                 only once the project has a db to maintain",
            ),
        );
    }

    if !skip_db {
        if let Some(check) = db_dir_writable_check(&db_path) {
            checks.push(check);
        }
        if let Some(check) = db_disk_space_check(&db_path) {
            checks.push(check);
        }
        if let Some(check) = stray_db_family_check(&workspace) {
            checks.push(check);
        }
    }

    if let Some(check) = snapshot_git_check(&cfg, &workspace) {
        checks.push(check);
    }
    if let Some(check) = plan_state_tracking_check(&cfg, &workspace) {
        checks.push(check);
    }

    let tracked = if skip_db {
        Vec::new()
    } else {
        git_tracked_db_files(&workspace)
    };
    if !tracked.is_empty() {
        checks.push(
            Check::warn(
                "db.tracked_by_git",
                format!(
                    "db file(s) tracked by git: {} — machine state shouldn't be \
                 committed",
                    tracked.join(", ")
                ),
            )
            .with_fix(
                "git rm --cached <file(s)> and add `orchestra.db*` (db plus \
                 its -wal/-shm sidecars) to .gitignore",
            ),
        );
    }

    if check_engine {
        check_engine_reachability(&cfg.model.base_url, engine_timeout, &mut checks);
    } else {
        checks.push(Check::ok("engine.skipped", "engine check skipped"));
    }

    Ok(checks)
}

/// Config-only preflight (`mad-orchestra validate`): parse project.toml and
/// lint it — no agents/, database, or engine access. Handy for CI on
/// project.toml-only changes.
pub fn validate(project: &Path) -> Result<Vec<Check>> {
    let mut checks = Vec::new();
    let cfg = match ProjectConfig::load(project) {
        Ok(cfg) => {
            checks.push(Check::ok(
                "config.parse",
                format!(
                    "{} parsed and valid ({} stages, {} iterations)",
                    project.display(),
                    cfg.chain.stages().len(),
                    cfg.chain.iterations
                ),
            ));
            cfg
        }
        Err(e) => {
            checks.push(Check::error(
                "config.parse",
                format!("{}: {e:#}", project.display()),
            ));
            return Ok(checks);
        }
    };
    checks.extend(lint_checks(&cfg));
    checks.push(Check::ok(
        "validate.scope",
        "config-only check (no agents/, database, or engine)",
    ));
    Ok(checks)
}

/// Lint checks shared by `doctor` and `validate`, each warning carrying an
/// exact project.toml edit hint in `fix`.
fn lint_checks(cfg: &ProjectConfig) -> Vec<Check> {
    let mut checks = Vec::new();
    let unused = cfg.unused_agents();
    if unused.is_empty() {
        checks.push(Check::ok(
            "lint.unused_agents",
            "no unused [agents] entries",
        ));
    } else {
        checks.push(
            Check::warn(
                "lint.unused_agents",
                format!(
                    "unused [agents] entries (not in any chain stage): {}",
                    unused.join(", ")
                ),
            )
            .with_fix(format!(
                "remove the dead sections: {}",
                unused
                    .iter()
                    .map(|role| format!("[agents.{role}]"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        );
    }
    let unused_nodes = cfg.unused_nodes();
    if unused_nodes.is_empty() {
        checks.push(Check::ok("lint.unused_nodes", "no unused [nodes] entries"));
    } else {
        checks.push(
            Check::warn(
                "lint.unused_nodes",
                format!(
                    "unused [nodes] entries (not selected by any agent): {}",
                    unused_nodes.join(", ")
                ),
            )
            .with_fix(format!(
                "remove {} or select it via [agents.<role>] node = \"<name>\"",
                unused_nodes
                    .iter()
                    .map(|name| format!("[nodes.{name}]"))
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
        );
    }
    if cfg.chain.stages().is_empty() {
        checks.push(
            Check::warn(
                "lint.empty_chain",
                "[chain] stages is empty — a chain run would iterate without \
                 doing anything (silent no-op)",
            )
            .with_fix("add at least one stage, e.g. stages = [\"manager\"]"),
        );
    }
    if let Some(desc) = placeholder_model_description(&cfg.model.model) {
        checks.push(
            Check::warn(
                "lint.model_placeholder",
                format!(
                    "[model] model is {} — the engine would reject every run \
                     at the first stage",
                    desc
                ),
            )
            .with_fix(
                "set [model] model to the id the engine serves \
                 (e.g. model = \"qwen4-35b-a3b\")",
            ),
        );
    }
    if cfg.retry.attempts < 1 {
        checks.push(
            Check::warn(
                "lint.retry_attempts",
                "[retry] attempts = 0 — usually a typo; the pipeline clamps it \
                 to 1, so engine errors would never be retried",
            )
            .with_fix("set [retry] attempts to the intended value (e.g. attempts = 2)"),
        );
    }
    if cfg.context.note_ttl_iterations == Some(0) {
        checks.push(
            Check::warn(
                "lint.note_ttl",
                "[context] note_ttl_iterations = 0 — every note goes stale \
                 immediately, so prompts would silently drop all notes",
            )
            .with_fix(
                "remove the `[context] note_ttl_iterations` line to keep all \
                 notes, or set it to the intended TTL",
            ),
        );
    }
    if let Some(n) = cfg.warn_large_iterations() {
        checks.push(
            Check::warn(
                "lint.large_iterations",
                format!("chain.iterations = {n} — unusually large, check for typos"),
            )
            .with_fix("set chain.iterations to the intended number"),
        );
    }
    for line in cfg.active_env_overrides().describe() {
        checks.push(Check::ok("lint.env_overrides", line));
    }
    checks
}

/// Why `model` looks like a placeholder rather than a real model id, or
/// `None` when it looks like something the engine could actually serve.
/// Conservative on purpose: only empty values, obvious stand-ins, and
/// template leftovers are flagged.
fn placeholder_model_description(model: &str) -> Option<&'static str> {
    const PLACEHOLDERS: &[&str] = &[
        "changeme",
        "change-me",
        "placeholder",
        "todo",
        "xxx",
        "model",
        "model-name",
        "model_name",
        "example",
    ];
    let trimmed = model.trim();
    if trimmed.is_empty() {
        return Some("empty");
    }
    let lower = trimmed.to_ascii_lowercase();
    if PLACEHOLDERS.contains(&lower.as_str()) {
        return Some("an obvious placeholder");
    }
    if lower.starts_with("your-") || lower.starts_with("replace-") || lower.starts_with('<') {
        return Some("a template leftover");
    }
    None
}

/// Chain roles whose agent dir exists but holds no prompt variant files
/// (`variants/` missing or without any `.md`) — usually an incomplete agent
/// setup worth flagging; roles with no agent dir at all are covered by
/// [`AgentStore::unknown_stage_roles`] instead.
fn chain_roles_without_variants(cfg: &ProjectConfig, agents_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for stage in cfg.chain.stages() {
        for role in stage.roles() {
            if out.contains(&role) {
                continue;
            }
            let dir = agents_dir.join(&role);
            if !dir.is_dir() {
                continue;
            }
            let has_variant = std::fs::read_dir(dir.join("variants"))
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .any(|e| e.path().is_file() && e.path().extension() == Some("md".as_ref()))
                })
                .unwrap_or(false);
            if !has_variant {
                out.push(role);
            }
        }
    }
    out
}

/// Chain roles whose `AGENT.md` exists but is empty or whitespace-only —
/// the role would run with a blank description, so it is worth flagging;
/// roles with no agent dir are covered by [`AgentStore::unknown_stage_roles`],
/// and a missing AGENT.md fails the `AgentStore::load` check as an error.
fn chain_roles_with_blank_agent_md(cfg: &ProjectConfig, agents_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for stage in cfg.chain.stages() {
        for role in stage.roles() {
            if out.contains(&role) {
                continue;
            }
            let path = agents_dir.join(&role).join("AGENT.md");
            let blank = std::fs::read_to_string(&path)
                .map(|s| s.trim().is_empty())
                .unwrap_or(false); // unreadable/missing → reported elsewhere
            if blank {
                out.push(role);
            }
        }
    }
    out
}

/// Chain roles' variant `.md` files that exist but are empty or
/// whitespace-only — the role could run with a blank prompt variant. Roles
/// with no variant files at all are covered by
/// [`chain_roles_without_variants`]; unreadable files are reported by the
/// variant load path instead. Labels are `role/variants/<name>.md`.
fn blank_variant_files(cfg: &ProjectConfig, agents_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for stage in cfg.chain.stages() {
        for role in stage.roles() {
            let dir = agents_dir.join(&role).join("variants");
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut paths: Vec<_> = rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension() == Some("md".as_ref()))
                .collect();
            paths.sort(); // stable, alphabetical output
            for path in paths {
                let blank = std::fs::read_to_string(&path)
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(false);
                if blank {
                    let name = path.file_name().unwrap_or_default().to_string_lossy();
                    let label = format!("{role}/variants/{name}");
                    if !out.contains(&label) {
                        out.push(label);
                    }
                }
            }
        }
    }
    out
}

/// Chain roles' variant `.md` files whose content is byte-identical to
/// another variant of the same role — a likely copy-paste where the
/// "choice" stops being a real one. Chain roles only (roles outside the
/// chain never run); blank files are covered by
/// [`blank_variant_files`], and only non-empty content is compared. Labels
/// are `role/variants/<name>.md == <name>.md`.
fn duplicate_variant_files(cfg: &ProjectConfig, agents_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for stage in cfg.chain.stages() {
        for role in stage.roles() {
            let dir = agents_dir.join(&role).join("variants");
            let Ok(rd) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut files: Vec<_> = rd
                .filter_map(|e| e.ok())
                .map(|e| e.path())
                .filter(|p| p.is_file() && p.extension() == Some("md".as_ref()))
                .collect();
            files.sort(); // stable, alphabetical output
                          // Group file contents; keep each file name against every match.
            let mut seen: Vec<(Vec<u8>, String)> = Vec::new();
            for path in &files {
                let Ok(content) = std::fs::read(path) else {
                    continue; // unreadable → reported by the load path
                };
                if content.iter().all(|b| b.is_ascii_whitespace()) {
                    continue; // blank → reported by `blank_variant_files`
                }
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                let dup = seen
                    .iter()
                    .find(|(c, _)| *c == content)
                    .map(|(_, first)| format!("{role}/variants/{name} == {first}.md"));
                if let Some(label) = dup {
                    out.push(label);
                }
                if !seen.iter().any(|(c, _)| *c == content) {
                    seen.push((content, name.to_string()));
                }
            }
        }
    }
    out
}

/// Warn when the database directory can't be written: a run would burn
/// engine time and then fail at the first commit. Best-effort probe — writes
/// and removes a temp file in the deepest existing ancestor of `db_path`.
fn db_dir_writable_check(db_path: &Path) -> Option<Check> {
    let start = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut dir = start;
    while !dir.is_dir() {
        dir = dir.parent()?;
    }
    let probe = dir.join(format!(".mad-orchestra-write-probe-{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            None
        }
        Err(e) => Some(
            Check::warn(
                "db.dir_writable",
                format!(
                    "database directory {} is not writable ({e}) — a run would \
                 burn engine time and fail at the first commit",
                    dir.display()
                ),
            )
            .with_fix(format!(
                "make the directory writable: chmod u+w {}",
                dir.display()
            )),
        ),
    }
}

/// The `_Last iteration: N_` stamp [`Pipeline::write_state_md`] writes into
/// STATE.md, parsed back out. `None` when the file is missing, unreadable,
/// or carries no valid stamp.
pub fn state_md_iteration(workspace: &Path) -> Option<u32> {
    let text = std::fs::read_to_string(workspace.join("STATE.md")).ok()?;
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("_Last iteration:") else {
            continue;
        };
        return rest.trim().trim_end_matches('_').trim().parse().ok();
    }
    None
}

/// Warn when STATE.md claims a later iteration than the db actually holds
/// (crashed-run residue): the state file is written per iteration, so a
/// stamp above the highest stored run/note/score iteration means the run
/// died mid-iteration or the db was wiped behind STATE.md's back.
fn db_state_consistency_check(db: &crate::Db, workspace: &Path) -> Option<Check> {
    let claimed = state_md_iteration(workspace)?;
    let stored = db.max_iteration().ok()?;
    if claimed <= stored {
        return None;
    }
    Some(
        Check::warn(
            "db.state_ahead",
            format!(
                "STATE.md claims iteration {claimed}, but the db only holds \
                 data up to iteration {stored} — crashed-run residue or a \
                 reset that kept STATE.md"
            ),
        )
        .with_fix(
            "inspect the tail of the log for the failed run; run \
             `mad-orchestra reset` (after backing up) for a clean state, or \
             re-run the chain so the missing iterations land in the db",
        ),
    )
}

/// Warn when the db directory holds stray members of the `orchestra` db
/// family besides the canonical `orchestra.db` + `-wal`/`-shm`/`-journal`
/// sidecars (a second `*.db` file, `orchestra.db.bak`, ...) — stray copies
/// or two projects sharing a directory silently cross-contaminate state.
fn stray_db_family_check(workspace: &Path) -> Option<Check> {
    let entries = std::fs::read_dir(workspace).ok()?;
    let mut strays = Vec::new();
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !entry.path().is_file() {
            continue;
        }
        let canonical = matches!(
            name.as_str(),
            "orchestra.db" | "orchestra.db-wal" | "orchestra.db-shm" | "orchestra.db-journal"
        );
        if canonical {
            continue;
        }
        if name.starts_with("orchestra.db")
            || (name.starts_with("orchestra") && name.ends_with(".db"))
        {
            strays.push(name);
        }
    }
    if strays.is_empty() {
        return None;
    }
    strays.sort();
    Some(
        Check::warn(
            "db.stray_family",
            format!(
                "stray db-family file(s) in the workspace: {} — two projects \
                 sharing a directory (or leftover db copies) silently \
                 cross-contaminate state",
                strays.join(", ")
            ),
        )
        .with_fix(
            "move backups/copies out of the workspace directory (or delete \
             them) so only the live `orchestra.db` family lives there",
        ),
    )
}

/// WAL floor: a `-wal` sidecar smaller than this is always considered
/// healthy, however big the ratio to the main db (a fresh db legitimately
/// starts out tiny with a modest wal).
pub const WAL_STARVATION_MIN_BYTES: u64 = 4 * 1024 * 1024;

/// Warn when the `-wal` sidecar grows past this multiple of the main db
/// file (above [`WAL_STARVATION_MIN_BYTES`]) — a long-running uncommitted
/// reader or a checkpoint-starved connection, not normal WAL churn.
/// A `-wal`/`-shm` sidecar above this size that survives into a doctor run
/// is reported as possible crashed-process residue (SQLite reclaims both on
/// the next clean open; a doctor open usually checkpoints, so the warning
/// matters mostly when the db could not be opened at all).
pub const STALE_SIDECAR_MIN_BYTES: u64 = 64 * 1024;

/// Warn when the db's `-wal`/`-shm` sidecars exist with non-trivial contents
/// — residue a crashed process left behind (a clean exit folds/removes
/// them). Pure file inspection; the hint points at `db maintain` or removal
/// once no mad-orchestra process holds the db.
fn stale_sidecar_check(db_path: &Path) -> Option<Check> {
    let mut found = Vec::new();
    for suffix in ["-wal", "-shm"] {
        let mut name = db_path.as_os_str().to_os_string();
        name.push(suffix);
        if let Ok(md) = std::fs::metadata(Path::new(&name)) {
            if md.len() >= STALE_SIDECAR_MIN_BYTES {
                found.push(format!("{} ({} bytes)", name.to_string_lossy(), md.len()));
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    Some(
        Check::warn(
            "db.stale_sidecar",
            format!(
                "db sidecar file(s) left behind: {} — usually residue of a \
                 crashed process (a clean exit folds or removes them)",
                found.join(", ")
            ),
        )
        .with_fix(
            "if no mad-orchestra process holds this db, run `mad-orchestra db \
             maintain` (checkpoints the wal) or remove the -wal/-shm files; \
             never delete them while a run is active",
        ),
    )
}

pub const WAL_STARVATION_RATIO: u64 = 8;

/// Warn when the db's `-wal` sidecar is much larger than the main db file
/// (long-running WAL / checkpoint starvation): SQLite normally folds the
/// wal back on checkpoint, so a wal bigger than several times the db means
/// something is holding a read snapshot or the db has outgrown auto-checkpoint.
/// Pure file-size inspection — no db open, so it also works on a db another
/// process holds open.
fn wal_starvation_check(db_path: &Path) -> Option<Check> {
    // The suffix is appended to the full file name (`orchestra.db-wal`),
    // since `with_extension` would mangle extension-less paths.
    let mut wal_name = db_path.as_os_str().to_os_string();
    wal_name.push("-wal");
    let wal_bytes = std::fs::metadata(Path::new(&wal_name))
        .ok()
        .map(|m| m.len())?;
    if wal_bytes < WAL_STARVATION_MIN_BYTES {
        return None;
    }
    let db_bytes = std::fs::metadata(db_path)
        .ok()
        .map(|m| m.len())
        .unwrap_or(0);
    if db_bytes.saturating_mul(WAL_STARVATION_RATIO) >= wal_bytes {
        return None;
    }
    let mb = |b: u64| format!("{:.1} MiB", b as f64 / (1024.0 * 1024.0));
    Some(
        Check::warn(
            "db.wal_starvation",
            format!(
                "database wal is {} but the main db file is only {} — a long-\
             running transaction or checkpoint starvation (the wal is not \
             being folded back)",
                mb(wal_bytes),
                mb(db_bytes)
            ),
        )
        .with_fix(
            "stop any long-running readers, then run `mad-orchestra db \
             maintain` (vacuum forces a checkpoint) and watch whether the \
             -wal shrinks",
        ),
    )
}

/// Rough WAL-growth headroom for the disk-space check: warn when the db
/// directory's filesystem has less free space than the current db size plus
/// this margin — a run could then fill the disk mid-flight (WAL growth is
/// the biggest variable component).
pub const DISK_HEADROOM_BYTES: u64 = 128 * 1024 * 1024;

/// The disk-space check fires when free space is below `db_bytes` plus
/// [`DISK_HEADROOM_BYTES`]. Pure decision helper (the statvfs probe is
/// [`db_disk_space_check`]), testable.
pub fn disk_space_should_warn(free_bytes: u64, db_bytes: u64) -> bool {
    free_bytes < db_bytes.saturating_add(DISK_HEADROOM_BYTES)
}

/// Free bytes on the filesystem holding `path` (for non-root users, the
/// space actually available — `f_bavail`, not `f_bfree`).
fn free_space_bytes(path: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc != 0 {
        return None;
    }
    Some(stat.f_bavail as u64 * stat.f_frsize as u64)
}

/// Warn when the db directory's filesystem is running out of space for the
/// db plus its WAL growth headroom (crashed runs and long transactions can
/// balloon the `-wal` before the next checkpoint).
fn db_disk_space_check(db_path: &Path) -> Option<Check> {
    let start = db_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut dir = start;
    while !dir.is_dir() {
        dir = dir.parent()?;
    }
    let free = free_space_bytes(dir)?;
    let db_bytes = std::fs::metadata(db_path)
        .ok()
        .map(|m| m.len())
        .unwrap_or(0);
    if !disk_space_should_warn(free, db_bytes) {
        return None;
    }
    let mb = |b: u64| format!("{:.1} MiB", b as f64 / (1024.0 * 1024.0));
    Some(
        Check::warn(
            "db.disk_space",
            format!(
                "only {} free on the filesystem holding {} — below the db \
                 size ({}) plus {} WAL-growth headroom; a run could fill the \
                 disk mid-flight",
                mb(free),
                dir.display(),
                mb(db_bytes),
                mb(DISK_HEADROOM_BYTES)
            ),
        )
        .with_fix(
            "free up disk space (rotate `db backup` archives, run `db \
             maintain` to shrink the db), or move the workspace to a \
             larger filesystem",
        ),
    )
}

/// Warn when snapshot mode is on and the workspace is a git repo, but
/// PLAN.md/STATE.md are missing or untracked — the per-iteration snapshot
/// commit would then only carry code changes, silently leaving the plan/state
/// digests uncommitted (or absent entirely, so review has nothing to read).
/// Only fires for `[snapshot] git = true` in an actual git repo; otherwise the
/// `snapshot.git_repo` check already covers the gap.
fn plan_state_tracking_check(cfg: &ProjectConfig, workspace: &Path) -> Option<Check> {
    if !cfg.snapshot.git || !workspace.join(".git").exists() {
        return None;
    }
    let mut problems = Vec::new();
    for name in ["PLAN.md", "STATE.md"] {
        let path = workspace.join(name);
        if !path.exists() {
            problems.push(format!("{name} is missing"));
            continue;
        }
        let tracked = std::process::Command::new("git")
            .arg("-C")
            .arg(workspace)
            .args(["ls-files", "--error-unmatch", "--", name])
            .output()
            .map(|o| o.status.success())
            .unwrap_or(true); // git unavailable: don't warn
        if !tracked {
            problems.push(format!("{name} is untracked"));
        }
    }
    if problems.is_empty() {
        return None;
    }
    Some(
        Check::warn(
            "snapshot.plan_state",
            format!(
                "snapshot mode on but {}: — iteration snapshots would leave \
                 the plan/state digests uncommitted or absent",
                problems.join(", ")
            ),
        )
        .with_fix(
            "create/refresh PLAN.md and STATE.md, then `git add` them, or set \
             `[snapshot] git = false` in project.toml",
        ),
    )
}

/// Warn when `[snapshot] git = true` but the workspace is not a git repo:
/// the pipeline's per-iteration snapshots only commit when the workspace
/// has a `.git`, so they would silently no-op. Mirrors the repo-detection
/// the pipeline itself uses (`workspace/.git` existing, file or directory —
/// both a repo and a worktree marker).
fn snapshot_git_check(cfg: &ProjectConfig, workspace: &Path) -> Option<Check> {
    if !cfg.snapshot.git || workspace.join(".git").exists() {
        return None;
    }
    Some(
        Check::warn(
            "snapshot.git_repo",
            format!(
                "[snapshot] git = true but {} is not a git repository — iteration \
             snapshots would be skipped",
                workspace.display()
            ),
        )
        .with_fix(format!(
            "run `git init {}` (or in an ancestor directory), or set \
             `[snapshot] git = false` in project.toml",
            workspace.display()
        )),
    )
}

/// Workspace db files (`orchestra.db` plus its WAL/SHM sidecars) that git
/// tracks — machine state shouldn't be committed. Empty when the workspace
/// isn't a git repo or git is unavailable (best-effort; never an error).
fn git_tracked_db_files(workspace: &Path) -> Vec<String> {
    let Ok(out) = std::process::Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args([
            "ls-files",
            "--",
            "orchestra.db",
            "orchestra.db-wal",
            "orchestra.db-shm",
        ])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_string)
        .collect()
}

/// The host part of a plain-HTTP (non-TLS) URL, when it is not a loopback
/// address — used to warn about unencrypted remote engine traffic.
fn plain_http_remote(url: &str) -> Option<String> {
    let rest = url.strip_prefix("http://")?;
    let hostport = rest.split('/').next().unwrap_or(rest);
    let host = hostport
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(hostport);
    let host = host.split(':').next().unwrap_or(host);
    let loopback =
        host == "localhost" || host == "127.0.0.1" || host.starts_with("127.") || host == "::1";
    (!loopback && !host.is_empty()).then(|| host.to_string())
}

/// TCP-probe `host:port` from the base URL; unreachable is a warning.
fn check_engine_reachability(base_url: &str, timeout: Duration, checks: &mut Vec<Check>) {
    let Some(addr) = host_port_of(base_url) else {
        checks.push(Check::warn(
            "engine.parse",
            format!("cannot parse host:port from base_url `{base_url}`"),
        ));
        return;
    };
    match TcpStream::connect_timeout(&addr, timeout) {
        Ok(_) => checks.push(Check::ok(
            "engine.reachable",
            format!("engine {addr} reachable"),
        )),
        Err(e) => checks.push(Check::warn(
            "engine.unreachable",
            format!("engine {addr} unreachable: {e}"),
        )),
    }
}

/// Extract `host:port` from an http(s) URL, defaulting the port. Shared with
/// the `serve --probe-engine` startup probe.
pub(crate) fn host_port_of(url: &str) -> Option<std::net::SocketAddr> {
    let rest = url.split_once("://")?.1;
    let hostport = rest.split('/').next()?;
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() => (h, p.parse::<u16>().ok()?),
        _ => (hostport, if url.starts_with("https") { 443 } else { 80 }),
    };
    if host.is_empty() {
        return None;
    }
    (host, port).to_socket_addrs().ok()?.next()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_project(dir: &Path, variant: Option<&str>) {
        std::fs::create_dir_all(dir.join("agents/manager/variants")).unwrap();
        std::fs::write(
            dir.join("agents/manager/AGENT.md"),
            "# Manager\nPlans work.\n",
        )
        .unwrap();
        std::fs::write(
            dir.join("project.toml"),
            format!(
                r#"[model]
base_url = "http://127.0.0.1:1/v1"
model = "m"
[chain]
stages = ["manager"]
{}"#,
                variant
                    .map(|v| format!("[agents.manager]\nvariant = \"{v}\"\n"))
                    .unwrap_or_default()
            ),
        )
        .unwrap();
    }

    #[test]
    fn state_md_iteration_parses_the_stamp() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(state_md_iteration(dir.path()), None);
        std::fs::write(
            dir.path().join("STATE.md"),
            "# Pipeline state\n\n_Last iteration: 7_\n\n",
        )
        .unwrap();
        assert_eq!(state_md_iteration(dir.path()), Some(7));
        std::fs::write(dir.path().join("STATE.md"), "no stamp here").unwrap();
        assert_eq!(state_md_iteration(dir.path()), None);
    }

    #[test]
    fn db_state_ahead_flags_crashed_run_residue() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let db = crate::Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.insert_run(1, 0, "manager", None, Err("boom"), None)
            .unwrap();
        std::fs::write(
            dir.path().join("STATE.md"),
            "# Pipeline state\n\n_Last iteration: 3_\n\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let hit = checks.iter().find(|c| c.id == "db.state_ahead");
        assert!(hit.is_some(), "{checks:?}");
        assert_eq!(hit.unwrap().severity, Severity::Warn);
        // A consistent stamp (STATE.md at or below the db max) is silent.
        std::fs::write(
            dir.path().join("STATE.md"),
            "# Pipeline state\n\n_Last iteration: 1_\n\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.id == "db.state_ahead"),
            "{checks:?}"
        );
    }

    #[test]
    fn stray_db_family_flags_copies_and_second_dbs() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("orchestra.db"), b"x").unwrap();
        std::fs::write(dir.path().join("orchestra.db-wal"), b"x").unwrap();
        std::fs::write(dir.path().join("notes.md"), b"x").unwrap();
        // A directory in the family is not a stray db file.
        std::fs::create_dir(dir.path().join("orchestra.db.d")).unwrap();
        assert!(stray_db_family_check(dir.path()).is_none());
        std::fs::write(dir.path().join("orchestra.db.bak"), b"x").unwrap();
        std::fs::write(dir.path().join("orchestra-backup.db"), b"x").unwrap();
        let check = stray_db_family_check(dir.path()).unwrap();
        assert_eq!(check.id, "db.stray_family");
        assert_eq!(check.severity, Severity::Warn);
        assert!(check.message.contains("orchestra-backup.db"), "{check:?}");
        assert!(check.message.contains("orchestra.db.bak"), "{check:?}");
    }

    #[test]
    fn plan_state_check_flags_untracked_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // Append snapshot mode so the check arms.
        std::fs::write(
            dir.path().join("project.toml"),
            format!(
                "{}\n[snapshot]\ngit = true\n",
                std::fs::read_to_string(dir.path().join("project.toml")).unwrap()
            ),
        )
        .unwrap();
        let cfg = ProjectConfig::load(&dir.path().join("project.toml")).unwrap();

        // Not a git repo: the check stays out (snapshot.git_repo covers it).
        assert!(plan_state_tracking_check(&cfg, dir.path()).is_none());

        // Fake repo (empty .git marker): both digests untracked.
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let check = plan_state_tracking_check(&cfg, dir.path()).unwrap();
        assert_eq!(check.id, "snapshot.plan_state");
        assert!(check.message.contains("PLAN.md is missing"), "{check:?}");
        assert!(check.message.contains("STATE.md is missing"), "{check:?}");

        // Real repo with both digests tracked: no warning.
        std::fs::remove_dir(dir.path().join(".git")).unwrap();
        std::fs::write(dir.path().join("PLAN.md"), "# Plan\n").unwrap();
        std::fs::write(dir.path().join("STATE.md"), "# State\n").unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .arg("-C")
                .arg(dir.path())
                .args(args)
                .output()
                .unwrap()
        };
        assert!(git(&["init", "-q"]).status.success());
        git(&["add", "PLAN.md", "STATE.md"]);
        assert!(plan_state_tracking_check(&cfg, dir.path()).is_none());
    }

    #[test]
    fn healthy_project_passes_with_engine_warning() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let checks = doctor(&dir.path().join("project.toml"), true).unwrap();
        assert!(
            !checks.iter().any(|c| c.severity == Severity::Error),
            "{checks:?}"
        );
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("127.0.0.1:1")),
            "{checks:?}"
        );
    }

    #[test]
    fn custom_engine_timeout_is_honored() {
        assert_eq!(DEFAULT_ENGINE_TIMEOUT, Duration::from_secs(2));
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // A very small timeout against the (refusing) 127.0.0.1:1 still
        // reports the engine as a warning, not an error.
        let checks = doctor_with_engine_timeout(
            &dir.path().join("project.toml"),
            true,
            Duration::from_millis(1),
        )
        .unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("127.0.0.1:1")),
            "{checks:?}"
        );
        // A generous timeout changes nothing for an unreachable engine.
        let checks = doctor_with_engine_timeout(
            &dir.path().join("project.toml"),
            true,
            Duration::from_secs(30),
        )
        .unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("127.0.0.1:1")),
            "{checks:?}"
        );
    }

    #[test]
    fn unused_agent_entry_warns() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n\
             [agents.manager]\nvariant = \"x\"\n\
             [agents.zombie]\ntemperature = 0.1\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("zombie")),
            "{checks:?}"
        );
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("agents.manager") && c.severity == Severity::Warn),
            "{checks:?}"
        );
    }

    #[test]
    fn unused_node_entry_warns() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n\
             [nodes.box3]\nbase_url = \"http://10.0.0.3:8080/v1\"\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("box3")),
            "{checks:?}"
        );
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("no unused [nodes]")),
            "{checks:?}"
        );
    }

    #[test]
    fn missing_agent_dir_is_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n[chain]\nstages = [\"ghost\"]\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(checks.iter().any(|c| c.severity == Severity::Error));
    }

    #[test]
    fn unknown_chain_role_warns_not_errors() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\", \"ghost\"]\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.severity == Severity::Error),
            "{checks:?}"
        );
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("ghost")),
            "{checks:?}"
        );
    }

    #[test]
    fn empty_variants_dir_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        // agents/manager exists with AGENT.md but variants/ holds no files.
        std::fs::create_dir_all(dir.path().join("agents/manager/variants")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let c = checks
            .iter()
            .find(|c| c.message.contains("no prompt variants"))
            .expect("empty-variants warning");
        assert_eq!(c.severity, Severity::Warn);
        assert!(c.message.contains("manager"), "{c:?}");
        assert!(
            c.fix
                .as_deref()
                .is_some_and(|f| f.contains("agents/<role>/variants/<name>.md")),
            "{c:?}"
        );
        // Still not an error — runs work from the base AGENT.md.
        assert!(!checks.iter().any(|c| c.severity == Severity::Error));
    }

    #[test]
    fn role_with_variant_files_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager/variants")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("agents/manager/variants/friendly.md"),
            "Be kind.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("no prompt variants")),
            "{checks:?}"
        );
    }

    #[test]
    fn missing_variants_dir_and_unknown_roles_do_not_double_report() {
        let dir = tempfile::tempdir().unwrap();
        // manager has no variants/ at all; ghost has no agent dir.
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\", \"ghost\"]\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let empty = checks
            .iter()
            .find(|c| c.message.contains("no prompt variants"))
            .expect("empty-variants warning");
        // ghost belongs to the unknown-role warning, not this one.
        assert!(empty.message.contains("manager"), "{empty:?}");
        assert!(!empty.message.contains("ghost"), "{empty:?}");
        assert!(
            checks
                .iter()
                .any(|c| c.message.contains("ghost") && c.severity == Severity::Warn),
            "{checks:?}"
        );
    }

    #[test]
    fn empty_agent_md_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        // agents/manager exists with an empty AGENT.md.
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "   \n\t\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let c = checks
            .iter()
            .find(|c| c.message.contains("empty AGENT.md"))
            .expect("blank-AGENT.md warning");
        assert_eq!(c.severity, Severity::Warn);
        assert!(c.message.contains("manager"), "{c:?}");
        assert!(
            c.fix
                .as_deref()
                .is_some_and(|f| f.contains("agents/<role>/AGENT.md")),
            "{c:?}"
        );
        // Still not an error — the store loads an empty description fine.
        assert!(!checks.iter().any(|c| c.severity == Severity::Error));
    }

    #[test]
    fn nonempty_agent_md_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None); // AGENT.md has content
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("empty AGENT.md")),
            "{checks:?}"
        );
    }

    #[test]
    fn blank_agent_md_of_unknown_role_is_not_double_reported() {
        let dir = tempfile::tempdir().unwrap();
        // manager's AGENT.md is blank; ghost has no agent dir at all.
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\", \"ghost\"]\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let blank = checks
            .iter()
            .find(|c| c.message.contains("empty AGENT.md"))
            .expect("blank-AGENT.md warning");
        // ghost belongs to the unknown-role warning, not this one.
        assert!(blank.message.contains("manager"), "{blank:?}");
        assert!(!blank.message.contains("ghost"), "{blank:?}");
        assert!(
            checks
                .iter()
                .any(|c| c.message.contains("ghost") && c.severity == Severity::Warn),
            "{checks:?}"
        );
    }

    #[test]
    fn empty_variant_file_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        // manager with a blank variant file alongside a good one.
        std::fs::create_dir_all(dir.path().join("agents/manager/variants")).unwrap();
        std::fs::write(
            dir.path().join("agents/manager/AGENT.md"),
            "# Manager\nPlans work.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("agents/manager/variants/friendly.md"),
            "  \n\t\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("agents/manager/variants/task-driven.md"),
            "Be direct.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n[agents.manager]\nvariant = \"task-driven\"\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let c = checks
            .iter()
            .find(|c| c.message.contains("empty prompt variant files"))
            .expect("blank-variant warning");
        assert_eq!(c.severity, Severity::Warn);
        assert!(c.message.contains("manager/variants/friendly.md"), "{c:?}");
        // The non-blank variant is not named.
        assert!(!c.message.contains("task-driven.md"), "{c:?}");
        assert!(
            c.fix.as_deref().is_some_and(|f| f.contains("empty files")),
            "{c:?}"
        );
        // Still not an error — the store loads a blank variant fine.
        assert!(!checks.iter().any(|c| c.severity == Severity::Error));
    }

    #[test]
    fn nonblank_variant_files_are_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None); // no variant files at all
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("empty prompt variant files")),
            "{checks:?}"
        );
        // With content, still silent.
        std::fs::write(
            dir.path().join("agents/manager/variants/friendly.md"),
            "Be kind.\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("empty prompt variant files")),
            "{checks:?}"
        );
        // Empty-variants warning disappears once a variant exists.
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("no prompt variants")),
            "{checks:?}"
        );
    }

    #[test]
    fn blank_variant_of_role_outside_chain_is_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // ghost/ has a blank variant but is not a chain role.
        std::fs::create_dir_all(dir.path().join("agents/ghost/variants")).unwrap();
        std::fs::write(dir.path().join("agents/ghost/variants/x.md"), "").unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("empty prompt variant files")),
            "{checks:?}"
        );
    }

    #[test]
    fn note_ttl_zero_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        std::fs::write(
            dir.path().join("project.toml"),
            format!(
                "{}\n[context]\nnote_ttl_iterations = 0\n",
                std::fs::read_to_string(dir.path().join("project.toml")).unwrap()
            ),
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let c = checks
            .iter()
            .find(|c| c.message.contains("note_ttl_iterations = 0"))
            .expect("note-ttl warning");
        assert_eq!(c.severity, Severity::Warn);
        assert!(
            c.fix
                .as_deref()
                .is_some_and(|f| f.contains("note_ttl_iterations")),
            "{c:?}"
        );
        // And `validate` shares the same lint check.
        let v = validate(&dir.path().join("project.toml")).unwrap();
        assert!(v
            .iter()
            .any(|c| c.message.contains("note_ttl_iterations = 0")));
    }

    #[test]
    fn note_ttl_positive_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        std::fs::write(
            dir.path().join("project.toml"),
            format!(
                "{}\n[context]\nnote_ttl_iterations = 4\n",
                std::fs::read_to_string(dir.path().join("project.toml")).unwrap()
            ),
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("note_ttl")),
            "{checks:?}"
        );
    }

    #[test]
    fn missing_root_dir_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // Point [root] at a directory that doesn't exist (top-level key, so
        // it must go before any table header).
        let cfg = std::fs::read_to_string(dir.path().join("project.toml")).unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            format!("root = \"missing-workspace\"\n{cfg}"),
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let c = checks
            .iter()
            .find(|c| c.message.contains("[root]"))
            .expect("missing-root warning");
        assert_eq!(c.severity, Severity::Warn);
        assert!(
            c.fix
                .as_deref()
                .is_some_and(|f| f.contains("missing-workspace")),
            "{c:?}"
        );
    }

    #[test]
    fn existing_root_dir_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let cfg = std::fs::read_to_string(dir.path().join("project.toml")).unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            format!("root = \"ws\"\n{cfg}"),
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("[root]")),
            "{checks:?}"
        );
    }

    #[test]
    fn retry_zero_attempts_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // RetryConfig rejects nothing at parse time; attempts = 0 is a typo
        // the pipeline clamps to 1, so doctor flags it.
        std::fs::write(
            dir.path().join("project.toml"),
            format!(
                "{}\n[retry]\nattempts = 0\n",
                std::fs::read_to_string(dir.path().join("project.toml")).unwrap()
            ),
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let c = checks
            .iter()
            .find(|c| c.message.contains("[retry] attempts = 0"))
            .expect("retry-attempts warning");
        assert_eq!(c.severity, Severity::Warn);
        assert!(
            c.fix.as_deref().is_some_and(|f| f.contains("attempts")),
            "{c:?}"
        );
        assert!(!checks.iter().any(|c| c.severity == Severity::Error));
    }

    #[test]
    fn retry_attempts_positive_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("[retry] attempts")),
            "{checks:?}"
        );
    }

    #[test]
    fn duplicate_variant_files_warn_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        std::fs::write(
            dir.path().join("agents/manager/variants/friendly.md"),
            "Be kind and helpful.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("agents/manager/variants/copy.md"),
            "Be kind and helpful.\n", // byte-identical
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let c = checks
            .iter()
            .find(|c| c.message.contains("byte-identical variant files"))
            .expect("duplicate-variants warning");
        assert_eq!(c.severity, Severity::Warn);
        assert!(c.message.contains("manager/variants/"), "{c:?}");
        assert!(c.fix.is_some(), "{c:?}");
        assert!(!checks.iter().any(|c| c.severity == Severity::Error));
    }

    #[test]
    fn distinct_and_blank_variants_are_not_reported_as_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // Distinct non-blank content: silent about duplicates.
        std::fs::write(
            dir.path().join("agents/manager/variants/friendly.md"),
            "Be kind.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("agents/manager/variants/task_driven.md"),
            "Focus on tasks.\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("byte-identical variant files")),
            "{checks:?}"
        );
        // Two blank variants are the blank check's job, not the duplicate's.
        std::fs::write(dir.path().join("agents/manager/variants/a.md"), "  \n").unwrap();
        std::fs::write(dir.path().join("agents/manager/variants/b.md"), "\n\n").unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("byte-identical variant files")),
            "{checks:?}"
        );
        assert!(
            checks
                .iter()
                .any(|c| c.message.contains("empty prompt variant files")),
            "{checks:?}"
        );
    }

    #[test]
    fn duplicate_variants_of_role_outside_chain_are_not_reported() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        std::fs::create_dir_all(dir.path().join("agents/ghost/variants")).unwrap();
        std::fs::write(dir.path().join("agents/ghost/variants/a.md"), "Same.\n").unwrap();
        std::fs::write(dir.path().join("agents/ghost/variants/b.md"), "Same.\n").unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("byte-identical variant files")),
            "{checks:?}"
        );
    }

    #[test]
    fn missing_variant_is_error() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), Some("task-driven"));
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(checks.iter().any(|c| c.severity == Severity::Error));
    }

    #[test]
    fn invalid_toml_reports_single_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("project.toml"), "not = valid = toml").unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].severity, Severity::Error);
    }

    #[test]
    fn schema_drift_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let db_path = dir.path().join("orchestra.db");
        let db = crate::Db::open(&db_path).unwrap();
        drop(db);
        // Simulate a db written by another mad-orchestra version.
        let conn = rusqlite::Connection::open(&db_path).unwrap();
        conn.execute(
            "UPDATE schema_meta SET value = '99' WHERE key = 'version'",
            [],
        )
        .unwrap();
        drop(conn);
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let drift = checks
            .iter()
            .find(|c| c.severity == Severity::Warn && c.message.contains("schema version 99"));
        let drift = drift.expect("no schema-drift warning in {checks:?}");
        assert!(
            drift
                .fix
                .as_deref()
                .is_some_and(|f| f.contains("mad-orchestra reset")),
            "drift warning needs an actionable hint: {drift:?}"
        );
        // The db still opens fine — drift is a warning, not an error.
        assert!(
            !checks.iter().any(|c| c.severity == Severity::Error),
            "{checks:?}"
        );
    }

    #[test]
    fn matching_schema_version_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let db = crate::Db::open(&dir.path().join("orchestra.db")).unwrap();
        assert_eq!(db.schema_version().unwrap(), crate::db::SCHEMA_VERSION);
        drop(db);
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("schema version") && c.severity != Severity::Ok),
            "{checks:?}"
        );
    }

    #[test]
    fn validate_passes_with_only_config_checks() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let checks = validate(&dir.path().join("project.toml")).unwrap();
        assert!(
            !checks.iter().any(|c| c.severity == Severity::Error),
            "{checks:?}"
        );
        // No agents/, db, or engine checks happen — validate stays config-only.
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("database") && !c.message.contains("config-only")),
            "{checks:?}"
        );
    }

    #[test]
    fn validate_does_not_need_agent_dirs_or_db() {
        // A project with a missing agents/ dir still validates fine.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"ghost\"]\n",
        )
        .unwrap();
        let checks = validate(&dir.path().join("project.toml")).unwrap();
        assert!(
            !checks.iter().any(|c| c.severity == Severity::Error),
            "{checks:?}"
        );
    }

    #[test]
    fn validate_warns_on_unused_agent_entry() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n\
             [agents.zombie]\ntemperature = 0.1\n",
        )
        .unwrap();
        let checks = validate(&dir.path().join("project.toml")).unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("zombie")),
            "{checks:?}"
        );
    }

    #[test]
    fn validate_warns_on_unused_node_entry() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n\
             [nodes.box3]\nbase_url = \"http://10.0.0.3:8080/v1\"\n",
        )
        .unwrap();
        let checks = validate(&dir.path().join("project.toml")).unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("box3")),
            "{checks:?}"
        );
    }

    #[test]
    fn validate_reports_invalid_config_as_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 0\n",
        )
        .unwrap();
        let checks = validate(&dir.path().join("project.toml")).unwrap();
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].severity, Severity::Error);
    }

    #[test]
    fn doctor_warns_on_large_iterations() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 500\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("500")),
            "{checks:?}"
        );
    }

    #[test]
    fn doctor_silent_on_normal_iterations() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 5\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("unusually large")),
            "{checks:?}"
        );
    }

    #[test]
    fn validate_warns_on_large_iterations() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 200\n",
        )
        .unwrap();
        let checks = validate(&dir.path().join("project.toml")).unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("200")),
            "{checks:?}"
        );
    }

    #[test]
    fn placeholder_model_detection() {
        // Empty / whitespace-only.
        assert_eq!(placeholder_model_description(""), Some("empty"));
        assert_eq!(placeholder_model_description("   "), Some("empty"));
        // Obvious stand-ins (case-insensitive).
        for m in [
            "changeme",
            "ChangeMe",
            "placeholder",
            "TODO",
            "model",
            "example",
            "xxx",
        ] {
            assert_eq!(
                placeholder_model_description(m),
                Some("an obvious placeholder"),
                "{m}"
            );
        }
        // Template leftovers.
        for m in ["your-model-here", "replace-me", "<model-id>"] {
            assert_eq!(
                placeholder_model_description(m),
                Some("a template leftover"),
                "{m}"
            );
        }
        // Real-looking ids are silent.
        for m in [
            "qwen4-35b-a3b",
            "m",
            "gemma-3-12b-it",
            "models/mistral",
            "friendly-model",
        ] {
            assert_eq!(placeholder_model_description(m), None, "{m}");
        }
    }

    #[test]
    fn doctor_warns_on_placeholder_model() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let toml_path = dir.path().join("project.toml");
        std::fs::write(
            &toml_path,
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"changeme\"\n\
             [chain]\nstages = [\"manager\"]\n",
        )
        .unwrap();
        let checks = doctor(&toml_path, false).unwrap();
        let warn = checks
            .iter()
            .find(|c| c.severity == Severity::Warn && c.message.contains("[model] model"))
            .expect("placeholder-model warning");
        assert!(warn.fix.as_deref().unwrap().contains("qwen4-35b-a3b"));
        // The healthy-project fixture (model = "m") never warns.
        write_project(dir.path(), None);
        let checks = doctor(&toml_path, false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("[model] model")),
            "{checks:?}"
        );
    }

    #[test]
    fn validate_warns_on_empty_model() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"  \"\n\
             [chain]\nstages = [\"manager\"]\n",
        )
        .unwrap();
        let checks = validate(&dir.path().join("project.toml")).unwrap();
        assert!(
            checks
                .iter()
                .any(|c| c.severity == Severity::Warn && c.message.contains("model is empty")),
            "{checks:?}"
        );
    }

    #[test]
    fn lint_warnings_carry_fix_hints() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 500\n\
             [agents.zombie]\ntemperature = 0.1\n\
             [nodes.box9]\nbase_url = \"http://10.0.0.9:8080/v1\"\n",
        )
        .unwrap();
        let checks = validate(&dir.path().join("project.toml")).unwrap();
        let zombie = checks
            .iter()
            .find(|c| c.message.contains("zombie"))
            .expect("unused-agent warning");
        assert!(zombie.fix.as_deref().unwrap().contains("[agents.zombie]"));
        let node = checks.iter().find(|c| c.message.contains("box9")).unwrap();
        assert!(node.fix.as_deref().unwrap().contains("[nodes.box9]"));
        let iters = checks
            .iter()
            .find(|c| c.message.contains("unusually large"))
            .unwrap();
        assert!(iters.fix.as_deref().unwrap().contains("chain.iterations"));
    }

    #[test]
    fn plain_http_remote_warns_without_api_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents/manager")).unwrap();
        std::fs::write(dir.path().join("agents/manager/AGENT.md"), "# Manager\n").unwrap();
        std::fs::write(
            dir.path().join("project.toml"),
            "[model]\nbase_url = \"http://10.0.0.5:8080/v1\"\nmodel = \"m\"\n\
             [chain]\nstages = [\"manager\"]\n",
        )
        .unwrap();
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let c = checks
            .iter()
            .find(|c| c.message.contains("plain HTTP"))
            .expect("plain-http warning");
        assert!(c.message.contains("10.0.0.5"));
        assert!(c.fix.is_some());
    }

    #[test]
    fn plain_http_loopback_and_https_are_silent() {
        assert_eq!(plain_http_remote("http://127.0.0.1:8080/v1"), None);
        assert_eq!(plain_http_remote("http://localhost:8080/v1"), None);
        assert_eq!(plain_http_remote("https://10.0.0.5:8080/v1"), None);
        assert_eq!(
            plain_http_remote("http://10.0.0.5:8080/v1").as_deref(),
            Some("10.0.0.5")
        );
    }

    #[test]
    fn host_port_parsing() {
        use std::net::{IpAddr, Ipv4Addr};
        let addr = host_port_of("http://127.0.0.1:8080/v1").unwrap();
        assert_eq!(addr.port(), 8080);
        assert_eq!(addr.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        // default ports from scheme
        assert_eq!(host_port_of("http://localhost/v1").unwrap().port(), 80);
        assert_eq!(host_port_of("https://localhost").unwrap().port(), 443);
        // garbage
        assert!(host_port_of("not a url").is_none());
        assert!(host_port_of("http:///v1").is_none());
    }

    #[test]
    fn db_dir_not_writable_warns_with_hint() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // Read-only workspace: the db dir probe fails.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o500))
            .expect("chmod a-w");
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let warn = checks
            .iter()
            .find(|c| c.severity == Severity::Warn && c.message.contains("not writable"))
            .expect("unwritable db dir should warn");
        assert!(warn.fix.as_deref().is_some_and(|f| f.contains("chmod")));
        // Restore write access so the tempdir can clean itself up; the check
        // goes silent again.
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755))
            .expect("chmod +w");
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("not writable")),
            "{checks:?}"
        );
    }

    #[test]
    fn writable_db_dir_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("not writable")),
            "{checks:?}"
        );
        // The probe cleans up after itself.
        let leftovers: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with(".mad-orchestra-write-probe")
            })
            .collect();
        assert!(
            leftovers.is_empty(),
            "probe file left behind: {leftovers:?}"
        );
    }

    #[test]
    fn git_tracked_db_files_warns() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // A workspace that is a git repo with the db file staged.
        std::fs::write(dir.path().join("orchestra.db"), b"").unwrap();
        let git = |args: &[&str]| {
            std::process::Command::new("git")
                .args(args)
                .current_dir(dir.path())
                .status()
                .expect("running git")
        };
        assert!(git(&["init", "-q"]).success());
        assert!(git(&["add", "orchestra.db"]).success());
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        let warn = checks
            .iter()
            .find(|c| c.severity == Severity::Warn && c.message.contains("tracked by git"))
            .expect("tracked db file should warn");
        assert!(warn.message.contains("orchestra.db"));
        assert!(warn.fix.is_some());
    }

    #[test]
    fn non_git_workspace_is_silent_about_tracked_db() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("tracked by git")),
            "{checks:?}"
        );
    }

    #[test]
    fn snapshot_git_without_repo_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let project = dir.path().join("project.toml");
        let toml = std::fs::read_to_string(&project).unwrap();
        std::fs::write(&project, format!("{toml}\n[snapshot]\ngit = true\n")).unwrap();

        // No .git in the workspace: warning with a `git init` fix hint.
        let checks = doctor(&project, false).unwrap();
        let warn = checks
            .iter()
            .find(|c| c.severity == Severity::Warn && c.message.contains("not a git repository"))
            .expect("snapshot git without a repo should warn");
        assert!(warn.fix.as_deref().unwrap_or("").contains("git init"));

        // A .git directory (repo or worktree marker) makes it silent.
        std::fs::create_dir(dir.path().join(".git")).unwrap();
        let checks = doctor(&project, false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("not a git repository")),
            "{checks:?}"
        );
    }

    #[test]
    fn auto_vacuum_without_db_warns_with_hint() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        let project = dir.path().join("project.toml");
        let toml = std::fs::read_to_string(&project).unwrap();
        std::fs::write(
            &project,
            format!("{toml}\n[maintenance]\nauto_vacuum_mb = 10\n"),
        )
        .unwrap();

        // No db file yet: warning with a fix hint.
        let checks = doctor(&project, false).unwrap();
        let warn = checks
            .iter()
            .find(|c| c.severity == Severity::Warn && c.message.contains("auto_vacuum_mb"))
            .expect("auto_vacuum without a db should warn");
        assert!(warn.fix.is_some());

        // Once the db exists: silent.
        std::fs::write(dir.path().join("orchestra.db"), b"").unwrap();
        let checks = doctor(&project, false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("auto_vacuum_mb")),
            "{checks:?}"
        );
    }

    #[test]
    fn fresh_project_without_maintenance_config_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // No [maintenance] section and no db: nothing to warn about.
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks.iter().any(|c| c.message.contains("auto_vacuum_mb")),
            "{checks:?}"
        );
    }

    #[test]
    fn snapshot_git_disabled_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        write_project(dir.path(), None);
        // Default config (snapshot off) never warns about the missing repo.
        let checks = doctor(&dir.path().join("project.toml"), false).unwrap();
        assert!(
            !checks
                .iter()
                .any(|c| c.message.contains("not a git repository")),
            "{checks:?}"
        );
    }

    /// Write a file of exactly `bytes` size (sparse-friendly: seek + write).
    fn write_sized_file(path: &Path, bytes: u64) {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::File::create(path).unwrap();
        f.set_len(bytes).unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        f.write_all(&[0u8; 16]).unwrap();
    }

    #[test]
    fn stale_sidecar_check_flags_crash_residue() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("orchestra.db");
        std::fs::write(&db_path, vec![0u8; 1024]).unwrap();
        // No sidecars: nothing to report.
        assert!(stale_sidecar_check(&db_path).is_none());
        // A trivially small -wal is normal churn, not residue.
        let wal = dir.path().join("orchestra.db-wal");
        std::fs::write(&wal, vec![0u8; 64]).unwrap();
        assert!(stale_sidecar_check(&db_path).is_none());
        // A non-trivial -wal (and -shm) is reported with the fix hint.
        std::fs::write(&wal, vec![0u8; (STALE_SIDECAR_MIN_BYTES + 1) as usize]).unwrap();
        std::fs::write(dir.path().join("orchestra.db-shm"), vec![0u8; 4096]).unwrap();
        let check = stale_sidecar_check(&db_path).expect("sidecar reported");
        assert_eq!(check.id, "db.stale_sidecar");
        assert!(check.message.contains("orchestra.db-wal"));
        assert!(check.fix.as_deref().unwrap().contains("db maintain"));
        // Removing the wal clears the warning.
        std::fs::remove_file(&wal).unwrap();
        assert!(stale_sidecar_check(&db_path).is_none());
    }

    #[test]
    fn wal_starvation_check_flags_oversized_wal() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestra.db");
        // No wal at all: silent.
        write_sized_file(&db, 1024);
        assert!(wal_starvation_check(&db).is_none());

        // A small wal (below the floor) is fine even at a big ratio.
        write_sized_file(&dir.path().join("orchestra.db-wal"), 1024);
        assert!(wal_starvation_check(&db).is_none());

        // A big wal dwarfing the main db: warn, with an actionable hint.
        let big_wal = WAL_STARVATION_MIN_BYTES + 1;
        let small_db = WAL_STARVATION_MIN_BYTES / (2 * WAL_STARVATION_RATIO);
        write_sized_file(&db, small_db);
        write_sized_file(&dir.path().join("orchestra.db-wal"), big_wal);
        let check = wal_starvation_check(&db).expect("oversized wal should warn");
        assert_eq!(check.severity, Severity::Warn);
        assert!(check.message.contains("wal"), "{check:?}");
        assert!(check.message.contains("checkpoint"), "{check:?}");
        assert!(check
            .fix
            .as_deref()
            .is_some_and(|f| f.contains("db maintain")));

        // A wal above the floor but within the ratio of the db: silent.
        write_sized_file(&db, big_wal);
        assert!(wal_starvation_check(&db).is_none());
    }

    #[test]
    fn wal_starvation_check_survives_missing_db_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestra.db");
        // A wal without the main db (deleted-db residue): treated as a db of
        // size 0, so anything over the floor warns.
        write_sized_file(
            &dir.path().join("orchestra.db-wal"),
            WAL_STARVATION_MIN_BYTES * 2,
        );
        assert!(wal_starvation_check(&db).is_some());
    }

    #[test]
    fn disk_space_check_threshold_covers_db_plus_headroom() {
        // Below the headroom floor (no db yet) → warn.
        assert!(disk_space_should_warn(DISK_HEADROOM_BYTES - 1, 0));
        // At or above the floor → no warn.
        assert!(!disk_space_should_warn(DISK_HEADROOM_BYTES, 0));
        // The db size counts toward the requirement: db 1 GiB with exactly
        // the headroom free → warn; headroom above the db size → ok.
        let db = 1024 * 1024 * 1024;
        assert!(disk_space_should_warn(db + DISK_HEADROOM_BYTES - 1, db));
        assert!(!disk_space_should_warn(db + DISK_HEADROOM_BYTES, db));
        // Zero free always warns (and never overflows the saturating add).
        assert!(disk_space_should_warn(0, u64::MAX));
    }

    #[test]
    fn disk_space_check_probes_real_filesystem() {
        // The tempdir lives on a real filesystem with space: the probe must
        // succeed and (on any machine with >128 MiB free) stay silent.
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("orchestra.db");
        let free = free_space_bytes(dir.path()).expect("statvfs on tempdir");
        assert!(free > 0, "tempdir filesystem should report free space");
        if free >= DISK_HEADROOM_BYTES {
            assert!(db_disk_space_check(&db).is_none());
        }
    }
}
