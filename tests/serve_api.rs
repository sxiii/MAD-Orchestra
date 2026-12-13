//! Integration test: spin up `api::serve` on a real TCP port over a seeded
//! file-backed DB and query it end-to-end with a real HTTP client
//! (`/health`, `/runs?role=`, `/runs?failed=`, `/notes?to=`, `/scores`).
//! No engine involved — the API only reads the database.

use std::io::BufRead as _;

use mad_orchestra::{api, types::AgentResult, Db};

/// Pick an ephemeral port by binding and immediately releasing it.
fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// Seed a file-backed db with two runs (one failed) and a note addressed to
/// `developer`; returns the db path after closing the connection.
fn seeded_db(dir: &std::path::Path) -> std::path::PathBuf {
    std::fs::write(
        dir.join("project.toml"),
        "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"test\"\n\
         [chain]\nstages = [\"manager\"]\niterations = 1\n",
    )
    .unwrap();
    let path = dir.join("orchestra.db");
    let db = Db::open(&path).unwrap();
    let ok = AgentResult {
        summary: "s".into(),
        next_hint: None,
        notes: vec![],
        score: None,
        skip_next: vec![],
        propose_agent: None,
    };
    db.insert_run(0, 0, "manager", None, Ok(&ok), Some((5, 10)))
        .unwrap();
    db.insert_run(1, 1, "developer", Some("strict"), Err("boom"), None)
        .unwrap();
    db.insert_notes(
        1,
        "manager",
        &[mad_orchestra::types::Note {
            to: "developer".into(),
            body: "do this".into(),
        }],
    )
    .unwrap();
    db.insert_score(1, "developer", 0.75).unwrap();
    drop(db);
    path
}

