//! CLI e2e tests: `run --heartbeat <secs>` liveness lines against a
//! deliberately slow `tests/fake_engine.py` (`FAKE_ENGINE_DELAY`), both as
//! raw stderr text and as JSON log records with `--json-logs`. Skipped
//! gracefully when python3 is missing.

use std::process::{Child, Command, Stdio};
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

/// A minimal one-role, one-iteration workspace plus a slow fake engine:
/// the single manager stage blocks `DELAY` seconds, so a 1-second heartbeat
/// ticks several times while the stage is running.
struct Harness {
    dir: tempfile::TempDir,
    engine: Child,
}

impl Harness {
    /// `id` keeps parallel tests on distinct engine ports.
    fn new(id: u16, delay: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("agents").join("manager").join("variants"))
            .unwrap();
        std::fs::write(
            dir.path().join("agents").join("manager").join("AGENT.md"),
            "Coordinate the team.\n",
        )
        .unwrap();
        std::fs::write(
            dir.path()
                .join("agents")
                .join("manager")
                .join("variants")
                .join("default.md"),
            "Be terse.\n",
        )
        .unwrap();
        let port = 22_000 + (std::process::id() as u16 % 1_000) * 2 + id;
        std::fs::write(
            dir.path().join("project.toml"),
            format!(
                r#"[model]
base_url = "http://127.0.0.1:{port}/v1"
model = "fake"
temperature = 0.7
max_tokens = 1024

[chain]
stages = ["manager"]
iterations = 1

[agents.manager]
variant = "default"
"#
            ),
        )
        .unwrap();

        let engine = Command::new("python3")
            .arg(format!(
                "{}/tests/fake_engine.py",
                env!("CARGO_MANIFEST_DIR")
            ))
            .arg(port.to_string())
            .env("FAKE_ENGINE_DELAY", delay)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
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
fn heartbeat_lines_hit_stderr_while_a_slow_stage_runs() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    // 3s delay, 1s heartbeat: several ticks must land during the stage.
    let harness = Harness::new(0, "3");
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(harness.project_toml())
        .arg("--heartbeat")
        .arg("1")
        .output()
        .expect("running mad-orchestra run");
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stage_lines: Vec<_> = stderr
        .lines()
        .filter(|l| l.starts_with("heartbeat:") && l.contains("stage manager running"))
        .collect();
    assert!(
        !stage_lines.is_empty(),
        "no heartbeat stage lines on stderr: {stderr}"
    );
    // The elapsed seconds must actually advance across the ticks.
    let elapsed: Vec<u64> = stage_lines
        .iter()
        .filter_map(|l| {
            l.rsplit(" running ")
                .next()
                .and_then(|tail| tail.trim_end_matches('s').parse().ok())
        })
        .collect();
    assert!(
        elapsed.windows(2).any(|w| w[1] > w[0]),
        "heartbeat elapsed never advanced: {stage_lines:?}"
    );
}

#[test]
fn heartbeat_with_json_logs_emits_json_records() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let harness = Harness::new(1, "3");
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(harness.project_toml())
        .arg("--heartbeat")
        .arg("1")
        .arg("--json-logs")
        .output()
        .expect("running mad-orchestra run");
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let records: Vec<serde_json::Value> = stderr
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .filter(|v: &serde_json::Value| v["target"] == "mad_orchestra::heartbeat")
        .collect();
    assert!(
        !records.is_empty(),
        "no heartbeat JSON records on stderr: {stderr}"
    );
    assert!(
        records.iter().any(|v| v["fields"]["message"]
            .as_str()
            .is_some_and(|m| m.contains("stage manager running"))),
        "no stage heartbeat record: {records:?}"
    );
}
