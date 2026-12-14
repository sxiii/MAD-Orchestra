//! wasm-bindgen-test smoke tests: the UI's pure helpers under the real
//! wasm32 runtime (run with `cargo test --target wasm32-unknown-unknown`;
//! `.cargo/config.toml` points cargo at wasm-bindgen-test-runner).

#![cfg(target_arch = "wasm32")]

use wasm_bindgen_test::*;

#[wasm_bindgen_test]
fn cell_renders_values() {
    assert_eq!(mad_ui::cell(&serde_json::json!("text")), "text");
    assert_eq!(mad_ui::cell(&serde_json::json!(null)), "");
}

#[wasm_bindgen_test]
fn token_is_appended_as_query_param() {
    assert_eq!(
        mad_ui::with_token_in("/api/run", Some("t")),
        "/api/run?token=t"
    );
    assert_eq!(mad_ui::with_token_in("/api/run", None), "/api/run");
}

#[wasm_bindgen_test]
fn run_options_build_and_validate() {
    assert_eq!(
        mad_ui::run_options_json("2", true, "").unwrap(),
        serde_json::json!({ "max_iterations": 2, "stop_on_error": true })
    );
    assert!(mad_ui::run_options_json("0", false, "").is_err());
    assert!(mad_ui::run_options_json("x", false, "").is_err());
}

#[wasm_bindgen_test]
fn bench_and_sparkline_helpers() {
    assert_eq!(
        mad_ui::bench_line(&serde_json::json!({
            "role": "manager", "duration_ms": 250, "completion_tokens": 50
        })),
        "manager: 250ms (200.0 tok/s)"
    );
    let scores = vec![
        serde_json::json!({"iteration": 1, "score": 0.4}),
        serde_json::json!({"iteration": 2, "score": 0.8}),
    ];
    assert!(mad_ui::sparkline(&scores, 100, 20).is_some());
    assert!(mad_ui::sparkline(&[], 100, 20).is_none());
}

#[wasm_bindgen_test]
fn event_labels_describe_pipeline_events() {
    assert_eq!(
        mad_ui::event_label(r#"{"type":"stage_started","role":"manager"}"#),
        "manager started"
    );
}

#[wasm_bindgen_test]
fn error_badge_and_search_helpers() {
    assert_eq!(
        mad_ui::error_badge(&serde_json::json!({"ok": false, "error_kind": "timeout"})),
        "timeout"
    );
    assert_eq!(mad_ui::error_badge(&serde_json::json!({"ok": true})), "");
    assert_eq!(
        mad_ui::with_search_in("/runs?limit=25", "a b"),
        "/runs?limit=25&search=a%20b"
    );
    assert_eq!(mad_ui::with_search_in("/notes", " "), "/notes");
}
