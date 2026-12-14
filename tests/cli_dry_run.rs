//! CLI test: `mad-orchestra run --dry-run` — prints resolved config without
//! touching the engine or database.

fn dry_run_cmd(dir: &std::path::Path) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--dry-run", "--project"])
        .arg(dir.join("project.toml"))
        .output()
        .expect("running mad-orchestra run --dry-run")
}

#[test]
fn variant_override_swaps_selected_variant_in_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n\
         [agents.manager]\nvariant = \"task-driven\"\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args([
            "run",
            "--dry-run",
            "--project",
            dir.path().join("project.toml").to_str().unwrap(),
            "--variant",
            "manager=strict",
        ])
        .output()
        .expect("running mad-orchestra run --dry-run --variant");
    assert!(
        out.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("variant=strict"), "{stdout}");
    assert!(!stdout.contains("variant=task-driven"), "{stdout}");
    // A malformed spec fails fast with the expected shape.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args([
            "run",
            "--dry-run",
            "--project",
            dir.path().join("project.toml").to_str().unwrap(),
            "--variant",
            "manager",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("ROLE=VARIANT"), "{stderr}");
}

#[test]
fn print_config_dump_resolved_toml_with_redacted_secrets() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "qwen4-35b-a3b"
api_key = "s3cret"

[chain]
stages = ["manager"]
iterations = 2

[agents.manager]
variant = "task-driven"
"#,
    )
    .unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--print-config", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run --print-config");
    assert!(
        out.status.success(),
        "print-config failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    // Resolved TOML shape.
    assert!(stdout.contains("[model]"), "{stdout}");
    assert!(
        stdout.contains("base_url = \"http://127.0.0.1:8080/v1\""),
        "{stdout}"
    );
    assert!(stdout.contains("iterations = 2"), "{stdout}");
    assert!(stdout.contains("[agents.manager]"), "{stdout}");
    assert!(stdout.contains("variant = \"task-driven\""), "{stdout}");
    // Secrets are redacted, never dumped.
    assert!(!stdout.contains("s3cret"), "{stdout}");
    assert!(!stdout.contains("api_key"), "{stdout}");
}

#[test]
fn print_config_honors_base_url_override_and_env_comments() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args([
            "run",
            "--print-config",
            "--base-url",
            "http://10.9.8.7:9000/v1",
            "--project",
        ])
        .arg(dir.path().join("project.toml"))
        .env("MAD_API_KEY", "fromenv")
        .output()
        .expect("running mad-orchestra run --print-config");
    assert!(
        out.status.success(),
        "print-config failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("base_url = \"http://10.9.8.7:9000/v1\""),
        "{stdout}"
    );
    assert!(
        stdout.contains("# (cli) model.base_url overridden by --base-url"),
        "{stdout}"
    );
    assert!(
        stdout.contains("# (env) model.api_key taken from $MAD_API_KEY"),
        "{stdout}"
    );
    assert!(!stdout.contains("fromenv"), "{stdout}");
}

#[test]
fn print_config_conflicts_with_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--print-config", "--dry-run", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run");
    assert!(!out.status.success(), "expected a conflict failure");
}

#[test]
fn dry_run_prints_model_chain_and_exits_zero() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "qwen4-35b-a3b"
temperature = 0.7
max_tokens = 2048

[chain]
stages = ["manager", "developer"]
iterations = 3

[agents.manager]
variant = "task-driven"
"#,
    )
    .unwrap();

    let out = dry_run_cmd(dir.path());
    assert!(
        out.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();

    // Model section
    assert!(stdout.contains("== model =="), "{stdout}");
    assert!(stdout.contains("127.0.0.1:8080"), "{stdout}");
    assert!(stdout.contains("qwen4-35b-a3b"), "{stdout}");

    // Chain section
    assert!(stdout.contains("== chain (3 iterations) =="), "{stdout}");
    assert!(stdout.contains("manager"), "{stdout}");
    assert!(stdout.contains("developer"), "{stdout}");

    // Variant shown
    assert!(stdout.contains("variant=task-driven"), "{stdout}");

    // Context/retry sections present
    assert!(stdout.contains("== context =="), "{stdout}");
    assert!(stdout.contains("== retry =="), "{stdout}");
}

#[test]
fn dry_run_shows_nodes_and_group_stages() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "m"

[chain]
stages = ["manager", ["scorer", "critic"], "verifyer"]
iterations = 1

[agents.critic]
node = "box2"

