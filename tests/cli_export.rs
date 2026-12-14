//! CLI tests: `mad-orchestra export` formatting (`--compact`, default pretty)
//! and the `--out <file>` destination.

use mad_orchestra::{types::Note, Db};

/// Scaffold a project directory with a minimal project.toml and a db
/// containing one note and one scored run; returns the directory.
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
    db.insert_notes(
        1,
        "manager",
        &[Note {
            to: "developer".into(),
            body: "start here".into(),
        }],
    )
    .unwrap();
    dir
}

fn export_cmd(dir: &std::path::Path, extra: &[&str]) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra export");
    assert!(
        out.status.success(),
        "export failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn export_is_pretty_by_default() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert!(value["notes"].as_array().unwrap().len() == 1);
    assert!(
        stdout.contains('\n'),
        "default export should be pretty-printed"
    );
}

#[test]
fn export_compact_is_single_line() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &["--compact"]);
    let trimmed = stdout.trim_end_matches('\n');
    let value: serde_json::Value = serde_json::from_str(trimmed).expect("valid JSON output");
    assert_eq!(value["notes"].as_array().unwrap().len(), 1);
    assert!(
        !trimmed.contains('\n'),
        "--compact export must be a single line"
    );
}

#[test]
fn export_failed_only_keeps_just_failed_runs() {
    let dir = scaffold();
    // The scaffold only seeds a note; add one ok and one failed run.
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let ok = mad_orchestra::types::AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
        db.insert_run(1, 1, "developer", None, Err("boom"), None)
            .unwrap();
    }
    let stdout = export_cmd(dir.path(), &["--failed-only"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let runs = v["runs"].as_array().unwrap();
    assert!(!runs.is_empty());
    for r in runs {
        assert_eq!(r["ok"], false, "only failed runs remain");
    }
    // Other sections are untouched.
    assert!(v["notes"].is_array());
    assert!(v["scores"].is_array());
    // The full dump still has both outcomes.
    let full: serde_json::Value = serde_json::from_str(&export_cmd(dir.path(), &[])).unwrap();
    assert!(full["runs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["ok"] == true));
}

#[test]
fn export_tokens_only_drops_bodies() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &["--tokens-only"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert!(value.get("runs").is_none(), "runs body must be omitted");
    assert!(value.get("notes").is_none(), "notes body must be omitted");
    assert!(value.get("scores").is_none(), "scores body must be omitted");
    assert!(value["token_totals"].is_array());
    // The pipeline section stays (self-describing dump).
    assert!(value["pipeline"].is_object());
}

#[test]
fn export_out_writes_file() {
    let dir = scaffold();
    let dest = dir.path().join("dump.json");
    let stdout = export_cmd(dir.path(), &["--out", dest.to_str().unwrap()]);
    assert!(stdout.is_empty(), "--out should keep stdout quiet");
    let text = std::fs::read_to_string(&dest).expect("export file written");
    let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON output");
    assert!(value.get("runs").is_some());
    assert_eq!(value["notes"].as_array().unwrap().len(), 1);
    assert_eq!(value["scores"].as_array().unwrap().len(), 0);
}

#[test]
fn export_out_creates_missing_parent_dirs() {
    let dir = scaffold();
    let dest = dir.path().join("dumps").join("nested").join("dump.json");
    export_cmd(dir.path(), &["--out", dest.to_str().unwrap()]);
    let text = std::fs::read_to_string(&dest).expect("export file written into new dirs");
    let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON output");
    assert!(value["notes"].as_array().unwrap().len() == 1);
}

#[test]
fn export_includes_token_totals() {
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let r = mad_orchestra::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
        .unwrap();
    db.insert_run(1, 1, "manager", None, Ok(&r), Some((1, 2)))
        .unwrap();
    drop(db);

    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let totals = value["token_totals"].as_array().unwrap();
    assert_eq!(totals.len(), 1, "same stage groups into one row");
    assert_eq!(totals[0]["role"], "manager");
    assert_eq!(totals[0]["runs"], 2);
    assert_eq!(totals[0]["prompt_tokens"], 6);
    assert_eq!(totals[0]["completion_tokens"], 12);
}

#[test]
fn export_role_narrows_dump() {
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let r = mad_orchestra::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
        .unwrap();
    db.insert_run(1, 1, "developer", None, Ok(&r), Some((7, 3)))
        .unwrap();
    db.insert_notes(
        1,
        "developer",
        &[Note {
            to: "manager".into(),
            body: "done".into(),
        }],
    )
    .unwrap();
    db.insert_score(1, "developer", 0.9).unwrap();
    drop(db);

    let stdout = export_cmd(dir.path(), &["--role", "manager"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let runs = value["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "only manager runs");
    assert_eq!(runs[0]["role"], "manager");
    // Notes authored by manager: the scaffold note (manager → developer).
    let notes = value["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["from_role"], "manager");
    // Developer-only score is excluded.
    assert_eq!(value["scores"].as_array().unwrap().len(), 0);
    let totals = value["token_totals"].as_array().unwrap();
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0]["role"], "manager");
    assert_eq!(totals[0]["prompt_tokens"], 5);

    // Unfiltered export still has everything.
    let full: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &[])).expect("valid JSON output");
    assert_eq!(full["runs"].as_array().unwrap().len(), 2);
    assert_eq!(full["notes"].as_array().unwrap().len(), 2);
    assert_eq!(full["scores"].as_array().unwrap().len(), 1);
}

#[test]
fn export_iteration_narrows_dump() {
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let r = mad_orchestra::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(0, 0, "manager", None, Ok(&r), Some((5, 10)))
        .unwrap();
    db.insert_run(1, 0, "manager", None, Ok(&r), Some((7, 3)))
        .unwrap();
    db.insert_notes(
        1,
        "manager",
        &[Note {
            to: "developer".into(),
            body: "done".into(),
        }],
    )
    .unwrap();
    db.insert_score(1, "manager", 0.9).unwrap();
    drop(db);

    let stdout = export_cmd(dir.path(), &["--iteration", "1"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let runs = value["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "only iteration-1 runs");
    assert_eq!(runs[0]["iteration"], 1);
    let notes = value["notes"].as_array().unwrap();
    // The scaffold's note is also iteration 1, so both survive the filter.
    assert_eq!(notes.len(), 2);
    assert!(notes.iter().all(|n| n["iteration"] == 1));
    let scores = value["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["iteration"], 1);
    let totals = value["token_totals"].as_array().unwrap();
    assert_eq!(totals.len(), 1);
    assert_eq!(totals[0]["iteration"], 1);
    assert_eq!(totals[0]["prompt_tokens"], 7);

    // Unfiltered export still has everything.
    let full: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &[])).expect("valid JSON output");
    assert_eq!(full["runs"].as_array().unwrap().len(), 2);

    // Unknown iteration is an empty dump, not an error.
    let empty: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &["--iteration", "99"]))
            .expect("valid JSON output");
    assert_eq!(empty["runs"].as_array().unwrap().len(), 0);
    assert_eq!(empty["notes"].as_array().unwrap().len(), 0);
}

#[test]
fn export_since_is_cumulative_from_iteration() {
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let r = mad_orchestra::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(0, 0, "manager", None, Ok(&r), Some((5, 10)))
        .unwrap();
    db.insert_run(1, 0, "manager", None, Ok(&r), Some((7, 3)))
        .unwrap();
    db.insert_run(2, 0, "manager", None, Ok(&r), Some((1, 2)))
        .unwrap();
    db.insert_score(0, "manager", 0.5).unwrap();
    db.insert_score(2, "manager", 0.9).unwrap();
    drop(db);

    let stdout = export_cmd(dir.path(), &["--since", "1"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let runs = value["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "iteration 1 and 2 runs only");
    assert!(runs.iter().all(|r| r["iteration"].as_u64().unwrap() >= 1));
    // The scaffold note is iteration 1, so it survives too.
    let notes = value["notes"].as_array().unwrap();
    assert!(notes.iter().all(|n| n["iteration"].as_u64().unwrap() >= 1));
    let scores = value["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["iteration"], 2);
    let totals = value["token_totals"].as_array().unwrap();
    assert_eq!(totals.len(), 2);
    assert!(totals.iter().all(|t| t["iteration"].as_u64().unwrap() >= 1));

    // Unfiltered export still has everything.
    let full: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &[])).expect("valid JSON output");
    assert_eq!(full["runs"].as_array().unwrap().len(), 3);

    // A since beyond the last iteration is an empty dump, not an error.
    let empty: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &["--since", "99"]))
            .expect("valid JSON output");
    assert_eq!(empty["runs"].as_array().unwrap().len(), 0);
    assert_eq!(empty["token_totals"].as_array().unwrap().len(), 0);
}

#[test]
fn export_role_and_iteration_conflict() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args([
            "export",
            "--project",
            "--role",
            "manager",
            "--iteration",
            "0",
        ])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success(), "--role and --iteration conflict");
}

#[test]
fn export_since_and_iteration_conflict() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project", "--since", "0", "--iteration", "0"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success(), "--since and --iteration conflict");
}

