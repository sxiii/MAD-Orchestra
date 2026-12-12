//! MAD-Orchestra CLI.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "mad-orchestra",
    version,
    about = "Sequential multi-agent orchestrator"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

/// Maintenance actions for the `db` subcommand.
#[derive(clap::ValueEnum, Clone, Copy, PartialEq, Eq)]
enum DbAction {
    /// Rebuild the database file to reclaim free pages (`VACUUM`).
    Vacuum,
    /// Check database file health (`PRAGMA integrity_check`).
    IntegrityCheck,
    /// Show the database file size and per-table row counts.
    Stats,
    /// Refresh SQLite's query-planner statistics (`ANALYZE`).
    Analyze,
    /// Full cleanup bundle: integrity check, VACUUM, ANALYZE, then a stats
    /// summary.
    Maintain,
}

#[derive(Subcommand)]
enum Command {
    /// Run the chain for the given project.
    Run {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
        /// Override model base URL (e.g. http://127.0.0.1:8080/v1).
        #[arg(long)]
        base_url: Option<String>,
        /// Print the resolved chain, agents, variants, and nodes without
        /// touching the engine or database, then exit.
        #[arg(long)]
        dry_run: bool,
    },
    /// Scaffold an agents/ directory and project.toml template.
    Init {
        /// Target directory.
        #[arg(default_value = ".")]
        dir: PathBuf,
    },
    /// Print runs, notes, and scores from the project database.
    Show {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
        /// Append per-run token usage (prompt/completion) and a total line.
        #[arg(long)]
        tokens: bool,
        /// Emit JSON (runs/notes/scores/token_totals, same shape as `export`)
        /// instead of the human-readable overview.
        #[arg(long)]
        json: bool,
    },
    /// List notes from the project database (read-only).
    Notes {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
        /// Only notes addressed to this role (broadcasts included).
        #[arg(long)]
        to: Option<String>,
        /// Only notes written by this role.
        #[arg(long)]
        from: Option<String>,
        /// Only notes from this iteration.
        #[arg(long)]
        iteration: Option<u32>,
        /// Keep only the newest N matches.
        #[arg(long)]
        limit: Option<usize>,
        /// Skip the newest N matches before `--limit` applies (pagination).
        #[arg(long)]
        offset: Option<usize>,
        /// Emit JSON instead of the human-readable listing.
        #[arg(long)]
        json: bool,
    },
    /// List runs from the project database (read-only).
    Runs {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
        /// Only runs of this role.
        #[arg(long)]
        role: Option<String>,
        /// Only runs from this iteration.
        #[arg(long)]
        iteration: Option<u32>,
        /// Only failed runs.
        #[arg(long)]
        failed: bool,
        /// Keep only the newest N matches.
        #[arg(long)]
        limit: Option<usize>,
        /// Skip the newest N matches before `--limit` applies (pagination).
        #[arg(long)]
        offset: Option<usize>,
        /// Emit JSON instead of the human-readable listing.
        #[arg(long)]
        json: bool,
        /// Append per-run token usage (prompt/completion) to each line.
        #[arg(long)]
        tokens: bool,
    },
    /// Dump runs, notes, and scores as JSON (for external tooling).
    Export {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
        /// Pretty-printed JSON (the default).
        #[arg(long, conflicts_with = "compact")]
        pretty: bool,
        /// Single-line JSON.
        #[arg(long, conflicts_with = "pretty")]
        compact: bool,
        /// Write the JSON to this file instead of stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Narrow the dump to one agent role (runs, authored notes, scores,
        /// token totals).
        #[arg(long)]
        role: Option<String>,
        /// Narrow the dump to one iteration (runs, notes, scores, token
        /// totals); conflicts with `--role`.
        #[arg(long, conflicts_with = "role")]
        iteration: Option<u32>,
        /// Cumulative dump from this iteration onward (`iteration >= N`);
        /// generalizes `--iteration`, conflicts with `--role`/`--iteration`.
        #[arg(long, conflicts_with_all = ["role", "iteration"])]
        since: Option<u32>,
    },
    /// Wipe the database and STATE.md for a fresh run (PLAN.md is kept).
    Reset {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
    },
    /// Maintain the project database: `vacuum` reclaims free pages,
    /// `integrity-check` runs SQLite's PRAGMA integrity_check, `stats` shows
    /// the db file size and per-table row counts, `analyze` refreshes the
    /// query planner statistics, and `maintain` runs the full cleanup bundle
    /// (integrity check + vacuum + analyze, then a stats summary); `--json`
    /// emits a machine-readable object for `stats` and `maintain`.
    Db {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
        /// Maintenance action to perform.
        action: DbAction,
        /// Emit JSON instead of the human-readable output (`db stats` and
        /// `db maintain` only).
        #[arg(long)]
        json: bool,
    },
    /// Validate project.toml only (parse + lint; no agents/, db, or engine).
    Validate {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
    },
    /// Preflight a project: config validity, agent files, engine reachability.
    Doctor {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
        /// Skip the engine reachability probe.
        #[arg(long)]
        no_engine: bool,
    },
    /// Serve the read-only API over the project database.
    Serve {
        /// Path to project.toml.
        #[arg(long, default_value = "project.toml")]
        project: PathBuf,
        /// Bind address.
        #[arg(long, default_value = "127.0.0.1:7878")]
        addr: String,
    },
    /// Print a shell completion script (install it per your shell's docs).
    Completions {
        /// Target shell (e.g. bash, zsh, fish).
        shell: clap_complete::Shell,
    },
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,mad_orchestra=debug".into()),
        )
        .init();
    if let Err(e) = run().await {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

async fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Run {
            project,
            base_url,
            dry_run,
        } => {
            if dry_run {
                cmd_dry_run(&project, base_url.as_deref())
            } else {
                cmd_run(&project, base_url).await
            }
        }
        Command::Init { dir } => cmd_init(&dir),
        Command::Show {
            project,
            tokens,
            json,
        } => cmd_show(&project, tokens, json),
        Command::Notes {
            project,
            to,
            from,
            iteration,
            limit,
            offset,
            json,
        } => cmd_notes(&project, to, from, iteration, limit, offset, json),
        Command::Runs {
            project,
            role,
            iteration,
            failed,
            limit,
            offset,
            json,
            tokens,
        } => cmd_runs(
            &project,
            &RunsArgs {
                role: role.as_deref(),
                iteration,
                failed,
                limit,
                offset,
                json,
                tokens,
            },
        ),
        Command::Export {
            project,
            compact,
            role,
            iteration,
            since,
            out,
            ..
        } => cmd_export(
            &project,
            compact,
            role.as_deref(),
            iteration,
            since,
            out.as_deref(),
        ),
        Command::Reset { project } => cmd_reset(&project),
        Command::Db {
            project,
            action,
            json,
        } => cmd_db(&project, action, json),
        Command::Validate { project } => cmd_validate(&project),
        Command::Doctor { project, no_engine } => cmd_doctor(&project, !no_engine),
        Command::Serve { project, addr } => {
            let db_path = db_path_for(&project)?;
            mad_orchestra::api::serve(&db_path, &addr).await
        }
        Command::Completions { shell } => cmd_completions(shell),
    }
}

