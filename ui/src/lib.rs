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
    if per_iter.len() < 2 {
        return None;
    }
    let means: Vec<f64> = per_iter
        .values()
        .map(|(sum, n)| sum / f64::from(*n))
        .collect();
    number_sparkline(&means, width, height)
}

/// Failure-mode badge for a run row: the run's `error_kind` slug (e.g.
/// `timeout`, `output`, `engine`) when the run failed and carries a kind;
/// empty otherwise (successful runs, or failures without a classification).
pub fn error_badge(run: &serde_json::Value) -> String {
    let ok = run
        .get("ok")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);
    if ok {
        return String::new();
    }
    run.get("error_kind")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("")
        .to_string()
}

/// Append a `?search=<needle>` param (percent-encoded, form-style) to an
/// API path. An empty/whitespace needle leaves the path unchanged, so a
/// cleared search box drops the param instead of matching nothing.
pub fn with_search_in(path: &str, needle: &str) -> String {
    let needle = needle.trim();
    if needle.is_empty() {
        return path.to_string();
    }
    let sep = if path.contains('?') { "&" } else { "?" };
    format!("{path}{sep}search={}", encode_query_component(needle))
}

/// Percent-encode a string for use inside a URL query parameter value
/// (form-style: unreserved `A-Z a-z 0-9 - _ . ~` pass through, everything
/// else becomes `%XX` over its UTF-8 bytes).
pub fn encode_query_component(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0xf) as usize] as char);
        }
    }
    out
}

/// Format a `POST /api/run` dry-run preview response for the dashboard:
/// a header line ("preview: N iterations, M stages"), one line per stage
/// (role names, parallel groups marked), and any plan warnings. The
/// `{"error": "..."}` shape (config errors) and missing/invalid shapes are
/// `Err`s with a readable message.
pub fn preview_summary(v: &serde_json::Value) -> Result<String, String> {
    if let Some(e) = v.get("error").and_then(serde_json::Value::as_str) {
        return Err(e.to_string());
    }
    let iterations = v
        .get("iterations")
        .and_then(serde_json::Value::as_u64)
        .ok_or_else(|| "unexpected preview response (no iterations)".to_string())?;
    let plan = v
        .get("plan")
        .ok_or_else(|| "unexpected preview response (no plan)".to_string())?;
    let stages = plan
        .get("stages")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| "unexpected preview response (no stages)".to_string())?;
    let model = plan
        .get("model")
        .and_then(serde_json::Value::as_object)
        .and_then(|m| m.get("model"))
        .and_then(serde_json::Value::as_str);
    let mut lines = vec![match model {
        Some(m) => format!(
            "preview: {iterations} iterations, {} stages (model: {m})",
            stages.len()
        ),
        None => format!("preview: {iterations} iterations, {} stages", stages.len()),
    }];
    for stage in stages {
        let num = stage
            .get("stage")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(0);
        let parallel = stage
            .get("parallel")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let roles = stage
            .get("roles")
            .and_then(serde_json::Value::as_array)
            .ok_or_else(|| format!("unexpected preview response (stage {num} has no roles)"))?;
        let names: Vec<&str> = roles
            .iter()
            .map(|r| {
                r.get("role")
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or("?")
            })
            .collect();
        let suffix = if parallel { " (parallel)" } else { "" };
        lines.push(format!("  {num}. {}{suffix}", names.join(", ")));
    }
    if let Some(warnings) = plan.get("warnings").and_then(serde_json::Value::as_array) {
        for w in warnings {
            let text = cell(w);
            if !text.is_empty() {
                lines.push(format!("warning: {text}"));
            }
        }
    }
    Ok(lines.join("\n"))
}

/// Suggested download filename for an `/api/export` dump: a stable prefix
/// plus the given unix timestamp, so repeated exports never overwrite.
pub fn export_filename(unix_secs: u64) -> String {
    format!("mad-export-{unix_secs}.json")
}

/// Build the `POST /api/db/maintenance` body for a prune dry run:
/// `{"action":"prune","older_than":N,"dry_run":true}`. The backend rejects
/// a prune without `older_than`, so an empty/invalid box is an error here.
pub fn prune_preview_body(older_than: &str) -> Result<String, String> {
    use serde_json::json;
    let n: u32 = older_than
        .trim()
        .parse()
        .map_err(|_| format!("older-than must be a whole number, got `{older_than}`"))?;
    Ok(json!({ "action": "prune", "older_than": n, "dry_run": true }).to_string())
}

