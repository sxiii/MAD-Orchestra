//! CLI tests for small ergonomics items:
//! - `MAD_PROJECT` env fallback for `--project` (every subcommand)
//! - `init --force` (refresh scaffold templates over existing files)
//! - `show --out <file>` (parity with `notes --out`)

/// Scaffold a project directory with a minimal project.toml and a db
/// containing one run (same shape as the other listing tests).
fn scaffold() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "test"

[chain]
stages = ["manager"]
iterations = 1
"#,
    )
    .unwrap();
    let db = mad_orchestra::Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = mad_orchestra::types::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 0, "manager", None, Ok(&ok), Some((5, 10)))
        .unwrap();
    dir
}

fn bin() -> std::process::Command {
    std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
}

// ---------------------------------------------------------------- MAD_PROJECT

#[test]
fn mad_project_env_feeds_project_arg() {
    let dir = scaffold();
    // No `--project` flag and a neutral cwd (no project.toml there): the
    // env var must supply the project (an explicit flag would win).
    let cwd = tempfile::tempdir().unwrap();
    let out = bin()
        .args(["show", "--json"])
        .current_dir(cwd.path())
        .env("MAD_PROJECT", dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra show");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("show --json output");
    assert_eq!(value["runs"].as_array().unwrap().len(), 1);
}

#[test]
fn mad_project_env_overrides_default_not_explicit_flag() {
    let dir = scaffold();
    // An explicit `--project` to an empty dir beats the env var (the env
    // fallback must not override a user-provided flag).
    let empty = tempfile::tempdir().unwrap();
    let out = bin()
        .args(["show", "--json", "--project"])
        .arg(empty.path())
        .env("MAD_PROJECT", dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra show");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("show --json output");
    assert_eq!(value["runs"].as_array().unwrap().len(), 0);
}

// ----------------------------------------------------------------- init --force

#[test]
fn init_force_refreshes_templates_but_keeps_custom_variants() {
    let dir = tempfile::tempdir().unwrap();
    // First scaffold; then customize the manager stub and add a custom
    // variant + custom project.toml content.
    let out = bin()
        .args(["init"])
        .arg(dir.path())
        .output()
        .expect("running mad-orchestra init");
    assert!(out.status.success());
    std::fs::write(dir.path().join("agents/manager/AGENT.md"), "custom").unwrap();
    std::fs::write(
        dir.path().join("agents/manager/variants/friendly.md"),
        "custom variant",
    )
    .unwrap();
    // Without --force: existing files are kept untouched.
    let out = bin()
        .args(["init"])
        .arg(dir.path())
        .output()
        .expect("running mad-orchestra init");
    assert!(out.status.success());
    assert_eq!(
        std::fs::read_to_string(dir.path().join("agents/manager/AGENT.md"))
            .unwrap()
            .trim(),
        "custom"
    );
    // With --force: template stubs are refreshed, custom variant stays.
    let out = bin()
        .args(["init", "--force"])
        .arg(dir.path())
        .output()
        .expect("running mad-orchestra init --force");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let agent_md = std::fs::read_to_string(dir.path().join("agents/manager/AGENT.md")).unwrap();
    assert!(agent_md.starts_with("# manager\n"), "{agent_md}");
    assert_eq!(
        std::fs::read_to_string(dir.path().join("agents/manager/variants/friendly.md")).unwrap(),
        "custom variant"
    );
    // The refreshed default stub exists alongside the custom one.
    assert!(dir
        .path()
        .join("agents/manager/variants/default.md")
        .exists());
}

// --------------------------------------------------------------------- show --out

#[test]
fn show_json_out_writes_file_and_requires_render_mode() {
    let dir = scaffold();
    // --out without --json/--markdown is rejected.
    let out = bin()
        .args(["show", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--out", "show.md"])
        .output()
        .expect("running mad-orchestra show");
    assert!(
        !out.status.success(),
        "--out without --json/--markdown must be rejected"
    );
    // --json --out writes the file (parent dirs created) and nothing to stdout.
    let target = dir.path().join("out/nested/show.json");
    let out = bin()
        .args(["show", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--json", "--out"])
        .arg(&target)
        .output()
        .expect("running mad-orchestra show");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty(), "stdout: {:?}", out.stdout);
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(value["runs"].as_array().unwrap().len(), 1);
}

#[test]
fn show_markdown_out_writes_file() {
    let dir = scaffold();
    let target = dir.path().join("show.md");
    let out = bin()
        .args(["show", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--markdown", "--out"])
        .arg(&target)
        .output()
        .expect("running mad-orchestra show");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty(), "stdout: {:?}", out.stdout);
    let text = std::fs::read_to_string(&target).unwrap();
    assert!(text.contains("## "), "{text}");
}

#[test]
fn init_roles_scaffolds_only_the_named_roles() {
    let dir = tempfile::tempdir().unwrap();
    let out = bin()
        .args(["init", "--roles", "developer,tester"])
        .arg(dir.path())
        .output()
        .expect("running mad-orchestra init --roles");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(dir.path().join("agents/developer/AGENT.md").exists());
    assert!(dir.path().join("agents/tester/AGENT.md").exists());
    assert!(
        !dir.path().join("agents/manager").exists(),
        "manager scaffolded anyway"
    );
    assert!(
        !dir.path().join("agents/verifyer").exists(),
        "verifyer scaffolded anyway"
    );
    let toml = std::fs::read_to_string(dir.path().join("project.toml")).unwrap();
    assert!(
        toml.contains("stages = [\"developer\", \"tester\"]"),
        "{toml}"
    );
    assert!(toml.contains("[agents.developer]"), "{toml}");
    assert!(!toml.contains("[agents.manager]"), "{toml}");
    // The scaffold validates as a project config.
    let out = bin()
        .args(["validate", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn init_roles_rejects_empty_and_unsafe_names() {
    for roles in ["manager,", "manager,../evil", "manager,has space"] {
        let dir = tempfile::tempdir().unwrap();
        let out = bin()
            .args(["init", "--roles", roles])
            .arg(dir.path())
            .output()
            .expect("running mad-orchestra init --roles");
        assert!(!out.status.success(), "expected --roles {roles} to fail");
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(err.contains("role"), "stderr: {err}");
    }
}

#[test]
fn init_roles_scaffolds_opt_in_roles_with_generic_stub() {
    let dir = tempfile::tempdir().unwrap();
    let out = bin()
        .args(["init", "--roles", "manager,scorer"])
        .arg(dir.path())
        .output()
        .expect("running mad-orchestra init --roles");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The opt-in role gets a generic AGENT.md stub and a variants dir.
    let agent_md = std::fs::read_to_string(dir.path().join("agents/scorer/AGENT.md")).unwrap();
    assert!(agent_md.starts_with("# scorer"), "{agent_md}");
    assert!(dir
        .path()
        .join("agents/scorer/variants/default.md")
        .exists());
    // The default role keeps its curated description.
    let manager_md = std::fs::read_to_string(dir.path().join("agents/manager/AGENT.md")).unwrap();
    assert!(manager_md.contains("Plans work"), "{manager_md}");
    let toml = std::fs::read_to_string(dir.path().join("project.toml")).unwrap();
    assert!(
        toml.contains("stages = [\"manager\", \"scorer\"]"),
        "{toml}"
    );
    assert!(toml.contains("[agents.scorer]"), "{toml}");
}

#[test]
fn heartbeat_flag_conflicts_with_dry_run() {
    let dir = scaffold();
    let out = bin()
        .args(["run", "--heartbeat", "5", "--dry-run", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run");
    assert!(
        !out.status.success(),
        "expected --heartbeat --dry-run conflict"
    );
}
