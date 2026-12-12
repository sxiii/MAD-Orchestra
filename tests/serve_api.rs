//! Integration test: spin up `api::serve` on a real TCP port over a seeded
//! file-backed DB and query it end-to-end with a real HTTP client
//! (`/health`, `/runs?role=`, `/runs?failed=`, `/notes?to=`, `/scores`).
//! No engine involved — the API only reads the database.

use mad_orchestra::{api, types::AgentResult, Db};

/// Pick an ephemeral port by binding and immediately releasing it.
fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// Seed a file-backed db with two runs (one failed) and a note addressed to
/// `developer`; returns the db path after closing the connection.
fn seeded_db(dir: &std::path::Path) -> std::path::PathBuf {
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
fn serve_serves_health_runs_notes_scores_over_http() {
    let dir = tempfile::tempdir().unwrap();
    let db_path = seeded_db(dir.path());
    let addr = format!("127.0.0.1:{}", free_port());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let base = format!("http://{addr}");
    rt.spawn(async move {
        api::serve(&db_path, &addr).await.expect("api::serve");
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