/// Print a completion script for the requested shell to stdout.
fn cmd_completions(shell: clap_complete::Shell) -> Result<()> {
    let mut cmd = <Cli as clap::CommandFactory>::command();
    clap_complete::generate(shell, &mut cmd, "mad-orchestra", &mut std::io::stdout());
    Ok(())
}

/// Workspace root for a project: its `root` key, else the config's directory.
fn workspace_for(project: &Path) -> Result<PathBuf> {
    let cfg = mad_orchestra::ProjectConfig::load(project)?;
    let dir = project
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(match cfg.root {
        Some(root) => dir.join(root),
        None => dir.to_path_buf(),
    })
}

fn db_path_for(project: &Path) -> Result<PathBuf> {
    Ok(workspace_for(project)?.join("orchestra.db"))
}

/// Parent directory of the project file, for commands that can work without
/// a readable config (e.g. `export` warns and omits its `pipeline` section
/// instead of failing). The `root` override is unavailable in that case.
fn project_dir_fallback(project: &Path) -> PathBuf {
    project
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

async fn cmd_run(project: &Path, base_url: Option<String>) -> Result<()> {
    use mad_orchestra::{
        config::{AgentStore, ProjectConfig},
        engine::EngineRegistry,
        pipeline::ensure_plan_md,
        Db, Pipeline,
    };

    let mut cfg = ProjectConfig::load(project)?;
    if let Some(url) = base_url {
        cfg.model.base_url = url;
    }
    cfg.validate()?;
    for role in cfg.unused_agents() {
        tracing::warn!("[agents] entry `{role}` is not used by any chain stage (dead config)");
    }
    for node in cfg.unused_nodes() {
        tracing::warn!("[nodes] entry `{node}` is not selected by any agent (dead config)");
    }
    if let Some(n) = cfg.warn_large_iterations() {
        tracing::warn!("chain.iterations = {n} — unusually large, check for typos");
    }
    for line in cfg.active_env_overrides().describe() {
        tracing::info!("{line}");
    }
    let workspace = workspace_for(project)?;
    let store = AgentStore::load(&workspace.join("agents"), &cfg)?;
    for role in store.unknown_stage_roles(&cfg) {
        tracing::warn!("chain stage `{role}` has no agent dir; stage will be skipped");
    }
    let db = Db::open(&db_path_for(project)?)?;
    let stages = cfg.chain.stages();
    ensure_plan_md(&workspace, &stages)?;

    let engines =
        EngineRegistry::<mad_orchestra::engine::RigEngine>::from_config(&cfg.model, &cfg.nodes)?;
    let mut pipeline = Pipeline::new(
        &db,
        &engines,
        &store,
        &cfg.agents,
        &stages,
        cfg.chain.iterations,
        workspace.clone(),
        cfg.context.clone(),
        cfg.retry.clone(),
    );
    let report = pipeline.run().await?;
    println!(
        "done: {} iterations, {} ok, {} failed, {} skipped",
        report.iterations_run, report.stages_ok, report.stages_failed, report.stages_skipped
    );
    let _ = workspace;
    Ok(())
}

/// Print the resolved chain, agents, variants, and node assignments without
/// touching the engine or database. Useful for CI and debugging config.
fn cmd_dry_run(project: &Path, base_url_override: Option<&str>) -> Result<()> {
    use mad_orchestra::config::{AgentStore, ProjectConfig};

    let mut cfg = ProjectConfig::load(project)?;
    if let Some(url) = base_url_override {
        cfg.model.base_url = url.to_string();
    }
    cfg.validate()?;

    // --- model section ---
    println!("== model ==");
    println!("  base_url: {}", cfg.model.base_url);
    println!("  model: {}", cfg.model.model);
    println!("  temperature: {}", cfg.model.temperature);
    println!("  max_tokens: {}", cfg.model.max_tokens);
    println!("  streaming: {}", cfg.model.streaming);
    if cfg.model.api_key.is_some() {
        println!("  api_key: <set>");
    }

    // --- env overrides ---
    for line in cfg.active_env_overrides().describe() {
        println!("  (env) {line}");
    }

    // --- chain section ---
    println!("\n== chain ({} iterations) ==", cfg.chain.iterations);
    let stages = cfg.chain.stages();
    for (i, stage) in stages.iter().enumerate() {
        match stage {
            mad_orchestra::config::Stage::One(role) => {
                let sel = cfg.selection_of(role);
                let variant = sel.and_then(|s| s.variant.as_deref());
                let node = sel.and_then(|s| s.node.as_deref());
                let temp = sel.and_then(|s| s.temperature);
                let mt = sel.and_then(|s| s.max_tokens);
                let mut parts = Vec::new();
                if let Some(v) = variant {
                    parts.push(format!("variant={v}"));
                }
                if let Some(n) = node {
                    parts.push(format!("node={n}"));
                }
                if let Some(t) = temp {
                    parts.push(format!("temp={t}"));
                }
                if let Some(mt) = mt {
                    parts.push(format!("max_tokens={mt}"));
                }
                let extra = if parts.is_empty() {
                    String::new()
                } else {
                    format!(" [{}]", parts.join(", "))
                };
                println!("  stage {}: {role}{extra}", i + 1);
            }
            mad_orchestra::config::Stage::Group(roles) => {
                println!("  stage {} (parallel): [{}]", i + 1, roles.join(", "));
                for role in roles {
                    let sel = cfg.selection_of(role);
                    let variant = sel.and_then(|s| s.variant.as_deref());
                    let node = sel.and_then(|s| s.node.as_deref());
                    let temp = sel.and_then(|s| s.temperature);
                    let mut parts = Vec::new();
                    if let Some(v) = variant {
                        parts.push(format!("variant={v}"));
                    }
                    if let Some(n) = node {
                        parts.push(format!("node={n}"));
                    }
                    if let Some(t) = temp {
                        parts.push(format!("temp={t}"));
                    }
                    let extra = if parts.is_empty() {
                        String::new()
                    } else {
                        format!("  ({})", parts.join(", "))
                    };
                    println!("    - {role}{extra}");
                }
            }
        }
    }

    // --- nodes section ---
    if !cfg.nodes.is_empty() {
        println!("\n== nodes ==");
        for (name, node) in &cfg.nodes {
            println!("  {name}: {} (streaming={})", node.base_url, node.streaming);
        }
    }

    // --- context budget ---
    println!("\n== context ==");
    println!(
        "  note_max_chars={}, state_max_chars={}, state_max_entries={}, note_ttl={:?}",
        cfg.context.note_max_chars,
        cfg.context.state_max_chars,
        cfg.context.state_max_entries,
        cfg.context.note_ttl_iterations,
    );

    // --- retry ---
    println!("\n== retry ==");
    println!(
        "  attempts={}, delay_ms={}",
        cfg.retry.attempts, cfg.retry.delay_ms
    );

    // --- agent status ---
    let workspace = workspace_for(project)?;
    let agents_dir = workspace.join("agents");
    if agents_dir.is_dir() {
        let store = AgentStore::load(&agents_dir, &cfg)?;
        let unknown = store.unknown_stage_roles(&cfg);
        println!("\n== agents on disk ==");
        for (name, desc) in store.roster() {
            let sel = cfg.selection_of(&name);
            let variant = sel.and_then(|s| s.variant.as_deref());
            let has_variant = if let Some(v) = variant {
                format!(" (variant: {v})")
            } else {
                String::new()
            };
            println!("  {name}{has_variant}: {desc}");
        }
        if !unknown.is_empty() {
            println!(
                "\n  WARNING: stages reference roles not on disk: {}",
                unknown.join(", ")
            );
        }
    } else {
        println!("\n== agents on disk ==\n  (no agents/ directory)");
    }

    // --- warnings ---
    let unused_agents = cfg.unused_agents();
    let unused_nodes = cfg.unused_nodes();
    if !unused_agents.is_empty()
        || !unused_nodes.is_empty()
        || cfg.warn_large_iterations().is_some()
    {
        println!("\n== warnings ==");
        for role in &unused_agents {
            println!("  [agents] `{role}` is not used by any chain stage");
        }
        for node in &unused_nodes {
            println!("  [nodes] `{node}` is not selected by any agent");
        }
        if let Some(n) = cfg.warn_large_iterations() {
            println!("  chain.iterations = {n} (unusually large)");
        }
    }

    // Don't touch the DB or PLAN.md — dry-run is read-only.
    Ok(())
}

fn cmd_init(dir: &Path) -> Result<()> {
    let agents = dir.join("agents");
    let defaults: [(&str, &str); 5] = [
        (
            "manager",
            "Plans work, sets scope and limits, reads state, decides next steps.",
        ),
        ("developer", "Writes and modifies code per the plan."),
        ("tester", "Tests the software written by the team."),
        ("deployer", "Deploys tested software."),
        (
            "verifyer",
            "Verifies outcomes and may suggest skipping stages next iteration.",
        ),
    ];
    for (role, desc) in &defaults {
        let role_dir = agents.join(role);
        std::fs::create_dir_all(role_dir.join("variants"))
            .with_context(|| format!("creating {}", role_dir.display()))?;
        let agent_md = role_dir.join("AGENT.md");
        if !agent_md.exists() {
            std::fs::write(&agent_md, format!("# {role}\n\n{desc}\n"))?;
        }
        let variants = role_dir.join("variants");
        if variants
            .read_dir()
            .map(|mut d| d.next().is_none())
            .unwrap_or(true)
        {
            std::fs::write(
                variants.join("default.md"),
                format!("Work as the {role}. Be precise and terse.\n"),
            )?;
        }
    }
    let toml_path = dir.join("project.toml");
    if !toml_path.exists() {
        std::fs::write(
            &toml_path,
            r#"[model]
base_url = "http://127.0.0.1:8080/v1"   # MAD-Engine OpenAI-compatible endpoint
model = "qwen4-35b-a3b"
temperature = 0.7
max_tokens = 2048

[chain]
stages = ["manager", "developer", "tester", "deployer", "verifyer"]
iterations = 2

[agents.manager]
variant = "default"
"#,
        )?;
    }
    println!("initialized {} (agents/, project.toml)", dir.display());
    Ok(())
}

fn cmd_show(project: &Path, tokens: bool, json: bool) -> Result<()> {
    let db = mad_orchestra::Db::open(&db_path_for(project)?)?;
    if json {
        // Machine-readable overview: same shape as `export` (runs, notes,
        // scores, token_totals).
        println!("{}", serde_json::to_string_pretty(&db.export_json()?)?);
        return Ok(());
    }
    println!("== runs ==");
    let runs = db.all_runs()?;
    for r in &runs {
        println!("{}", format_run_line(r, tokens));
    }
    if tokens && !runs.is_empty() {
        let total_p: u64 = runs
            .iter()
            .filter_map(|r| r.prompt_tokens)
            .map(u64::from)
            .sum();
        let total_c: u64 = runs
            .iter()
            .filter_map(|r| r.completion_tokens)
            .map(u64::from)
            .sum();
        println!("  total tokens: {total_p} prompt / {total_c} completion");
    }
    println!("== notes ==");
    for n in db.all_notes()? {
        println!(
            "  #{} iter{} {} -> {}: {}",
            n.id,
            n.iteration,
            n.from_role,
            if n.to_role.is_empty() {
                "team".into()
            } else {
                n.to_role.clone()
            },
            n.body
        );
    }
    println!("== scores ==");
    for s in db.all_scores()? {
        println!("  #{} iter{} {}: {:.2}", s.id, s.iteration, s.role, s.score);
    }
    Ok(())
}

/// One human-readable line for a run record (shared by `show` and `runs`).
/// `tokens` controls whether per-run token usage is appended (opt-in via
/// `runs --tokens` / `show --tokens`; off by default for a short line).
fn format_run_line(r: &mad_orchestra::db::Run, tokens: bool) -> String {
    let token_suffix = if tokens {
        format!(
            " (tok {}/{})",
            r.prompt_tokens.unwrap_or(0),
            r.completion_tokens.unwrap_or(0)
        )
    } else {
        String::new()
    };
    format!(
        "  #{} iter{} stage{} {} [{}]{}{}{}",
        r.id,
        r.iteration,
        r.stage,
        r.role,
        if r.ok { "ok" } else { "FAIL" },
        r.variant
            .as_deref()
            .map(|v| format!(" ({v})"))
            .unwrap_or_default(),
        r.error
            .as_deref()
            .map(|e| format!(" — {e}"))
            .unwrap_or_default(),
        token_suffix
    )
}

/// Argument bundle for [`cmd_runs`] (kept in a struct to stay under the
/// clippy argument-count limit).
struct RunsArgs<'a> {
    role: Option<&'a str>,
    iteration: Option<u32>,
    failed: bool,
    limit: Option<usize>,
    offset: Option<usize>,
    json: bool,
    tokens: bool,
}

