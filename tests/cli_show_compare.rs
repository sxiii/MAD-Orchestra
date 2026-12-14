//! CLI test: `mad-orchestra show --compare A B` prints the side-by-side
//! digest of two iterations (run/note counts, score deltas, role status),
//! and `--json` emits the same comparison machine-readably.

use mad_orchestra::{types::Note, Db};

/// Scaffold a project directory with a db holding two iterations of runs,
/// notes, and scores (iter 1 has a failed tester run and a 0.70 score,
/// iter 2 has an all-ok chain and 0.80/0.50 scores).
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
    let ok = mad_orchestra::types::AgentResult {
        summary: "planned".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    for iteration in [1, 2] {
        db.insert_run(iteration, 0, "manager", None, Ok(&ok), None)
            .unwrap();
        db.insert_notes(
            iteration,
            "manager",
            &[Note {
                to: "developer".into(),
                body: "go".into(),
            }],
        )
        .unwrap();
    }
    // Iteration 1's tester run failed (the digest's FAIL/failed counts).
    db.insert_run(1, 1, "tester", None, Err("injected failure"), None)
        .unwrap();
    db.insert_score(1, "scorer", 0.70).unwrap();
    db.insert_score(2, "scorer", 0.80).unwrap();
    db.insert_score(2, "verifyer", 0.50).unwrap();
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
fn compare_prints_side_by_side_digest() {
    let dir = scaffold();
    let out = show_out(dir.path(), &["--compare", "1", "2"]);
    assert!(
        out.status.success(),
        "show --compare failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("== compare iter1 vs iter2 =="),
        "text: {text}"
    );
    assert!(text.contains("iter1: 2 (1 failed)"), "text: {text}");
    assert!(text.contains("iter2: 1 (0 failed)"), "text: {text}");
    assert!(
        text.contains("notes:   iter1: 1   iter2: 1"),
        "text: {text}"
    );
    assert!(
        text.contains("scorer: 0.70 -> 0.80 (+0.10)"),
        "text: {text}"
    );
    assert!(text.contains("verifyer: (new) 0.50"), "text: {text}");
    assert!(text.contains("manager: ok -> ok"), "text: {text}");
    assert!(text.contains("tester: FAIL -> absent"), "text: {text}");
}

#[test]
fn compare_json_is_machine_readable() {
    let dir = scaffold();
    let out = show_out(dir.path(), &["--compare", "1", "2", "--json"]);
    assert!(out.status.success());
    let value: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("compare --json emits JSON");
    assert_eq!(value["iterations"], serde_json::json!([1, 2]));
    assert_eq!(value["runs"]["a"]["failed"], 1);
    let delta = value["scores"]["scorer"]["delta"].as_f64().expect("delta");
    assert!((delta - 0.1).abs() < 1e-9, "delta: {delta}");
    assert_eq!(value["roles"]["tester"]["b"], "absent");
}

#[test]
fn compare_conflicts_with_filters_and_other_modes() {
    let dir = scaffold();
    for other in [
        vec!["--role", "manager"],
        vec!["--iteration", "1"],
        vec!["--markdown"],
        vec!["--summary"],
        vec!["--stats"],
    ] {
        let mut args = vec!["--compare", "1", "2"];
        args.extend(other.iter().copied());
        let out = show_out(dir.path(), &args);
        assert!(
            !out.status.success(),
            "--compare must conflict with {other:?}"
        );
    }
}

#[test]
fn compare_requires_exactly_two_iterations() {
    let dir = scaffold();
    let out = show_out(dir.path(), &["--compare", "1"]);
    assert!(!out.status.success(), "--compare 1 must be rejected");
    let out = show_out(dir.path(), &["--compare", "1", "2", "3"]);
    assert!(
        !out.status.success(),
        "--compare with three iterations must be rejected"
    );
}

#[test]
fn plain_show_works_without_compare() {
    // Regression: the compare dispatch must not hijack plain `show`
    // invocations (no `--compare` at all).
    let dir = scaffold();
    let out = show_out(dir.path(), &[]);
    assert!(
        out.status.success(),
        "plain show failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = show_out(dir.path(), &["--json"]);
    assert!(
        out.status.success(),
        "plain show --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(value.get("runs").is_some(), "{value}");
}
