//! CLI test: `mad-orchestra notes --json` emits a machine-readable array.

use mad_orchestra::{types::Note, Db};

/// Scaffold a project directory with a minimal project.toml and a db
/// containing two notes; returns the directory.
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
    db.insert_notes(
        1,
        "manager",
        &[
            Note {
                to: "developer".into(),
                body: "start here".into(),
            },
            Note {
                to: String::new(),
                body: "team sync at 5".into(),
            },
        ],
    )
    .unwrap();
    db.insert_notes(
        2,
        "developer",
        &[Note {
            to: "manager".into(),
            body: "done".into(),
        }],
    )
    .unwrap();
    dir
}

fn notes_cmd(dir: &std::path::Path, extra: &[&str]) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra notes");
    assert!(
        out.status.success(),
        "notes failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn notes_stats_counts_per_recipient() {
    let dir = scaffold();
    // More notes to developer in iteration 2 so counts are not uniform.
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    db.insert_notes(
        2,
        "manager",
        &[Note {
            to: "developer".into(),
            body: "again".into(),
        }],
    )
    .unwrap();
    drop(db);

    let stdout = notes_cmd(dir.path(), &["--stats"]);
    assert!(
        stdout.contains("developer: 2 notes (newest iter 2)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("manager: 1 notes (newest iter 2)"),
        "{stdout}"
    );
    assert!(stdout.contains("team: 1 notes (newest iter 1)"), "{stdout}");
    // Most-notes-first ordering: developer before manager before team.
    let pos = |s: &str| stdout.find(s).unwrap();
    assert!(pos("developer:") < pos("manager:"));
    assert!(pos("manager:") < pos("team:"));

    // Filters narrow the stats too (author-only notes: two to developer,
    // one broadcast; nothing authored *to* manager is in this set).
    let stdout = notes_cmd(dir.path(), &["--stats", "--from", "manager"]);
    assert!(
        stdout.contains("developer: 2 notes (newest iter 2)"),
        "{stdout}"
    );
    assert!(stdout.contains("team: 1 notes (newest iter 1)"), "{stdout}");
    assert!(!stdout.contains("manager:"), "{stdout}");
}

#[test]
fn notes_stats_conflicts_with_markdown() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--stats", "--markdown", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra notes");
    assert!(!out.status.success(), "expected a conflict failure");
}