fn cmd_runs(project: &Path, args: &RunsArgs<'_>) -> Result<()> {
    use mad_orchestra::db::RunFilter;

    let db = mad_orchestra::Db::open(&db_path_for(project)?)?;
    let filter = RunFilter {
        role: args.role,
        iteration: args.iteration,
        failed: if args.failed { Some(true) } else { None },
        limit: args.limit,
        offset: args.offset,
    };
    let runs = db.query_runs(&filter)?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&runs)?);
        return Ok(());
    }
    for r in &runs {
        println!("{}", format_run_line(r, args.tokens));
    }
    if runs.is_empty() {
        println!("no runs match the filters");
    }
    if args.tokens && !runs.is_empty() {
        let total_p: u64 = runs
            .iter()
            .filter_map(|r| r.prompt_tokens)
            .map(u64::from)
            .sum();
        let total_c: u64 = runs
            .iter()
            .filter_map(|r| r.completion_tokens)
            .map(u64::from)
            .sum();
        println!("  total tokens: {total_p} prompt / {total_c} completion");
    }
    Ok(())
}

fn cmd_notes(
    project: &Path,
    to: Option<String>,
    from: Option<String>,
    iteration: Option<u32>,
    limit: Option<usize>,
    offset: Option<usize>,
    json: bool,
) -> Result<()> {
    use mad_orchestra::db::NoteFilter;

    let db = mad_orchestra::Db::open(&db_path_for(project)?)?;
    let filter = NoteFilter {
        to: to.as_deref(),
        from: from.as_deref(),
        iteration,
        limit,
        offset,
    };
    let notes = db.query_notes(&filter)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&notes)?);
        return Ok(());
    }
    for n in &notes {
        println!(
            "  #{} iter{} {} -> {}: {}",
            n.id,
            n.iteration,
            n.from_role,
            if n.to_role.is_empty() {
                "team".into()
            } else {
                n.to_role.clone()
            },
            n.body
        );
    }
    if notes.is_empty() {
        println!("no notes match the filters");
    }
    Ok(())
}

