//! CLI test: `mad-orchestra db vacuum|integrity-check` maintenance commands.

use mad_orchestra::{types::AgentResult, Db};

/// Scaffold a project directory with a minimal project.toml and a db holding
/// one run; returns the directory.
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
    db.insert_run(1, 0, "manager", None, Ok(&ok), None).unwrap();
    dir
}

fn db_cmd(dir: &std::path::Path, action: &str) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["db", action, "--project"])
        .arg(dir.join("project.toml"))
        .output()
        .expect("running mad-orchestra db")
}

#[test]
fn integrity_check_reports_ok() {
    let dir = scaffold();
    let out = db_cmd(dir.path(), "integrity-check");
    assert!(
        out.status.success(),
        "integrity-check failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("integrity check: ok"), "stdout: {stdout}");
}

#[test]
fn vacuum_succeeds_and_reports_sizes() {
    let dir = scaffold();
    let out = db_cmd(dir.path(), "vacuum");
    assert!(
        out.status.success(),
        "vacuum failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("vacuum complete"), "stdout: {stdout}");
    assert!(stdout.contains("bytes"), "stdout: {stdout}");
    // The database must still be healthy and usable afterwards.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    assert_eq!(db.integrity_check().unwrap(), "ok");
    assert_eq!(db.all_runs().unwrap().len(), 1);
}

#[test]
fn stats_reports_size_and_row_counts() {
    let dir = scaffold();
    let out = db_cmd(dir.path(), "stats");
    assert!(
        out.status.success(),
        "stats failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("db file:"), "stdout: {stdout}");
    assert!(stdout.contains("runs: 1"), "stdout: {stdout}");
    assert!(stdout.contains("notes: 0"), "stdout: {stdout}");
    assert!(stdout.contains("schema_meta: 1"), "stdout: {stdout}");
    assert!(stdout.contains("pages: "), "stdout: {stdout}");
    assert!(stdout.contains("reclaimable"), "stdout: {stdout}");
}

#[test]
fn stats_json_reports_machine_readable_output() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["db", "stats", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra db stats --json");
    assert!(
        out.status.success(),
        "stats --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let value: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("stdout is valid JSON");
    assert!(value["db_file_bytes"].as_u64().unwrap() > 0);
    assert_eq!(value["tables"]["runs"].as_i64().unwrap(), 1);
    assert_eq!(value["tables"]["notes"].as_i64().unwrap(), 0);
    assert_eq!(value["tables"]["schema_meta"].as_i64().unwrap(), 1);
    assert!(value["db_path"].as_str().unwrap().contains("orchestra.db"));
    assert!(value["page_size"].as_i64().unwrap() > 0);
    assert!(value["page_count"].as_i64().unwrap() >= 1);
    assert_eq!(value["freelist_count"].as_i64().unwrap(), 0);
    assert_eq!(value["freelist_bytes"].as_i64().unwrap(), 0);
}

#[test]
fn json_flag_rejected_for_non_stats_actions() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["db", "vacuum", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra db vacuum --json");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("db stats"), "stderr: {stderr}");
}

#[test]
fn analyze_succeeds_and_leaves_db_healthy() {
    let dir = scaffold();
    let out = db_cmd(dir.path(), "analyze");
    assert!(
        out.status.success(),
        "analyze failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("analyze complete"), "stdout: {stdout}");
    // The database must still be healthy and usable afterwards.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    assert_eq!(db.integrity_check().unwrap(), "ok");
    assert_eq!(db.all_runs().unwrap().len(), 1);
}

#[test]
fn maintain_runs_full_bundle_and_leaves_db_healthy() {
    let dir = scaffold();
    let out = db_cmd(dir.path(), "maintain");
    assert!(
        out.status.success(),
        "maintain failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("integrity check: ok"), "stdout: {stdout}");
    assert!(stdout.contains("vacuum complete"), "stdout: {stdout}");
    assert!(stdout.contains("analyze complete"), "stdout: {stdout}");
    assert!(stdout.contains("db file:"), "stdout: {stdout}");
    assert!(stdout.contains("runs: 1"), "stdout: {stdout}");
    assert!(stdout.contains("pages: "), "stdout: {stdout}");
    // The database must still be healthy and usable afterwards.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    assert_eq!(db.integrity_check().unwrap(), "ok");
    assert_eq!(db.all_runs().unwrap().len(), 1);
}

#[test]
fn maintain_json_reports_machine_readable_bundle() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["db", "maintain", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra db maintain --json");
    assert!(
        out.status.success(),
        "maintain --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let value: serde_json::Value =
        serde_json::from_str(stdout.trim()).expect("stdout is valid JSON");
    assert_eq!(value["integrity"].as_str().unwrap(), "ok");
    assert!(value["vacuum_before_bytes"].as_u64().unwrap() > 0);
    assert!(value["vacuum_after_bytes"].as_u64().unwrap() > 0);
    assert!(value["db_file_bytes"].as_u64().unwrap() > 0);
    assert_eq!(value["tables"]["runs"].as_i64().unwrap(), 1);
    assert!(value["db_path"].as_str().unwrap().contains("orchestra.db"));
    assert!(value["page_size"].as_i64().unwrap() > 0);
    assert!(value["page_count"].as_i64().unwrap() >= 1);
    // The database must still be healthy and usable afterwards.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    assert_eq!(db.integrity_check().unwrap(), "ok");
    assert_eq!(db.all_runs().unwrap().len(), 1);
}

#[test]
fn unknown_action_is_rejected() {
    let dir = scaffold();
    let out = db_cmd(dir.path(), "defragment");
    assert!(!out.status.success());
}
