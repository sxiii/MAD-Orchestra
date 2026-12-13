//! CLI e2e tests: `run --json-summary <file>` writes the pipeline report as
//! JSON after a real run against `tests/fake_engine.py` (`-` targets stdout
//! instead of a file). Skipped gracefully when python3 is missing.

use std::process::{Child, Command};
use std::time::Duration;

fn python3_available() -> bool {
    Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn wait_ready(port: u16, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    while std::time::Instant::now() < deadline {
        if std::net::TcpStream::connect(format!("127.0.0.1:{port}")).is_ok() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

/// A fake engine plus a workspace copy pointed at it, for one-iteration runs.
struct Harness {
    dir: tempfile::TempDir,
    engine: Child,
}

impl Harness {
    /// `id` keeps parallel tests on distinct engine ports.
    fn new(id: u16) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        // Copy the repo workspace (agents + project.toml), retargeted at the
        // fake engine on a test port.
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        for entry in std::fs::read_dir(manifest.join("agents")).unwrap() {
            let entry = entry.unwrap();
            let target = dir.path().join("agents").join(entry.file_name());
            copy_dir(&entry.path(), &target);
        }
        let port = 21_000 + (std::process::id() as u16 % 1_000) * 2 + id;
        let cfg_text = std::fs::read_to_string(manifest.join("project.toml"))
            .unwrap()
            .replace(
                "http://127.0.0.1:8080/v1",
                &format!("http://127.0.0.1:{port}/v1"),
            );
        std::fs::write(dir.path().join("project.toml"), cfg_text).unwrap();

        let engine = Command::new("python3")
            .arg(format!(
                "{}/tests/fake_engine.py",
                env!("CARGO_MANIFEST_DIR")
            ))
            .arg(port.to_string())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        assert!(
            wait_ready(port, Duration::from_secs(10)),
            "fake engine did not start on port {port}"
        );
        Self { dir, engine }
    }

    fn project_toml(&self) -> std::path::PathBuf {
        self.dir.path().join("project.toml")
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.engine.kill();
        let _ = self.engine.wait();
    }
}

#[test]
fn run_json_summary_writes_report_after_a_run() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let harness = Harness::new(0);
    // One iteration keeps the run short; the summary lands at a nested path
    // to also exercise parent-directory creation.
    let summary = harness.dir.path().join("artifacts").join("summary.json");
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(harness.project_toml())
        .arg("--max-iterations")
        .arg("1")
        .arg("--json-summary")
        .arg(&summary)
        .output()
        .expect("running mad-orchestra run");
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let value: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&summary).expect("summary file"))
            .expect("valid JSON summary");
    assert_eq!(value["iterations_run"], 1);
    assert!(value["stages_ok"].as_u64().unwrap() >= 1);
    assert_eq!(value["stages_failed"], 0);
    let benchmarks = value["benchmarks"].as_array().unwrap();
    assert!(!benchmarks.is_empty(), "report should carry benchmark rows");
    assert!(benchmarks[0]["role"].is_string());
    assert!(benchmarks[0]["duration_ms"].as_u64().is_some());
}

#[test]
fn run_json_summary_dash_writes_report_to_stdout() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let harness = Harness::new(1);
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(harness.project_toml())
        .arg("--max-iterations")
        .arg("1")
        .arg("--json-summary")
        .arg("-")
        .output()
        .expect("running mad-orchestra run");
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // stdout must be *pure* JSON (the `done:` line goes to stderr), so it
    // parses directly without filtering — the jq-pipe contract.
    let stdout = String::from_utf8_lossy(&out.stdout);
    let value: serde_json::Value =
        serde_json::from_str(&stdout).expect("stdout should be pure JSON summary");
    assert_eq!(value["iterations_run"], 1);
    assert_eq!(value["stages_failed"], 0);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("done:"),
        "human-readable line should land on stderr: {stderr}"
    );
    // No summary file was created anywhere in the workspace.
    assert!(!harness.dir.path().join("summary.json").exists());
}

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
    if from.is_file() {
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::copy(from, to).unwrap();
        return;
    }
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