/// Format a prune dry-run response for the maintenance panel: the
/// `would_prune` counts as one line. An `{"error": "..."}` shape (or a
/// response without `would_prune`) is an `Err` with the server's text.
pub fn prune_preview_label(v: &serde_json::Value) -> Result<String, String> {
    if let Some(e) = v.get("error").and_then(serde_json::Value::as_str) {
        return Err(e.to_string());
    }
    let wp = v
        .get("would_prune")
        .ok_or_else(|| "unexpected preview response (no would_prune)".to_string())?;
    let count = |key: &str| -> Result<u64, String> {
        wp.get(key)
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| format!("unexpected preview response (no {key} count)"))
    };
    Ok(format!(
        "would prune: {} runs, {} notes, {} scores (dry run — nothing deleted)",
        count("runs")?,
        count("notes")?,
        count("scores")?
    ))
}

/// A validated min/max score filter for the scores listing. Each bound is
/// optional: an empty input box drops that param entirely.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScoreRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

/// Parse the min/max score inputs. Both empty → `Ok(None)` (no filter);
/// an unparseable bound or `min > max` is an `Err` (the range is then not
/// sent at all).
pub fn score_range(min: &str, max: &str) -> Result<Option<ScoreRange>, String> {
    let min = min.trim();
    let max = max.trim();
    if min.is_empty() && max.is_empty() {
        return Ok(None);
    }
    let parse = |s: &str, which: &str| -> Result<f64, String> {
        s.parse::<f64>()
            .map_err(|_| format!("{which} score must be a number, got `{s}`"))
    };
    let lo = if min.is_empty() {
        None
    } else {
        Some(parse(min, "min")?)
    };
    let hi = if max.is_empty() {
        None
    } else {
        Some(parse(max, "max")?)
    };
    if let (Some(a), Some(b)) = (lo, hi) {
        if a > b {
            return Err(format!("min score ({a}) is above max score ({b})"));
        }
    }
    Ok(Some(ScoreRange { min: lo, max: hi }))
}

/// Append `min=`/`max=` query params for a score range (only the bounds
/// that are set); a `None` range leaves the path unchanged.
pub fn with_range_in(path: &str, range: Option<ScoreRange>) -> String {
    let mut path = path.to_string();
    let Some(range) = range else {
        return path;
    };
    for (name, bound) in [("min", range.min), ("max", range.max)] {
        if let Some(v) = bound {
            let sep = if path.contains('?') { "&" } else { "?" };
            path = format!(
                "{path}{sep}{name}={}",
                encode_query_component(&v.to_string())
            );
        }
    }
    path
}

/// Parse the "jump to iteration" input: empty → `Ok(None)` (do nothing),
/// a whole number → `Ok(Some(...))` to ride along as `?iteration=`, and
/// anything else is an `Err` (the jump is not applied).
pub fn jump_param(value: &str) -> Result<Option<String>, String> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(None);
    }
    let n: u64 = v
        .parse()
        .map_err(|_| format!("iteration must be a whole number, got `{value}`"))?;
    Ok(Some(n.to_string()))
}

/// Append an `?iteration=` param (the runs/notes listings jump straight to
/// an iteration instead of paging to it). `None`/empty leaves the path
/// unchanged, so a cleared jump drops the param.
pub fn with_iteration_in(path: &str, iteration: Option<&str>) -> String {
    match iteration.map(str::trim) {
        Some(i) if !i.is_empty() => {
            let sep = if path.contains('?') { "&" } else { "?" };
            format!("{path}{sep}iteration={i}")
        }
        _ => path.to_string(),
    }
}

/// Build a paginated listing path (e.g. `/runs?limit=25&offset=0&total=true`)
/// with the committed search needle and jump-iteration filters applied, so
/// Prev/Next keep both filters.
pub fn list_path(base: &str, search: &str, iteration: Option<&str>) -> String {
    with_iteration_in(&with_search_in(base, search), iteration)
}

/// Human-readable byte size in decimal units: `999 B`, `1.2 KB`, `3 MB`,
/// `1.1 GB` (at most one decimal place above 1 KB, trailing zeros dropped).
pub fn format_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if n < 1000 {
        return format!("{n} B");
    }
    let mut v = n as f64;
    let mut unit = 0;
    while v >= 1000.0 && unit < UNITS.len() - 1 {
        v /= 1000.0;
        unit += 1;
    }
    let s = format!("{v:.1}");
    let s = s.strip_suffix(".0").unwrap_or(&s);
    format!("{s} {}", UNITS[unit])
}

