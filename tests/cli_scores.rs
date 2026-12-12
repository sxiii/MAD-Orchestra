//! CLI test: `mad-orchestra scores` lists scores with filters and JSON output.

use mad_orchestra::Db;

/// Scaffold a project directory with a minimal project.toml and a db
/// containing scores for two roles across two iterations; returns the dir.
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
    db.insert_score(1, "manager", 0.5).unwrap();
    db.insert_score(1, "developer", 0.7).unwrap();
    db.insert_score(2, "manager", 0.9).unwrap();
    dir
}

fn scores_cmd(dir: &std::path::Path, extra: &[&str]) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["scores", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra scores");
    assert!(
        out.status.success(),
        "scores failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn scores_json_lists_all_newest_first() {
    let dir = scaffold();
    let stdout = scores_cmd(dir.path(), &["--json"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let arr = scores.as_array().expect("JSON array");
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["role"], "manager");
    assert_eq!(arr[0]["iteration"], 2);
    assert!((arr[0]["score"].as_f64().unwrap() - 0.9).abs() < 1e-9);
    assert_eq!(arr[2]["iteration"], 1);
}

#[test]
fn scores_respects_filters_and_pagination() {
    let dir = scaffold();

    // --role narrows to one role.
    let stdout = scores_cmd(dir.path(), &["--json", "--role", "manager"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(scores.as_array().unwrap().len(), 2);
    assert!(scores
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["role"] == "manager"));

    // --iteration narrows to one iteration.
    let stdout = scores_cmd(dir.path(), &["--json", "--iteration", "1"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(scores.as_array().unwrap().len(), 2);

    // --limit/--offset paginate over newest-first order.
    let stdout = scores_cmd(dir.path(), &["--json", "--limit", "1", "--offset", "1"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = scores.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["role"], "developer");
}

#[test]
fn scores_json_total_wraps_page() {
    let dir = scaffold();
    let stdout = scores_cmd(dir.path(), &["--json", "--total", "--limit", "1"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["total"], 3, "total ignores limit/offset");
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
}

#[test]
fn scores_text_output_and_empty() {
    let dir = scaffold();
    let stdout = scores_cmd(dir.path(), &[]);
    assert!(stdout.contains("iter1"), "text lists iterations: {stdout}");
    assert!(stdout.contains("manager"), "text lists roles: {stdout}");
    assert!(stdout.contains("0.90"), "text formats scores: {stdout}");

    let stdout = scores_cmd(dir.path(), &["--role", "nobody"]);
    assert!(
        stdout.contains("no scores match"),
        "empty result explains itself: {stdout}"
    );
}

#[test]
fn scores_works_with_broken_project_toml() {
    // Same best-effort db-path fallback as the other read-only listings.
    let dir = scaffold();
    std::fs::write(dir.path().join("project.toml"), "this is not valid toml").unwrap();
    let stdout = scores_cmd(dir.path(), &["--json"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(scores.as_array().unwrap().len(), 3);
}