[nodes.box2]
base_url = "http://10.0.0.2:8080/v1"
"#,
    )
    .unwrap();

    let out = dry_run_cmd(dir.path());
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();

    // Parallel group shown
    assert!(stdout.contains("(parallel)"), "{stdout}");
    assert!(stdout.contains("scorer"), "{stdout}");
    assert!(stdout.contains("critic"), "{stdout}");

    // Node section
    assert!(stdout.contains("== nodes =="), "{stdout}");
    assert!(stdout.contains("box2"), "{stdout}");
    assert!(stdout.contains("10.0.0.2"), "{stdout}");

    // Node assignment shown on critic
    assert!(stdout.contains("node=box2"), "{stdout}");
}

#[test]
fn dry_run_does_not_create_db() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:1/v1"
model = "m"
[chain]
stages = ["manager"]
"#,
    )
    .unwrap();

    let out = dry_run_cmd(dir.path());
    assert!(out.status.success());

    // No database should be created
    assert!(!dir.path().join("orchestra.db").exists());
    assert!(!dir.path().join("PLAN.md").exists());
    assert!(!dir.path().join("STATE.md").exists());
}

#[test]
fn dry_run_warns_about_unused_agents_and_nodes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:1/v1"
model = "m"
[chain]
stages = ["manager"]
iterations = 1
[agents.zombie]
temperature = 0.1
[nodes.unused_node]
base_url = "http://10.0.0.99:8080/v1"
"#,
    )
    .unwrap();

    let out = dry_run_cmd(dir.path());
    assert!(out.status.success());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("== warnings =="), "{stdout}");
    assert!(stdout.contains("zombie"), "{stdout}");
    assert!(stdout.contains("unused_node"), "{stdout}");
}

#[test]
fn dry_run_invalid_config_fails() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://x/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 0\n",
    )
    .unwrap();

    let out = dry_run_cmd(dir.path());
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("error"), "{stderr}");
}

#[test]
fn print_config_round_trips_through_parse_validated() {
    // The dumped TOML must re-parse into an equivalent config: writing the
    // dump back as a project.toml and dumping again is a fixed point.
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "qwen4-35b-a3b"
api_key = "s3cret"

[chain]
stages = ["manager", ["scorer", "critic"]]
iterations = 2

[agents.manager]
variant = "task-driven"

[context]
note_max_chars = 500

[retry]
attempts = 2
delay_ms = 250
"#,
    )
    .unwrap();
    let dump = |dir: &std::path::Path| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
            .args(["run", "--print-config", "--project"])
            .arg(dir.join("project.toml"))
            .output()
            .expect("running mad-orchestra run --print-config");
        assert!(
            out.status.success(),
            "print-config failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let first = dump(dir.path());
    // Only the TOML body is compared (the env-comment header depends on the
    // ambient environment and is not part of the config itself).
    let toml_body = |text: &str| -> String {
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let dir2 = tempfile::tempdir().unwrap();
    std::fs::write(dir2.path().join("project.toml"), &first).unwrap();
    let second = dump(dir2.path());
    assert_eq!(
        toml_body(&first),
        toml_body(&second),
        "dump is not a round-trip fixed point:\n--- first ---\n{first}\n--- second ---\n{second}"
    );
}

#[test]
fn dry_run_json_emits_resolved_plan_with_redacted_secrets() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "qwen4-35b-a3b"
api_key = "s3cret"

[chain]
stages = [["manager", "tester"], "developer"]
iterations = 2

[agents.manager]
variant = "task-driven"
temperature = 0.2
"#,
    )
    .unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--dry-run", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run --dry-run --json");
    assert!(
        out.status.success(),
        "dry-run --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    assert_eq!(value["model"]["base_url"], "http://127.0.0.1:8080/v1");
    assert_eq!(value["model"]["api_key_set"], true);
    assert_eq!(value["iterations"], 2);
    // Stage 1 is a parallel group, stage 2 a single role.
    assert_eq!(value["stages"][0]["parallel"], true);
    assert_eq!(value["stages"][0]["roles"][0]["role"], "manager");
    assert_eq!(value["stages"][0]["roles"][0]["variant"], "task-driven");
    assert_eq!(value["stages"][0]["roles"][0]["temperature"], 0.2);
    assert_eq!(value["stages"][0]["roles"][1]["role"], "tester");
    assert_eq!(value["stages"][1]["parallel"], false);
    assert_eq!(value["stages"][1]["roles"][0]["role"], "developer");
    // Secrets are never dumped; no agents/ dir on disk here.
    assert!(!String::from_utf8_lossy(&out.stdout).contains("s3cret"));
    assert_eq!(value["agents_on_disk"].as_array().unwrap().len(), 0);
}

