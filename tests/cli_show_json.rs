//! CLI test: `mad-orchestra show --json` emits the machine-readable overview
//! (runs/notes/scores/token_totals) with the same shape as `export`.

use mad_orchestra::{
    types::{AgentResult, Note},
    Db,
};

/// Scaffold a project directory with a minimal project.toml and a db
/// containing one run, one note, and one score; returns the directory.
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
    db.insert_notes(
        1,
        "manager",
        &[Note {
            to: "developer".into(),
            body: "start here".into(),
        }],
    )
    .unwrap();
    db.insert_score(1, "manager", 0.75).unwrap();
    dir
}

fn show_cmd(dir: &std::path::Path, extra: &[&str]) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["show", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra show");
    assert!(
        out.status.success(),
        "show failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn show_json_matches_export_shape() {
    let dir = scaffold();
    let stdout = show_cmd(dir.path(), &["--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");

    // Same keys as `export`.
    for key in ["runs", "notes", "scores", "token_totals"] {
        assert!(value[key].is_array(), "missing section: {key}");
    }
    assert_eq!(value["runs"].as_array().unwrap().len(), 1);
    assert_eq!(value["notes"].as_array().unwrap().len(), 1);
    assert_eq!(value["scores"].as_array().unwrap().len(), 1);
    assert_eq!(value["token_totals"].as_array().unwrap().len(), 1);

    // No human-readable section headers leak into JSON mode.
    assert!(!stdout.contains("== runs =="));

    // Same content as the export dump (same shape by design).
    let export = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra export");
    assert!(export.status.success());
    let export_value: serde_json::Value =
        serde_json::from_slice(&export.stdout).expect("valid export JSON");
    // `export` carries a self-describing `pipeline` section and a
    // clock-dependent `generated_at` stamp that `show --json` omits;
    // compare the shared data sections only.
    let mut export_data = export_value;
    let export_obj = export_data.as_object_mut().expect("export JSON object");
    export_obj.remove("pipeline");
    export_obj.remove("generated_at");
    assert_eq!(value, export_data);
}

#[test]
fn show_json_empty_db_has_empty_sections() {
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
    let stdout = show_cmd(dir.path(), &["--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    for key in ["runs", "notes", "scores", "token_totals"] {
        assert_eq!(
            value[key].as_array().unwrap().len(),
            0,
            "empty section: {key}"
        );
    }
}

#[test]
fn show_filters_by_role_and_iteration() {
    let dir = scaffold();
    // Add an iteration-2 developer run + score.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
        summary: "s2".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(2, 0, "developer", None, Ok(&ok), None)
        .unwrap();
    db.insert_score(2, "developer", 0.9).unwrap();
    drop(db);

    // Text mode: --role narrows the runs section (the manager note is kept
    // because it is addressed to developer, like `export` role semantics).
    let stdout = show_cmd(dir.path(), &["--role", "developer"]);
    assert!(stdout.contains("developer [ok]"));
    assert!(!stdout.contains("manager [ok]"));

    // --iteration narrows further (developer only exists at iteration 2).
    let stdout = show_cmd(dir.path(), &["--role", "developer", "--iteration", "2"]);
    assert!(stdout.contains("developer"));
    let stdout = show_cmd(dir.path(), &["--role", "developer", "--iteration", "1"]);
    assert!(!stdout.contains("developer ["));

    // JSON mode: same narrowing, export shape.
    let stdout = show_cmd(dir.path(), &["--json", "--role", "manager"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["runs"].as_array().unwrap().len(), 1);
    assert_eq!(v["scores"].as_array().unwrap().len(), 1);
    assert_eq!(v["scores"][0]["role"], "manager");
    // token_totals are unfiltered by role (they mirror `export` semantics).
    let _ = v["token_totals"].as_array().unwrap().len();
}

#[test]
fn show_score_trend_shows_delta() {
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    db.insert_score(2, "manager", 0.9).unwrap();
    drop(db);

    let stdout = show_cmd(dir.path(), &[]);
    // Newest score (0.90) shows the delta vs the previous iteration; the
    // oldest has nothing to compare against.
    assert!(stdout.contains("0.90 (+0.15 vs iter1)"), "{stdout}");
    assert!(stdout.contains("0.75\n"), "{stdout}");
}

#[test]
fn show_without_json_stays_human_readable() {
    let dir = scaffold();
    let stdout = show_cmd(dir.path(), &[]);
    assert!(stdout.contains("== runs =="));
    assert!(stdout.contains("== notes =="));
    assert!(stdout.contains("== scores =="));
    assert!(!stdout.contains("\"runs\""));
}

#[test]
fn show_since_until_bound_the_iteration_window() {
    let dir = scaffold();
    // Add an iteration-2 manager run, note, and score.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
        summary: "s2".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(2, 0, "manager", None, Ok(&ok), None).unwrap();
    db.insert_notes(
        2,
        "manager",
        &[Note {
            to: "developer".into(),
            body: "second pass".into(),
        }],
    )
    .unwrap();
    db.insert_score(2, "manager", 0.9).unwrap();
    drop(db);

    // --since is the cumulative lower bound: iterations 1..=2.
    let stdout = show_cmd(dir.path(), &["--json", "--since", "1"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["runs"].as_array().unwrap().len(), 2);
    assert_eq!(v["notes"].as_array().unwrap().len(), 2);
    assert_eq!(v["scores"].as_array().unwrap().len(), 2);

    // --since narrows to iteration 2 only.
    let stdout = show_cmd(dir.path(), &["--json", "--since", "2"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["runs"].as_array().unwrap().len(), 1);
    assert_eq!(v["runs"][0]["iteration"], 2);

    // --until is the inclusive upper bound: iteration 1 only.
    let stdout = show_cmd(dir.path(), &["--json", "--until", "1"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["runs"].as_array().unwrap().len(), 1);
    assert_eq!(v["runs"][0]["iteration"], 1);

    // An inverted window matches nothing (same as the listing commands).
    let stdout = show_cmd(dir.path(), &["--json", "--since", "5", "--until", "2"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["runs"].as_array().unwrap().len(), 0);
    assert_eq!(v["notes"].as_array().unwrap().len(), 0);
    assert_eq!(v["scores"].as_array().unwrap().len(), 0);

    // Window + role combine (export semantics: role filter wins on runs).
    let stdout = show_cmd(dir.path(), &["--json", "--role", "manager", "--since", "2"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["runs"].as_array().unwrap().len(), 1);
    assert_eq!(v["scores"].as_array().unwrap().len(), 1);

    // Text mode honors the window too.
    let stdout = show_cmd(dir.path(), &["--since", "2"]);
    assert!(stdout.contains("manager [ok]"), "{stdout}");
    assert!(!stdout.contains("0.75"), "{stdout}");
}
