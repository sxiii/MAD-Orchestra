//! CLI e2e test: `run --min-score <f>` gates the exit code on the newest
//! per-role scores after a real run against `tests/fake_engine.py` (the fake
//! scorer answers 0.82). Skipped gracefully when python3 is missing.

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
        std::fs::create_dir_all(dir.path().join("agents")).unwrap();
        for entry in std::fs::read_dir(manifest.join("agents")).unwrap() {
            let entry = entry.unwrap();
            let target = dir.path().join("agents").join(entry.file_name());
            copy_dir(&entry.path(), &target);
        }
        let port = 22_000 + (std::process::id() as u16 % 1_000) * 2 + id;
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

    fn run_with(&self, extra: &[&str]) -> std::process::Output {
        Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["run", "--project"])
            .arg(self.dir.path().join("project.toml"))
            .arg("--max-iterations")
            .arg("1")
            .args(extra)
            .output()
            .expect("running mad-orchestra run")
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        let _ = self.engine.kill();
        let _ = self.engine.wait();
    }
}

#[test]
fn min_score_gate_fails_and_passes_on_score_threshold() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let harness = Harness::new(0);

    // The fake scorer answers 0.82: a 0.9 threshold must fail with code 3.
    let out = harness.run_with(&["--min-score", "0.9"]);
    assert_eq!(
        out.status.code(),
        Some(3),
        "min-score gate should exit 3; stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("min-score gate"), "{stderr}");
    assert!(stderr.contains("scorer"), "{stderr}");
    // The run itself still completed (the gate runs after commit); the
    // human-readable summary goes to stdout unless `--json-summary -` is set.
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("done:"), "{stdout}");

    // A 0.5 threshold passes with the normal zero exit.
    let out = harness.run_with(&["--min-score", "0.5"]);
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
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
            std::fs::copy(&entry.path(), &target).unwrap();
        }
    }
}
