//! CLI e2e test: `mad-orchestra run --only-iteration <n>` against
//! `tests/fake_engine.py` — exactly one iteration (number `n`) executes,
//! the chain is not rewound or replayed, and the report counts 1 iteration.

use std::process::Command;
use std::time::Duration;

fn python3_available() -> bool {
    Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn free_port() -> u16 {
    // A range disjoint from the other e2e suites' picks.
    32_000 + (std::process::id() as u16 % 1_000)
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

/// Workspace with a three-stage chain configured for two iterations; the
/// repo's `agents/` provides the role definitions.
fn setup(port: u16) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for role in ["manager", "developer", "tester"] {
        let src = manifest.join("agents").join(role);
        let dst = dir.path().join("agents").join(role);
        std::fs::create_dir_all(dst.join("variants")).unwrap();
        std::fs::copy(src.join("AGENT.md"), dst.join("AGENT.md")).unwrap();
        for variant in std::fs::read_dir(src.join("variants")).unwrap() {
            let variant = variant.unwrap();
            std::fs::copy(
                variant.path(),
                dst.join("variants").join(variant.file_name()),
            )
            .unwrap();
        }
    }
    std::fs::write(
        dir.path().join("project.toml"),
        format!(
            r#"
[model]
base_url = "http://127.0.0.1:{port}/v1"
model = "test"
max_tokens = 256

[chain]
stages = ["manager", "developer", "tester"]
iterations = 2
"#
        ),
    )
    .unwrap();
    dir
}

#[test]
fn only_iteration_runs_exactly_that_iteration() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let port = free_port();
    let ws = setup(port);
    let mut engine = Command::new("python3")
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

    let summary = ws.path().join("summary.json");
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(ws.path().join("project.toml"))
        .args(["--only-iteration", "2", "--json-summary"])
        .arg(&summary)
        .output()
        .expect("running mad-orchestra run");
    let _ = engine.kill();
    let _ = engine.wait();
    assert!(
        out.status.success(),
        "run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("done: 1 iterations"),
        "report must count the single executed iteration: {stdout}"
    );

    // The JSON summary confirms 1 iteration and 3 successful stages.
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&summary).unwrap()).unwrap();
    assert_eq!(report["iterations_run"].as_u64().unwrap(), 1, "{report}");
    assert_eq!(report["stages_ok"].as_u64().unwrap(), 3, "{report}");

    // Only iteration-2 rows are recorded; iteration 1 never ran.
    let runs_out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(ws.path().join("project.toml"))
        .args(["--json"])
        .output()
        .expect("running mad-orchestra runs");
    assert!(runs_out.status.success());
    let runs: serde_json::Value = serde_json::from_slice(&runs_out.stdout).unwrap();
    let items = runs.as_array().unwrap();
    assert_eq!(items.len(), 3, "three stages of iteration 2 only: {runs}");
    for run in items {
        assert_eq!(run["iteration"].as_u64().unwrap(), 2, "{run}");
    }

    // The state anchor points at the executed iteration.
    let export_out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["export", "--project"])
        .arg(ws.path().join("project.toml"))
        // `export` prints JSON by default (`--pretty`); there is no `--json`.
        .args(["--include-state"])
        .output()
        .expect("running mad-orchestra export");
    assert!(export_out.status.success());
    let export: serde_json::Value = serde_json::from_slice(&export_out.stdout).unwrap();
    assert_eq!(
        export["state"]["iteration"].as_str(),
        Some("2"),
        "state anchor must be iteration 2: {export}"
    );
}

#[test]
fn only_iteration_zero_is_rejected() {
    let port = free_port();
    let ws = setup(port);
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(ws.path().join("project.toml"))
        .args(["--only-iteration", "0"])
        .output()
        .expect("running mad-orchestra run");
    assert!(!out.status.success(), "--only-iteration 0 must fail");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--only-iteration"), "{stderr}");
}
