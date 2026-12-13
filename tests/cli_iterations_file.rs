//! CLI test: `run --iterations-file <path>` reads the `chain.iterations`
//! override from a file; garbage/missing files fail fast (before any engine
//! call), so no engine is needed for these tests.

fn scaffold(dir: &std::path::Path) -> std::path::PathBuf {
    let path = dir.join("project.toml");
    std::fs::write(
        &path,
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    )
    .unwrap();
    path
}

fn run_with(project: &std::path::Path, extra: &[&str]) -> std::process::Output {
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["run", "--project"]).arg(project).args(extra);
    cmd.output().expect("running mad-orchestra run")
}

#[test]
fn garbage_iterations_file_is_rejected_up_front() {
    let dir = tempfile::tempdir().unwrap();
    let project = scaffold(dir.path());
    let iters = dir.path().join("iters.txt");
    std::fs::write(&iters, "lots\n").unwrap();
    let out = run_with(&project, &["--iterations-file", iters.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("expected a single number"), "{stderr}");
}

#[test]
fn missing_iterations_file_names_the_path() {
    let dir = tempfile::tempdir().unwrap();
    let project = scaffold(dir.path());
    let out = run_with(
        &project,
        &[
            "--iterations-file",
            dir.path().join("nope.txt").to_str().unwrap(),
        ],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("nope.txt"), "{stderr}");
}

#[test]
fn zero_resolved_iterations_is_rejected_up_front() {
    // `--max-iterations 0` would no-op and exit ok; fail fast instead.
    let dir = tempfile::tempdir().unwrap();
    let project = scaffold(dir.path());
    let out = run_with(&project, &["--max-iterations", "0"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("iteration count is 0"), "{stderr}");
    // A 0 written into the iterations file is rejected the same way.
    let iters = dir.path().join("iters.txt");
    std::fs::write(&iters, "0\n").unwrap();
    let out = run_with(&project, &["--iterations-file", iters.to_str().unwrap()]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("iteration count is 0"), "{stderr}");
}