#[test]
fn dry_run_json_lists_agents_on_disk_and_warnings() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents/manager/variants")).unwrap();
    std::fs::write(
        dir.path().join("agents/manager/AGENT.md"),
        "# manager\nPlans the work.\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("agents/manager/variants/task-driven.md"),
        "Be terse.\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:8080/v1"
model = "test"

[chain]
stages = ["manager"]
iterations = 1

[agents.manager]
variant = "task-driven"

[agents.scorer]
variant = "strict"
"#,
    )
    .unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--dry-run", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run --dry-run --json");
    assert!(
        out.status.success(),
        "dry-run --json failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("valid JSON");
    let agents = value["agents_on_disk"].as_array().unwrap();
    assert_eq!(agents.len(), 1);
    assert_eq!(agents[0]["role"], "manager");
    assert_eq!(agents[0]["variant"], "task-driven");
    assert_eq!(agents[0]["description"], "# manager");
    // The unused [agents.scorer] entry is surfaced as a warning.
    let warnings = value["warnings"].as_array().unwrap();
    assert!(
        warnings
            .iter()
            .any(|w| w.as_str().is_some_and(|s| s.contains("scorer"))),
        "{warnings:?}"
    );
}

#[test]
fn dry_run_json_requires_dry_run() {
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
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run --json");
    assert!(!out.status.success(), "expected --json to be rejected");
}

#[test]
fn print_notes_requires_dry_run() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--print-notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run --print-notes");
    assert!(
        !out.status.success(),
        "--print-notes without --dry-run should be rejected"
    );
}

#[test]
fn print_notes_without_db_reports_nothing_stored() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    )
    .unwrap();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--dry-run", "--print-notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run --dry-run --print-notes");
    assert!(
        out.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("== note routing =="), "{stdout}");
    assert!(
        stdout.contains("no database yet"),
        "fresh workspace should report an empty db: {stdout}"
    );
}

#[test]
fn print_notes_lists_stored_notes_per_chain_role() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"m\"\n\
         [chain]\nstages = [\"manager\", \"tester\"]\niterations = 1\n",
    )
    .unwrap();
    // Seed notes through the library so the routing preview has something to
    // show: one addressed note and one broadcast.
    let db = mad_orchestra::Db::open(&dir.path().join("orchestra.db")).unwrap();
    db.insert_notes(
        1,
        "manager",
        &[
            mad_orchestra::types::Note {
                to: "tester".into(),
                body: "watch the refresh path".into(),
            },
            mad_orchestra::types::Note {
                to: "".into(),
                body: "all hands: freeze at 17:00".into(),
            },
        ],
    )
    .unwrap();
    drop(db);

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--dry-run", "--print-notes", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run --dry-run --print-notes");
    assert!(
        out.status.success(),
        "dry-run failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    // The addressed note shows under its recipient...
    assert!(stdout.contains("tester:"), "{stdout}");
    assert!(stdout.contains("watch the refresh path"), "{stdout}");
    // ...and the broadcast shows for every role, including manager.
    assert!(stdout.contains("all hands: freeze at 17:00"), "{stdout}");
    let manager_section = stdout
        .split("  manager:")
        .nth(1)
        .expect("manager section present")
        .split("\n  tester:")
        .next()
        .unwrap();
    assert!(
        manager_section.contains("all hands") && !manager_section.contains("watch the"),
        "manager should see only the broadcast: {manager_section}"
    );

    // JSON mode carries the same preview under `notes_routing`.
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["run", "--dry-run", "--print-notes", "--json", "--project"])
        .arg(dir.path().join("project.toml"))
        .output()
        .expect("running mad-orchestra run --dry-run --print-notes --json");
    assert!(out.status.success());
    let v: serde_json::Value =
        serde_json::from_str(&String::from_utf8(out.stdout).unwrap()).unwrap();
    let routing = v["notes_routing"].as_array().expect("notes_routing array");
    assert_eq!(routing.len(), 2, "one entry per chain role");
    let tester = routing
        .iter()
        .find(|e| e["role"] == "tester")
        .expect("tester entry");
    assert_eq!(tester["notes"].as_array().unwrap().len(), 2);
}
