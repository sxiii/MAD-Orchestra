//! CLI test: read-only listings (`show`/`runs`/`notes`) keep working with a
//! broken project.toml — the db path falls back to the file next to it (the
//! best-effort fallback that `export` already had).

use mad_orchestra::{types::AgentResult, Db};

/// Scaffold a project directory with an *invalid* project.toml and a db
/// containing one run; returns the directory.
fn scaffold() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("project.toml"), "not = valid = toml").unwrap();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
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

fn run_cmd(dir: &std::path::Path, args: &[&str]) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(args)
        .arg("--project")
        .arg(dir.join("project.toml"))
        .output()
        .expect("running mad-orchestra");
    assert!(
        out.status.success(),
        "{args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn show_runs_notes_survive_broken_project_toml() {
    let dir = scaffold();

    let stdout = run_cmd(dir.path(), &["runs", "--json"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 1);

    let stdout = run_cmd(dir.path(), &["notes", "--json"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(notes.as_array().unwrap().len(), 0);

    let stdout = run_cmd(dir.path(), &["show"]);
    assert!(stdout.contains("== runs =="));
    assert!(stdout.contains("manager [ok]"));

    // show --json too (same fallback).
    let stdout = run_cmd(dir.path(), &["show", "--json"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["runs"].as_array().unwrap().len(), 1);
}
