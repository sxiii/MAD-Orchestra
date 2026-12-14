//! CLI test: `mad-orchestra validate` — config-only check (parse + lint),
//! no agents/, database, or engine needed.

fn validate_cmd(dir: &std::path::Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["validate", "--project"])
        .arg(dir.join("project.toml"))
        .output()
        .expect("running mad-orchestra validate")
}

/// A valid project.toml with no agents/ directory at all — validate must
/// still pass since it never touches the disk beyond the config.
fn valid_config() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    )
    .unwrap();
    dir
}

#[test]
fn valid_config_passes_without_agent_dirs_or_db() {
    let dir = valid_config();
    let out = validate_cmd(dir.path());
    assert!(
        out.status.success(),
        "validate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("parsed and valid"), "{stdout}");
    assert!(stdout.contains("all checks passed"), "{stdout}");
}

#[test]
fn unused_agent_entry_warns_but_passes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\n\
         [agents.zombie]\ntemperature = 0.1\n",
    )
    .unwrap();
    let out = validate_cmd(dir.path());
    assert!(out.status.success(), "warn must not fail validate");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("zombie"), "{stdout}");
}

#[test]
fn invalid_config_fails_with_nonzero_exit() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 0\n",
    )
    .unwrap();
    let out = validate_cmd(dir.path());
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("error"), "{stderr}");
}

#[test]
fn json_report_is_machine_readable() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\n\
         [agents.zombie]\ntemperature = 0.1\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["validate", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let v: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(v["warnings"], 1);
    assert_eq!(v["problems"], 0);
    assert!(v["checks"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| { c["severity"] == "warn" && c["message"].as_str().unwrap().contains("zombie") }));
    // Warnings carry actionable fix hints.
    assert!(v["checks"].as_array().unwrap().iter().any(|c| c["fix"]
        .as_str()
        .is_some_and(|f| f.contains("[agents.zombie]"))));
}

#[test]
fn strict_treats_warnings_as_errors() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\n\
         [agents.zombie]\ntemperature = 0.1\n",
    )
    .unwrap();
    // Without --strict the warning passes...
    assert!(validate_cmd(dir.path()).status.success());
    // ...with it, the same config fails CI-style.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["validate", "--strict", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("problem"));
}

/// `validate --json --out <file>` writes the report to the file (missing
/// parent dirs created, stdout empty) and `--out` requires `--json`.
#[test]
fn json_out_writes_report_to_file() {
    let dir = valid_config();
    let path = dir.path().join("nested").join("report.json");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["validate", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--json", "--out"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty(), "stdout: {:?}", out.stdout);
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(value["problems"].as_u64(), Some(0));
    // --out without --json is rejected.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["validate", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--out"])
        .arg("x.json")
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn unparseable_toml_fails() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("project.toml"), "not = valid = toml").unwrap();
    let out = validate_cmd(dir.path());
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("error"), "{stderr}");
}

#[test]
fn project_flag_accepts_workspace_directory() {
    // `--project` may point at the directory; it resolves to the
    // project.toml inside (monorepo-style ergonomics).
    let dir = valid_config();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["validate", "--project"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "validate with a directory failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("parsed and valid"), "{stdout}");
}

#[test]
fn project_directory_without_config_fails_cleanly() {
    // A directory with no project.toml inside must fail with a readable
    // error, not a panic.
    let dir = tempfile::tempdir().unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["validate", "--project"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(!out.status.success());
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(combined.contains("project.toml"), "{combined}");
}

#[test]
fn json_report_names_the_resolved_project_path() {
    let dir = valid_config();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["validate", "--project"])
        .arg(dir.path()) // workspace directory → resolved to project.toml
        .args(["--json"])
        .output()
        .expect("running mad-orchestra validate --json");
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let v: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let project = v["project"]
        .as_str()
        .expect("the JSON report carries the resolved project path");
    assert!(
        project.ends_with("project.toml"),
        "the directory input must resolve to the config file: {project}"
    );
    assert_eq!(v["problems"], 0);
}

#[test]
fn empty_chain_stages_warns_as_noop() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = []\niterations = 1\n",
    )
    .unwrap();
    let out = validate_cmd(dir.path());
    // A warning, not a hard error — validate still passes.
    assert!(out.status.success(), "warn must not fail validate");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("stages is empty"), "{stdout}");
    assert!(stdout.contains("silent no-op"), "{stdout}");
}