#[test]
fn notes_stats_json_reports_per_recipient_counts() {
    let dir = scaffold();
    let stdout = notes_cmd(dir.path(), &["--stats", "--json"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let stats = value["stats"].as_array().unwrap();
    assert!(!stats.is_empty(), "{stdout}");
    // Same content as the text digest: per-recipient count + newest iter.
    let total: u64 = stats.iter().map(|s| s["count"].as_u64().unwrap()).sum();
    assert!(total >= 3, "{stats:?}");
    for s in stats {
        assert!(s["to"].is_string(), "{s}");
        assert!(s["newest_iteration"].is_u64(), "{s}");
    }
    // Filters narrow the stats too.
    let stdout = notes_cmd(dir.path(), &["--stats", "--json", "--from", "manager"]);
    let value: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let stats = value["stats"].as_array().unwrap();
    assert!(
        stats.iter().all(|s| s["to"].as_str() != Some("manager")),
        "{stats:?}"
    );
}

#[test]
fn notes_until_bounds_iteration_window() {
    let dir = scaffold();

    // --until is the inclusive upper bound: iteration 1 notes only.
    let stdout = notes_cmd(dir.path(), &["--json", "--until", "1"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = notes.as_array().unwrap();
    assert_eq!(arr.len(), 2);
    assert_eq!(arr[0]["iteration"], 1);
    assert_eq!(arr[1]["iteration"], 1);

    // --since and --until combine into a range window.
    let stdout = notes_cmd(dir.path(), &["--json", "--since", "2", "--until", "2"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(notes.as_array().unwrap().len(), 1);
    assert_eq!(notes[0]["body"], "done");

    // An inverted window is rejected up front (--since must be <= --until).
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--json", "--since", "2", "--until", "1"])
        .output()
        .expect("running mad-orchestra notes");
    assert!(!out.status.success(), "inverted window should fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--since"), "{stderr}");
}

#[test]
fn notes_json_emits_all_notes() {
    let dir = scaffold();
    let stdout = notes_cmd(dir.path(), &["--json"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    let arr = notes.as_array().expect("JSON array");
    assert_eq!(arr.len(), 3);
    assert_eq!(arr[0]["id"], 1);
    assert_eq!(arr[0]["iteration"], 1);
    assert_eq!(arr[0]["from_role"], "manager");
    assert_eq!(arr[0]["to_role"], "developer");
    assert_eq!(arr[0]["body"], "start here");
    assert_eq!(arr[1]["to_role"], "", "broadcast keeps empty to_role");
    assert_eq!(arr[2]["iteration"], 2);
}

#[test]
fn notes_since_and_total() {
    let dir = scaffold();

    // --since keeps iterations >= n.
    let stdout = notes_cmd(dir.path(), &["--json", "--since", "2"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(notes.as_array().unwrap().len(), 1);
    assert_eq!(notes[0]["iteration"], 2);

    // --total wraps the page with the unpaginated match count.
    let stdout = notes_cmd(dir.path(), &["--json", "--total", "--limit", "1"]);
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["total"], 3);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
}

#[test]
fn notes_json_respects_filters() {
    let dir = scaffold();
    let stdout = notes_cmd(
        dir.path(),
        &["--json", "--from", "manager", "--iteration", "1"],
    );
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = notes.as_array().unwrap();
    assert_eq!(arr.len(), 2, "both iteration-1 manager notes match");
}

#[test]
fn notes_sort_orders_listings() {
    let dir = scaffold();

    // Default is chronological (oldest first), --sort id matches it.
    let stdout = notes_cmd(dir.path(), &["--json", "--sort", "id"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let ids: Vec<i64> = notes
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![1, 2, 3]);

    // --sort iteration is reverse-chronological: newest iteration first,
    // newest note first within an iteration.
    let stdout = notes_cmd(dir.path(), &["--json", "--sort", "iteration"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let ids: Vec<i64> = notes
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_i64().unwrap())
        .collect();
    assert_eq!(ids, vec![3, 2, 1]);

    // --sort to is alphabetical by recipient (broadcast '' first), newest
    // first within a recipient.
    let stdout = notes_cmd(dir.path(), &["--json", "--sort", "to"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let order: Vec<(String, i64)> = notes
        .as_array()
        .unwrap()
        .iter()
        .map(|n| {
            (
                n["to_role"].as_str().unwrap().to_string(),
                n["id"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        order,
        vec![
            ("".into(), 2),
            ("developer".into(), 1),
            ("manager".into(), 3)
        ]
    );

    // Text mode honors the sort too.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--sort", "iteration"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    let first = stdout.lines().next().unwrap();
    assert!(first.contains("#3"), "newest note first: {first}");
}

#[test]
fn notes_search_filters() {
    let dir = scaffold();

    // Case-insensitive body substring.
    let stdout = notes_cmd(dir.path(), &["--json", "--search", "SYNC"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = notes.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["body"], "team sync at 5");

    // Recipient substring matches too.
    let stdout = notes_cmd(dir.path(), &["--json", "--search", "manager"]);
    let notes: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let arr = notes.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["body"], "done");

    // Combines with other filters and --total counts the same way.
    let stdout = notes_cmd(
        dir.path(),
        &["--json", "--search", "e", "--total", "--limit", "2"],
    );
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(v["total"], 3);
    assert_eq!(v["items"].as_array().unwrap().len(), 2);

    // Text mode honors the filter too.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--search", "done"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("done"), "{stdout}");
    assert!(!stdout.contains("start here"), "{stdout}");
}

#[test]
fn notes_markdown_renders_iteration_sections() {
    let dir = scaffold();
    let stdout = notes_cmd(dir.path(), &["--markdown"]);
    assert!(stdout.starts_with("# Notes\n"), "{stdout}");
    assert!(stdout.contains("## Iteration 1"), "{stdout}");
    assert!(stdout.contains("## Iteration 2"), "{stdout}");
    // Broadcast renders as `-> team`; addressed notes name the recipient.
    assert!(
        stdout.contains("**manager** -> developer: start here"),
        "{stdout}"
    );
    assert!(
        stdout.contains("**manager** -> team: team sync at 5"),
        "{stdout}"
    );
    assert!(
        stdout.contains("**developer** -> manager: done"),
        "{stdout}"
    );
    // Iteration sections appear in note order (chronological here).
    let i1 = stdout.find("## Iteration 1").unwrap();
    let i2 = stdout.find("## Iteration 2").unwrap();
    assert!(i1 < i2, "{stdout}");
}

#[test]
fn notes_markdown_empty_lists_a_placeholder() {
    let dir = scaffold();
    let stdout = notes_cmd(dir.path(), &["--markdown", "--iteration", "99"]);
    assert!(stdout.contains("_No notes match the filters._"), "{stdout}");
}

#[test]
fn notes_markdown_conflicts_with_json() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--markdown", "--json"])
        .output()
        .expect("running mad-orchestra notes");
    assert!(!out.status.success(), "--markdown and --json must conflict");
}

#[test]
fn notes_markdown_out_writes_to_file() {
    let dir = scaffold();
    // The target lives in a not-yet-existing directory; the write creates it.
    let target = dir.path().join("digests/nested/notes.md");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--markdown", "--out"])
        .arg(&target)
        .output()
        .expect("running mad-orchestra notes");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // Nothing but the file write on stdout.
    assert!(out.stdout.is_empty(), "stdout: {:?}", out.stdout);
    let text = std::fs::read_to_string(&target).unwrap();
    assert!(text.starts_with("# Notes\n"), "{text}");
    assert!(text.contains("## Iteration 1"), "{text}");
    assert!(text.contains("## Iteration 2"), "{text}");
}

#[test]
fn notes_out_requires_markdown() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--out", "notes.md"])
        .output()
        .expect("running mad-orchestra notes");
    assert!(
        !out.status.success(),
        "--out without --markdown must be rejected"
    );
}

#[test]
fn notes_json_out_writes_file() {
    let dir = scaffold();
    let target = dir.path().join("out/nested/notes.json");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--json", "--out"])
        .arg(&target)
        .output()
        .expect("running mad-orchestra notes");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty(), "stdout: {:?}", out.stdout);
    let notes: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(notes.as_array().unwrap().len(), 3);
}

#[test]
fn notes_json_out_total_wraps_items() {
    let dir = scaffold();
    let target = dir.path().join("notes.json");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--json", "--total", "--out"])
        .arg(&target)
        .output()
        .expect("running mad-orchestra notes");
    assert!(out.status.success());
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(v["total"], 3);
    assert_eq!(v["items"].as_array().unwrap().len(), 3);
}