fn cmd_export(
    project: &Path,
    compact: bool,
    role: Option<&str>,
    iteration: Option<u32>,
    since: Option<u32>,
    out: Option<&Path>,
) -> Result<()> {
    // The data dump works even when project.toml is missing or invalid —
    // only the `pipeline` section is then omitted (with a warning below).
    // Fall back to the db next to the project file for db-path resolution.
    let db_path = match mad_orchestra::config::ProjectConfig::load(project) {
        Ok(_) => db_path_for(project)?,
        Err(_) => project_dir_fallback(project).join("orchestra.db"),
    };
    let db = mad_orchestra::Db::open(&db_path)?;
    let mut value = if let Some(role) = role {
        db.export_json_role(role)?
    } else if let Some(iteration) = iteration {
        db.export_json_iteration(iteration)?
    } else if let Some(since) = since {
        db.export_json_since(since)?
    } else {
        db.export_json()?
    };
    // Make the dump self-describing: when project.toml loads, record the
    // resolved pipeline (stage roles + iteration count) alongside the data.
    match mad_orchestra::config::ProjectConfig::load(project) {
        Ok(cfg) => {
            if let Some(obj) = value.as_object_mut() {
                obj.insert("pipeline".to_string(), pipeline_section(&cfg));
            }
        }
        Err(err) => {
            eprintln!("warning: cannot read pipeline config, omitting `pipeline` section: {err}");
        }
    }
    let text = if compact {
        serde_json::to_string(&value)?
    } else {
        serde_json::to_string_pretty(&value)?
    };
    match out {
        Some(path) => {
            std::fs::write(path, format!("{text}\n"))
                .with_context(|| format!("writing export to {}", path.display()))?;
        }
        None => println!("{text}"),
    }
    Ok(())
}

