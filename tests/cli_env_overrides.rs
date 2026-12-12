//! CLI test: `MAD_BASE_URL` / `MAD_API_KEY` override `[model]` settings so
//! hosts and secrets stay out of `project.toml`.

fn project_with(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("project.toml");
    std::fs::write(
        &path,
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    )
    .unwrap();
    path
}

fn validate_with(project: &std::path::Path, env: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["validate", "--project"]).arg(project);
    for (key, value) in env {
        cmd.env(key, value);
    }
    cmd.output().expect("running mad-orchestra validate")
}

#[test]
fn env_overrides_are_reported_by_validate() {
    let dir = tempfile::tempdir().unwrap();
    let project = project_with(dir.path());
    let out = validate_with(
        &project,
        &[
            ("MAD_BASE_URL", "http://10.9.8.7:9000/v1"),
            ("MAD_API_KEY", "s3cret"),
        ],
    );
    assert!(
        out.status.success(),
        "validate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("model.base_url overridden by $MAD_BASE_URL"),
        "{stdout}"
    );
    assert!(
        stdout.contains("model.api_key taken from $MAD_API_KEY"),
        "{stdout}"
    );
    assert!(stdout.contains("all checks passed"), "{stdout}");
}

#[test]
fn node_env_overrides_are_reported_by_validate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("project.toml");
    std::fs::write(
        &path,
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n\
         [agents.manager]\nnode = \"box2\"\n\
         [nodes.box2]\n",
    )
    .unwrap();
    // Without the env var, the node has no base_url — invalid.
    let out = validate_with(&path, &[]);
    assert!(!out.status.success());

    let out = validate_with(&path, &[("MAD_NODE_BOX2_URL", "http://10.0.0.2:8080/v1")]);
    assert!(
        out.status.success(),
        "validate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("nodes.box2.base_url overridden by $MAD_NODE_BOX2_URL"),
        "{stdout}"
    );
}

#[test]
fn no_env_overrides_reported_when_unset() {
    let dir = tempfile::tempdir().unwrap();
    let project = project_with(dir.path());
    let out = validate_with(&project, &[]);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains("MAD_BASE_URL"), "{stdout}");
}
