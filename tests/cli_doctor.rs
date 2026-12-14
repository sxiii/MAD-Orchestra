//! CLI tests: `mad-orchestra doctor` as a subprocess — check-list exit codes,
//! the `--json` report shape, and `--strict` CI gating. All tests run with
//! `--no-engine` (or a port nothing listens on), so no engine is needed.

use std::{path::Path, process::Command};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
}

/// A fully healthy project: valid config + a manager agent with a non-blank
/// AGENT.md and one non-blank variant. No db yet (that's fine per doctor).
fn healthy_project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    write_base_config(
        dir.path(),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    );
    write_agent(dir.path(), "manager", "Runs the chain.", "Default variant.");
    dir
}

fn write_base_config(dir: &Path, chain_extra: &str) {
    std::fs::write(dir.join("project.toml"), chain_extra).unwrap();
}

fn write_agent(dir: &Path, role: &str, agent_md: &str, variant: &str) {
    let agent_dir = dir.join("agents").join(role);
    std::fs::create_dir_all(agent_dir.join("variants")).unwrap();
    std::fs::write(agent_dir.join("AGENT.md"), agent_md).unwrap();
    std::fs::write(agent_dir.join("variants").join("default.md"), variant).unwrap();
}

fn doctor_output(dir: &Path, extra: &[&str]) -> std::process::Output {
    let mut cmd = bin();
    cmd.args(["doctor", "--no-engine"]);
    for a in extra {
        cmd.arg(a);
    }
    cmd.arg("--project").arg(dir.join("project.toml"));
    cmd.output().expect("running mad-orchestra doctor")
}

