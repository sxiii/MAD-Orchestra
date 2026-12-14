//! e2e smoke test: `serve --site <dir>` serves the built UI's `index.html`
//! for `/` (and static files under it) while `/api/*` keeps working
//! alongside — the production layout the cargo-leptos build produces.

use std::process::Command;
use std::time::Duration;

fn free_port() -> u16 {
    // A range disjoint from the other e2e suites' picks.
    33_000 + (std::process::id() as u16 % 1_000)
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

fn get(port: u16, path: &str) -> reqwest::blocking::Response {
    reqwest::blocking::get(format!("http://127.0.0.1:{port}{path}")).unwrap()
}

#[test]
fn serve_site_serves_index_and_keeps_api_working() {
    let dir = tempfile::tempdir().unwrap();
    // Minimal project + built-site layout.
    std::fs::write(
        dir.path().join("project.toml"),
        r#"
[model]
base_url = "http://127.0.0.1:1/v1"
model = "test"

[chain]
stages = ["manager"]
iterations = 1
"#,
    )
    .unwrap();
    let site = dir.path().join("site");
    std::fs::create_dir_all(site.join("assets")).unwrap();
    std::fs::write(
        site.join("index.html"),
        "<!doctype html><title>MAD UI</title><p>site root</p>",
    )
    .unwrap();
    std::fs::write(site.join("assets").join("app.css"), "body{}").unwrap();

    let port = free_port();
    let mut serve = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--addr"])
        .arg(format!("127.0.0.1:{port}"))
        .args(["--site"])
        .arg(&site)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        wait_ready(port, Duration::from_secs(15)),
        "serve did not start on port {port}"
    );

    // `/` serves the site's index.html ...
    let res = get(port, "/");
    assert_eq!(res.status(), 200);
    let body = res.text().unwrap();
    assert!(body.contains("site root"), "index.html not served: {body}");
    // ... static files under the site root are served too ...
    let res = get(port, "/assets/app.css");
    assert_eq!(res.status(), 200);
    assert_eq!(res.text().unwrap(), "body{}");
    // ... and the API keeps working alongside.
    let res = get(port, "/health");
    assert_eq!(res.status(), 200);
    let health: serde_json::Value = res.json().unwrap();
    assert!(health.get("db_file_bytes").is_some(), "{health}");
    // (the data endpoints live at the top level, not under /api)
    let res = get(port, "/runs");
    assert_eq!(res.status(), 200);
    let runs: serde_json::Value = res.json().unwrap();
    assert!(runs["runs"].is_array(), "{runs}");

    let _ = serve.kill();
    let _ = serve.wait();
}
