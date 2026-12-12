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
