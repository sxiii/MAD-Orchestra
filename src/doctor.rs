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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Severity {
    Ok,
    Warn,
    Error,
}

#[derive(Debug)]
pub struct Check {
    pub severity: Severity,
    pub message: String,
}

impl Check {
    fn ok(msg: impl Into<String>) -> Self {
        Self {
            severity: Severity::Ok,
            message: msg.into(),
        }
    }
    fn warn(msg: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warn,
            message: msg.into(),
        }
    }
    fn error(msg: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            message: msg.into(),
        }
    }
}

/// Run all preflight checks against `project` (a project.toml path).
/// Returns the check list; never fails unless the project path itself is
/// unreadable — per-item problems are reported as Error checks.
pub fn doctor(project: &Path, check_engine: bool) -> Result<Vec<Check>> {
    let mut checks = Vec::new();

    let cfg = match ProjectConfig::load(project) {
        Ok(cfg) => {
            checks.push(Check::ok(format!(
                "{} parsed and valid ({} stages, {} iterations)",
                project.display(),
                cfg.chain.stages().len(),
                cfg.chain.iterations
            )));
            cfg
        }
        Err(e) => {
            checks.push(Check::error(format!("{}: {e:#}", project.display())));
            return Ok(checks);
        }
    };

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
            checks.push(Check::ok(format!(
                "agents/ loaded ({} roles) from {}",
                store.roster().len(),
                agents_dir.display()
            )));
            let unknown = store.unknown_stage_roles(&cfg);
            if !unknown.is_empty() {
                checks.push(Check::warn(format!(
                    "chain stages with no agent dir (will be skipped): {}",
                    unknown.join(", ")
                )));
            }
        }
        Err(e) => checks.push(Check::error(format!("agents/: {e:#}"))),
    }

    let unused = cfg.unused_agents();
    if unused.is_empty() {
        checks.push(Check::ok("no unused [agents] entries"));
    } else {
        checks.push(Check::warn(format!(
            "unused [agents] entries (not in any chain stage): {}",
            unused.join(", ")
        )));
    }

    let unused_nodes = cfg.unused_nodes();
    if unused_nodes.is_empty() {
        checks.push(Check::ok("no unused [nodes] entries"));
    } else {
        checks.push(Check::warn(format!(
            "unused [nodes] entries (not selected by any agent): {}",
            unused_nodes.join(", ")
        )));
    }

    if let Some(n) = cfg.warn_large_iterations() {
        checks.push(Check::warn(format!(
            "chain.iterations = {n} — unusually large, check for typos"
        )));
    }

    for line in cfg.active_env_overrides().describe() {
        checks.push(Check::ok(line));
    }

    let db_path = workspace.join("orchestra.db");
    if db_path.exists() {
        match crate::Db::open(&db_path) {
            Ok(_) => checks.push(Check::ok(format!(
                "database {} openable",
                db_path.display()
            ))),
            Err(e) => checks.push(Check::error(format!("database: {e:#}"))),
        }
    } else {
        checks.push(Check::ok(format!(
            "database {} not yet created (fine; created on first run)",
            db_path.display()
        )));
    }

    if check_engine {
        check_engine_reachability(&cfg.model.base_url, &mut checks);
    } else {
        checks.push(Check::ok("engine check skipped"));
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
            checks.push(Check::ok(format!(
                "{} parsed and valid ({} stages, {} iterations)",
                project.display(),
                cfg.chain.stages().len(),
                cfg.chain.iterations
            )));
            cfg
        }
        Err(e) => {
            checks.push(Check::error(format!("{}: {e:#}", project.display())));
            return Ok(checks);
        }
    };
    let unused = cfg.unused_agents();
    if unused.is_empty() {
        checks.push(Check::ok("no unused [agents] entries"));
    } else {
        checks.push(Check::warn(format!(
            "unused [agents] entries (not in any chain stage): {}",
            unused.join(", ")
        )));
    }
    let unused_nodes = cfg.unused_nodes();
    if unused_nodes.is_empty() {
        checks.push(Check::ok("no unused [nodes] entries"));
    } else {
        checks.push(Check::warn(format!(
            "unused [nodes] entries (not selected by any agent): {}",
            unused_nodes.join(", ")
        )));
    }
    if let Some(n) = cfg.warn_large_iterations() {
        checks.push(Check::warn(format!(
            "chain.iterations = {n} — unusually large, check for typos"
        )));
    }
    for line in cfg.active_env_overrides().describe() {
        checks.push(Check::ok(line));
    }
    checks.push(Check::ok(
        "config-only check (no agents/, database, or engine)",
    ));
    Ok(checks)
}

/// TCP-probe `host:port` from the base URL; unreachable is a warning.
fn check_engine_reachability(base_url: &str, checks: &mut Vec<Check>) {
    let Some(addr) = host_port_of(base_url) else {
        checks.push(Check::warn(format!(
            "cannot parse host:port from base_url `{base_url}`"
        )));
        return;
    };
    match TcpStream::connect_timeout(&addr, Duration::from_secs(2)) {
        Ok(_) => checks.push(Check::ok(format!("engine {addr} reachable"))),
        Err(e) => checks.push(Check::warn(format!("engine {addr} unreachable: {e}"))),
    }
}

/// Extract `host:port` from an http(s) URL, defaulting the port.
fn host_port_of(url: &str) -> Option<std::net::SocketAddr> {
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
             [chain]\nstages = []\n",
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
}