#[test]
fn export_until_caps_and_bounds_range() {
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let r = mad_orchestra::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(0, 0, "manager", None, Ok(&r), Some((5, 10)))
        .unwrap();
    db.insert_run(1, 0, "manager", None, Ok(&r), Some((7, 3)))
        .unwrap();
    db.insert_run(2, 0, "manager", None, Ok(&r), Some((1, 2)))
        .unwrap();
    db.insert_score(0, "manager", 0.5).unwrap();
    db.insert_score(2, "manager", 0.9).unwrap();
    drop(db);

    // `--until` alone caps the dump from the start (inclusive bound).
    let capped: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &["--until", "1"]))
            .expect("valid JSON output");
    let runs = capped["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "iterations 0 and 1 only");
    assert!(runs.iter().all(|r| r["iteration"].as_u64().unwrap() <= 1));
    // The scaffold note is iteration 1, so it survives; the score at 2 drops.
    assert_eq!(capped["notes"].as_array().unwrap().len(), 1);
    let scores = capped["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["iteration"], 0);

    // `--since a --until b` bounds a range (both inclusive).
    let ranged: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &["--since", "1", "--until", "2"]))
            .expect("valid JSON output");
    let runs = ranged["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "iterations 1 and 2 only");
    assert!(runs
        .iter()
        .all(|r| (1..=2).contains(&r["iteration"].as_u64().unwrap())));
    let scores = ranged["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["iteration"], 2);
}

#[test]
fn export_until_rejects_inverted_window() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--since", "3", "--until", "1"])
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success(), "--since > --until should fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--since"),
        "error mentions --since: {stderr}"
    );
}

