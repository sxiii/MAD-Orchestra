//! CLI e2e: `mad-orchestra status` prints the one-shot health snapshot and
//! `--json` emits the machine-readable form; both work on a fresh project
//! (no db, no STATE.md) without touching the engine.

use std::process::Command;

fn status_cmd(dir: &std::path::Path, extra: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["status", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra status")
}

fn fresh_project(dir: &std::path::Path) {
    std::fs::create_dir_all(dir.join("agents").join("manager")).unwrap();
    std::fs::write(
        dir.join("agents").join("manager").join("AGENT.md"),
        "# Manager\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n\
         [agents.manager]\nvariant = \"default\"\n",
    )
    .unwrap();
}

#[test]
fn status_snapshots_a_fresh_project() {
    let dir = tempfile::tempdir().unwrap();
    fresh_project(dir.path());

    // Text form: empty db, skipped probe, no STATE.md stamp.
    let out = status_cmd(dir.path(), &["--no-engine"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("runs:     none recorded"), "{stdout}");
    assert!(stdout.contains("scores:   none recorded"), "{stdout}");
    assert!(stdout.contains("engine:   probe skipped"), "{stdout}");
    assert!(stdout.contains("state.md: no iteration stamp"), "{stdout}");

    // `--json` carries the full snapshot for automation.
    let out = status_cmd(dir.path(), &["--no-engine", "--json"]);
    assert!(out.status.success());
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["db"]["max_iteration"], 0);
    assert_eq!(value["latest_runs"], serde_json::json!([]));
    assert_eq!(value["latest_scores"], serde_json::json!([]));
    assert!(value["state_md_iteration"].is_null());
    assert!(value["engine"].is_null());
}

#[test]
fn status_flags_state_md_ahead_of_the_db() {
    let dir = tempfile::tempdir().unwrap();
    fresh_project(dir.path());
    // STATE.md claims iteration 9 while the db is empty — crashed-run
    // residue the snapshot should surface in both forms.
    std::fs::write(
        dir.path().join("STATE.md"),
        "# State\n\n_Last iteration: 9_\n",
    )
    .unwrap();

    let out = status_cmd(dir.path(), &["--no-engine"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("state.md: iteration 9"), "{stdout}");
    assert!(stdout.contains("crashed-run residue"), "{stdout}");

    let out = status_cmd(dir.path(), &["--no-engine", "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["state_md_iteration"], 9);
    assert_eq!(value["db"]["max_iteration"], 0);
}
