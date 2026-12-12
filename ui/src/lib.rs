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

/// Build the `POST /api/run` options object from the dashboard inputs.
/// Empty fields are omitted; an invalid iteration count is an error.
pub fn run_options_json(
    max_iterations: &str,
    stop_on_error: bool,
    base_url: &str,
) -> Result<serde_json::Value, String> {
    use serde_json::json;
    let mut opts = serde_json::Map::new();
    if !max_iterations.trim().is_empty() {
        let n: u32 = max_iterations.trim().parse().map_err(|_| {
            format!("max_iterations must be a whole number, got `{max_iterations}`")
        })?;
        if n == 0 {
            return Err("max_iterations must be >= 1".to_string());
        }
        opts.insert("max_iterations".into(), json!(n));
    }
    if stop_on_error {
        opts.insert("stop_on_error".into(), json!(true));
    }
    if !base_url.trim().is_empty() {
        opts.insert("base_url".into(), json!(base_url.trim()));
    }
    Ok(serde_json::Value::Object(opts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn run_options_omit_empty_fields() {
        assert_eq!(run_options_json("", false, "").unwrap(), json!({}));
        assert_eq!(
            run_options_json("", true, "").unwrap(),
            json!({ "stop_on_error": true })
        );
        assert_eq!(
            run_options_json("", false, "http://x/v1").unwrap(),
            json!({ "base_url": "http://x/v1" })
        );
    }

    #[test]
    fn run_options_validate_max_iterations() {
        assert_eq!(
            run_options_json("3", false, "").unwrap(),
            json!({ "max_iterations": 3 })
        );
        assert!(run_options_json("abc", false, "").is_err());
        assert!(run_options_json("0", false, "").is_err());
    }

    #[test]
    fn run_options_combine_all_fields() {
        assert_eq!(
            run_options_json("2", true, "http://y/v1").unwrap(),
            json!({ "max_iterations": 2, "stop_on_error": true, "base_url": "http://y/v1" })
        );
    }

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