#[test]
fn export_until_and_role_conflict() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--role", "manager", "--until", "1"])
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success(), "--role and --until conflict");
}

#[test]
fn export_pretty_and_compact_conflict() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project", "--pretty", "--compact"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success(), "--pretty and --compact conflict");
}

#[test]
fn export_includes_schema_version() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert_eq!(
        value["schema_version"],
        mad_orchestra::db::SCHEMA_VERSION,
        "the dump must carry the db schema version stamp"
    );
}

#[test]
fn export_includes_generated_at_utc_stamp() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let stamp = value["generated_at"]
        .as_str()
        .expect("dump carries a generated_at UTC timestamp");
    // RFC 3339 UTC: YYYY-MM-DDTHH:MM:SSZ
    assert_eq!(stamp.len(), 20, "unexpected timestamp shape: {stamp}");
    assert!(stamp.contains('T') && stamp.ends_with('Z'), "{stamp}");
    let (date, time) = stamp.split_once('T').unwrap();
    assert_eq!(date.len(), 10);
    assert_eq!(time.len(), 9, "HH:MM:SSZ: {time}");
}

#[test]
fn export_tokens_only_keeps_generated_at() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &["--tokens-only"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert!(
        value["generated_at"].is_string(),
        "generated_at survives the section filter"
    );
    assert!(value.get("runs").is_none());
}

#[test]
fn export_tokens_only_keeps_schema_version() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &["--tokens-only"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert_eq!(value["schema_version"], mad_orchestra::db::SCHEMA_VERSION);
    assert!(value.get("runs").is_none());
}

#[test]
fn export_includes_pipeline_section() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert_eq!(value["pipeline"]["iterations"], 1);
    assert_eq!(
        value["pipeline"]["stages"],
        serde_json::json!(["manager"]),
        "single-stage chain exports as a plain role string"
    );
}

