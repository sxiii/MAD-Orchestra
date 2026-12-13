//! CLI test: `mad-orchestra show --stats` prints per-section counts plus
//! the per-recipient note summary (parity with `notes --stats`).

use mad_orchestra::{types::Note, Db};

/// Scaffold a project directory with a minimal project.toml and a db
/// holding runs, notes for two recipients, and a score.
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
    let ok = mad_orchestra::types::AgentResult {
        summary: "planned".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
    db.insert_notes(
        1,
        "manager",
        &[
            Note {
                to: "developer".into(),
                body: "go".into(),
            },
            Note {
                to: String::new(),
                body: "heads-up".into(),
            },
        ],
    )
    .unwrap();
    db.insert_notes(
        2,
        "manager",
        &[Note {
            to: "developer".into(),
            body: "again".into(),
        }],
    )
    .unwrap();
    db.insert_score(1, "scorer", 0.75).unwrap();
    dir
}

fn show_out(dir: &std::path::Path, extra: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["show", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra show")
}

#[test]
fn stats_prints_counts_and_recipient_digest() {
    let dir = scaffold();
    let out = show_out(dir.path(), &["--stats"]);
    assert!(
        out.status.success(),
        "show --stats failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    // Same counts as `--summary`…
    assert!(text.contains("runs: 1 (0 failed)"), "text: {text}");
    assert!(text.contains("notes: 3"), "text: {text}");
    assert!(text.contains("scores: 1"), "text: {text}");
    // …plus the per-recipient note summary, most notes first: developer
    // (2, newest iter 2) before the broadcast bucket (1, newest iter 1).
    assert!(
        text.contains("  developer: 2 notes (newest iter 2)"),
        "text: {text}"
    );
    assert!(
        text.contains("  team: 1 notes (newest iter 1)"),
        "text: {text}"
    );
    let dev = text.find("  developer:").expect("developer line present");
    let team = text.find("  team:").expect("team line present");
    assert!(dev < team, "most-notes recipient first: {text}");
}

#[test]
fn stats_respects_role_and_iteration_filters() {
    let dir = scaffold();
    let out = show_out(dir.path(), &["--stats", "--role", "scorer"]);
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("notes: 0"), "text: {text}");
    assert!(text.contains("no recipients"), "text: {text}");
}

#[test]
fn stats_conflicts_with_json_markdown_summary() {
    let dir = scaffold();
    for other in ["--json", "--markdown", "--summary"] {
        let out = show_out(dir.path(), &["--stats", other]);
        assert!(!out.status.success(), "--stats must conflict with {other}");
    }
}
