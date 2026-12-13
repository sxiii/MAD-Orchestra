//! End-to-end test: real code path (RigEngine over HTTP) against
//! `tests/fake_engine.py`. Skipped gracefully when python3 is missing.

use std::process::Command;
use std::time::Duration;

use mad_orchestra::config::ProjectConfig;
use mad_orchestra::engine::{EngineRegistry, RigEngine};
use mad_orchestra::pipeline::ensure_plan_md;
use mad_orchestra::{Db, Pipeline};

fn python3_available() -> bool {
    Command::new("python3")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn free_port() -> u16 {
    // Pick a port from the pid; the test fails loudly if it can't bind.
    20_000 + (std::process::id() as u16 % 10_000)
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

fn copy_dir(from: &std::path::Path, to: &std::path::Path) {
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

fn setup_workspace(port: u16, streaming: bool) -> (tempfile::TempDir, ProjectConfig) {
    let dir = tempfile::tempdir().unwrap();
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    // The repo root is the workspace: agents/ + project.toml live there.
    copy_dir(&manifest.join("agents"), &dir.path().join("agents"));
    let mut cfg_text = std::fs::read_to_string(manifest.join("project.toml"))
        .unwrap()
        .replace(
            "http://127.0.0.1:8099/v1",
            &format!("http://127.0.0.1:{port}/v1"),
        );
    if streaming {
        cfg_text = cfg_text.replace("max_tokens = 1024", "max_tokens = 1024\nstreaming = true");
    }
    let path = dir.path().join("project.toml");
    std::fs::write(&path, &cfg_text).unwrap();
    let cfg = ProjectConfig::load(&path).unwrap();
    (dir, cfg)
}

#[test]
fn e2e_chain_against_fake_engine() {
    if !python3_available() {
        eprintln!("skipping: python3 not available");
        return;
    }
    let runtime = tokio::runtime::Runtime::new().unwrap();

    for (i, streaming) in [false, true].into_iter().enumerate() {
        let port = free_port() + i as u16;
        let (ws, cfg) = setup_workspace(port, streaming);
        let mut engine_proc = Command::new("python3")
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

        runtime.block_on(async {
            let db = Db::open_memory().unwrap();
            let store =
                mad_orchestra::config::AgentStore::load(&ws.path().join("agents"), &cfg).unwrap();
            let engines = EngineRegistry::<RigEngine>::from_config(&cfg.model, &cfg.nodes).unwrap();
            let stages = cfg.chain.stages();
            ensure_plan_md(ws.path(), &stages).unwrap();
            let mut pipeline = Pipeline::new(
                &db,
                &engines,
                &store,
                &cfg.agents,
                &stages,
                cfg.chain.iterations,
                ws.path().to_path_buf(),
                cfg.context.clone(),
                cfg.retry.clone(),
            );
            let report = pipeline.run().await.unwrap();
            assert!(report.stages_ok >= 10, "streaming={streaming}: {report:?}");
            assert_eq!(
                report.stages_skipped, 1,
                "streaming={streaming}: {report:?}"
            );
            assert!(ws.path().join("STATE.md").exists());
            let plan = std::fs::read_to_string(ws.path().join("PLAN.md")).unwrap();
            assert!(plan.contains("- [x] manager"));
        });

        let _ = engine_proc.kill();
        let _ = engine_proc.wait();
    }
}