#[test]
fn export_pipeline_groups_survive_serialization() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "test"

[chain]
stages = ["manager", ["scorer", "critic"], ["verifyer"]]
iterations = 3
"#,
    )
    .unwrap();
    Db::open(&dir.path().join("orchestra.db")).unwrap();
    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert_eq!(value["pipeline"]["iterations"], 3);
    assert_eq!(
        value["pipeline"]["stages"],
        serde_json::json!(["manager", ["scorer", "critic"], "verifyer"]),
        "single-role groups collapse to strings, parallel groups stay arrays"
    );
}

#[test]
fn export_still_works_when_pipeline_section_present() {
    // The pipeline section must not disturb data sections or ordering.
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert!(value["pipeline"].is_object());
    assert!(value["notes"].as_array().unwrap().len() == 1);
    assert!(value["token_totals"].is_array());
}

/// Run export and return (stdout, stderr); the process must exit 0.
fn export_cmd_full(dir: &std::path::Path, extra: &[&str]) -> (String, String) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra export");
    assert!(
        out.status.success(),
        "export failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn export_warns_and_omits_pipeline_when_config_missing() {
    // Scaffold with data, then remove project.toml: the dump must still
    // contain every data section, warn on stderr, and omit `pipeline`.
    let dir = scaffold();
    std::fs::remove_file(dir.path().join("project.toml")).unwrap();
    let (stdout, stderr) = export_cmd_full(dir.path(), &[]);
    assert!(
        stderr.contains("warning"),
        "expected a warning on stderr, got: {stderr:?}"
    );
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert!(
        value.get("pipeline").is_none(),
        "`pipeline` section must be omitted without project.toml"
    );
    assert_eq!(value["notes"].as_array().unwrap().len(), 1);
    assert_eq!(value["runs"].as_array().unwrap().len(), 0);
}

#[test]
fn export_warns_and_omits_pipeline_when_config_invalid() {
    // Broken TOML behaves like a missing one: warn, omit `pipeline`, dump data.
    let dir = scaffold();
    std::fs::write(
        dir.path().join("project.toml"),
        "this is not = valid toml [[",
    )
    .unwrap();
    let (stdout, stderr) = export_cmd_full(dir.path(), &[]);
    assert!(
        stderr.contains("warning"),
        "expected a warning on stderr, got: {stderr:?}"
    );
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert!(
        value.get("pipeline").is_none(),
        "`pipeline` section must be omitted"
    );
    assert_eq!(value["notes"].as_array().unwrap().len(), 1);
}

