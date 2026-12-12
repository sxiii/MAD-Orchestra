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
fn event_labels_describe_pipeline_events() {
    assert_eq!(
        mad_ui::event_label(r#"{"type":"stage_started","role":"manager"}"#),
        "manager started"
    );
}
