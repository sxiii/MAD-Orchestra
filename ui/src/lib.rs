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

/// One line of the dashboard benchmark list: `role: Nms (X tok/s)` when
/// token usage was reported, else `role: Nms`.
pub fn bench_line(b: &serde_json::Value) -> String {
    let role = b
        .get("role")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("?");
    let ms = b
        .get("duration_ms")
        .and_then(serde_json::Value::as_u64)
        .unwrap_or(0);
    let tokens = b
        .get("completion_tokens")
        .and_then(serde_json::Value::as_u64);
    match tokens {
        Some(t) if t > 0 && ms > 0 => {
            format!(
                "{role}: {ms}ms ({:.1} tok/s)",
                t as f64 / (ms as f64 / 1000.0)
            )
        }
        _ => format!("{role}: {ms}ms"),
    }
}

/// Score-trend sparkline: average scores per iteration (ascending) mapped
/// to an SVG polyline `points` string in a `width x height` box. Returns
/// `None` with fewer than two data points (nothing to draw).
pub fn sparkline(scores: &[serde_json::Value], width: u32, height: u32) -> Option<String> {
    use std::collections::BTreeMap;
    let mut per_iter: BTreeMap<u64, (f64, u32)> = BTreeMap::new();
    for s in scores {
        let Some(iter) = s.get("iteration").and_then(serde_json::Value::as_u64) else {
            continue;
        };
        let Some(score) = s.get("score").and_then(serde_json::Value::as_f64) else {
            continue;
        };
        let entry = per_iter.entry(iter).or_default();
        entry.0 += score;
        entry.1 += 1;
    }
    if per_iter.len() < 2 || width == 0 || height == 0 {
        return None;
    }
    let means: Vec<f64> = per_iter
        .values()
        .map(|(sum, n)| sum / f64::from(*n))
        .collect();
    let min = means.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = means.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;
    let n = means.len();
    let pts: Vec<String> = means
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = if n == 1 {
                0
            } else {
                (i as u32 * (width - 1)) / (n as u32 - 1)
            };
            // Equal values draw on the middle line; otherwise scale 0..1.
            let t = if span > 0.0 { (v - min) / span } else { 0.5 };
            let y = height - (t * height as f64) as u32;
            format!("{x},{y}")
        })
        .collect();
    Some(pts.join(" "))
}

/// Page label for a paginated listing: `page X of Y` (`page_size` rows per
/// page, `Y` at least 1).
pub fn page_label(offset: usize, total: u64, page_size: usize) -> String {
    let page_size = page_size.max(1) as u64;
    let pages = (total.saturating_add(page_size - 1) / page_size).max(1);
    let page = offset as u64 / page_size + 1;
    format!("page {page} of {pages}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn page_label_counts_pages() {
        assert_eq!(page_label(0, 0, 25), "page 1 of 1");
        assert_eq!(page_label(0, 26, 25), "page 1 of 2");
        assert_eq!(page_label(25, 26, 25), "page 2 of 2");
        assert_eq!(page_label(50, 51, 25), "page 3 of 3");
    }

    #[test]
    fn bench_lines_show_tokens_per_sec_when_available() {
        assert_eq!(
            bench_line(&json!({"role": "manager", "duration_ms": 500, "completion_tokens": 100})),
            "manager: 500ms (200.0 tok/s)"
        );
        assert_eq!(
            bench_line(&json!({"role": "dev", "duration_ms": 12, "completion_tokens": null})),
            "dev: 12ms"
        );
    }

    #[test]
    fn sparkline_needs_two_points() {
        assert!(sparkline(&[], 100, 30).is_none());
        assert!(sparkline(&[json!({"iteration": 1, "score": 0.5})], 100, 30).is_none());
    }

    #[test]
    fn sparkline_maps_ascending_iterations() {
        let scores = vec![
            json!({"iteration": 2, "score": 0.9}),
            json!({"iteration": 1, "score": 0.5}),
        ];
        let pts = sparkline(&scores, 100, 30).unwrap();
        let coords: Vec<(u32, u32)> = pts
            .split(' ')
            .map(|p| {
                let (x, y) = p.split_once(',').unwrap();
                (x.parse().unwrap(), y.parse().unwrap())
            })
            .collect();
        assert_eq!(coords.len(), 2);
        // Ascending iteration order: iter 1 first (left), iter 2 last (right).
        assert!(coords[0].0 < coords[1].0);
        // Higher score draws higher on the screen (smaller y).
        assert!(coords[0].1 > coords[1].1);
    }

    #[test]
    fn sparkline_averages_roles_per_iteration() {
        let scores = vec![
            json!({"iteration": 1, "score": 0.2}),
            json!({"iteration": 1, "score": 0.4}),
            json!({"iteration": 2, "score": 1.0}),
        ];
        let pts = sparkline(&scores, 100, 10).unwrap();
        // iter 1 averages 0.3 = min (t=0 -> y=10), iter 2 is 1.0 = max (y=0).
        assert_eq!(pts, "0,10 99,0");
    }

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