#[test]
fn export_notes_only_keeps_notes_section() {
    // Seed runs + a score so the filter has something to drop.
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let r = mad_orchestra::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
        .unwrap();
    db.insert_score(1, "manager", 0.5).unwrap();
    drop(db);

    let stdout = export_cmd(dir.path(), &["--notes-only"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert_eq!(value["notes"].as_array().unwrap().len(), 1);
    assert!(value.get("runs").is_none(), "runs section must be dropped");
    assert!(
        value.get("scores").is_none(),
        "scores section must be dropped"
    );
    // Metadata sections stay (self-describing dump).
    assert!(value["token_totals"].is_array());
    assert!(value["pipeline"].is_object());
}

#[test]
fn export_runs_only_keeps_runs_section() {
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let r = mad_orchestra::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
        .unwrap();
    drop(db);

    let stdout = export_cmd(dir.path(), &["--runs-only"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert_eq!(value["runs"].as_array().unwrap().len(), 1);
    assert!(
        value.get("notes").is_none(),
        "notes section must be dropped"
    );
    assert!(
        value.get("scores").is_none(),
        "scores section must be dropped"
    );
    assert!(value["token_totals"].is_array());
}

#[test]
fn export_scores_only_keeps_scores_section() {
    // Seed runs + a score so the filter has something to drop.
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let r = mad_orchestra::AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
        .unwrap();
    db.insert_score(1, "manager", 0.5).unwrap();
    drop(db);

    let stdout = export_cmd(dir.path(), &["--scores-only"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert_eq!(value["scores"].as_array().unwrap().len(), 1);
    assert!(value.get("runs").is_none(), "runs section must be dropped");
    assert!(
        value.get("notes").is_none(),
        "notes section must be dropped"
    );
    // Metadata sections stay (self-describing dump).
    assert!(value["token_totals"].is_array());
    assert!(value["pipeline"].is_object());
    assert_eq!(value["schema_version"], mad_orchestra::db::SCHEMA_VERSION);
}

#[test]
fn export_section_filters_conflict() {
    // --notes-only/--runs-only/--tokens-only/--scores-only are mutually
    // exclusive.
    let dir = scaffold();
    for args in [
        vec!["--notes-only", "--runs-only"],
        vec!["--notes-only", "--tokens-only"],
        vec!["--runs-only", "--tokens-only"],
        vec!["--scores-only", "--tokens-only"],
        vec!["--scores-only", "--notes-only"],
        vec!["--scores-only", "--runs-only"],
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["export", "--project"])
            .arg(dir.path().join("project.toml"))
            .args(&args)
            .output()
            .expect("running mad-orchestra export");
        assert!(
            !out.status.success(),
            "conflicting args {args:?} must be rejected"
        );
    }
}

#[test]
fn export_generated_at_can_be_pinned() {
    // Two dumps with the same pinned stamp are byte-identical (reproducible
    // exports for golden-file/diffable tooling).
    let dir = scaffold();
    let first = export_cmd(dir.path(), &["--generated-at", "2026-01-01T00:00:00Z"]);
    let second = export_cmd(dir.path(), &["--generated-at", "2026-01-01T00:00:00Z"]);
    assert_eq!(first, second, "pinned dumps must be identical");
    let value: serde_json::Value = serde_json::from_str(&first).expect("valid JSON output");
    assert_eq!(value["generated_at"], "2026-01-01T00:00:00Z");

    // Without the flag the stamp is wall-clock shaped, not the pinned value.
    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let stamp = value["generated_at"].as_str().expect("generated_at stamp");
    assert_ne!(stamp, "2026-01-01T00:00:00Z");
}

#[test]
fn export_generated_at_rejects_invalid_shapes() {
    let dir = scaffold();
    for bad in [
        "2026-01-01 00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-01-01T00:00:00",
        "nope",
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["export", "--project"])
            .arg(dir.path().join("project.toml"))
            .args(["--generated-at", bad])
            .output()
            .expect("running mad-orchestra export");
        assert!(
            !out.status.success(),
            "invalid --generated-at `{bad}` must be rejected"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("RFC 3339"),
            "error should explain the expected format: {stderr}"
        );
    }
}

#[test]
fn export_schema_only_is_a_stamp_probe() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &["--schema-only"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert_eq!(
        value["schema_version"],
        mad_orchestra::db::SCHEMA_VERSION,
        "the probe carries the schema stamp"
    );
    assert!(
        value["generated_at"].is_string(),
        "generated_at survives the schema-only probe"
    );
    for section in ["runs", "notes", "scores", "token_totals", "pipeline"] {
        assert!(
            value.get(section).is_none(),
            "--schema-only must not read the {section} section"
        );
    }
}

#[test]
fn export_schema_only_conflicts_with_section_filters() {
    let dir = scaffold();
    for flag in [
        "--tokens-only",
        "--notes-only",
        "--runs-only",
        "--scores-only",
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["export", "--project"])
            .arg(dir.path().join("project.toml"))
            .args(["--schema-only", flag])
            .output()
            .expect("running mad-orchestra export");
        assert!(
            !out.status.success(),
            "--schema-only must conflict with {flag}"
        );
    }
}

#[test]
fn export_schema_only_conflicts_with_range_flags() {
    let dir = scaffold();
    for args in [
        vec!["--role", "manager"],
        vec!["--iteration", "1"],
        vec!["--since", "1"],
        vec!["--until", "1"],
    ] {
        let mut argv = vec!["--schema-only".to_string()];
        argv.extend(args.into_iter().map(String::from));
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["export", "--project"])
            .arg(dir.path().join("project.toml"))
            .args(&argv)
            .output()
            .expect("running mad-orchestra export");
        assert!(
            !out.status.success(),
            "--schema-only must conflict with {:?} (stderr: {})",
            argv,
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn export_include_state_adds_the_state_section() {
    let dir = scaffold();
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.set_state("iteration", "2").unwrap();
        db.set_state("skip_deployer", "true").unwrap();
    }
    // Without the flag there is no state section.
    let plain: serde_json::Value = serde_json::from_str(&export_cmd(dir.path(), &[])).unwrap();
    assert!(
        plain.get("state").is_none(),
        "state must be opt-in: {plain}"
    );
    // With `--include-state` the state table rides along.
    let v: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &["--include-state"])).unwrap();
    assert_eq!(v["state"]["iteration"], "2", "{v}");
    assert_eq!(v["state"]["skip_deployer"], "true", "{v}");
    // The body sections are untouched.
    assert!(v["notes"].is_array());
    assert!(v["token_totals"].is_array());
}

#[test]
fn export_state_only_keeps_just_state_and_stamps() {
    let dir = scaffold();
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.set_state("iteration", "2").unwrap();
    }
    let v: serde_json::Value =
        serde_json::from_str(&export_cmd(dir.path(), &["--state-only"])).unwrap();
    assert_eq!(v["state"]["iteration"], "2", "{v}");
    for key in ["runs", "notes", "scores", "token_totals"] {
        assert!(v.get(key).is_none(), "--state-only must drop {key}: {v}");
    }
    assert!(v["schema_version"].is_number(), "{v}");
    assert!(v["generated_at"].is_string(), "{v}");
}

#[test]
fn export_state_flags_reject_conflicting_combinations() {
    let dir = scaffold();
    for args in [
        vec!["--include-state", "--tokens-only"],
        vec!["--include-state", "--schema-only"],
        vec!["--state-only", "--include-state"],
        vec!["--state-only", "--scores-only"],
        vec!["--state-only", "--role", "manager"],
        vec!["--state-only", "--iteration", "1"],
        vec!["--state-only", "--since", "1"],
        vec!["--state-only", "--until", "1"],
    ] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["export", "--project"])
            .arg(dir.path().join("project.toml"))
            .args(&args)
            .output()
            .expect("running mad-orchestra export");
        assert!(
            !out.status.success(),
            "{args:?} must conflict (stderr: {})",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn export_runs_fields_projects_each_run() {
    let dir = scaffold();
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let ok = mad_orchestra::types::AgentResult {
            summary: "s".into(),
            next_hint: None,
            notes: vec![],
            score: None,
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
    }
    let stdout = export_cmd(dir.path(), &["--runs-fields", "id,iteration,role,ok"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    // (serde_json maps serialize key-sorted, so compare as a set.)
    let mut keys: Vec<&str> = runs[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["id", "iteration", "ok", "role"]);
    assert_eq!(runs[0]["role"], "manager");
    // Other sections are untouched.
    assert!(v["notes"].is_array());
    assert!(v["token_totals"].is_array());
}

#[test]
fn export_runs_fields_rejects_unknown_field() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args([
            "export",
            "--project",
            dir.path().join("project.toml").to_str().unwrap(),
            "--runs-fields",
            "id,nosuchfield",
        ])
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("nosuchfield"), "{stderr}");
    assert!(stderr.contains("prompt_tokens"), "{stderr}");
}

#[test]
fn export_notes_fields_projects_each_note() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &["--notes-fields", "id,from_role,to_role"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let notes = v["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    let mut keys: Vec<&str> = notes[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["from_role", "id", "to_role"]);
    assert_eq!(notes[0]["from_role"], "manager");
    // Other sections are untouched.
    assert!(v["runs"].is_array());
    assert!(v["scores"].is_array());
}

#[test]
fn export_scores_fields_projects_each_score() {
    let dir = scaffold();
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.insert_score(1, "manager", 0.75).unwrap();
    }
    let stdout = export_cmd(dir.path(), &["--scores-fields", "id,iteration,role"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let scores = v["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    // (serde_json maps serialize key-sorted, so compare as a set.)
    let mut keys: Vec<&str> = scores[0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["id", "iteration", "role"]);
    assert_eq!(scores[0]["role"], "manager");
    // Other sections are untouched.
    assert!(v["runs"].is_array());
    assert!(v["notes"].is_array());
}

#[test]
fn export_scores_fields_rejects_unknown_field() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args([
            "export",
            "--project",
            dir.path().join("project.toml").to_str().unwrap(),
            "--scores-fields",
            "id,nosuchfield",
        ])
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("nosuchfield"), "{stderr}");
    assert!(stderr.contains("score"), "{stderr}");
}

#[test]
fn export_notes_fields_rejects_unknown_field() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args([
            "export",
            "--project",
            dir.path().join("project.toml").to_str().unwrap(),
            "--notes-fields",
            "id,nosuchfield",
        ])
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("nosuchfield"), "{stderr}");
    assert!(stderr.contains("from_role"), "{stderr}");
}

#[test]
fn export_markdown_renders_digest_sections() {
    let dir = scaffold();
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        let r = mad_orchestra::types::AgentResult {
            summary: "all done".into(),
            next_hint: None,
            notes: vec![],
            score: Some(0.75),
            skip_next: vec![],
            propose_agent: None,
        };
        db.insert_run(1, 0, "manager", None, Ok(&r), Some((5, 10)))
            .unwrap();
        db.insert_run(1, 1, "developer", None, Err("boom"), None)
            .unwrap();
        db.insert_score(1, "manager", 0.75).unwrap();
    }
    let stdout = export_cmd(dir.path(), &["--markdown"]);
    assert!(
        stdout.starts_with("# MAD-Orchestra Export\n"),
        "digest heading"
    );
    assert!(stdout.contains("schema v"), "schema stamp");
    assert!(stdout.contains("generated "), "generated stamp");
    assert!(stdout.contains("## Pipeline"), "pipeline section");
    assert!(stdout.contains("`manager`"), "stage roles rendered");
    assert!(stdout.contains("## Runs"), "runs section");
    assert!(stdout.contains("**manager** [ok]"), "ok run bullet");
    assert!(stdout.contains("all done"), "run summary rendered");
    assert!(stdout.contains("**developer** [FAIL]"), "failed run bullet");
    assert!(stdout.contains("boom"), "run error rendered");
    assert!(stdout.contains("## Notes"), "notes section");
    assert!(stdout.contains("**manager** -> developer"), "note bullet");
    assert!(stdout.contains("start here"), "note body rendered");
    assert!(stdout.contains("## Scores"), "scores section");
    assert!(stdout.contains("**manager**: 0.75"), "score bullet");
    assert!(stdout.contains("## Token totals"), "token totals section");
    assert!(
        stdout.contains("| 1 | manager | 1 | 5 | 10 |"),
        "totals row"
    );
    assert!(stdout.contains("**total**"), "totals total row");
    // Not JSON when --markdown is given.
    assert!(serde_json::from_str::<serde_json::Value>(&stdout).is_err());
}

