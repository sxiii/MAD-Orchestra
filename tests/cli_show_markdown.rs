//! CLI test: `mad-orchestra show --markdown` renders the overview as a
//! Markdown digest with Runs/Notes/Scores sections.

use mad_orchestra::{types::Note, Db};

/// Scaffold a project directory with a minimal project.toml and a db
/// holding one run, one note, and one score.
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
    db.insert_run(1, 0, "manager", None, Ok(&ok), Some((10, 20)))
        .unwrap();
    db.insert_notes(
        1,
        "manager",
        &[Note {
            to: "developer".into(),
            body: "go".into(),
        }],
    )
    .unwrap();
    db.insert_score(1, "scorer", 0.75).unwrap();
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
fn show_markdown_renders_sections() {
    let dir = scaffold();
    let stdout = show_cmd(dir.path(), &["--markdown"]);
    assert!(stdout.starts_with("# Overview\n"), "{stdout}");
    assert!(stdout.contains("\n## Runs\n"), "{stdout}");
    assert!(stdout.contains("\n## Notes\n"), "{stdout}");
    assert!(stdout.contains("\n## Scores\n"), "{stdout}");
    assert!(
        stdout.contains("- `#1` **manager** [ok] — planned"),
        "{stdout}"
    );
    assert!(
        stdout.contains("- `#1` **manager** -> developer: go"),
        "{stdout}"
    );
    assert!(stdout.contains("- `#1` **scorer**: 0.75"), "{stdout}");
    assert!(!stdout.contains("match the filters"), "{stdout}");
}

#[test]
fn show_markdown_honors_role_filter_with_placeholders() {
    let dir = scaffold();
    // Role filter: only manager runs + manager-authored notes; the scorer
    // score drops out, leaving a placeholder in the Scores section.
    let stdout = show_cmd(dir.path(), &["--markdown", "--role", "manager"]);
    assert!(
        stdout.contains("- `#1` **manager** [ok] — planned"),
        "{stdout}"
    );
    assert!(
        stdout.contains("- `#1` **manager** -> developer: go"),
        "{stdout}"
    );
    assert!(
        stdout.contains("_No scores match the filters._"),
        "{stdout}"
    );
    assert!(!stdout.contains("**scorer**"), "{stdout}");
}

#[test]
fn show_markdown_tokens_appends_usage_and_total() {
    let dir = scaffold();
    let stdout = show_cmd(dir.path(), &["--markdown", "--tokens"]);
    assert!(stdout.contains("(tok 10/20)"), "{stdout}");
    assert!(
        stdout.contains("Total tokens: 10 prompt / 20 completion"),
        "{stdout}"
    );
}

#[test]
fn show_markdown_conflicts_with_json() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["show", "--markdown", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra show");
    assert!(!out.status.success(), "expected a conflict failure");
}

#[test]
fn show_summary_counts_sections() {
    let dir = scaffold();
    // Add a failed run so the count line has a non-zero failure count.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    db.insert_run(1, 1, "tester", None, Err("boom"), None)
        .unwrap();
    drop(db);
    let stdout = show_cmd(dir.path(), &["--summary"]);
    assert_eq!(
        stdout, "runs: 2 (1 failed)\nnotes: 1\nscores: 1\n",
        "{stdout}"
    );
}

#[test]
fn show_summary_honors_role_filter() {
    let dir = scaffold();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    db.insert_run(1, 1, "tester", None, Err("boom"), None)
        .unwrap();
    drop(db);
    // The tester failure is filtered out; the scorer score drops too.
    let stdout = show_cmd(dir.path(), &["--summary", "--role", "manager"]);
    assert_eq!(
        stdout, "runs: 1 (0 failed)\nnotes: 1\nscores: 0\n",
        "{stdout}"
    );
}

#[test]
fn show_summary_conflicts_with_markdown() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["show", "--summary", "--markdown", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra show");
    assert!(
        !out.status.success(),
        "expected --summary --markdown conflict"
    );
}

#[test]
fn show_summary_json_emits_counts_shape() {
    let dir = scaffold();
    let stdout = show_cmd(dir.path(), &["--summary", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    assert_eq!(
        value,
        serde_json::json!({
            "runs_ok": 1,
            "runs_failed": 0,
            "notes": 1,
            "scores": 1
        }),
        "{value}"
    );
    // The same filters narrow the counts (`--role` keeps matching runs only).
    let stdout = show_cmd(dir.path(), &["--summary", "--json", "--role", "tester"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["runs_ok"], 0, "{value}");
    assert_eq!(value["scores"], 0, "{value}");
}
