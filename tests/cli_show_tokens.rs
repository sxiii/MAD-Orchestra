//! CLI test: `mad-orchestra show --tokens` appends per-run token usage and
//! a total line to the runs section.

use mad_orchestra::{types::AgentResult, Db};

/// Scaffold a project directory with a minimal project.toml and a db
/// containing two runs (one with recorded token usage); returns the directory.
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
    db.insert_run(2, 1, "manager", None, Ok(&ok), None).unwrap();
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
fn show_tokens_flag_appends_usage_and_total() {
    let dir = scaffold();
    let stdout = show_cmd(dir.path(), &["--tokens"]);
    // Run #1 recorded (5, 10) tokens; missing usage renders as 0/0.
    assert!(stdout.contains("#1 iter1 stage0 manager [ok] (tok 5/10)"));
    assert!(stdout.contains("#2 iter2 stage1 manager [ok] (tok 0/0)"));
    assert!(stdout.contains("total tokens: 5 prompt / 10 completion"));
    // Notes/scores sections still render.
    assert!(stdout.contains("== notes =="));
    assert!(stdout.contains("== scores =="));

    // Without the flag, no token info appears.
    let stdout = show_cmd(dir.path(), &[]);
    assert!(!stdout.contains("tok "));
    assert!(!stdout.contains("total tokens"));
}

#[test]
fn show_tokens_empty_db_prints_no_total() {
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
    let stdout = show_cmd(dir.path(), &["--tokens"]);
    assert!(stdout.contains("== runs =="));
    assert!(!stdout.contains("total tokens"));
}
