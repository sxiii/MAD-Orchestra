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
    db_cmd_extra(dir, action, &[])
}

fn db_cmd_extra(dir: &std::path::Path, action: &str, extra: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["db", action, "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra db")
}

fn db_cmd_str(dir: &std::path::Path, action: &str) -> String {
    let out = db_cmd(dir, action);
    assert!(out.status.success(), "{action} failed");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn prune_drops_old_iterations() {
    let dir = scaffold();
    // Add iteration-3 rows so pruning has something to keep.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(3, 0, "manager", None, Ok(&ok), None).unwrap();
    db.insert_notes(
        3,
        "manager",
        &[mad_orchestra::types::Note {
            to: "developer".into(),
            body: "new".into(),
        }],
    )
    .unwrap();
    db.insert_score(3, "manager", 0.9).unwrap();
    drop(db);

    // --older-than is required for prune...
    let out = db_cmd(dir.path(), "prune");
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--older-than"));
    // ...and rejected for other actions.
    let out = db_cmd_extra(dir.path(), "stats", &["--older-than", "3"]);
    assert!(!out.status.success());
    // --dry-run is prune-only.
    let out = db_cmd_extra(dir.path(), "stats", &["--dry-run"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--dry-run"));

    // --dry-run reports the would-be deletion without touching the db.
    let out = db_cmd_extra(dir.path(), "prune", &["--older-than", "3", "--dry-run"]);
    assert!(
        out.status.success(),
        "dry-run prune failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    // The scaffold's iteration-1 run plus the iteration-3 note/score... the
    // iteration-3 rows survive; the dry run only counts the iteration-1 rows.
    assert!(
        stdout.contains("would prune 1 runs, 0 notes, 0 scores"),
        "{stdout}"
    );
    let stats = db_cmd_str(dir.path(), "stats");
    assert!(stats.contains("runs: 2"), "{stats}");
    assert!(stats.contains("scores: 1"), "{stats}");

    let out = db_cmd_extra(dir.path(), "prune", &["--older-than", "3"]);
    assert!(
        out.status.success(),
        "prune failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    // The scaffold only seeded an iteration-1 run; the iteration-3 rows
    // (run, note, score) survive the prune.
    assert!(
        stdout.contains("pruned 1 runs, 0 notes, 0 scores"),
        "{stdout}"
    );
    let stats = db_cmd_str(dir.path(), "stats");
    assert!(stats.contains("runs: 1"), "{stats}");
    assert!(stats.contains("scores: 1"), "{stats}");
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
    // WAL sidecar sizes: the keys are always present (null when the
    // sidecar file does not exist), so a WAL-starvation check has a
    // stable data source.
    assert!(value.get("wal_file_bytes").is_some(), "{value}");
    assert!(value.get("shm_file_bytes").is_some(), "{value}");
    assert!(value["page_size"].as_i64().unwrap() > 0);
    assert!(value["page_count"].as_i64().unwrap() >= 1);
    assert_eq!(value["freelist_count"].as_i64().unwrap(), 0);
    assert_eq!(value["freelist_bytes"].as_i64().unwrap(), 0);
}

#[test]
fn prune_json_reports_machine_readable_result() {
    let dir = scaffold();
    // Add iteration-3 rows so pruning has something to keep.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(3, 0, "manager", None, Ok(&ok), None).unwrap();
    db.insert_notes(
        3,
        "manager",
        &[mad_orchestra::types::Note {
            to: "developer".into(),
            body: "new".into(),
        }],
    )
    .unwrap();
    drop(db);

    // Dry run: JSON with dry_run=true, counts the iteration-1 rows only.
    let out = db_cmd_extra(
        dir.path(),
        "prune",
        &["--older-than", "3", "--json", "--dry-run"],
    );
    assert!(
        out.status.success(),
        "prune --json --dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_str(String::from_utf8(out.stdout).unwrap().trim())
            .expect("stdout is valid JSON");
    assert_eq!(value["older_than"].as_i64().unwrap(), 3);
    assert!(value["dry_run"].as_bool().unwrap());
    // Anchor-guard inputs: no state anchor set in this scaffold, not forced.
    assert!(value["state_iteration"].is_null(), "{value}");
    assert!(!value["forced"].as_bool().unwrap());
    assert_eq!(value["pruned"]["runs"].as_i64().unwrap(), 1);
    assert_eq!(value["pruned"]["notes"].as_i64().unwrap(), 0);
    assert_eq!(value["pruned"]["scores"].as_i64().unwrap(), 0);

    // Nothing was deleted by the dry run.
    let stats = db_cmd_str(dir.path(), "stats");
    assert!(stats.contains("runs: 2"), "{stats}");

    // Real prune: JSON with dry_run=false and the same counts.
    let out = db_cmd_extra(dir.path(), "prune", &["--older-than", "3", "--json"]);
    assert!(
        out.status.success(),
        "prune --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_str(String::from_utf8(out.stdout).unwrap().trim())
            .expect("stdout is valid JSON");
    assert!(!value["dry_run"].as_bool().unwrap());
    assert_eq!(value["pruned"]["runs"].as_i64().unwrap(), 1);

    let stats = db_cmd_str(dir.path(), "stats");
    assert!(stats.contains("runs: 1"), "{stats}");
}

#[test]
fn prune_keep_latest_keeps_newest_iterations() {
    let dir = scaffold();
    // Add iteration-3 rows so keep-latest has something to drop.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(3, 0, "manager", None, Ok(&ok), None).unwrap();
    db.insert_notes(
        3,
        "manager",
        &[mad_orchestra::types::Note {
            to: "developer".into(),
            body: "new".into(),
        }],
    )
    .unwrap();
    drop(db);

    // Dry run: newest iteration is 3, keep-latest 1 → cutoff 3, so only the
    // iteration-1 run would go (the iteration-3 note survives).
    let out = db_cmd_extra(dir.path(), "prune", &["--keep-latest", "1", "--dry-run"]);
    assert!(
        out.status.success(),
        "prune --keep-latest --dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("would prune 1 runs, 0 notes, 0 scores"),
        "{stdout}"
    );
    assert!(
        stdout.contains("keep latest 1 (iteration >= 3)"),
        "{stdout}"
    );

    // Nothing was deleted by the dry run.
    let stats = db_cmd_str(dir.path(), "stats");
    assert!(stats.contains("runs: 2"), "{stats}");

    // JSON form: reports both cutoff styles (older_than null here) plus the
    // resolved cutoff.
    let out = db_cmd_extra(
        dir.path(),
        "prune",
        &["--keep-latest", "1", "--json", "--dry-run"],
    );
    assert!(
        out.status.success(),
        "prune --keep-latest --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_str(String::from_utf8(out.stdout).unwrap().trim())
            .expect("stdout is valid JSON");
    assert!(value["older_than"].is_null());
    assert_eq!(value["keep_latest"].as_i64().unwrap(), 1);
    assert_eq!(value["cutoff"].as_i64().unwrap(), 3);
    assert_eq!(value["pruned"]["runs"].as_i64().unwrap(), 1);
    assert_eq!(value["pruned"]["notes"].as_i64().unwrap(), 0);

    // Real prune: only the newest iteration survives.
    let out = db_cmd_extra(dir.path(), "prune", &["--keep-latest", "1"]);
    assert!(
        out.status.success(),
        "prune --keep-latest failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stats = db_cmd_str(dir.path(), "stats");
    assert!(stats.contains("runs: 1"), "{stats}");
    assert!(stats.contains("notes: 1"), "{stats}");

    // --older-than and --keep-latest are mutually exclusive (clap rejects).
    let out = db_cmd_extra(
        dir.path(),
        "prune",
        &["--older-than", "2", "--keep-latest", "1"],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cannot be used with"), "stderr: {stderr}");

    // --keep-latest is prune-only.
    let out = db_cmd_extra(dir.path(), "vacuum", &["--keep-latest", "1"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--keep-latest is only supported"),
        "stderr: {stderr}"
    );
}

#[test]
fn reset_json_reports_removed_and_kept() {
    let dir = scaffold();
    // PLAN.md is kept by design; STATE.md/db get wiped.
    std::fs::write(dir.path().join("PLAN.md"), "# plan\n").unwrap();
    std::fs::write(dir.path().join("STATE.md"), "iteration = 1\n").unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["reset", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra reset --json");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let removed = value["removed"].as_array().unwrap();
    assert!(
        removed.contains(&serde_json::json!("orchestra.db")),
        "{value}"
    );
    assert!(removed.contains(&serde_json::json!("STATE.md")), "{value}");
    assert_eq!(value["kept"], serde_json::json!(["PLAN.md"]), "{value}");
    assert!(dir.path().join("PLAN.md").exists());
    assert!(!dir.path().join("STATE.md").exists());
    assert!(!dir.path().join("orchestra.db").exists());
}

#[test]
fn vacuum_json_reports_machine_readable_result() {
    let dir = scaffold();
    let out = db_cmd_extra(dir.path(), "vacuum", &["--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let before = value["before_bytes"].as_u64().unwrap();
    let after = value["after_bytes"].as_u64().unwrap();
    assert!(before > 0 && after > 0, "{value}");
    assert_eq!(
        value["freed_bytes"].as_u64().unwrap(),
        before.saturating_sub(after)
    );
}

#[test]
fn integrity_check_json_reports_status_ok() {
    let dir = scaffold();
    let out = db_cmd_extra(dir.path(), "integrity-check", &["--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["status"], "ok", "{value}");
}

#[test]
fn analyze_json_reports_status_ok() {
    let dir = scaffold();
    let out = db_cmd_extra(dir.path(), "analyze", &["--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["status"], "ok", "{value}");
    // The text path still prints the human line (parity, no regression).
    let text = db_cmd_str(dir.path(), "analyze");
    assert!(text.contains("analyze complete"), "{text}");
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
fn prune_below_state_anchor_requires_force() {
    let dir = scaffold();
    // Anchor the pipeline at iteration 2, keep an iteration-3 row behind it.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(3, 0, "manager", None, Ok(&ok), None).unwrap();
    db.set_state("iteration", "2").unwrap();
    drop(db);

    // Pruning below the anchor is refused with a hint...
    let out = db_cmd_extra(dir.path(), "prune", &["--older-than", "2"]);
    assert!(!out.status.success(), "expected the anchor guard to refuse");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("state anchor"), "{stderr}");
    assert!(stderr.contains("--force"), "{stderr}");

    // ...a dry run explains the anchor without deleting.
    let out = db_cmd_extra(
        dir.path(),
        "prune",
        &["--older-than", "2", "--json", "--dry-run"],
    );
    assert!(out.status.success());
    let value: serde_json::Value =
        serde_json::from_str(String::from_utf8(out.stdout).unwrap().trim()).unwrap();
    assert_eq!(value["state_iteration"].as_i64().unwrap(), 2, "{value}");
    assert!(!value["forced"].as_bool().unwrap());

    // ...and --force overrides it (reported in the JSON as well). The
    // cutoff stays at the anchor, so the anchored iteration survives and
    // the anchor is kept (`state_reset` false).
    let out = db_cmd_extra(
        dir.path(),
        "prune",
        &["--older-than", "2", "--force", "--json"],
    );
    assert!(
        out.status.success(),
        "forced prune failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_str(String::from_utf8(out.stdout).unwrap().trim()).unwrap();
    assert_eq!(value["state_iteration"].as_i64().unwrap(), 2, "{value}");
    assert!(value["forced"].as_bool().unwrap());
    assert!(!value["state_reset"].as_bool().unwrap(), "{value}");
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    assert_eq!(db.all_runs().unwrap().len(), 1, "only iter 3 survives");
    assert_eq!(
        db.state_iteration().unwrap(),
        Some(2),
        "the anchor survives a below-anchor prune"
    );

    // A prune past the anchor deletes the anchored iteration; the stale
    // anchor is reset instead of lingering (even without --force, which the
    // guard allows above the anchor).
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.set_state("iteration", "3").unwrap();
        db.insert_run(4, 0, "manager", None, Ok(&ok), None).unwrap();
    }
    let out = db_cmd_extra(dir.path(), "prune", &["--older-than", "4", "--json"]);
    assert!(
        out.status.success(),
        "above-anchor prune failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_str(String::from_utf8(out.stdout).unwrap().trim()).unwrap();
    assert!(value["state_reset"].as_bool().unwrap(), "{value}");
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    assert_eq!(db.all_runs().unwrap().len(), 1, "only iter 4 survives");
    assert_eq!(
        db.state_iteration().unwrap(),
        None,
        "the retired anchor must not linger in state"
    );

    // The dry run reports the anchor without resetting anything.
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.set_state("iteration", "1").unwrap();
        db.insert_run(5, 0, "manager", None, Ok(&ok), None).unwrap();
    }
    let out = db_cmd_extra(
        dir.path(),
        "prune",
        &["--older-than", "2", "--dry-run", "--json"],
    );
    assert!(out.status.success());
    let value: serde_json::Value =
        serde_json::from_str(String::from_utf8(out.stdout).unwrap().trim()).unwrap();
    assert!(!value["state_reset"].as_bool().unwrap(), "{value}");
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    assert_eq!(
        db.state_iteration().unwrap(),
        Some(1),
        "a dry run must not touch state"
    );

    // --force is rejected for non-prune actions.
    let out = db_cmd_extra(dir.path(), "vacuum", &["--force"]);
    assert!(!out.status.success());
}

#[test]
fn unknown_action_is_rejected() {
    let dir = scaffold();
    let out = db_cmd(dir.path(), "defragment");
    assert!(!out.status.success());
}

#[test]
fn backup_copies_db_contents_to_a_new_file() {
    let dir = scaffold();
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.set_state("iteration", "1").unwrap();
    }
    let copy = dir.path().join("copy.db");
    let out = db_cmd_extra(dir.path(), "backup", &["--out", copy.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "backup failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The copy is a valid db with the same contents.
    let restored = Db::open(&copy).unwrap();
    assert_eq!(restored.all_runs().unwrap().len(), 1);
    assert_eq!(restored.state_iteration().unwrap(), Some(1));
}

#[test]
fn backup_creates_missing_parent_dirs_for_out() {
    let dir = scaffold();
    // Destination into a directory that doesn't exist yet must be created
    // (parity with `export --out`).
    let copy = dir.path().join("archive").join("nested").join("copy.db");
    let out = db_cmd_extra(dir.path(), "backup", &["--out", copy.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "backup failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let restored = Db::open(&copy).unwrap();
    assert_eq!(restored.all_runs().unwrap().len(), 1);
}

#[test]
fn backup_json_reports_machine_readable_result() {
    let dir = scaffold();
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.set_state("iteration", "1").unwrap();
    }
    let copy = dir.path().join("copy.db");
    let out = db_cmd_extra(
        dir.path(),
        "backup",
        &["--out", copy.to_str().unwrap(), "--json"],
    );
    assert!(
        out.status.success(),
        "backup --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("backup --json must emit JSON");
    assert_eq!(
        value["src"],
        serde_json::json!(dir.path().join("orchestra.db"))
    );
    assert_eq!(value["dest"], serde_json::json!(copy));
    assert!(value["bytes"].as_u64().unwrap() > 0);
}

#[test]
fn backup_requires_out_and_out_is_backup_only() {
    let dir = scaffold();
    let out = db_cmd(dir.path(), "backup");
    assert!(!out.status.success(), "backup without --out must fail");
    let out = db_cmd_extra(dir.path(), "vacuum", &["--out", "x.db"]);
    assert!(!out.status.success(), "--out must be rejected for vacuum");
}

#[test]
fn backup_verify_passes_and_reports_in_json() {
    let dir = scaffold();
    let copy = dir.path().join("copy.db");
    let out = db_cmd_extra(
        dir.path(),
        "backup",
        &["--out", copy.to_str().unwrap(), "--verify", "--json"],
    );
    assert!(
        out.status.success(),
        "backup --verify failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("backup --json must emit JSON");
    assert_eq!(value["verified"], serde_json::json!(true));
    // The copy is a valid db with the backed-up contents.
    let restored = Db::open(&copy).unwrap();
    assert_eq!(restored.integrity_check().unwrap(), "ok");
    assert_eq!(restored.all_runs().unwrap().len(), 1);
}

#[test]
fn backup_verify_mentions_verified_in_text_output() {
    let dir = scaffold();
    let copy = dir.path().join("copy.db");
    let out = db_cmd_extra(
        dir.path(),
        "backup",
        &["--out", copy.to_str().unwrap(), "--verify"],
    );
    assert!(
        out.status.success(),
        "backup --verify failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("verified"), "text output: {text}");
}

#[test]
fn verify_flag_is_backup_only() {
    let dir = scaffold();
    let out = db_cmd_extra(dir.path(), "stats", &["--verify"]);
    assert!(!out.status.success(), "--verify must be rejected for stats");
}

#[test]
fn backup_rotate_keeps_only_newest_backups() {
    let dir = scaffold();
    let archive = dir.path().join("archive");
    for i in 1..=3 {
        let out = archive.join(format!("snap-{i}.db"));
        let res = db_cmd_extra(
            dir.path(),
            "backup",
            &["--out", out.to_str().unwrap(), "--rotate", "2", "--json"],
        );
        assert!(
            res.status.success(),
            "backup --rotate failed: {}",
            String::from_utf8_lossy(&res.stderr)
        );
        let value: serde_json::Value =
            serde_json::from_slice(&res.stdout).expect("backup --json must emit JSON");
        let removed = value["rotated_removed"].as_array().unwrap();
        if i == 3 {
            // The third backup rotated out the oldest one.
            assert_eq!(removed.len(), 1);
            assert!(removed[0].as_str().unwrap().ends_with("snap-1.db"));
        } else {
            assert!(removed.is_empty());
        }
    }
    assert!(!archive.join("snap-1.db").exists());
    assert!(archive.join("snap-2.db").exists());
    assert!(archive.join("snap-3.db").exists());
    // --rotate is rejected outside `db backup`, and 0 would be a footgun.
    let out = db_cmd_extra(dir.path(), "vacuum", &["--rotate", "2"]);
    assert!(!out.status.success(), "--rotate must be backup-only");
    let out = db_cmd_extra(
        dir.path(),
        "backup",
        &[
            "--out",
            archive.join("snap-x.db").to_str().unwrap(),
            "--rotate",
            "0",
        ],
    );
    assert!(!out.status.success(), "--rotate 0 must be rejected");
}

#[test]
fn backup_compress_writes_gzip_archive() {
    let dir = scaffold();
    let copy = dir.path().join("archive").join("snap.db");
    let out = db_cmd_extra(
        dir.path(),
        "backup",
        &["--out", copy.to_str().unwrap(), "--compress"],
    );
    assert!(
        out.status.success(),
        "backup --compress failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // The plain copy is gone; a `.gz` suffix was appended.
    assert!(!copy.exists(), "uncompressed copy must be removed");
    let gz_path = dir.path().join("archive").join("snap.db.gz");
    let bytes = std::fs::read(&gz_path).expect("gzipped backup written");
    assert_eq!(&bytes[..2], &[0x1f, 0x8b], "gzip magic bytes");
    // The archive decompresses to a real SQLite database.
    let plain = flate2::read::GzDecoder::new(&bytes[..]);
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut std::io::BufReader::new(plain), &mut buf).unwrap();
    assert!(buf.starts_with(b"SQLite format 3"), "valid SQLite header");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("compressed"), "human output mentions it");
}

#[test]
fn backup_compress_keeps_existing_gz_suffix() {
    let dir = scaffold();
    let copy = dir.path().join("snap.db.gz");
    let out = db_cmd_extra(
        dir.path(),
        "backup",
        &["--out", copy.to_str().unwrap(), "--compress"],
    );
    assert!(out.status.success());
    let bytes = std::fs::read(&copy).expect("backup written in place");
    assert_eq!(&bytes[..2], &[0x1f, 0x8b]);
}

#[test]
fn backup_compress_json_reports_compressed_flag() {
    let dir = scaffold();
    let copy = dir.path().join("snap.db");
    let out = db_cmd_extra(
        dir.path(),
        "backup",
        &["--out", copy.to_str().unwrap(), "--compress", "--json"],
    );
    assert!(out.status.success());
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["compressed"], true);
    assert_eq!(
        v["dest"].as_str().expect("dest path"),
        dir.path().join("snap.db.gz").to_str().unwrap()
    );
    // --verify still validates the SQLite copy before compressing.
    let out = db_cmd_extra(
        dir.path(),
        "backup",
        &[
            "--out",
            dir.path().join("v.db").to_str().unwrap(),
            "--compress",
            "--verify",
        ],
    );
    assert!(
        out.status.success(),
        "--verify --compress must pass on a healthy db"
    );
    assert!(dir.path().join("v.db.gz").exists());
    // --compress is rejected outside `db backup`.
    let out = db_cmd_extra(dir.path(), "vacuum", &["--compress"]);
    assert!(!out.status.success(), "--compress must be backup-only");
}
