//! CLI tests: `mad-orchestra export` formatting (`--compact`, default pretty)
//! and the `--out <file>` destination.

use mad_orchestra::{types::Note, Db};

/// Scaffold a project directory with a minimal project.toml and a db
/// containing one note and one scored run; returns the directory.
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
        &[Note {
            to: "developer".into(),
            body: "start here".into(),
        }],
    )
    .unwrap();
    dir
}

fn export_cmd(dir: &std::path::Path, extra: &[&str]) -> String {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project"])
        .arg(dir.join("project.toml"))
        .args(extra)
        .output()
        .expect("running mad-orchestra export");
    assert!(
        out.status.success(),
        "export failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn export_is_pretty_by_default() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &[]);
    let value: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON output");
    assert!(value["notes"].as_array().unwrap().len() == 1);
    assert!(
        stdout.contains('\n'),
        "default export should be pretty-printed"
    );
}

#[test]
fn export_compact_is_single_line() {
    let dir = scaffold();
    let stdout = export_cmd(dir.path(), &["--compact"]);
    let trimmed = stdout.trim_end_matches('\n');
    let value: serde_json::Value = serde_json::from_str(trimmed).expect("valid JSON output");
    assert_eq!(value["notes"].as_array().unwrap().len(), 1);
    assert!(
        !trimmed.contains('\n'),
        "--compact export must be a single line"
    );
}

#[test]
fn export_out_writes_file() {
    let dir = scaffold();
    let dest = dir.path().join("dump.json");
    let stdout = export_cmd(dir.path(), &["--out", dest.to_str().unwrap()]);
    assert!(stdout.is_empty(), "--out should keep stdout quiet");
    let text = std::fs::read_to_string(&dest).expect("export file written");
    let value: serde_json::Value = serde_json::from_str(&text).expect("valid JSON output");
    assert!(value.get("runs").is_some());
    assert_eq!(value["notes"].as_array().unwrap().len(), 1);
    assert_eq!(value["scores"].as_array().unwrap().len(), 0);
}

#[test]
fn export_pretty_and_compact_conflict() {
    let dir = scaffold();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project", "--pretty", "--compact"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra export");
    assert!(!out.status.success(), "--pretty and --compact conflict");
}