/// The `pipeline` section of an export: resolved chain stages (each a role
/// string or a parallel group) and the configured iteration count.
fn pipeline_section(cfg: &mad_orchestra::config::ProjectConfig) -> serde_json::Value {
    use mad_orchestra::config::Stage;
    let stages: Vec<serde_json::Value> = cfg
        .chain
        .stages()
        .iter()
        .map(|stage| match stage {
            Stage::One(role) => serde_json::Value::String(role.clone()),
            Stage::Group(roles) => serde_json::Value::Array(
                roles
                    .iter()
                    .cloned()
                    .map(serde_json::Value::String)
                    .collect(),
            ),
        })
        .collect();
    serde_json::json!({
        "iterations": cfg.chain.iterations,
        "stages": stages,
    })
}

fn cmd_doctor(project: &Path, check_engine: bool) -> Result<()> {
    let checks = mad_orchestra::doctor::doctor(project, check_engine)?;
    report_checks(&checks)
}

fn cmd_validate(project: &Path) -> Result<()> {
    let checks = mad_orchestra::doctor::validate(project)?;
    report_checks(&checks)
}

/// Print a check list; fail if any check is an error.
fn report_checks(checks: &[mad_orchestra::doctor::Check]) -> Result<()> {
    use mad_orchestra::doctor::Severity;

    let mut problems = 0;
    for c in checks {
        let tag = match c.severity {
            Severity::Ok => "ok  ",
            Severity::Warn => "warn",
            Severity::Error => "FAIL",
        };
        println!("[{tag}] {}", c.message);
        if c.severity == Severity::Error {
            problems += 1;
        }
    }
    if problems > 0 {
        anyhow::bail!("{problems} problem(s) found");
    }
    println!("all checks passed");
    Ok(())
}

