//! e2e test: `serve --tls-cert/--tls-key` serves native TLS — the health
//! endpoint answers over HTTPS (self-signed cert generated with the
//! `openssl` CLI; skipped gracefully when it is missing).

use std::process::Command;
use std::time::Duration;

fn openssl_available() -> bool {
    Command::new("openssl")
        .arg("version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn free_port() -> u16 {
    // A range disjoint from the other e2e suites' picks.
    34_000 + (std::process::id() as u16 % 1_000)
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

/// Generate a self-signed cert+key with the openssl CLI into `dir`;
/// returns (cert, key) paths.
fn self_signed(dir: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
    let cert = dir.join("cert.pem");
    let key = dir.join("key.pem");
    let status = Command::new("openssl")
        .args(["req", "-x509", "-newkey", "rsa:2048", "-keyout"])
        .arg(&key)
        .args(["-out", cert.to_str().unwrap()])
        .args(["-days", "1", "-nodes", "-subj", "/CN=127.0.0.1"])
        .output()
        .expect("running openssl");
    assert!(
        status.status.success(),
        "openssl failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    (cert, key)
}

#[test]
fn serve_tls_serves_health_over_https() {
    if !openssl_available() {
        eprintln!("skipping: openssl not available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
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
    let (cert, key) = self_signed(dir.path());
    let port = free_port();
    let mut serve = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--addr"])
        .arg(format!("127.0.0.1:{port}"))
        .args(["--tls-cert"])
        .arg(&cert)
        .args(["--tls-key"])
        .arg(&key)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    assert!(
        wait_ready(port, Duration::from_secs(15)),
        "serve did not start on port {port}"
    );

    // HTTPS with the self-signed cert accepted (test-only): /health answers.
    let client = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .build()
        .unwrap();
    let res = client
        .get(format!("https://127.0.0.1:{port}/health"))
        .send()
        .unwrap();
    assert_eq!(res.status(), 200);
    let health: serde_json::Value = res.json().unwrap();
    assert!(health.get("db_file_bytes").is_some(), "{health}");

    // The data endpoints work over TLS too.
    let res = client
        .get(format!("https://127.0.0.1:{port}/runs"))
        .send()
        .unwrap();
    assert_eq!(res.status(), 200);

    let _ = serve.kill();
    let _ = serve.wait();
}

#[test]
fn serve_tls_rejects_bad_key() {
    if !openssl_available() {
        eprintln!("skipping: openssl not available");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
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
    let (cert, _key) = self_signed(dir.path());
    let bad_key = dir.path().join("bad.pem");
    std::fs::write(&bad_key, "not a key").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_mad-orchestra"))
        .args(["serve", "--project"])
        .arg(dir.path().join("project.toml"))
        .args(["--addr", "127.0.0.1:0"])
        .args(["--tls-cert"])
        .arg(&cert)
        .args(["--tls-key"])
        .arg(&bad_key)
        .output()
        .expect("running mad-orchestra serve");
    assert!(
        !out.status.success(),
        "a garbage --tls-key must fail startup"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("tls"),
        "error should name the TLS flag: {stderr}"
    );
}
