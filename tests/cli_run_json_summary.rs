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

/// `run --json-events <file>` tees the pipeline lifecycle stream as JSON
/// lines (seq + event) for post-hoc stage-timing analysis.
#[test]
fn run_json_events_tees_the_lifecycle_stream() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let harness = Harness::new(4);
    let events = harness.dir.path().join("events.jsonl");
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(harness.project_toml())
        .args(["--max-iterations", "1"])
        .arg("--json-events")
        .arg(&events)
        .output()
        .expect("running mad-orchestra run");
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = std::fs::read_to_string(&events).expect("events file");
    let lines: Vec<serde_json::Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid JSON line"))
        .collect();
    assert!(!lines.is_empty(), "no events teed: {text}");
    // Sequence ids are present, ascending, and start at 1.
    let seqs: Vec<u64> = lines.iter().map(|l| l["seq"].as_u64().unwrap()).collect();
    assert_eq!(seqs.first(), Some(&1), "{seqs:?}");
    assert!(seqs.windows(2).all(|w| w[1] > w[0]), "{seqs:?}");
    // The stream carries the iteration start and at least one finished stage
    // with its duration (the post-hoc timing analysis this flag exists for).
    let types: Vec<&str> = lines
        .iter()
        .filter_map(|l| l["event"]["type"].as_str())
        .collect();
    assert!(types.contains(&"iteration_started"), "{types:?}");
    let finished = lines
        .iter()
        .find(|l| l["event"]["type"] == "stage_finished")
        .expect("a finished stage event");
    assert!(finished["event"]["duration_ms"].as_u64().is_some());
    assert!(finished["event"]["role"].as_str().is_some());
}

/// `run --label <text>` stamps every run of the invocation with the
/// experiment label; `runs --label` filters on it.
#[test]
fn run_label_tags_every_run_and_runs_filters() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let harness = Harness::new(5);
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(harness.project_toml())
        .args(["--max-iterations", "1", "--label", "exp-x"])
        .output()
        .expect("running mad-orchestra run");
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let runs_out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(harness.project_toml())
        .args(["--label", "exp-x", "--json"])
        .output()
        .expect("running mad-orchestra runs");
    let runs: serde_json::Value = serde_json::from_slice(&runs_out.stdout).unwrap();
    let items = runs.as_array().unwrap();
    assert!(!items.is_empty());
    for r in items {
        assert_eq!(r["label"], "exp-x", "{r}");
    }
    // An unknown label matches nothing.
    let none_out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(harness.project_toml())
        .args(["--label", "nope", "--json"])
        .output()
        .unwrap();
    let none: serde_json::Value = serde_json::from_slice(&none_out.stdout).unwrap();
    assert!(none.as_array().unwrap().is_empty());
}
