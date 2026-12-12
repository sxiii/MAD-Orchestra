//! Pure helpers of the MAD-Orchestra control-center UI.
//!
//! Kept free of web-sys so they are host-testable (`cargo test` in `ui/`)
//! and reusable from the wasm app (`main.rs`) and wasm integration tests
//! (`tests/`).

/// Render a JSON value as a table cell (nulls empty, strings bare).
pub fn cell(v: &serde_json::Value) -> String {
    match v {
        serde_json::Value::Null => String::new(),
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Append the UI token to an API path as a query param (EventSource and
/// fetch both accept it; EventSource cannot set headers).
pub fn with_token_in(path: &str, token: Option<&str>) -> String {
    match token {
        Some(t) if !t.is_empty() => {
            let sep = if path.contains('?') { "&" } else { "?" };
            format!("{path}{sep}token={t}")
        }
        _ => path.to_string(),
    }
}

/// Short human-readable label for a pipeline SSE event payload (the
/// dashboard's live log). Falls back to the raw payload on parse errors.
pub fn event_label(payload: &str) -> String {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) else {
        return payload.to_string();
    };
    let role = v.get("role").and_then(serde_json::Value::as_str);
    match v.get("type").and_then(serde_json::Value::as_str) {
        Some("iteration_started") => format!(
            "iteration {} started",
            v.get("iteration")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        ),
        Some("stage_started") => format!("{} started", role.unwrap_or("?")),
        Some("stage_finished") => format!(
            "{} finished ({}), {}ms",
            role.unwrap_or("?"),
            if v.get("ok")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false)
            {
                "ok"
            } else {
                "FAIL"
            },
            v.get("duration_ms")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0)
        ),
        _ => payload.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn cell_renders_json_values() {
        assert_eq!(cell(&json!(null)), "");
        assert_eq!(cell(&json!("text")), "text");
        assert_eq!(cell(&json!(42)), "42");
        assert_eq!(cell(&json!({"a": 1})), r#"{"a":1}"#);
    }

    #[test]
    fn token_is_appended_as_query_param() {
        assert_eq!(with_token_in("/api/run", None), "/api/run");
        assert_eq!(with_token_in("/api/run", Some("")), "/api/run");
        assert_eq!(with_token_in("/api/run", Some("t")), "/api/run?token=t");
        assert_eq!(
            with_token_in("/runs?limit=5", Some("t")),
            "/runs?limit=5&token=t"
        );
    }

    #[test]
    fn event_labels_describe_pipeline_events() {
        assert_eq!(
            event_label(r#"{"type":"iteration_started","iteration":2}"#),
            "iteration 2 started"
        );
        assert_eq!(
            event_label(r#"{"type":"stage_started","iteration":1,"role":"manager"}"#),
            "manager started"
        );
        assert_eq!(
            event_label(
                r#"{"type":"stage_finished","iteration":1,"role":"dev","ok":false,"duration_ms":12}"#
            ),
            "dev finished (FAIL), 12ms"
        );
        // Unparseable payloads pass through unchanged.
        assert_eq!(event_label("not json"), "not json");
    }
}