#[test]
fn export_markdown_respects_section_filters() {
    let dir = scaffold();
    // --tokens-only: no run/note/score sections, but the totals table stays.
    let stdout = export_cmd(dir.path(), &["--markdown", "--tokens-only"]);
    assert!(stdout.contains("## Token totals"));
    assert!(!stdout.contains("## Runs"));
    assert!(!stdout.contains("## Notes"));
    assert!(!stdout.contains("## Scores"));
    // --runs-only keeps the runs section with a placeholder when empty.
    let stdout = export_cmd(dir.path(), &["--markdown", "--runs-only"]);
    assert!(stdout.contains("## Runs"));
    assert!(stdout.contains("_No runs in this dump._"));
    assert!(!stdout.contains("## Notes"));
    // --include-state adds the state section.
    let stdout = export_cmd(dir.path(), &["--markdown", "--include-state"]);
    assert!(stdout.contains("## State"));
    // --markdown conflicts with the JSON formatters.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--markdown", "--compact"])
        .output()
        .unwrap();
    assert!(!out.status.success(), "--markdown conflicts with --compact");
}

#[test]
fn export_markdown_out_writes_file() {
    let dir = scaffold();
    let dest = dir.path().join("digest.md");
    let stdout = export_cmd(dir.path(), &["--markdown", "--out", dest.to_str().unwrap()]);
    assert!(stdout.is_empty(), "--out should keep stdout quiet");
    let text = std::fs::read_to_string(&dest).expect("digest file written");
    assert!(text.starts_with("# MAD-Orchestra Export"));
    assert!(text.contains("## Notes"));
}