/// Run database maintenance: VACUUM (report file size before/after) or
/// PRAGMA integrity_check (exit non-zero when the db reports a problem).
fn cmd_db(project: &Path, action: DbAction, json: bool) -> Result<()> {
    if json && action != DbAction::Stats && action != DbAction::Maintain {
        anyhow::bail!("--json is only supported for `db stats`/`db maintain`");
    }
    let db_path = db_path_for(project)?;
    let db = mad_orchestra::Db::open(&db_path)?;
    match action {
        DbAction::Vacuum => {
            let before = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            db.vacuum()?;
            let after = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            println!(
                "vacuum complete ({} -> {} bytes)",
                human_bytes(before),
                human_bytes(after)
            );
        }
        DbAction::IntegrityCheck => {
            let result = db.integrity_check()?;
            if result == "ok" {
                println!("integrity check: ok");
            } else {
                anyhow::bail!("integrity check reported problems: {result}");
            }
        }
        DbAction::Analyze => {
            db.analyze()?;
            println!("analyze complete (planner statistics refreshed)");
        }
        DbAction::Maintain => {
            let result = db.integrity_check()?;
            if result != "ok" {
                anyhow::bail!("integrity check reported problems, aborting maintain: {result}");
            }
            if !json {
                println!("integrity check: ok");
            }
            let before = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            db.vacuum()?;
            let after = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            if !json {
                println!(
                    "vacuum complete ({} -> {} bytes)",
                    human_bytes(before),
                    human_bytes(after)
                );
            }
            db.analyze()?;
            if !json {
                println!("analyze complete (planner statistics refreshed)");
            }
            let size = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            let pages = db.page_info()?;
            if json {
                let mut tables = serde_json::Map::new();
                for (table, count) in db.table_counts()? {
                    tables.insert(table.to_string(), serde_json::json!(count));
                }
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({
                        "db_path": db_path.display().to_string(),
                        "integrity": "ok",
                        "vacuum_before_bytes": before,
                        "vacuum_after_bytes": after,
                        "db_file_bytes": size,
                        "page_size": pages.page_size,
                        "page_count": pages.page_count,
                        "freelist_count": pages.freelist_count,
                        "freelist_bytes": pages.freelist_bytes,
                        "tables": tables,
                    }))?
                );
            } else {
                println!("db file: {}", human_bytes(size));
                for (table, count) in db.table_counts()? {
                    println!("{table}: {count}");
                }
                println!(
                    "pages: {} ({} free, {} reclaimable)",
                    pages.page_count,
                    pages.freelist_count,
                    human_bytes(pages.freelist_bytes.max(0) as u64)
                );
            }
        }
        DbAction::Stats => {
            let size = std::fs::metadata(&db_path).map(|m| m.len()).unwrap_or(0);
            let pages = db.page_info()?;
            if json {
                let mut tables = serde_json::Map::new();
                for (table, count) in db.table_counts()? {
                    tables.insert(table.to_string(), serde_json::json!(count));
                }
                println!(
                    "{}",
                    serde_json::to_string(&serde_json::json!({
                        "db_path": db_path.display().to_string(),
                        "db_file_bytes": size,
                        "page_size": pages.page_size,
                        "page_count": pages.page_count,
                        "freelist_count": pages.freelist_count,
                        "freelist_bytes": pages.freelist_bytes,
                        "tables": tables,
                    }))?
                );
            } else {
                println!("db file: {}", human_bytes(size));
                for (table, count) in db.table_counts()? {
                    println!("{table}: {count}");
                }
                println!(
                    "pages: {} ({} free, {} reclaimable)",
                    pages.page_count,
                    pages.freelist_count,
                    human_bytes(pages.freelist_bytes.max(0) as u64)
                );
            }
        }
    }
    Ok(())
}

/// Format a byte count for human output (B/KiB/MiB/GiB).
fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[0])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn cmd_reset(project: &Path) -> Result<()> {
    let workspace = workspace_for(project)?;
    for suffix in ["orchestra.db", "orchestra.db-wal", "orchestra.db-shm"] {
        let _ = std::fs::remove_file(workspace.join(suffix));
    }
    let _ = std::fs::remove_file(workspace.join("STATE.md"));
    println!(
        "reset {} (db + STATE.md removed; PLAN.md kept)",
        workspace.display()
    );
    Ok(())
}
