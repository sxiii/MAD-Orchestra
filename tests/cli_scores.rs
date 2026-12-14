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
fn scores_since_until_window_filters() {
    let dir = scaffold();

    // --since is the cumulative lower bound (only the iteration-2 score).
    let stdout = scores_cmd(dir.path(), &["--json", "--since", "2"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = scores.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["iteration"], 2);

    // --until is the inclusive upper bound (the two iteration-1 scores).
    let stdout = scores_cmd(dir.path(), &["--json", "--until", "1"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = scores.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert!(arr.iter().all(|s| s["iteration"] == 1));

    // The bounds combine with other filters.
    let stdout = scores_cmd(
        dir.path(),
        &[
            "--json", "--since", "1", "--until", "1", "--role", "manager",
        ],
    );
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = scores.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["id"], 1);

    // An inverted window is rejected up front (--since must be <= --until).
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["scores", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--json", "--since", "2", "--until", "1"])
        .output()
        .expect("running mad-orchestra scores");
    assert!(!out.status.success(), "inverted window should fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--since"), "{stderr}");

    // --total counts the windowed matches, ignoring pagination.
    let stdout = scores_cmd(dir.path(), &["--json", "--total", "--until", "1"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["total"], 2);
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
fn scores_sort_orders_listings() {
    let dir = scaffold();

    // Default is newest-first; --sort id matches it.
    let stdout = scores_cmd(dir.path(), &["--json", "--sort", "id"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let ids: Vec<i64> = scores
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![3, 2, 1]);

    // --sort iteration is oldest-iteration-first, newest score first
    // within an iteration (ids: 1=iter1 manager, 2=iter1 developer, 3=iter2).
    let stdout = scores_cmd(dir.path(), &["--json", "--sort", "iteration"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let ids: Vec<i64> = scores
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![2, 1, 3]);

    // --sort score is highest-score-first, newest first on ties.
    let stdout = scores_cmd(dir.path(), &["--json", "--sort", "score"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let ordered: Vec<(f64, i64)> = scores
        .as_array()
        .unwrap()
        .iter()
        .map(|s| (s["score"].as_f64().unwrap(), s["id"].as_i64().unwrap()))
        .collect();
    assert_eq!(ordered, vec![(0.9, 3), (0.7, 2), (0.5, 1)]);

    // Text mode honors the sort too.
    let out = scores_cmd(dir.path(), &["--sort", "score"]);
    let first_score_pos = out.find("0.90").expect("top score present");
    let last_score_pos = out.rfind("0.50").expect("bottom score present");
    assert!(
        first_score_pos < last_score_pos,
        "highest score printed first: {out}"
    );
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

#[test]
fn scores_search_filters_by_role_substring() {
    let dir = scaffold();

    // Case-insensitive role-name substring matches both manager rows.
    let stdout = scores_cmd(dir.path(), &["--json", "--search", "MAN"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = scores.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert!(arr.iter().all(|s| s["role"] == "manager"));

    // Mid-name substring hits developer only.
    let stdout = scores_cmd(dir.path(), &["--json", "--search", "velop"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = scores.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["role"], "developer");

    // Combines with other filters (AND).
    let stdout = scores_cmd(
        dir.path(),
        &["--json", "--search", "man", "--iteration", "1"],
    );
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(scores.as_array().unwrap().len(), 1);

    // --total reports the unpaginated match count under the search filter.
    let stdout = scores_cmd(dir.path(), &["--json", "--total", "--search", "man"]);
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(body["total"], 2);
    assert_eq!(body["items"].as_array().unwrap().len(), 2);
}

#[test]
fn scores_stats_reports_per_role_digest() {
    let dir = scaffold();

    // Text output: most-scored role first, then alphabetical.
    let stdout = scores_cmd(dir.path(), &["--stats"]);
    let manager = stdout
        .lines()
        .find(|l| l.contains("manager:"))
        .expect("manager stats line");
    assert!(
        manager.contains("latest 0.90")
            && manager.contains("best 0.90")
            && manager.contains("avg 0.70"),
        "{manager}"
    );
    assert!(manager.contains("(2 scores)"), "{manager}");
    let developer = stdout
        .lines()
        .find(|l| l.contains("developer:"))
        .expect("developer stats line");
    assert!(
        developer.contains("latest 0.70") && developer.contains("(1 scores)"),
        "{developer}"
    );
    assert!(
        stdout.find("manager:").unwrap() < stdout.find("developer:").unwrap(),
        "most-scored role first: {stdout}"
    );
}

#[test]
fn scores_stats_json_reports_machine_readable_digest() {
    let dir = scaffold();
    let stdout = scores_cmd(dir.path(), &["--stats", "--json"]);
    let body: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let stats = body["stats"].as_array().expect("stats array");
    assert_eq!(stats.len(), 2);
    assert_eq!(stats[0]["role"], "manager");
    assert!((stats[0]["latest_score"].as_f64().unwrap() - 0.9).abs() < 1e-9);
    assert!((stats[0]["best_score"].as_f64().unwrap() - 0.9).abs() < 1e-9);
    assert!((stats[0]["average_score"].as_f64().unwrap() - 0.7).abs() < 1e-9);
    assert_eq!(stats[0]["count"], 2);
    assert_eq!(stats[1]["role"], "developer");
    assert_eq!(stats[1]["count"], 1);
}

#[test]
fn scores_stats_honors_filters_and_conflicts_with_total() {
    let dir = scaffold();

    // --role narrows the digest to one role.
    let stdout = scores_cmd(dir.path(), &["--stats", "--json", "--role", "developer"]);
    let body: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let stats = body["stats"].as_array().unwrap();
    assert_eq!(stats.len(), 1);
    assert_eq!(stats[0]["role"], "developer");

    // --stats replaces pagination/total shape; --total is rejected with it.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["scores", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--stats", "--total"])
        .output()
        .expect("running mad-orchestra scores");
    assert!(
        !out.status.success(),
        "--stats should conflict with --total"
    );
}

#[test]
fn scores_markdown_renders_iteration_sections() {
    let dir = scaffold();
    // Default sort is id (newest first), so iteration 2 comes before 1.
    let stdout = scores_cmd(dir.path(), &["--markdown"]);
    assert!(stdout.starts_with("# Scores\n"), "{stdout}");
    let i2 = stdout.find("## Iteration 2").expect("iteration 2 section");
    let i1 = stdout.find("## Iteration 1").expect("iteration 1 section");
    assert!(i2 < i1, "newest iteration first: {stdout}");
    let section = &stdout[i2..i1];
    assert!(
        section.contains("**manager**: 0.90"),
        "score rendered as a bullet: {section}"
    );
}

#[test]
fn scores_markdown_empty_lists_a_placeholder() {
    let dir = scaffold();
    let stdout = scores_cmd(dir.path(), &["--markdown", "--role", "ghost"]);
    assert!(
        stdout.contains("_No scores match the filters._"),
        "{stdout}"
    );
}

#[test]
fn scores_value_range_filters() {
    let dir = scaffold();

    // Inclusive lower bound: 0.5 / 0.7 / 0.9 → keeps 0.7 and 0.9.
    let stdout = scores_cmd(dir.path(), &["--json", "--min", "0.7"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = scores.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert!(arr.iter().all(|s| s["score"].as_f64().unwrap() >= 0.7));

    // Inclusive upper bound: keeps 0.5 only.
    let stdout = scores_cmd(dir.path(), &["--json", "--max", "0.6"]);
    let scores: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = scores.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["role"], "manager");

    // Bounds combine into a range; --total counts the filtered matches.
    let stdout = scores_cmd(
        dir.path(),
        &["--json", "--total", "--min", "0.6", "--max", "0.8"],
    );
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["total"], 1);
    assert_eq!(value["items"].as_array().unwrap()[0]["role"], "developer");
}

#[test]
fn scores_markdown_conflicts_with_json_and_stats() {
    let dir = scaffold();
    for extra in [["--markdown", "--json"], ["--markdown", "--stats"]] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["scores", "--project"])
            .arg(dir.path().join("project.toml"))
            .args(extra)
            .output()
            .expect("running mad-orchestra scores");
        assert!(!out.status.success(), "{extra:?} should conflict");
    }
}

#[test]
fn scores_out_writes_json_to_file_and_requires_render_mode() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["scores", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--out"])
        .arg("x.json")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("--out requires"));

    let path = dir.path().join("nested/out.json");
    let stdout = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["scores", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--json", "--out"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        stdout.status.success(),
        "{}",
        String::from_utf8_lossy(&stdout.stderr)
    );
    assert!(stdout.stdout.is_empty());
    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(value.as_array().unwrap().len(), 3);
}
