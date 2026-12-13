//! CLI tests: `mad-orchestra runs --markdown` (iteration-sectioned digest)
//! and `runs --stats` (per-role run digest), mirroring the notes/scores
//! digests.

use mad_orchestra::{types::AgentResult, Db};

/// Scaffold a project directory with a minimal project.toml and a db
/// containing: manager ok (100/50) in iteration 1, developer FAIL in
/// iteration 1, manager ok (200/100) + manager ok (no usage) in
/// iteration 2.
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
iterations = 2
"#,
    )
    .unwrap();
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
        summary: "done".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 0, "manager", None, Ok(&ok), Some((100, 50)))
        .unwrap();
    db.insert_run(1, 1, "developer", Some("strict"), Err("boom"), None)
        .unwrap();
    db.insert_run(2, 0, "manager", None, Ok(&ok), Some((200, 100)))
        .unwrap();
    db.insert_run(2, 1, "manager", None, Ok(&ok), None).unwrap();
    dir
}

fn runs_cmd(dir: &std::path::Path, extra: &[&str]) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra runs");
    assert!(
        out.status.success(),
        "runs failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn runs_markdown_renders_iteration_sections() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--markdown"]);
    assert!(stdout.starts_with("# Runs\n"), "{stdout}");
    // Default sort is newest first, so iteration 2 comes before 1.
    let pos = |s: &str| {
        stdout
            .find(s)
            .unwrap_or_else(|| panic!("{s} missing in {stdout}"))
    };
    assert!(stdout.contains("## Iteration 2\n"));
    assert!(stdout.contains("## Iteration 1\n"));
    assert!(pos("## Iteration 2") < pos("## Iteration 1"));
    // ok runs carry the summary, failed runs the error.
    assert!(stdout.contains("- `#4` **manager** [ok] — done\n"));
    assert!(stdout.contains("- `#3` **manager** [ok] — done\n"));
    assert!(stdout.contains("- `#2` **developer** [FAIL] (strict) — boom\n"));
}

#[test]
fn runs_markdown_tokens_appends_usage_and_total() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--markdown", "--tokens"]);
    assert!(stdout.contains("(tok 200/100)"), "{stdout}");
    assert!(stdout.contains("(tok 100/50)"), "{stdout}");
    assert!(stdout.contains("(tok 0/0)"), "{stdout}");
    assert!(
        stdout.contains("Total tokens: 300 prompt / 150 completion"),
        "{stdout}"
    );
}

#[test]
fn runs_markdown_empty_lists_a_placeholder() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--markdown", "--role", "scorer"]);
    assert!(stdout.contains("_No runs match the filters._"), "{stdout}");
}

#[test]
fn runs_markdown_conflicts_with_json() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--markdown", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra runs");
    assert!(!out.status.success(), "expected a conflict failure");
}

#[test]
fn runs_stats_reports_per_role_digest() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--stats"]);
    assert!(
        stdout.contains("manager: 3 runs (0 failed), 300/150 tokens, latest iter 2"),
        "{stdout}"
    );
    assert!(
        stdout.contains("developer: 1 runs (1 failed), 0/0 tokens, latest iter 1"),
        "{stdout}"
    );
    // Most-runs-first ordering: manager before developer.
    assert!(stdout.find("manager:").unwrap() < stdout.find("developer:").unwrap());
}

#[test]
fn runs_stats_json_reports_machine_readable_digest() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--stats", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let stats = value["stats"].as_array().expect("stats array");
    assert_eq!(stats.len(), 2);
    assert_eq!(stats[0]["role"], "manager");
    assert_eq!(stats[0]["runs"], 3);
    assert_eq!(stats[0]["failed"], 0);
    assert_eq!(stats[0]["prompt_tokens"], 300);
    assert_eq!(stats[0]["completion_tokens"], 150);
    assert_eq!(stats[0]["latest_iteration"], 2);
    assert_eq!(stats[1]["role"], "developer");
    assert_eq!(stats[1]["failed"], 1);
}

#[test]
fn runs_stats_honors_filters_and_conflicts_with_total() {
    let dir = scaffold();
    // Filters narrow the stats too.
    let stdout = runs_cmd(dir.path(), &["--stats", "--role", "developer"]);
    assert!(stdout.contains("developer: 1 runs"), "{stdout}");
    assert!(!stdout.contains("manager:"), "{stdout}");

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--stats", "--total", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra runs");
    assert!(!out.status.success(), "expected a conflict failure");

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--stats", "--markdown", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra runs");
    assert!(!out.status.success(), "expected a conflict failure");
}