/// One-line db-growth trend summary: first → last size with the signed
/// delta and the sample count. `None` with fewer than two samples (there
/// is no trend yet).
pub fn trend_summary(values: &[u64]) -> Option<String> {
    if values.len() < 2 {
        return None;
    }
    let first = values[0];
    let last = *values.last().unwrap_or(&first);
    let delta = last as i128 - first as i128;
    let (sign, mag): (&str, u64) = if delta >= 0 {
        ("+", delta.unsigned_abs() as u64)
    } else {
        ("-", (-delta) as u64)
    };
    Some(format!(
        "db size: {} → {} ({}{}, {} samples)",
        format_bytes(first),
        format_bytes(last),
        sign,
        format_bytes(mag),
        values.len()
    ))
}

/// Compact text sparkline: each value mapped to a block character
/// (`▁▂▃▄▅▆▇█`) scaled between the min and max; equal values draw in the
/// middle. Empty input → empty string.
pub fn text_sparkline(values: &[f64]) -> String {
    const BLOCKS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    if values.is_empty() {
        return String::new();
    }
    let min = values.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;
    values
        .iter()
        .map(|v| {
            let t = if span > 0.0 { (v - min) / span } else { 0.5 };
            BLOCKS[(t * 7.0).round() as usize]
        })
        .collect()
}

/// Extract a `stage_finished` event's `duration_ms` from an SSE payload;
/// `None` for any other event type (or unparseable payloads). Used to feed
/// the dashboard's per-stage duration sparkline.
pub fn stage_duration_ms(payload: &str) -> Option<f64> {
    let v = serde_json::from_str::<serde_json::Value>(payload).ok()?;
    if v.get("type").and_then(serde_json::Value::as_str) != Some("stage_finished") {
        return None;
    }
    v.get("duration_ms").and_then(serde_json::Value::as_f64)
}

/// Generic sparkline: map `values` (in order) to an SVG polyline `points`
/// string in a `width x height` box, scaled between the min and max.
/// `None` with fewer than two values or a zero-sized box (nothing to draw).
pub fn number_sparkline(values: &[f64], width: u32, height: u32) -> Option<String> {
    if values.len() < 2 || width == 0 || height == 0 {
        return None;
    }
    let min = values.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let span = max - min;
    let n = values.len();
    let pts: Vec<String> = values
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let x = (i as u32 * (width - 1)) / (n as u32 - 1);
            // Equal values draw on the middle line; otherwise scale 0..1.
            let t = if span > 0.0 { (v - min) / span } else { 0.5 };
            let y = height - (t * height as f64) as u32;
            format!("{x},{y}")
        })
        .collect();
    Some(pts.join(" "))
}

/// True when a keydown should toggle the help overlay: the `?` key
/// (Shift+/), ignored while typing in an input/textarea.
pub fn is_help_key(key: &str, in_text_input: bool) -> bool {
    key == "?" && !in_text_input
}