#[test]
fn healthy_project_passes_and_skips_engine() {
    let dir = healthy_project();
    let out = doctor_output(dir.path(), &[]);
    assert!(
        out.status.success(),
        "doctor failed on a healthy project: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("all checks passed"), "{stdout}");
    assert!(stdout.contains("engine check skipped"), "{stdout}");
    assert!(!stdout.contains("unreachable"), "{stdout}");
    assert!(!stdout.contains("FAIL"), "{stdout}");
}

#[test]
fn json_report_shape_matches_cli_contract() {
    // manager exists but a ghost chain stage does not → exactly one warning.
    let dir = tempfile::tempdir().unwrap();
    write_base_config(
        dir.path(),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\", \"ghost\"]\niterations = 1\n",
    );
    write_agent(dir.path(), "manager", "Runs the chain.", "Default variant.");

    let out = doctor_output(dir.path(), &["--json"]);
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let v: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");

    assert_eq!(v["problems"], 0);
    assert_eq!(v["warnings"], 1);
    assert_eq!(v["strict"], false);
    let checks = v["checks"].as_array().unwrap();
    // The ghost role is flagged as a warning carrying an actionable hint.
    assert!(checks.iter().any(|c| {
        c["severity"] == "warn"
            && c["message"].as_str().unwrap().contains("ghost")
            && c["fix"].as_str().is_some_and(|f| f.contains("ghost"))
    }));
    // Engine probe was skipped, not attempted.
    assert!(checks.iter().any(|c| c["message"]
        .as_str()
        .unwrap_or("")
        .contains("engine check skipped")));
}

#[test]
fn json_report_checks_carry_stable_ids() {
    let dir = healthy_project();
    let out = doctor_output(dir.path(), &["--json"]);
    assert!(out.status.success());
    let v: serde_json::Value =
        serde_json::from_str(&String::from_utf8(out.stdout).unwrap()).unwrap();
    let checks = v["checks"].as_array().unwrap();
    assert!(!checks.is_empty());
    // Every check carries a non-empty dotted-slug id so CI dashboards can
    // track checks across versions without matching on message text.
    for c in checks {
        let id = c["id"].as_str().unwrap_or_else(|| {
            panic!("check without an id: {c}");
        });
        assert!(!id.is_empty());
        assert!(id.contains('.'), "check id `{id}` should be a dotted slug");
    }
    // Specific well-known slugs are present in a healthy-project report.
    let ids: Vec<&str> = checks.iter().filter_map(|c| c["id"].as_str()).collect();
    for expected in [
        "config.parse",
        "agents.load",
        "db.not_created",
        "engine.skipped",
    ] {
        assert!(
            ids.contains(&expected),
            "missing id `{expected}` in {ids:?}"
        );
    }
}

#[test]
fn strict_fails_on_warnings_without_it() {
    let dir = tempfile::tempdir().unwrap();
    write_base_config(
        dir.path(),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\", \"ghost\"]\niterations = 1\n",
    );
    write_agent(dir.path(), "manager", "Runs the chain.", "Default variant.");

    // Without --strict the warning passes...
    assert!(doctor_output(dir.path(), &[]).status.success());
    // ...with it, the same project fails CI-style.
    let out = doctor_output(dir.path(), &["--strict"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("problem"), "{stderr}");
    // --strict also reports the gated mode in the JSON report.
    let out = doctor_output(dir.path(), &["--strict", "--json"]);
    let v: serde_json::Value =
        serde_json::from_str(&String::from_utf8(out.stdout).expect("valid JSON")).unwrap();
    assert_eq!(v["strict"], true);
}

/// `doctor --json --out <file>` writes the report to the file (missing
/// parent dirs created) and still gates the exit code on problems.
#[test]
fn json_out_writes_report_to_file_and_gates_exit_code() {
    let dir = healthy_project();
    let path = dir.path().join("nested").join("doctor.json");
    let out = doctor_output(dir.path(), &["--json", "--out", path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(value["problems"].as_u64(), Some(0));
    // A failing project still exits non-zero even with --out (the report is
    // written first, then the exit code gates CI).
    let bad = tempfile::tempdir().unwrap();
    std::fs::write(bad.path().join("project.toml"), "not = valid = toml").unwrap();
    let bad_path = bad.path().join("nested").join("doctor.json");
    let out = doctor_output(
        bad.path(),
        &["--no-db", "--json", "--out", bad_path.to_str().unwrap()],
    );
    assert!(!out.status.success(), "broken config must fail doctor");
    let value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&bad_path).unwrap()).unwrap();
    assert!(value["problems"].as_u64().unwrap_or(0) >= 1, "{value}");
}

#[test]
fn broken_config_fails_with_error_check() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("project.toml"), "not = valid = toml").unwrap();
    let out = doctor_output(dir.path(), &[]);
    assert!(!out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("FAIL"), "{stdout}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("error"), "{stderr}");
}

#[test]
fn engine_probe_warns_when_unreachable_without_no_engine() {
    // Port 1 has nothing listening, so the probe fails fast with ECONNREFUSED.
    // Engine trouble is a warning, never a hard failure.
    let dir = healthy_project();
    let out = bin()
        .args(["doctor", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .unwrap();
    assert!(out.status.success(), "engine trouble must not fail doctor");
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("unreachable"), "{stdout}");
    assert!(stdout.contains("all checks passed"), "{stdout}");
}

#[test]
fn engine_timeout_flag_accepted_and_probed() {
    // A valid custom timeout runs the probe as usual (port 1 refuses fast,
    // so the timeout value doesn't change the outcome — just the budget).
    let dir = healthy_project();
    let out = bin()
        .args(["doctor", "--engine-timeout", "5", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "custom engine timeout must not fail doctor: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("unreachable"), "{stdout}");
}

#[test]
fn engine_timeout_rejects_out_of_range_values() {
    let dir = healthy_project();
    for bad in ["0", "3601", "abc"] {
        let out = bin()
            .args(["doctor", "--engine-timeout", bad, "--project"])
            .arg(dir.path().join("project.toml"))
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "--engine-timeout {bad} must be rejected"
        );
    }
}

#[test]
fn no_db_skips_database_checks() {
    let dir = tempfile::tempdir().unwrap();
    write_base_config(
        dir.path(),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n\
         [maintenance]\nauto_vacuum_mb = 256\n",
    );
    write_agent(dir.path(), "manager", "Runs the chain.", "Default variant.");

    // Regular doctor runs the db checks: the not-yet-created note plus the
    // auto-vacuum-without-db warning.
    let out = doctor_output(dir.path(), &[]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("not yet created"), "{stdout}");
    assert!(stdout.contains("auto_vacuum_mb"), "{stdout}");

    // `--no-db` skips every db check, so neither is reported.
    let out = doctor_output(dir.path(), &["--no-db"]);
    assert!(
        out.status.success(),
        "doctor --no-db failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("db checks skipped"), "{stdout}");
    assert!(!stdout.contains("auto_vacuum_mb"), "{stdout}");
    assert!(!stdout.contains("orchestra.db"), "{stdout}");
}

/// Grow a file to at least `bytes` (sparse; only the length matters).
fn grow_file(path: &Path, bytes: u64) {
    use std::io::{Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)
        .unwrap();
    f.set_len(bytes).unwrap();
    f.seek(SeekFrom::Start(0)).unwrap();
    f.write_all(&[0u8; 16]).unwrap();
}

#[test]
fn oversized_wal_warns_and_no_db_skips_it() {
    let dir = healthy_project();
    // A tiny stand-in db plus a stub `-wal` far past the starvation floor.
    // The db file is intentionally not a valid sqlite db: the wal check is
    // pure file-size inspection and runs regardless of whether the db opens
    // (a real one would be fine too — the wal check never rewrites files).
    grow_file(&dir.path().join("orchestra.db"), 1024);
    grow_file(
        &dir.path().join("orchestra.db-wal"),
        mad_orchestra::doctor::WAL_STARVATION_MIN_BYTES + 1,
    );

    let out = doctor_output(dir.path(), &[]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("database wal") && stdout.contains("checkpoint"),
        "oversized wal should warn: {stdout}"
    );
    assert!(
        stdout.contains("db maintain"),
        "hint should point at `db maintain`: {stdout}"
    );

    // `--no-db` skips every db check, wal included.
    let out = doctor_output(dir.path(), &["--no-db"]);
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        !stdout.contains("database wal"),
        "--no-db should skip the wal check: {stdout}"
    );
}
