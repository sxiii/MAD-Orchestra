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
         [chain]\nstages = []\n",
    )
    .unwrap();
    let out = validate_cmd(dir.path());
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("error"), "{stderr}");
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
