//! CLI e2e test: `mad-orchestra run --stop-on-error` against
//! `tests/fake_engine.py` with failure injection (`FAKE_ENGINE_FAIL_ROLE`)
//! — the chain must halt after the failing stage: no later stage of the
//! same iteration runs, and no further iteration starts.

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
    // A range disjoint from e2e.rs's pid-based picks so parallel test
    // binaries do not collide.
    31_000 + (std::process::id() as u16 % 1_000)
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

/// Workspace with a three-stage chain and two iterations; the repo's
/// `agents/` provides the role definitions.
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
fn stop_on_error_halts_the_chain_after_a_failing_stage() {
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
        .env("FAKE_ENGINE_FAIL_ROLE", "developer")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        wait_ready(port, Duration::from_secs(10)),
        "fake engine did not start on port {port}"
    );

    // The run itself succeeds (no --exit-code-on-failure); the chain halts
    // after the injected developer failure.
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(ws.path().join("project.toml"))
        .args(["--stop-on-error"])
        .output()
        .expect("running mad-orchestra run");
    let _ = engine.kill();
    let _ = engine.wait();
    assert!(
        out.status.success(),
        "run should exit 0 without --exit-code-on-failure: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Inspect what actually got recorded.
    let runs_out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(ws.path().join("project.toml"))
        .args(["--json"])
        .output()
        .expect("running mad-orchestra runs");
    assert!(runs_out.status.success());
    let runs: serde_json::Value = serde_json::from_slice(&runs_out.stdout).unwrap();
    // `runs --json` emits a plain array (or `{items}` with `--total`).
    let items = match &runs {
        serde_json::Value::Array(items) => items.clone(),
        other => other["items"].as_array().cloned().expect("runs items"),
    };
    let roles: Vec<&str> = items.iter().map(|r| r["role"].as_str().unwrap()).collect();
    // Default listing order is newest first: the failed developer run,
    // then the manager run that preceded it.
    assert_eq!(
        roles,
        vec!["developer", "manager"],
        "halted chain: {items:?}"
    );
    assert!(
        !items[0]["ok"].as_bool().unwrap(),
        "developer should be failed"
    );
    assert!(items[1]["ok"].as_bool().unwrap(), "manager should be ok");
    // Nothing beyond the failure: no tester run, no iteration 2.
    assert!(
        !roles.contains(&"tester"),
        "tester must not run after the halt: {items:?}"
    );
    assert!(
        items.iter().all(|r| r["iteration"].as_u64() == Some(1)),
        "no later iteration may start: {items:?}"
    );
}

/// Parallel stage groups with `--stop-on-error`: the failing member does
/// **not** cancel its in-flight sibling — both group outcomes are recorded —
/// and nothing after the group (no later stage, no later iteration) runs.
#[test]
fn stop_on_error_with_parallel_group_lets_members_finish_then_halts() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let port = 31_500 + (std::process::id() as u16 % 1_000);
    let dir = tempfile::tempdir().unwrap();
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    for role in ["manager", "developer", "tester"] {
        let src = manifest.join("agents").join(role);
        let dst = dir.path().join("agents").join(role);
        std::fs::create_dir_all(dst.join("variants")).unwrap();
        std::fs::copy(src.join("AGENT.md"), dst.join("AGENT.md")).unwrap();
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
stages = ["manager", ["developer", "tester"]]
iterations = 2
"#
        ),
    )
    .unwrap();
    let mut engine = Command::new("python3")
        .arg(format!(
            "{}/tests/fake_engine.py",
            env!("CARGO_MANIFEST_DIR")
        ))
        .arg(port.to_string())
        .env("FAKE_ENGINE_FAIL_ROLE", "tester")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        wait_ready(port, Duration::from_secs(10)),
        "fake engine did not start on port {port}"
    );
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--stop-on-error"])
        .output()
        .expect("running mad-orchestra run");
    let _ = engine.kill();
    let _ = engine.wait();
    assert!(
        out.status.success(),
        "run should exit 0: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let runs_out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["runs", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--json"])
        .output()
        .expect("running mad-orchestra runs");
    let runs: serde_json::Value = serde_json::from_slice(&runs_out.stdout).unwrap();
    let items = runs.as_array().cloned().unwrap_or_default();
    let mut roles: Vec<&str> = items.iter().map(|r| r["role"].as_str().unwrap()).collect();
    roles.sort();
    // Both group members completed (developer ok alongside the failed
    // tester); the chain halted before any later iteration.
    assert_eq!(roles, vec!["developer", "manager", "tester"], "{items:?}");
    let tester = items.iter().find(|r| r["role"] == "tester").unwrap();
    assert!(!tester["ok"].as_bool().unwrap(), "tester should be failed");
    let developer = items.iter().find(|r| r["role"] == "developer").unwrap();
    assert!(
        developer["ok"].as_bool().unwrap(),
        "the in-flight group sibling must finish: {items:?}"
    );
    assert!(
        items.iter().all(|r| r["iteration"].as_u64() == Some(1)),
        "no later iteration may start: {items:?}"
    );
}
