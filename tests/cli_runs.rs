//! CLI test: `mad-orchestra runs` lists DB runs read-only, with filters.

use mad_orchestra::{types::AgentResult, Db};

/// Scaffold a project directory with a minimal project.toml and a db
/// containing three runs (one failed); returns the directory.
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
    db.insert_run(1, 1, "developer", Some("strict"), Err("boom"), None)
        .unwrap();
    db.insert_run(2, 0, "manager", None, Ok(&ok), None).unwrap();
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
fn runs_json_emits_all_runs_newest_first() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--json"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let arr = runs.as_array().expect("JSON array");
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["id"], 3, "newest first");
    assert_eq!(arr[0]["role"], "manager");
    assert_eq!(arr[0]["ok"], true);
    assert_eq!(arr[1]["role"], "developer");
    assert_eq!(arr[1]["variant"], "strict");
    assert_eq!(arr[1]["error"], "boom");
    assert_eq!(arr[2]["prompt_tokens"], 5);
}

#[test]
fn runs_failed_with_reason_filters_error_substring() {
    let dir = scaffold();

    // Error-message substring matches only the failed run (case-insensitive).
    let stdout = runs_cmd(dir.path(), &["--json", "--failed-with-reason", "BOOM"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["role"], "developer");

    // A needle that only occurs in summaries matches nothing.
    let stdout = runs_cmd(dir.path(), &["--json", "--failed-with-reason", "s"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(runs.as_array().unwrap().is_empty());
}

#[test]
fn runs_json_carries_error_kind_slug() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--json"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    // Successes carry a null kind; the failed run gets the engine slug.
    assert_eq!(arr[0]["error_kind"], serde_json::Value::Null);
    assert_eq!(arr[1]["error_kind"], "engine");
    assert!(arr[1]["error"].as_str().unwrap().contains("boom"));
}

#[test]
fn runs_error_kind_filter_pulls_one_failure_mode() {
    let dir = scaffold();

    // The scaffold's only failure ("boom") carries the `engine` slug.
    let stdout = runs_cmd(dir.path(), &["--json", "--error-kind", "engine"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["role"], "developer");
    assert_eq!(arr[0]["error_kind"], "engine");

    // Other slugs match nothing in this db.
    for slug in ["timeout", "output"] {
        let stdout = runs_cmd(dir.path(), &["--json", "--error-kind", slug]);
        let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert!(runs.as_array().unwrap().is_empty(), "{slug} matched");
    }

    // An unknown slug is rejected up front with a clear message.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--error-kind", "nonsense"])
        .output()
        .expect("running mad-orchestra runs");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("timeout/output/engine"), "{stderr}");
}

#[test]
fn runs_respects_filters() {
    let dir = scaffold();

    // Role + iteration combine.
    let stdout = runs_cmd(
        dir.path(),
        &["--json", "--role", "manager", "--iteration", "1"],
    );
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 1);

    // --failed keeps only the failed run.
    let stdout = runs_cmd(dir.path(), &["--json", "--failed"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["role"], "developer");
    assert_eq!(arr[0]["ok"], false);

    // --limit keeps the newest N.
    let stdout = runs_cmd(dir.path(), &["--json", "--limit", "2"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 2);
}

#[test]
fn runs_human_listing_and_empty_case() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--role", "developer"]);
    assert!(stdout.contains("#2 iter1 stage1 developer [FAIL] (strict) — boom"));

    let stdout = runs_cmd(dir.path(), &["--role", "nobody"]);
    assert!(stdout.contains("no runs match the filters"));
}

#[test]
fn runs_offset_paginates() {
    let dir = scaffold();
    // --offset alone skips the newest match.
    let stdout = runs_cmd(dir.path(), &["--json", "--offset", "1"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["id"], 2);
    assert_eq!(arr[1]["id"], 1);

    // --limit with --offset paginates newest-first.
    let stdout = runs_cmd(dir.path(), &["--json", "--limit", "1", "--offset", "1"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"], 2);
}

#[test]
fn runs_since_and_total_and_sort() {
    let dir = scaffold();

    // --since keeps iterations >= n.
    let stdout = runs_cmd(dir.path(), &["--json", "--since", "2"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["iteration"], 2);

    // --total wraps the page with the unpaginated match count.
    let stdout = runs_cmd(dir.path(), &["--json", "--total", "--limit", "2"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["total"], 3);
    assert_eq!(v["items"].as_array().unwrap().len(), 2);

    // --sort tokens orders by usage (run #1 has 5/10; others none).
    let stdout = runs_cmd(dir.path(), &["--json", "--sort", "tokens"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs[0]["id"], 1);

    // --sort role is alphabetical, newest first within a role.
    let stdout = runs_cmd(dir.path(), &["--json", "--sort", "role"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs[0]["role"], "developer");
    assert_eq!(runs[1]["role"], "manager");
    assert_eq!(runs[1]["id"], 3);
}

#[test]
fn runs_until_bounds_iteration_window() {
    let dir = scaffold();

    // --until is the inclusive upper bound: iterations 1 only (ids 2, 1).
    let stdout = runs_cmd(dir.path(), &["--json", "--until", "1"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["id"], 2);
    assert_eq!(arr[1]["id"], 1);

    // --since and --until combine into a range window.
    let stdout = runs_cmd(dir.path(), &["--json", "--since", "2", "--until", "2"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(runs[0]["id"], 3);

    // An inverted window is rejected up front (--since must be <= --until)
    // instead of silently matching nothing.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--since", "2", "--until", "1"])
        .output()
        .expect("running mad-orchestra runs");
    assert!(!out.status.success(), "inverted window should fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--since"), "{stderr}");

    // --total honors the window too.
    let stdout = runs_cmd(dir.path(), &["--json", "--total", "--until", "1"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["total"], 2);
}

#[test]
fn runs_ever_failed_includes_recovered_retries() {
    let dir = scaffold();
    // Append a retry that succeeds after the developer failure (iter 1).
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    let ok = AgentResult {
        summary: "recovered".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(1, 1, "developer", None, Ok(&ok), None)
        .unwrap();
    drop(db);

    // --failed still sees only the terminal failure.
    let stdout = runs_cmd(dir.path(), &["--json", "--failed"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 1);

    // --ever-failed adds the recovered run.
    let stdout = runs_cmd(dir.path(), &["--json", "--ever-failed"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["ok"], true, "recovered retry, newest first");
    assert_eq!(arr[1]["ok"], false);
}

#[test]
fn runs_tokens_flag_appends_usage_and_total() {
    let dir = scaffold();
    let stdout = runs_cmd(dir.path(), &["--tokens"]);
    // Run #1 recorded (5, 10) tokens; missing usage renders as 0/0.
    assert!(stdout.contains("#1 iter1 stage0 manager [ok] (tok 5/10)"));
    assert!(stdout.contains("#3 iter2 stage0 manager [ok] (tok 0/0)"));
    assert!(stdout.contains("total tokens: 5 prompt / 10 completion"));

    // Without the flag, no token info appears.
    let stdout = runs_cmd(dir.path(), &[]);
    assert!(!stdout.contains("tok "));
    assert!(!stdout.contains("total tokens"));

    // Empty result sets print no total line.
    let stdout = runs_cmd(dir.path(), &["--tokens", "--role", "nobody"]);
    assert!(stdout.contains("no runs match the filters"));
    assert!(!stdout.contains("total tokens"));
}

#[test]
fn runs_search_filters_summaries_and_errors() {
    let dir = scaffold();

    // Case-insensitive substring of the error message.
    let stdout = runs_cmd(dir.path(), &["--json", "--search", "BOOM"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["role"], "developer");

    // Search combines with other filters (no match here: ok runs only).
    let stdout = runs_cmd(dir.path(), &["--json", "--search", "boom", "--failed"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 1);
    let stdout = runs_cmd(dir.path(), &["--json", "--search", "boom"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 1);

    // A needle that matches nothing returns an empty listing.
    let stdout = runs_cmd(dir.path(), &["--json", "--search", "nope"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 0);

    // LIKE wildcards in the needle are literal, not patterns.
    let stdout = runs_cmd(dir.path(), &["--json", "--search", "%"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 0);

    // --total honors search: the unpaginated match count.
    let stdout = runs_cmd(
        dir.path(),
        &["--json", "--search", "oom", "--total", "--limit", "1"],
    );
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    // Summaries are "s"/"s"/error "boom": only "boom" contains "oom".
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);

    // Human listing: empty result set message.
    let stdout = runs_cmd(dir.path(), &["--search", "nope"]);
    assert!(stdout.contains("no runs match the filters"));
}

#[test]
fn runs_token_bounds_filter() {
    let dir = scaffold();
    // Scaffolded totals: #1 = 15 (5+10), #2 and #3 = 0 (missing usage).

    // --tokens-gt keeps runs strictly above the bound.
    let stdout = runs_cmd(dir.path(), &["--json", "--tokens-gt", "10"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"], 1);

    // The bound is strict: a run of exactly 15 is excluded by --tokens-gt 15.
    let stdout = runs_cmd(dir.path(), &["--json", "--tokens-gt", "15"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(runs.as_array().unwrap().len(), 0);

    // --tokens-lt keeps runs strictly below the bound.
    let stdout = runs_cmd(dir.path(), &["--json", "--tokens-lt", "15"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["id"], 3);
    assert_eq!(arr[1]["id"], 2);

    // Combined window, and --total counts the same filtered set.
    let stdout = runs_cmd(
        dir.path(),
        &[
            "--json",
            "--tokens-gt",
            "0",
            "--tokens-lt",
            "100",
            "--total",
        ],
    );
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["total"], 1);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["id"], 1);
}

/// `runs --label <text>` filters on the exact experiment label stamped by
/// `run --label`; unlabeled runs never match.
#[test]
fn runs_label_filter_is_exact() {
    let dir = scaffold();
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        // Label the newest manager run (iteration 2); the failed developer
        // run and the older manager run stay unlabeled.
        let runs = db.all_runs().unwrap();
        let newest_manager = runs
            .iter()
            .find(|r| r.role == "manager" && r.iteration == 2)
            .unwrap();
        db.set_run_label(newest_manager.id, "exp-a").unwrap();
    }
    let stdout = runs_cmd(dir.path(), &["--label", "exp-a", "--json"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = runs.as_array().unwrap();
    assert_eq!(arr.len(), 1, "{arr:?}");
    assert_eq!(arr[0]["label"], "exp-a");
    // An unknown label matches nothing.
    let stdout = runs_cmd(dir.path(), &["--label", "nope", "--json"]);
    let runs: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(runs.as_array().unwrap().is_empty());
}

/// `runs --last-failure` digests the newest failed run (id, iteration,
/// role, error, error_kind) for CI alerting hooks — text and JSON.
#[test]
fn runs_last_failure_digests_the_newest_failure() {
    let dir = scaffold();
    // The scaffold's failure is the iteration-1 developer run ("boom");
    // add a newer failure so "newest" is unambiguous.
    {
        let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
        db.insert_run(3, 0, "manager", None, Err("stage timed out after 5s"), None)
            .unwrap();
    }
    let stdout = runs_cmd(dir.path(), &["--last-failure", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let failed = &value["failed"];
    assert_eq!(failed["iteration"].as_u64(), Some(3), "{value}");
    assert_eq!(failed["role"].as_str(), Some("manager"));
    assert_eq!(failed["error_kind"].as_str(), Some("timeout"), "{value}");
    assert!(failed["error"].as_str().unwrap().contains("timed out"));
    // Text mode: one digest block naming the failure.
    let text = runs_cmd(dir.path(), &["--last-failure"]);
    assert!(text.contains("last failure:"), "{text}");
    assert!(text.contains("timeout"), "{text}");
    // A db without failures reports cleanly (null in JSON).
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::write(
        dir2.path().join("project.toml"),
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
    Db::open(&dir2.path().join("orchestra.db")).unwrap();
    let stdout = runs_cmd(dir2.path(), &["--last-failure", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(value["failed"].is_null(), "{value}");
}

/// `runs --last-failure --json --out <file>` writes the digest to the file
/// (parity with every other `--out`), and `--out` still requires `--json`.
#[test]
fn runs_last_failure_out_writes_json_to_file() {
    let dir = scaffold();
    let path = dir.path().join("nested").join("last-failure.json");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--last-failure", "--json", "--out"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty(), "nothing on stdout: {:?}", out.stdout);
    let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(value["failed"]["role"].as_str(), Some("developer"));
    // --out without a render mode is still rejected.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--last-failure", "--out"])
        .arg("x.json")
        .output()
        .unwrap();
    assert!(!out.status.success());
}

#[test]
fn runs_out_writes_json_and_markdown_to_file() {
    let dir = scaffold();
    // --out requires a render mode.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--out"])
        .arg("x.json")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--out requires"));

    // JSON to a file (missing parent dirs created), stdout stays empty.
    let json_path = dir.path().join("nested/out.json");
    let stdout = runs_cmd(
        dir.path(),
        &["--json", "--out", json_path.to_str().unwrap()],
    );
    assert!(
        stdout.is_empty(),
        "stdout should be empty with --out: {stdout}"
    );
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(value.as_array().unwrap().len(), 3);

    // Markdown to a file.
    let md_path = dir.path().join("nested/out.md");
    runs_cmd(
        dir.path(),
        &["--markdown", "--out", md_path.to_str().unwrap()],
    );
    let text = std::fs::read_to_string(md_path).unwrap();
    assert!(text.starts_with("# Runs"), "{text}");
}