/// The keyboard shortcuts the UI actually implements, as
/// `(key, description)` pairs for the help overlay.
pub fn help_overlay_lines() -> Vec<(&'static str, &'static str)> {
    vec![
        ("?", "show / hide this help overlay"),
        ("Esc", "close the help overlay"),
        ("Enter", "apply a search box or jump-to-iteration input"),
    ]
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
    fn error_badge_shows_failed_runs_kind_only() {
        // Failed run with a classification: badge carries the slug.
        assert_eq!(
            error_badge(&json!({"ok": false, "error_kind": "timeout"})),
            "timeout"
        );
        // Successful run: never badged, even with a stale kind.
        assert_eq!(
            error_badge(&json!({"ok": true, "error_kind": "engine"})),
            ""
        );
        // Failed run without a kind: no badge.
        assert_eq!(error_badge(&json!({"ok": false})), "");
        assert_eq!(error_badge(&json!({"ok": false, "error_kind": null})), "");
    }

    #[test]
    fn search_param_is_appended_and_encoded() {
        assert_eq!(
            with_search_in("/runs?limit=5", "dev 42"),
            "/runs?limit=5&search=dev%2042"
        );
        assert_eq!(with_search_in("/notes", "a/b"), "/notes?search=a%2Fb");
        // Empty/whitespace needles drop the param entirely.
        assert_eq!(with_search_in("/runs", ""), "/runs");
        assert_eq!(with_search_in("/runs", "   "), "/runs");
        // Unreserved characters pass through untouched.
        assert_eq!(encode_query_component("aZ09-_.~"), "aZ09-_.~");
        // Multi-byte UTF-8 encodes per byte.
        assert_eq!(encode_query_component("ä"), "%C3%A4");
    }

    #[test]
    fn preview_summary_formats_iterations_stages_and_warnings() {
        let v = json!({
            "dry_run": true,
            "iterations": 3,
            "plan": {
                "model": { "model": "gpt-x" },
                "stages": [
                    { "stage": 1, "parallel": false, "roles": [{ "role": "manager" }] },
                    { "stage": 2, "parallel": true, "roles": [{ "role": "dev" }, { "role": "tester" }] }
                ],
                "warnings": ["[agents] `qa` is not used by any chain stage"]
            }
        });
        assert_eq!(
            preview_summary(&v).unwrap(),
            "preview: 3 iterations, 2 stages (model: gpt-x)\n  \
             1. manager\n  2. dev, tester (parallel)\nwarning: [agents] `qa` is not used by any chain stage"
        );
        // No model in the plan: header without the model suffix.
        let v = json!({ "iterations": 1, "plan": { "stages": [] } });
        assert_eq!(
            preview_summary(&v).unwrap(),
            "preview: 1 iterations, 0 stages"
        );
    }

    #[test]
    fn preview_summary_errors_on_bad_shapes() {
        // Config errors (and any error shape) surface as Err with the text.
        assert_eq!(
            preview_summary(&json!({"error": "bad config"})),
            Err("bad config".into())
        );
        assert!(preview_summary(&json!({"dry_run": true})).is_err());
        assert!(preview_summary(&json!({"iterations": 2})).is_err());
        assert!(preview_summary(&json!({"iterations": 2, "plan": {}})).is_err());
        // A stage without roles is invalid, not a panic.
        let v = json!({
            "iterations": 1,
            "plan": { "stages": [{ "stage": 1, "parallel": false }] }
        });
        assert!(preview_summary(&v).is_err());
    }

    #[test]
    fn export_filename_carries_timestamp() {
        assert_eq!(export_filename(0), "mad-export-0.json");
        assert_eq!(export_filename(1765667160), "mad-export-1765667160.json");
    }

    #[test]
    fn prune_preview_body_requires_a_number() {
        assert_eq!(
            prune_preview_body("12").unwrap(),
            r#"{"action":"prune","dry_run":true,"older_than":12}"#
        );
        assert!(prune_preview_body("").is_err());
        assert!(prune_preview_body("abc").is_err());
        assert!(prune_preview_body("-3").is_err());
    }

    #[test]
    fn prune_preview_label_formats_counts() {
        let v = json!({
            "dry_run": true,
            "would_prune": { "runs": 3, "notes": 2, "scores": 10 }
        });
        assert_eq!(
            prune_preview_label(&v).unwrap(),
            "would prune: 3 runs, 2 notes, 10 scores (dry run — nothing deleted)"
        );
        // Error shape and malformed shapes are errors, never panics.
        assert_eq!(
            prune_preview_label(&json!({"error": "boom"})),
            Err("boom".into())
        );
        assert!(prune_preview_label(&json!({"dry_run": true})).is_err());
        assert!(prune_preview_label(&json!({"would_prune": {"runs": 1}})).is_err());
    }

    #[test]
    fn score_range_parses_and_validates() {
        // Both empty: no filter at all.
        assert_eq!(score_range("", "  ").unwrap(), None);
        // One-sided ranges keep the missing bound open.
        assert_eq!(
            score_range("0.5", "").unwrap(),
            Some(ScoreRange {
                min: Some(0.5),
                max: None
            })
        );
        assert_eq!(
            score_range("", "1").unwrap(),
            Some(ScoreRange {
                min: None,
                max: Some(1.0)
            })
        );
        assert_eq!(
            score_range("0.2", "0.8").unwrap(),
            Some(ScoreRange {
                min: Some(0.2),
                max: Some(0.8)
            })
        );
        // Invalid numbers and inverted ranges are errors (never sent).
        assert!(score_range("abc", "").is_err());
        assert!(score_range("", "x").is_err());
        assert!(score_range("0.9", "0.1").is_err());
    }

    #[test]
    fn score_range_params_are_appended() {
        let r = Some(ScoreRange {
            min: Some(0.5),
            max: Some(1.0),
        });
        assert_eq!(
            with_range_in("/scores?limit=25", r),
            "/scores?limit=25&min=0.5&max=1"
        );
        assert_eq!(
            with_range_in(
                "/scores",
                Some(ScoreRange {
                    min: Some(2.0),
                    max: None
                })
            ),
            "/scores?min=2"
        );
        // A cleared range drops the params entirely.
        assert_eq!(with_range_in("/scores", None), "/scores");
    }

    #[test]
    fn jump_param_validates_and_drops_empty() {
        assert_eq!(jump_param("").unwrap(), None);
        assert_eq!(jump_param("   ").unwrap(), None);
        assert_eq!(jump_param("7").unwrap().as_deref(), Some("7"));
        assert_eq!(jump_param(" 42 ").unwrap().as_deref(), Some("42"));
        assert!(jump_param("abc").is_err());
        assert!(jump_param("-1").is_err());
        assert!(jump_param("1.5").is_err());
    }

    #[test]
    fn iteration_param_is_appended_only_when_set() {
        assert_eq!(
            with_iteration_in("/runs?limit=25", Some("3")),
            "/runs?limit=25&iteration=3"
        );
        assert_eq!(with_iteration_in("/runs", None), "/runs");
        assert_eq!(with_iteration_in("/notes", Some("")), "/notes");
    }

    #[test]
    fn list_path_combines_search_and_iteration() {
        assert_eq!(
            list_path("/runs?limit=25&offset=0", "dev 42", Some("3")),
            "/runs?limit=25&offset=0&search=dev%2042&iteration=3"
        );
        assert_eq!(list_path("/notes?limit=25", "", None), "/notes?limit=25");
        assert_eq!(
            list_path("/notes", "hi", Some("9")),
            "/notes?search=hi&iteration=9"
        );
    }

    #[test]
    fn format_bytes_uses_decimal_units() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1000), "1 KB");
        assert_eq!(format_bytes(1234), "1.2 KB");
        assert_eq!(format_bytes(1_234_567), "1.2 MB");
        assert_eq!(format_bytes(1_500_000_000), "1.5 GB");
    }

    #[test]
    fn trend_summary_needs_two_samples() {
        assert_eq!(trend_summary(&[]), None);
        assert_eq!(trend_summary(&[1234]), None);
        assert_eq!(
            trend_summary(&[1_200_000, 1_208_000]),
            Some("db size: 1.2 MB → 1.2 MB (+8 KB, 2 samples)".to_string())
        );
        // Shrinking db reports a signed negative delta.
        assert_eq!(
            trend_summary(&[2_000_000, 1_000_000]),
            Some("db size: 2 MB → 1 MB (-1 MB, 2 samples)".to_string())
        );
    }

    #[test]
    fn text_sparkline_maps_range_to_blocks() {
        assert_eq!(text_sparkline(&[]), "");
        // Equal values: middle blocks.
        assert_eq!(text_sparkline(&[5.0, 5.0]), "▅▅");
        // Ascending range spans the full block ramp.
        assert_eq!(text_sparkline(&[0.0, 0.5, 1.0]), "▁▅█");
    }

    #[test]
    fn stage_duration_only_from_finished_events() {
        assert_eq!(
            stage_duration_ms(r#"{"type":"stage_finished","duration_ms":123}"#),
            Some(123.0)
        );
        // Other event types (and junk) yield nothing.
        assert_eq!(stage_duration_ms(r#"{"type":"stage_started"}"#), None);
        assert_eq!(
            stage_duration_ms(r#"{"type":"iteration_started","iteration":1}"#),
            None
        );
        assert_eq!(stage_duration_ms("not json"), None);
    }

    #[test]
    fn number_sparkline_needs_two_points_and_a_box() {
        assert!(number_sparkline(&[], 100, 30).is_none());
        assert!(number_sparkline(&[1.0], 100, 30).is_none());
        assert!(number_sparkline(&[1.0, 2.0], 0, 30).is_none());
        assert!(number_sparkline(&[1.0, 2.0], 100, 0).is_none());
        // Two values: left edge is the min (bottom), right edge the max (top).
        assert_eq!(number_sparkline(&[0.0, 1.0], 100, 10).unwrap(), "0,10 99,0");
        // Equal values draw on the middle line.
        assert_eq!(
            number_sparkline(&[2.0; 3], 100, 10).unwrap(),
            "0,5 49,5 99,5"
        );
    }

    #[test]
    fn help_key_ignores_typing_context() {
        assert!(is_help_key("?", false));
        assert!(!is_help_key("?", true));
        assert!(!is_help_key("/", false));
        assert!(!is_help_key("Escape", false));
    }

    #[test]
    fn help_overlay_lists_real_shortcuts() {
        let lines = help_overlay_lines();
        assert!(lines.iter().any(|(k, _)| *k == "?"));
        assert!(lines.iter().any(|(k, _)| *k == "Esc"));
        assert!(!lines.is_empty());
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