#[test]
fn serve_control_api_over_http() {
    let dir = tempfile::tempdir().unwrap();
    // An empty agents/ dir makes controlled runs deterministic: the stage is
    // skipped as unknown, no engine involved.
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let project = dir.path().join("project.toml");
    let addr = format!("127.0.0.1:{}", free_port());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = format!("http://{addr}");
    rt.spawn(async move {
        api::serve(&project, &addr, None, None, None, None, None)
            .await
            .expect("api::serve");
    });

    let client = reqwest::blocking::Client::new();
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    // Config editor: invalid text is rejected, valid text round-trips.
    let res = client
        .put(format!("{base}/api/config"))
        .body("[model]\nmodel = \"m\"\nchain = 5\n")
        .send()
        .unwrap();
    assert_eq!(res.status(), 400);
    let res = client
        .put(format!("{base}/api/config"))
        .body(
            "[model]\nbase_url = \"http://127.0.0.1:1/v1\"\nmodel = \"test\"\n\
             [chain]\nstages = [\"manager\"]\niterations = 1\n",
        )
        .send()
        .unwrap();
    assert_eq!(res.status(), 200);

    // Run control: start, then the run completes with a summary.
    let res = client
        .post(format!("{base}/api/run"))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .unwrap();
    assert_eq!(res.status(), 202);
    let mut summary = None;
    for _ in 0..200 {
        let v: serde_json::Value = client
            .get(format!("{base}/api/run"))
            .send()
            .unwrap()
            .json()
            .unwrap();
        if !v["running"].as_bool().unwrap_or(true) {
            summary = Some(v["summary"].clone());
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let summary = summary.expect("run never finished");
    assert_eq!(summary["stages_skipped"], 1);

    // Stopping an idle runner conflicts.
    let res = client.post(format!("{base}/api/run/stop")).send().unwrap();
    assert_eq!(res.status(), 409);
}

#[test]
fn serve_serves_built_site_at_root() {
    let dir = tempfile::tempdir().unwrap();
    seeded_db(dir.path());
    // A fake cargo-leptos output dir.
    let site = tempfile::tempdir().unwrap();
    std::fs::write(
        site.path().join("index.html"),
        "<title>MAD control center</title>",
    )
    .unwrap();
    let project = dir.path().join("project.toml");
    let addr = format!("127.0.0.1:{}", free_port());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = format!("http://{addr}");
    rt.spawn(async move {
        api::serve(&project, &addr, Some(site.path()), None, None, None, None)
            .await
            .expect("api::serve");
    });

    let client = reqwest::blocking::Client::new();
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let res = client.get(format!("{base}/")).send().unwrap();
    assert!(res.status().is_success());
    assert!(res.text().unwrap().contains("MAD control center"));
    // The API stays available next to the site.
    let res = client.get(format!("{base}/health")).send().unwrap();
    assert!(res.status().is_success());
}

#[test]
fn serve_run_detail_and_error_kind_filter() {
    let dir = tempfile::tempdir().unwrap();
    seeded_db(dir.path());
    let project = dir.path().join("project.toml");
    let addr = format!("127.0.0.1:{}", free_port());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = format!("http://{addr}");
    rt.spawn(async move {
        api::serve(&project, &addr, None, None, None, None, None)
            .await
            .expect("api::serve");
    });

    let client = reqwest::blocking::Client::new();
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    // GET /runs/1 — the seeded ok run, same field shape as the listing.
    let res = client.get(format!("{base}/runs/1")).send().unwrap();
    assert_eq!(res.status(), 200);
    let body: serde_json::Value = res.json().unwrap();
    assert_eq!(body["id"], 1);
    assert_eq!(body["role"], "manager");
    assert_eq!(body["ok"], true);
    assert_eq!(body["error_kind"], serde_json::Value::Null);

    // GET /runs/2 — the seeded failure carries the engine slug.
    let body: serde_json::Value = client
        .get(format!("{base}/runs/2"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["role"], "developer");
    assert_eq!(body["ok"], false);
    assert_eq!(body["error_kind"], "engine");

    // Unknown ids 404 with a JSON error body.
    let res = client.get(format!("{base}/runs/99")).send().unwrap();
    assert_eq!(res.status(), 404);
    let body: serde_json::Value = res.json().unwrap();
    assert!(body["error"].as_str().unwrap().contains("99"));

    // ?error_kind= parity with the CLI filter.
    let body: serde_json::Value = client
        .get(format!("{base}/runs?error_kind=engine"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["role"], "developer");

    // An unknown slug matches nothing (no error).
    let body: serde_json::Value = client
        .get(format!("{base}/runs?error_kind=nonsense"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert!(body["runs"].as_array().unwrap().is_empty());
}

#[test]
fn serve_serves_health_runs_notes_scores_over_http() {
    let dir = tempfile::tempdir().unwrap();
    seeded_db(dir.path());
    let project = dir.path().join("project.toml");
    let addr = format!("127.0.0.1:{}", free_port());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = format!("http://{addr}");
    rt.spawn(async move {
        api::serve(&project, &addr, None, None, None, None, None)
            .await
            .expect("api::serve");
    });

    let client = reqwest::blocking::Client::new();

    // Wait for the listener to come up.
    let mut up = false;
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            up = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(up, "api::serve never came up on {base}");

    // /health reports ok.
    let body: serde_json::Value = client
        .get(format!("{base}/health"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["status"], "ok");
    // The db file exists behind the served workspace, so the health
    // endpoint reports its size for growth monitoring.
    assert!(
        body["db_file_bytes"].as_u64().is_some_and(|n| n > 0),
        "health should report db_file_bytes: {body}"
    );
    // The WAL sidecar size rides along (`null` when absent) so the growth
    // trend also covers WAL.
    assert!(
        body.get("wal_file_bytes").is_some(),
        "health should report wal_file_bytes: {body}"
    );

    // HEAD /health is a body-less liveness probe.
    let head = client.head(format!("{base}/health")).send().unwrap();
    assert!(head.status().is_success());

    // /runs?role=manager returns just the manager run.
    let body: serde_json::Value = client
        .get(format!("{base}/runs?role=manager"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["role"], "manager");
    assert_eq!(runs[0]["ok"], true);

    // /runs?failed=true returns just the failed developer run.
    let body: serde_json::Value = client
        .get(format!("{base}/runs?failed=true"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["role"], "developer");
    assert_eq!(runs[0]["error"], "boom");
    // Failed runs carry the stable `error_kind` slug (successes: null).
    assert_eq!(runs[0]["error_kind"], "engine");

    // /runs?failed_with_reason= filters by error-message substring
    // (CLI `runs --failed-with-reason` parity).
    let body: serde_json::Value = client
        .get(format!("{base}/runs?failed_with_reason=BOOM"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["role"], "developer");
    let body: serde_json::Value = client
        .get(format!("{base}/runs?failed_with_reason=no-such-reason"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert!(body["runs"].as_array().unwrap().is_empty());

    // /runs?ever_failed=true (CLI `runs --ever-failed` parity) keeps the
    // failed run here; without it the unfiltered listing has both runs.
    let body: serde_json::Value = client
        .get(format!("{base}/runs?ever_failed=true"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["role"], "developer");
    // ever_failed=false is the same as not sending the param.
    let body: serde_json::Value = client
        .get(format!("{base}/runs?ever_failed=false"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["runs"].as_array().unwrap().len(), 2);

    // /runs?search= is a case-insensitive summary/error substring filter.
    let body: serde_json::Value = client
        .get(format!("{base}/runs?search=BOOM"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["role"], "developer");
    let body: serde_json::Value = client
        .get(format!("{base}/runs?search=nope"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["runs"].as_array().unwrap().len(), 0);

    // /notes?to=developer matches the addressed note.
    let body: serde_json::Value = client
        .get(format!("{base}/notes?to=developer"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let notes = body["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["from"], "manager");
    assert_eq!(notes[0]["body"], "do this");

    // /notes?search= is a case-insensitive body substring filter.
    let body: serde_json::Value = client
        .get(format!("{base}/notes?search=THIS"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let notes = body["notes"].as_array().unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["body"], "do this");
    let body: serde_json::Value = client
        .get(format!("{base}/notes?search=nope"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["notes"].as_array().unwrap().len(), 0);

    // /scores returns the seeded score.
    let body: serde_json::Value = client
        .get(format!("{base}/scores"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let scores = body["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["role"], "developer");
    assert!((scores[0]["score"].as_f64().unwrap() - 0.75).abs() < f64::EPSILON);

    // /scores?since=&until= bound the iteration window (the seeded score is
    // iteration 1; an inverted window matches nothing).
    let body: serde_json::Value = client
        .get(format!("{base}/scores?since=1"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["scores"].as_array().unwrap().len(), 1);
    let body: serde_json::Value = client
        .get(format!("{base}/scores?until=0"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["scores"].as_array().unwrap().len(), 0);
    let body: serde_json::Value = client
        .get(format!("{base}/scores?since=2&until=1"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["scores"].as_array().unwrap().len(), 0);

    // /runs?since=1 keeps only iteration >= 1 (the developer run).
    let body: serde_json::Value = client
        .get(format!("{base}/runs?since=1"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["iteration"], 1);

    // /runs?until=0 is the inclusive upper bound (only the iteration-0 run);
    // an inverted ?since=&until= window matches nothing.
    let body: serde_json::Value = client
        .get(format!("{base}/runs?until=0"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["iteration"], 0);
    let body: serde_json::Value = client
        .get(format!("{base}/runs?since=1&until=0"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["runs"].as_array().unwrap().len(), 0);

    // /notes?until= mirrors the bound (the seeded note is iteration 1).
    let body: serde_json::Value = client
        .get(format!("{base}/notes?until=0"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["notes"].as_array().unwrap().len(), 0);
    let body: serde_json::Value = client
        .get(format!("{base}/notes?until=1&total=true"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["total"], 1);

    // /export mirrors the CLI export JSON (runs/notes/scores/token_totals).
    let body: serde_json::Value = client
        .get(format!("{base}/export"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert_eq!(body["runs"].as_array().unwrap().len(), 2);
    assert_eq!(body["notes"].as_array().unwrap().len(), 1);
    assert!(body["token_totals"].is_array());

    // / serves the embedded HTML UI.
    let res = client.get(format!("{base}/")).send().unwrap();
    assert!(res.status().is_success());
    let ctype = res.headers()["content-type"].to_str().unwrap().to_string();
    assert!(ctype.contains("text/html"), "got {ctype}");
    assert!(res.text().unwrap().contains("MAD-Orchestra"));
}

#[test]
fn serve_scores_value_bounds_filter() {
    let dir = tempfile::tempdir().unwrap();
    seeded_db(dir.path());
    // A second score so the bounds actually split the set (seeded: 0.75).
    let db = Db::open(&dir.path().join("orchestra.db")).unwrap();
    db.insert_score(2, "manager", 0.9).unwrap();
    drop(db);
    let project = dir.path().join("project.toml");
    let addr = format!("127.0.0.1:{}", free_port());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = format!("http://{addr}");
    rt.spawn(async move {
        api::serve(&project, &addr, None, None, None, None, None)
            .await
            .expect("api::serve");
    });

    let client = reqwest::blocking::Client::new();
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    // Inclusive lower bound keeps only the 0.9 score.
    let body: serde_json::Value = client
        .get(format!("{base}/scores?min=0.8"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let scores = body["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["role"], "manager");

    // Inclusive upper bound keeps only the 0.75 score.
    let body: serde_json::Value = client
        .get(format!("{base}/scores?max=0.75"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    let scores = body["scores"].as_array().unwrap();
    assert_eq!(scores.len(), 1);
    assert_eq!(scores[0]["role"], "developer");

    // An inverted range matches nothing.
    let body: serde_json::Value = client
        .get(format!("{base}/scores?min=0.9&max=0.5"))
        .send()
        .unwrap()
        .json()
        .unwrap();
    assert!(body["scores"].as_array().unwrap().is_empty());
}

#[test]
fn serve_token_file_gates_api() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let project = dir.path().join("project.toml");
    // Token lives in a file, not the environment (`serve --token-file`).
    let token_file = dir.path().join("ui_token");
    std::fs::write(&token_file, "filetoken\n").unwrap();
    let addr = format!("127.0.0.1:{}", free_port());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = format!("http://{addr}");
    rt.spawn(async move {
        api::serve(
            &project,
            &addr,
            None,
            Some(token_file.as_path()),
            None,
            None,
            None,
        )
        .await
        .expect("api::serve");
    });

    let client = reqwest::blocking::Client::new();
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    // Read-only routes stay open; /api/* is gated by the file's token
    // (trailing newline trimmed, so the raw contents are not the token).
    let res = client.get(format!("{base}/health")).send().unwrap();
    assert_eq!(res.status(), 200);
    let res = client.get(format!("{base}/api/run")).send().unwrap();
    assert_eq!(res.status(), 401);
    let res = client
        .get(format!("{base}/api/run"))
        .header("authorization", "Bearer wrongtoken")
        .send()
        .unwrap();
    assert_eq!(res.status(), 401);
    let res = client
        .get(format!("{base}/api/run"))
        .header("authorization", "Bearer filetoken")
        .send()
        .unwrap();
    assert_eq!(res.status(), 200);
    // EventSource-style query token works too.
    let res = client
        .get(format!("{base}/api/run?token=filetoken"))
        .send()
        .unwrap();
    assert_eq!(res.status(), 200);
}

/// Guard that kills the serve child when the test ends — including on
/// panic — so no test run can ever leak a `mad-orchestra serve` process
/// (`std::process::Child::drop` does NOT kill the process).
struct ServeChild(std::process::Child);

impl std::ops::Deref for ServeChild {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for ServeChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Drop for ServeChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Spawn the real `mad-orchestra serve` binary with the given extra flags,
/// wait for `/health`, return the child and its base URL.
fn spawn_serve(dir: &std::path::Path, extra: &[&str]) -> (ServeChild, String) {
    let addr = format!("127.0.0.1:{}", free_port());
    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["serve", "--project"])
        .arg(dir.join("project.toml"))
        .arg("--addr")
        .arg(&addr)
        .args(extra)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawning mad-orchestra serve");
    let base = format!("http://{addr}");
    let client = reqwest::blocking::Client::new();
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            return (ServeChild(child), base);
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    // Don't leave a zombie behind on the failure path.
    let _ = child.kill();
    let _ = child.wait();
    panic!("serve did not become ready at {base}");
}

/// `serve` prints the actually-bound port when `--addr` requests port 0, so
/// scripts can discover the ephemeral port from the log stream.
#[test]
fn serve_port_zero_logs_bound_port() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .arg("--addr")
        .arg("127.0.0.1:0")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawning mad-orchestra serve");
    let stderr = child.stderr.take().unwrap();

    // A reader thread picks up the "listening on" line and keeps a full
    // copy of the log for the failure path.
    let all = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (tx, rx) = std::sync::mpsc::channel();
    let all_log = all.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr).lines() {
            let line = line.unwrap_or_default();
            if line.contains("listening on ") {
                let _ = tx.send(line.clone());
            }
            all_log.lock().unwrap().push(line);
        }
    });
    let listening = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("no 'listening on' log line");

    let port = listening
        .split("listening on ")
        .nth(1)
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(|host_port| host_port.rsplit_once(':'))
        .and_then(|(_, p)| p.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("no port in log line: {listening}"));
    assert_ne!(
        port, 0,
        "kernel did not assign an ephemeral port: {listening}"
    );
    assert!(listening.contains("ephemeral"), "{listening}");

    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::blocking::Client::new();
    // The log line lands just before the server accepts connections.
    let mut ready = false;
    let mut last_err = String::new();
    for _ in 0..200 {
        match client.get(format!("{base}/health")).send() {
            Ok(r) if r.status().is_success() => {
                ready = true;
                break;
            }
            Ok(r) => last_err = format!("status {}", r.status()),
            Err(e) => last_err = e.to_string(),
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(
        ready,
        "server not reachable on {base}; last_err={last_err}; child stderr:\n{}",
        all.lock().unwrap().join("\n")
    );

    let _ = child.kill();
    let _ = child.wait();
}

/// `serve --port-file <path>` writes the actually-bound port (decimal +
/// newline) right after binding — the robust way for automation to find the
/// kernel-assigned port with `--addr 127.0.0.1:0`, no log scraping needed.
#[test]
fn serve_port_file_records_bound_port() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let port_path = dir.path().join("bound.port");

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .arg("--addr")
        .arg("127.0.0.1:0")
        .arg("--port-file")
        .arg(&port_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawning mad-orchestra serve");

    // Wait for the port file to appear (the server writes it right after
    // binding, before accepting connections).
    let contents = loop {
        match std::fs::read_to_string(&port_path) {
            Ok(c) => break c,
            Err(_) => {
                if let Ok(Some(_)) = child.try_wait() {
                    let _ = child.wait();
                    panic!("serve exited before writing the port file");
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    };
    let port: u16 = contents
        .trim()
        .parse()
        .unwrap_or_else(|_| panic!("port file is not a plain port: {contents:?}"));
    assert_ne!(port, 0, "kernel did not assign an ephemeral port");

    // The recorded port really serves /health.
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::blocking::Client::new();
    let mut ready = false;
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(ready, "server not reachable on {base}");
}

/// `serve` removes its `--port-file` on shutdown, so automation reading the
/// file never mistakes a dead process's port for a live one. SIGINT triggers
/// the graceful-shutdown path, after which the file must be gone.
#[test]
fn serve_port_file_removed_on_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let port_path = dir.path().join("bound.port");

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .arg("--addr")
        .arg("127.0.0.1:0")
        .arg("--port-file")
        .arg(&port_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawning mad-orchestra serve");

    // Wait for the port file to appear before signalling shutdown.
    for _ in 0..200 {
        if port_path.exists() {
            break;
        }
        if let Ok(Some(_)) = child.try_wait() {
            let _ = child.wait();
            panic!("serve exited before writing the port file");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(port_path.exists(), "serve never wrote the port file");

    // SIGINT → graceful shutdown; the file must be removed on the way out.
    let status = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("sending SIGINT");
    assert!(status.success(), "kill -INT failed");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("serve did not exit after SIGINT within 15s");
            }
        }
    }
    assert!(
        !port_path.exists(),
        "port file {} survived shutdown",
        port_path.display()
    );
}

/// `serve --json-logs` emits structured JSON log lines (including the
/// per-request log) so control-plane logs can feed the same dashboards as
/// `run --json-logs`.
#[test]
fn serve_json_logs_emits_json_lines() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());

    let (mut child, base) = spawn_serve(dir.path(), &["--json-logs"]);
    let client = reqwest::blocking::Client::new();
    let res = client.get(format!("{base}/runs")).send().unwrap();
    assert_eq!(res.status(), 200);

    // Kill before draining the pipe: `read_to_string` waits for EOF, which
    // only arrives once the server process (the other write end) is gone.
    child.kill().unwrap();
    let _ = child.wait();
    let stderr = std::io::read_to_string(child.stderr.take().unwrap()).unwrap();

    let request_lines: Vec<_> = stderr
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|line| {
            let v: serde_json::Value =
                serde_json::from_str(line).unwrap_or_else(|e| panic!("not JSON: {line} ({e})"));
            v
        })
        .filter(|v| v["fields"]["message"] == "api request")
        .collect();
    assert!(
        !request_lines.is_empty(),
        "no request log lines in stderr: {stderr}"
    );
    // The readiness poll hits /health first; find the /runs request.
    let logged = request_lines
        .iter()
        .find(|v| v["fields"]["path"] == "/runs")
        .expect("no /runs request line");
    assert_eq!(logged["fields"]["status"], 200);
    assert_eq!(logged["level"], "INFO");
}

/// Without `--json-logs`, `serve` keeps the human-readable log format.
#[test]
fn serve_plain_logs_are_not_json() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());

    let (mut child, base) = spawn_serve(dir.path(), &[]);
    let client = reqwest::blocking::Client::new();
    let res = client.get(format!("{base}/runs")).send().unwrap();
    assert_eq!(res.status(), 200);

    // Kill before draining the pipe: `read_to_string` waits for EOF, which
    // only arrives once the server process (the other write end) is gone.
    child.kill().unwrap();
    let _ = child.wait();
    let stderr = std::io::read_to_string(child.stderr.take().unwrap()).unwrap();

    let request_lines: Vec<_> = stderr
        .lines()
        .filter(|l| l.contains("api request"))
        .collect();
    assert!(
        !request_lines.is_empty(),
        "no request log lines in stderr: {stderr}"
    );
    for line in request_lines {
        assert!(
            serde_json::from_str::<serde_json::Value>(line).is_err(),
            "plain log line parsed as JSON: {line}"
        );
    }
}

/// `serve --shutdown-timeout <secs>` is accepted and the SIGINT shutdown
/// path still exits cleanly (no active run to drain here, but the flag must
/// not break startup or shutdown).
#[test]
fn serve_shutdown_timeout_flag_accepted() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());

    let (mut child, _base) = spawn_serve(dir.path(), &["--shutdown-timeout", "2"]);
    let status = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("sending SIGINT");
    assert!(status.success(), "kill -INT failed");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                assert!(status.success(), "serve exited non-zero after SIGINT");
                break;
            }
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("serve did not exit after SIGINT within 15s");
            }
        }
    }
}

/// An out-of-range `--shutdown-timeout` (above the 3600s cap) is rejected
/// before binding, with a non-zero exit and a message naming the flag.
#[test]
fn serve_rejects_oversized_shutdown_timeout() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .arg("--addr")
        .arg("127.0.0.1:0")
        .arg("--shutdown-timeout")
        .arg("3601")
        .output()
        .expect("running mad-orchestra serve");
    assert!(
        !out.status.success(),
        "oversized --shutdown-timeout should fail the check"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("shutdown-timeout"),
        "error should name the flag: {stderr}"
    );
}

/// `serve --site` pointing at a missing (or index-less) directory warns at
/// startup instead of silently 404ing every `/` request.
#[test]
fn serve_warns_on_unusable_site_dir() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let missing_site = dir.path().join("no-such-site");
    let addr = format!("127.0.0.1:{}", free_port());
    let base = format!("http://{addr}");

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .arg("--addr")
        .arg(&addr)
        .arg("--site")
        .arg(&missing_site)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawning mad-orchestra serve");
    let stderr = child.stderr.take().unwrap();

    // A reader thread keeps a full copy of the log for the failure path.
    let all = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (tx, rx) = std::sync::mpsc::channel();
    let all_log = all.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr).lines() {
            let line = line.unwrap_or_default();
            if line.contains("--site") {
                let _ = tx.send(line.clone());
            }
            all_log.lock().unwrap().push(line);
        }
    });
    let warning = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap_or_else(|_| {
            let log = all.lock().unwrap().join("\n");
            panic!("no --site warning in log:\n{log}")
        });
    assert!(
        warning.contains("does not exist"),
        "warning should name the problem: {warning}"
    );

    // The server is still up, and `/` 404s as before — only the warning is
    // new.
    let client = reqwest::blocking::Client::new();
    let res = client.get(format!("{base}/health")).send().unwrap();
    assert!(res.status().is_success());
    let res = client.get(format!("{base}/")).send().unwrap();
    assert_eq!(res.status(), 404);

    let _ = child.kill();
    let _ = child.wait();
}

/// `serve --quiet` suppresses info-level log output (the "listening on"
/// line is info), while the server still binds and serves normally.
#[test]
fn serve_quiet_suppresses_info_logs() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let port_path = dir.path().join("bound.port");

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .arg("--addr")
        .arg("127.0.0.1:0")
        .arg("--port-file")
        .arg(&port_path)
        .arg("--quiet")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawning mad-orchestra serve");

    // Wait for the port file (written right after binding).
    let contents = loop {
        match std::fs::read_to_string(&port_path) {
            Ok(c) => break c,
            Err(_) => {
                if let Ok(Some(_)) = child.try_wait() {
                    let _ = child.wait();
                    panic!("serve exited before writing the port file");
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        }
    };
    let port: u16 = contents.trim().parse().unwrap();
    let base = format!("http://127.0.0.1:{port}");
    let client = reqwest::blocking::Client::new();
    let mut ready = false;
    for _ in 0..200 {
        if client
            .get(format!("{base}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            ready = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    // Kill before draining the pipe: `read_to_string` waits for EOF, which
    // only arrives once the server process (the other write end) is gone.
    child.kill().unwrap();
    let _ = child.wait();
    let stderr = std::io::read_to_string(child.stderr.take().unwrap()).unwrap();
    assert!(ready, "server not reachable on {base}");
    assert!(
        !stderr.contains("listening on"),
        "--quiet should suppress the info-level log line, got:\n{stderr}"
    );
}

/// `--quiet` only tightens the level — warnings still print, so an operator
/// never misses a real misconfiguration.
#[test]
fn serve_quiet_still_warns() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let missing_site = dir.path().join("no-such-site");
    let addr = format!("127.0.0.1:{}", free_port());
    let base = format!("http://{addr}");

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .arg("--addr")
        .arg(&addr)
        .arg("--site")
        .arg(&missing_site)
        .arg("--quiet")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawning mad-orchestra serve");
    let stderr = child.stderr.take().unwrap();

    let all = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let (tx, rx) = std::sync::mpsc::channel();
    let all_log = all.clone();
    std::thread::spawn(move || {
        for line in std::io::BufReader::new(stderr).lines() {
            let line = line.unwrap_or_default();
            if line.contains("--site") {
                let _ = tx.send(line.clone());
            }
            all_log.lock().unwrap().push(line);
        }
    });
    let warning = rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .unwrap_or_else(|_| {
            let log = all.lock().unwrap().join("\n");
            panic!("no --site warning in log:\n{log}")
        });
    assert!(
        warning.contains("does not exist"),
        "warning should name the problem: {warning}"
    );

    let client = reqwest::blocking::Client::new();
    let res = client.get(format!("{base}/health")).send().unwrap();
    assert!(res.status().is_success());

    let _ = child.kill();
    let _ = child.wait();
}

/// `serve --pid-file <path>` records the process PID (like `--port-file`)
/// and removes the file again on shutdown, so a stale pid can't outlive
/// the process and mislead init scripts.
#[test]
fn serve_pid_file_records_pid_and_removed_on_shutdown() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let pid_path = dir.path().join("serve.pid");

    let mut cmd = std::process::Command::new(env!("CARGO_BIN_EXE_mad-orchestra"));
    cmd.args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .arg("--addr")
        .arg("127.0.0.1:0")
        .arg("--pid-file")
        .arg(&pid_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().expect("spawning mad-orchestra serve");

    // Wait for the pid file to appear before signalling shutdown.
    for _ in 0..200 {
        if pid_path.exists() {
            break;
        }
        if let Ok(Some(_)) = child.try_wait() {
            let _ = child.wait();
            panic!("serve exited before writing the pid file");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    assert!(pid_path.exists(), "serve never wrote the pid file");
    let recorded: u32 = std::fs::read_to_string(&pid_path)
        .unwrap()
        .trim()
        .parse()
        .expect("pid file holds the process id");
    assert_eq!(recorded, child.id(), "pid file must name the serve process");

    // SIGINT → graceful shutdown; the file must be removed on the way out.
    let status = std::process::Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("sending SIGINT");
    assert!(status.success(), "kill -INT failed");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("serve did not exit after SIGINT within 15s");
            }
        }
    }
    assert!(
        !pid_path.exists(),
        "pid file {} survived shutdown",
        pid_path.display()
    );
}

/// `serve --cors` adds `Access-Control-Allow-Origin` to responses and answers
/// OPTIONS preflight directly, for a separately-hosted UI without a proxy.
#[test]
fn serve_cors_flag_sets_allow_origin_headers() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let (mut child, base) = spawn_serve(dir.path(), &["--cors", "http://example.test"]);
    let client = reqwest::blocking::Client::new();
    let res = client
        .get(format!("{base}/health"))
        .send()
        .expect("GET /health");
    assert_eq!(
        res.headers()["access-control-allow-origin"],
        "http://example.test"
    );
    // Regular responses don't carry a preflight cache hint.
    assert!(res.headers().get("access-control-max-age").is_none());
    // Preflight is answered without hitting a route, and carries a
    // max-age so the browser can cache the preflight answer.
    let res = client
        .request(reqwest::Method::OPTIONS, format!("{base}/api/config"))
        .send()
        .expect("OPTIONS preflight");
    assert!(res.status().is_success());
    assert_eq!(
        res.headers()["access-control-allow-origin"],
        "http://example.test"
    );
    assert_eq!(res.headers()["access-control-max-age"], "600");
    child.kill().unwrap();
    let _ = child.wait();
}

/// Without `--cors` no allow-origin header is added (default-off behavior).
#[test]
fn serve_without_cors_sends_no_allow_origin() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let (mut child, base) = spawn_serve(dir.path(), &[]);
    let res = reqwest::blocking::Client::new()
        .get(format!("{base}/health"))
        .send()
        .expect("GET /health");
    assert!(res.headers().get("access-control-allow-origin").is_none());
    child.kill().unwrap();
    let _ = child.wait();
}

/// `serve --max-body-bytes` rejects oversized request bodies with 413 while
/// small ones still reach the handler.
#[test]
fn serve_max_body_bytes_rejects_oversized_bodies() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("agents")).unwrap();
    seeded_db(dir.path());
    let (_child, base) = spawn_serve(dir.path(), &["--max-body-bytes", "16"]);

    let client = reqwest::blocking::Client::new();
    // Oversized body: rejected with 413 before the handler sees it.
    let res = client
        .put(format!("{base}/api/config"))
        .body("this body is definitely larger than sixteen bytes")
        .send()
        .unwrap();
    assert_eq!(res.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);

    // Small body (10 bytes): reaches the handler — invalid config answers
    // 400, not 413.
    let res = client
        .put(format!("{base}/api/config"))
        .body("chain = 5\n")
        .send()
        .unwrap();
    assert_ne!(res.status(), reqwest::StatusCode::PAYLOAD_TOO_LARGE);
}

/// `serve --log-file <path>` mirrors the log stream into a file (created,
/// appended) while stderr keeps working — for hosts without a log collector.
#[test]
fn serve_log_file_mirrors_logs_to_disk() {
    let dir = tempfile::tempdir().unwrap();
    seeded_db(dir.path());
    let log_path = dir.path().join("logs").join("serve.log");
    let (mut child, base) = spawn_serve(
        dir.path(),
        &["--log-file", log_path.to_str().unwrap()],
    );

    // Generate a bit of log traffic the request logger will emit.
    let client = reqwest::blocking::Client::new();
    client
        .get(format!("{base}/runs"))
        .send()
        .unwrap()
        .error_for_status()
        .unwrap();
    // Give the async logger a moment to flush (writes are unbuffered).
    std::thread::sleep(std::time::Duration::from_millis(300));
    let _ = child.kill();
    let _ = child.wait();

    let text = std::fs::read_to_string(&log_path)
        .unwrap_or_else(|e| panic!("log file should exist: {e}"));
    assert!(text.contains("api request"), "request log mirrored to file");
    assert!(text.contains("/runs"), "request path in file log");
    assert!(
        text.contains("listening") || text.contains("serving"),
        "startup line mirrored too: {text}"
    );
    // A fresh log file is created (and its parent dirs made) on startup.
    let dir2 = tempfile::tempdir().unwrap();
    seeded_db(dir2.path());
    let log2 = dir2.path().join("nested").join("serve.log");
    let (mut child2, _b) = spawn_serve(
        dir2.path(),
        &["--log-file", log2.to_str().unwrap()],
    );
    let _ = child2.kill();
    let _ = child2.wait();
    let text2 = std::fs::read_to_string(&log2).unwrap();
    assert!(text2.contains("listening"), "second run logged to its own file");
}
