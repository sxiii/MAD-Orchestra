//! MAD-Orchestra control center — a client-side Leptos app served by the
//! same daemon as the API. Dark theme, zero external assets: the stylesheet
//! lives in this file, and every screen talks to the `/api` + read-only
//! endpoints of `mad-orchestra serve`.

use leptos::prelude::*;
use mad_ui::{
    bench_line, cell, error_badge, event_label, export_filename, help_overlay_lines, is_help_key,
    jump_param, list_path, number_sparkline, page_label, preview_summary, prune_preview_body,
    prune_preview_label, run_options_json, score_range, sparkline, stage_duration_ms,
    text_sparkline, trend_summary, with_range_in, with_token_in, ScoreRange,
};
use serde_json::{json, Value};
use wasm_bindgen::{closure::Closure, JsCast, JsValue};
use wasm_bindgen_futures::{spawn_local, JsFuture};

// ---------------------------------------------------------------------------
// API helpers
// ---------------------------------------------------------------------------

fn window() -> web_sys::Window {
    web_sys::window().expect("no global window")
}

/// The `?token=` from the page URL (when the API is token-gated), reused
/// for fetches and the SSE stream.
fn token() -> Option<String> {
    static TOKEN: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    TOKEN
        .get_or_init(|| {
            window()
                .location()
                .search()
                .ok()
                .and_then(|q| web_sys::UrlSearchParams::new_with_str(&q).ok())
                .and_then(|p| p.get("token"))
                .filter(|t| !t.is_empty())
        })
        .clone()
}

/// Append the token as a query param (EventSource cannot set headers).
fn with_token(path: &str) -> String {
    with_token_in(path, token().as_deref())
}

/// JSON API call; `Err` carries the server's error text (or the status).
async fn api(method: &str, path: &str, body: Option<&str>) -> Result<Value, String> {
    let text = api_raw(method, path, body).await?;
    serde_json::from_str(&text).map_err(|e| format!("bad JSON from {path}: {e}"))
}

/// Raw-text API call (used by the config editor, which speaks plain text).
async fn api_raw(method: &str, path: &str, body: Option<&str>) -> Result<String, String> {
    let init = web_sys::RequestInit::new();
    init.set_method(method);
    let headers = web_sys::Headers::new().map_err(|e| format!("{e:?}"))?;
    headers
        .set("content-type", "application/json")
        .map_err(|e| format!("{e:?}"))?;
    init.set_headers(&headers);
    if let Some(body) = body {
        init.set_body(&wasm_bindgen::JsValue::from_str(body));
    }
    let req = web_sys::Request::new_with_str_and_init(&with_token(path), &init)
        .map_err(|e| format!("{e:?}"))?;
    let resp = JsFuture::from(window().fetch_with_request(&req))
        .await
        .map_err(|e| format!("{e:?}"))?;
    let resp: web_sys::Response = resp.dyn_into().map_err(|_| "bad response".to_string())?;
    let status = resp.status();
    let text = JsFuture::from(resp.text().map_err(|e| format!("{e:?}"))?)
        .await
        .map_err(|e| format!("{e:?}"))?
        .as_string()
        .unwrap_or_default();
    if !(200..300).contains(&status) {
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
            .unwrap_or(text);
        return Err(msg);
    }
    Ok(text)
}

/// Save `text` as a browser download named `filename`: a JSON Blob behind an
/// object URL, triggered by a synthetic anchor click (the export dump can be
/// large, so no data: URLs). The object URL is revoked a second later, once
/// the download has committed.
fn download_text(filename: &str, text: &str) -> Result<(), String> {
    let window = window();
    let document = window.document().ok_or("no document")?;
    let parts = js_sys::Array::new();
    parts.push(&JsValue::from_str(text));
    let opts = web_sys::BlobPropertyBag::new();
    opts.set_type("application/json");
    let blob = web_sys::Blob::new_with_str_sequence_and_options(parts.as_ref(), &opts)
        .map_err(|e| format!("{e:?}"))?;
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(|e| format!("{e:?}"))?;
    let anchor = document
        .create_element("a")
        .map_err(|e| format!("{e:?}"))?
        .dyn_into::<web_sys::HtmlAnchorElement>()
        .map_err(|_| "could not create download anchor".to_string())?;
    anchor.set_href(&url);
    anchor.set_download(filename);
    anchor.click();
    let revoke_url = url.clone();
    let cb = Closure::once(move || {
        let _ = web_sys::Url::revoke_object_url(&revoke_url);
    });
    let _ = window
        .set_timeout_with_callback_and_timeout_and_arguments_0(cb.as_ref().unchecked_ref(), 1_000);
    cb.forget();
    Ok(())
}

// ---------------------------------------------------------------------------
// App shell
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Dashboard,
    Config,
    Agents,
    Data,
    Maintenance,
}

const STYLE: &str = "\
:root{--bg:#0b0e14;--panel:#11151d;--line:#1f2733;--text:#d7dde8;--dim:#8b949e;
--accent:#1f6feb;--ok:#3fb950;--fail:#f85149;--warn:#d29922}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);
font:14px/1.55 system-ui,-apple-system,'Segoe UI',sans-serif}
h1{font-size:1.1rem;margin:0}
h2{font-size:.95rem;margin:0 0 .8rem;color:var(--dim);text-transform:uppercase;
letter-spacing:.08em}
.app{display:grid;grid-template-columns:210px 1fr;min-height:100vh}
.side{background:var(--panel);border-right:1px solid var(--line);padding:1.2rem 1rem;
display:flex;flex-direction:column;gap:.4rem}
.side .brand{font-weight:700;margin-bottom:1rem}
.side .brand small{display:block;color:var(--dim);font-weight:400}
.main{padding:1.5rem 2rem;max-width:70rem}
nav button{display:block;width:100%;text-align:left;background:none;border:none;
color:var(--text);padding:.5rem .7rem;border-radius:8px;cursor:pointer;
font:inherit;margin-bottom:.2rem}
nav button:hover{background:#1c2430}
nav button.active{background:var(--accent);color:#fff}
.panel{background:var(--panel);border:1px solid var(--line);border-radius:12px;
padding:1.1rem 1.3rem;margin-bottom:1.2rem}
button.act{background:var(--accent);border:none;color:#fff;padding:.45rem 1rem;
border-radius:8px;cursor:pointer;font:inherit;margin-right:.5rem}
button.act:hover{filter:brightness(1.15)}
button.danger{background:#6e1214}
button.ghost{background:none;border:1px solid var(--line);color:var(--text)}
table{width:100%;border-collapse:collapse}
th,td{text-align:left;padding:.3rem .6rem;border-bottom:1px solid var(--line);
font-size:.85rem;vertical-align:top}
th{color:var(--dim);font-weight:600}
td.mono{font-family:ui-monospace,monospace}
.ok{color:var(--ok)}.fail{color:var(--fail);font-weight:600}
.dim{color:var(--dim)}
.msg{margin-top:.7rem;color:var(--warn);white-space:pre-wrap}
textarea,input{width:100%;background:#0d1117;color:var(--text);
border:1px solid var(--line);border-radius:8px;padding:.55rem;font:inherit}
textarea{font-family:ui-monospace,monospace;min-height:16rem;resize:vertical}
.row{display:flex;gap:.6rem;align-items:center;margin-bottom:.6rem}
.row input{max-width:14rem}
.grid{display:grid;grid-template-columns:220px 1fr;gap:1.2rem}
.pill{display:inline-block;padding:.1rem .55rem;border-radius:99px;
border:1px solid var(--line);font-size:.75rem;margin-right:.4rem;cursor:pointer}
.pill.sel{border-color:var(--accent);color:var(--accent)}
.kind-badge{display:inline-block;margin-left:.35rem;padding:0 .4rem;border-radius:99px;
border:1px solid var(--warn);color:var(--warn);font-size:.7rem;font-weight:400}
.help-overlay{position:fixed;inset:0;background:rgba(0,0,0,.55);display:flex;
align-items:center;justify-content:center;z-index:10}
.help-card{background:var(--panel);border:1px solid var(--line);border-radius:12px;
padding:1.2rem 1.5rem;min-width:22rem;max-width:28rem}
.kbd{display:inline-block;min-width:2.4rem;text-align:center;border:1px solid var(--line);
border-bottom-width:2px;border-radius:6px;padding:.05rem .45rem;background:#0d1117;
font-family:ui-monospace,monospace;font-size:.8rem}
";

#[component]
fn App() -> impl IntoView {
    let (view, set_view) = signal(View::Dashboard);
    // Help overlay: `?` (Shift+/) toggles it unless typing in a field, Esc
    // closes it. One global keydown listener for the whole app.
    let (help_open, set_help_open) = signal(false);
    {
        let cb = Closure::wrap(Box::new(move |ev: web_sys::KeyboardEvent| {
            let key = ev.key();
            let tag = ev.target().and_then(|t| {
                t.dyn_ref::<web_sys::Element>()
                    .map(|e| e.tag_name().to_ascii_lowercase())
            });
            let in_text_input = matches!(tag.as_deref(), Some("input") | Some("textarea"));
            if is_help_key(&key, in_text_input) {
                ev.prevent_default();
                set_help_open.update(|v| *v = !*v);
            } else if key == "Escape" {
                set_help_open.set(false);
            }
        }) as Box<dyn FnMut(web_sys::KeyboardEvent)>);
        if let Some(w) = web_sys::window() {
            let _ = w.add_event_listener_with_callback("keydown", cb.as_ref().unchecked_ref());
        }
        cb.forget();
    }
    let nav = |v: View, label: &'static str| {
        let (view, set_view) = (view, set_view);
        view! {
            <button
                class=move || if view.get() == v { "active" } else { "" }
                on:click=move |_| set_view.set(v)
            >
                {label}
            </button>
        }
    };
    view! {
        <>
            <style>{STYLE}</style>
            <div class="app">
                <div class="side">
                    <div class="brand">
                        "MAD-Orchestra" <small>"control center"</small>
                    </div>
                    <nav>
                        {nav(View::Dashboard, "Dashboard")}
                        {nav(View::Config, "Pipeline / config")}
                        {nav(View::Agents, "Agents")}
                        {nav(View::Data, "Runs / notes / scores")}
                        {nav(View::Maintenance, "Maintenance")}
                    </nav>
                </div>
                <div class="main">
                    {move || match view.get() {
                        View::Dashboard => view! { <Dashboard /> }.into_any(),
                        View::Config => view! { <ConfigEditor /> }.into_any(),
                        View::Agents => view! { <Agents /> }.into_any(),
                        View::Data => view! { <Data /> }.into_any(),
                        View::Maintenance => view! { <Maintenance /> }.into_any(),
                    }}
                </div>
            </div>
            {move || view! {
                <Show when=move || help_open.get()>
                    <div class="help-overlay" on:click=move |_| set_help_open.set(false)>
                        <div class="help-card" on:click=move |ev| ev.stop_propagation()>
                            <h2>"Keyboard shortcuts"</h2>
                            <For
                                each=move || help_overlay_lines()
                                key=|(k, _)| k.to_string()
                                children=move |(k, desc)| view! {
                                    <div class="row" style="margin-bottom:.35rem">
                                        <span class="kbd">{k}</span>
                                        <span class="dim">{desc}</span>
                                    </div>
                                }
                            />
                            <div class="dim" style="margin-top:.6rem;font-size:.75rem">
                                "Esc or click outside to close"
                            </div>
                        </div>
                    </div>
                </Show>
            }}
        </>
    }
}

// ---------------------------------------------------------------------------
// Dashboard: run control + live SSE + recent runs
// ---------------------------------------------------------------------------

/// True when a run status JSON reports an active run.
fn is_running(v: &Value) -> bool {
    v.get("running").and_then(Value::as_bool).unwrap_or(false)
}

#[component]
fn Dashboard() -> impl IntoView {
    let (status, set_status) = signal(Value::Null);
    let (runs, set_runs) = signal(Vec::<Value>::new());
    let (msg, set_msg) = signal(String::new());
    // Run options for the start dialog (all optional).
    let (max_iter, set_max_iter) = signal(String::new());
    let (stop_err, set_stop_err) = signal(false);
    let (base_url, set_base_url) = signal(String::new());

    let refresh = move || {
        let (set_status, set_runs) = (set_status, set_runs);
        spawn_local(async move {
            if let Ok(v) = api("GET", "/api/run", None).await {
                set_status.set(v);
            }
            if let Ok(v) = api("GET", "/runs?limit=15", None).await {
                if let Some(arr) = v.get("runs").and_then(|r| r.as_array()) {
                    set_runs.set(arr.clone());
                }
            }
        });
    };
    refresh();

    // Live updates: pipeline events stream in and land in the live log;
    // `done` refreshes once more and closes the stream. The stream is
    // reconnectable so runs started later (e.g. from this dialog) still
    // stream live.
    let (log, set_log) = signal(Vec::<String>::new());
    let push_log = {
        let set_log = set_log;
        move |line: String| {
            set_log.update(|v| {
                v.push(line);
                if v.len() > 8 {
                    v.remove(0);
                }
            });
        }
    };
    // Per-stage durations from `stage_finished` SSE events (last ~20),
    // rendered as a sparkline under the live log.
    let (durations, set_durations) = signal(Vec::<f64>::new());
    let push_duration = {
        let set_durations = set_durations;
        move |ms: f64| {
            set_durations.update(|v| {
                v.push(ms);
                if v.len() > 20 {
                    v.remove(0);
                }
            });
        }
    };
    let es_holder: std::rc::Rc<std::cell::RefCell<Option<std::rc::Rc<web_sys::EventSource>>>> =
        std::rc::Rc::default();
    // Last SSE sequence id seen, sent back as ?last_id= on reconnect so the
    // server replays anything missed while disconnected.
    let last_event_id: std::rc::Rc<std::cell::RefCell<String>> = std::rc::Rc::default();
    let connect_sse: std::rc::Rc<dyn Fn()> = {
        let (refresh, push_log, push_duration, es_holder, last_event_id) = (
            refresh,
            push_log,
            push_duration,
            es_holder.clone(),
            last_event_id.clone(),
        );
        std::rc::Rc::new(move || {
            // Close a previous connection before opening a new one.
            if let Some(old) = es_holder.borrow_mut().take() {
                old.close();
            }
            let mut url = with_token("/api/run/events");
            let seen = last_event_id.borrow();
            if !seen.is_empty() {
                url = if url.contains('?') {
                    format!("{url}&last_id={seen}")
                } else {
                    format!("{url}?last_id={seen}")
                };
            }
            drop(seen);
            let Ok(es) = web_sys::EventSource::new(&url) else {
                return;
            };
            let es_rc = std::rc::Rc::new(es);
            *es_holder.borrow_mut() = Some(es_rc.clone());
            for ev in ["iteration", "stage"] {
                let last_event_id = last_event_id.clone();
                let cb = Closure::wrap(Box::new(move |m: web_sys::MessageEvent| {
                    // Remember the sequence id for replay on reconnect.
                    *last_event_id.borrow_mut() = m.last_event_id();
                    if let Some(data) = m.data().as_string() {
                        // Feed the per-stage duration sparkline.
                        if let Some(ms) = stage_duration_ms(&data) {
                            push_duration(ms);
                        }
                        push_log(event_label(&data));
                    }
                }) as Box<dyn FnMut(web_sys::MessageEvent)>);
                let _ = es_rc.add_event_listener_with_callback(ev, cb.as_ref().unchecked_ref());
                cb.forget();
            }
            let es_for_done = es_rc.clone();
            let cb = Closure::wrap(Box::new(move |_: web_sys::MessageEvent| {
                refresh();
                es_for_done.close();
            }) as Box<dyn FnMut(web_sys::MessageEvent)>);
            let _ = es_rc.add_event_listener_with_callback("done", cb.as_ref().unchecked_ref());
            cb.forget();
        })
    };
    connect_sse();

    let start = move || {
        let (set_msg, max_iter, stop_err, base_url, refresh) =
            (set_msg, max_iter, stop_err, base_url, refresh);
        let opts = match run_options_json(&max_iter.get(), stop_err.get(), &base_url.get()) {
            Ok(o) => o,
            Err(e) => {
                set_msg.set(e);
                return;
            }
        };
        set_msg.set(String::new());
        // Clone the Rc here (not a move) so `start` stays callable (Fn).
        let connect = connect_sse.clone();
        spawn_local(async move {
            match api("POST", "/api/run", Some(&opts.to_string())).await {
                Ok(_) => {
                    set_msg.set("run started".into());
                    // Re-open the event stream so this run streams live.
                    connect();
                }
                Err(e) => set_msg.set(format!("start failed: {e}")),
            }
            refresh();
        });
    };
    let start: std::rc::Rc<dyn Fn()> = std::rc::Rc::new(start);
    // Dry-run preview: same options as Start plus `"dry_run": true`; the
    // resolved plan is rendered as a summary, nothing is started.
    let (plan_preview, set_plan_preview) = signal(Option::<String>::None);
    let preview_run = {
        let (set_msg, set_plan_preview, max_iter, stop_err, base_url) =
            (set_msg, set_plan_preview, max_iter, stop_err, base_url);
        move || {
            let opts = match run_options_json(&max_iter.get(), stop_err.get(), &base_url.get()) {
                Ok(mut o) => {
                    o.as_object_mut()
                        .expect("run_options_json returns an object")
                        .insert("dry_run".into(), json!(true));
                    o
                }
                Err(e) => {
                    set_msg.set(e);
                    return;
                }
            };
            let (set_msg, set_plan_preview) = (set_msg, set_plan_preview);
            set_msg.set(String::new());
            spawn_local(async move {
                match api("POST", "/api/run", Some(&opts.to_string())).await {
                    Ok(v) => match preview_summary(&v) {
                        Ok(summary) => set_plan_preview.set(Some(summary)),
                        Err(e) => set_msg.set(format!("preview failed: {e}")),
                    },
                    Err(e) => set_msg.set(format!("preview failed: {e}")),
                }
            });
        }
    };
    let stop = move || {
        let set_msg = set_msg;
        let refresh = refresh;
        spawn_local(async move {
            match api("POST", "/api/run/stop", None).await {
                Ok(_) => set_msg.set("stop requested — finishing current stage".into()),
                Err(e) => set_msg.set(format!("stop failed: {e}")),
            }
            refresh();
        });
    };

    view! {
        <>
            <h2>"Dashboard"</h2>
            <div class="dim" style="font-size:.72rem;margin:-.7rem 0 .8rem">
                "press ? for keyboard shortcuts"
            </div>
            <div class="panel">
                <div class="row">
                    {move || {
                        let s = status.get();
                        let running = is_running(&s);
                        view! {
                            <span class=if running { "ok" } else { "dim" }>
                                {if running { "● running" } else { "○ idle" }}
                            </span>
                            <span class="dim">
                                {format!("iterations: {}", s.get("iterations").and_then(Value::as_u64).unwrap_or(0))}
                            </span>
                        }
                    }}
                </div>
                <div class="row">
                    <input
                        prop:value=max_iter
                        on:input=move |ev| set_max_iter.set(event_target_value(&ev))
                        placeholder="max iterations"
                        style="max-width:9rem"
                    />
                    <label class="dim" style="display:flex;gap:.4rem;align-items:center">
                        <input
                            type="checkbox"
                            prop:checked=stop_err
                            on:change=move |ev| set_stop_err.set(event_target_checked(&ev))
                        />
                        "stop on error"
                    </label>
                    <input
                        prop:value=base_url
                        on:input=move |ev| set_base_url.set(event_target_value(&ev))
                        placeholder="base_url override"
                    />
                    <button class="act" on:click=move |_| preview_run()>
                        "Preview"
                    </button>
                    <button class="act" on:click=move |_| start() disabled=move || is_running(&status.get())>
                        "Start run"
                    </button>
                    <button class="act danger" on:click=move |_| stop() disabled=move || !is_running(&status.get())>
                        "Stop (graceful)"
                    </button>
                </div>
                {move || {
                    let s = status.get();
                    match (s.get("summary"), s.get("error").and_then(Value::as_str)) {
                        (Some(sum), _) => {
                            let benches: Vec<String> = sum
                                .get("benchmarks")
                                .and_then(Value::as_array)
                                .map(|arr| arr.iter().map(bench_line).collect())
                                .unwrap_or_default();
                            view! {
                                <>
                                    <div class="dim mono">
                                        {format!("last run: {} iterations, {} ok, {} failed, {} skipped",
                                            sum.get("iterations_run").and_then(Value::as_u64).unwrap_or(0),
                                            sum.get("stages_ok").and_then(Value::as_u64).unwrap_or(0),
                                            sum.get("stages_failed").and_then(Value::as_u64).unwrap_or(0),
                                            sum.get("stages_skipped").and_then(Value::as_u64).unwrap_or(0))}
                                    </div>
                                    <For
                                        each=move || benches.clone()
                                        key=|b| b.clone()
                                        children=move |b| view! { <div class="dim mono">{b}</div> }
                                    />
                                </>
                            }
                            .into_any()
                        }
                        (None, Some(err)) => view! { <div class="fail">{err}</div> }.into_any(),
                        _ => view! { <span /> }.into_any(),
                    }
                }}
                {move || view! { <div class="msg">{msg.get()}</div> }}
                {move || match plan_preview.get() {
                    Some(text) => view! {
                        <details class="mono dim" open=true style="margin-top:.5rem">
                            <summary style="cursor:pointer">
                                "run preview (dry run — nothing started)"
                            </summary>
                            <pre style="white-space:pre-wrap;margin:.4rem 0 0">{text}</pre>
                        </details>
                    }
                    .into_any(),
                    None => view! { <span /> }.into_any(),
                }}
                {move || view! {
                    <div class="mono dim" style="margin-top:.5rem">
                        <For
                            each=move || log.get()
                            key=|l| l.clone()
                            children=move |l| view! { <div>{l}</div> }
                        />
                    </div>
                }}
                {move || {
                    let ds = durations.get();
                    match number_sparkline(&ds, 300, 40) {
                        Some(points) => view! {
                            <div style="margin-top:.6rem">
                                <div class="dim" style="font-size:.72rem">
                                    {format!("stage durations, last {} stages", ds.len())}
                                </div>
                                <svg width="300" height="40" style="display:block">
                                    <polyline points=points fill="none" stroke="#d29922" stroke-width="2" />
                                </svg>
                            </div>
                        }
                        .into_any(),
                        None => view! { <span /> }.into_any(),
                    }
                }}
            </div>
            <div class="panel">
                <h2>"Recent runs"</h2>
                <table>
                    <tr><th>id</th><th>iter</th><th>role</th><th>status</th><th>summary / error</th></tr>
                    <For
                        each=move || runs.get()
                        key=|r| r.get("id").and_then(Value::as_i64).unwrap_or_default()
                        children=move |r| {
                            let ok = r.get("ok").and_then(Value::as_bool).unwrap_or(false);
                            let text = r
                                .get("error")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| cell(r.get("summary").unwrap_or(&Value::Null)));
                            view! {
                                <tr>
                                    <td class="mono">{cell(r.get("id").unwrap_or(&Value::Null))}</td>
                                    <td class="mono">{cell(r.get("iteration").unwrap_or(&Value::Null))}</td>
                                    <td>{cell(r.get("role").unwrap_or(&Value::Null))}</td>
                                    <td class=if ok { "ok" } else { "fail" }>
                                        {if ok { "ok" } else { "FAIL" }}
                                    </td>
                                    <td class="mono">{text}</td>
                                </tr>
                            }
                        }
                    />
                </table>
            </div>
        </>
    }
}

// ---------------------------------------------------------------------------
// Config editor
// ---------------------------------------------------------------------------

#[component]
fn ConfigEditor() -> impl IntoView {
    let (text, set_text) = signal(String::new());
    let (msg, set_msg) = signal(String::new());

    let load = move || {
        let set_text = set_text;
        spawn_local(async move {
            match api_raw("GET", "/api/config", None).await {
                Ok(t) => set_text.set(t),
                Err(e) => set_msg.set(e),
            }
        });
    };
    load();

    let save = move || {
        let (set_msg, text) = (set_msg, text);
        spawn_local(async move {
            match api("PUT", "/api/config", Some(&text.get())).await {
                Ok(_) => set_msg.set("saved".into()),
                Err(e) => set_msg.set(format!("rejected:\n{e}")),
            }
        });
    };

    view! {
        <>
            <h2>"Pipeline / config"</h2>
            <div class="panel">
                <textarea
                    prop:value=text
                    on:input=move |ev| set_text.set(event_target_value(&ev))
                />
                <div class="row" style="margin-top:.7rem">
                    <button class="act" on:click=move |_| save()>"Save (validated)"</button>
                    <button class="ghost" on:click=move |_| load()>"Reload"</button>
                </div>
                {move || view! { <div class="msg">{msg.get()}</div> }}
            </div>
        </>
    }
}

// ---------------------------------------------------------------------------
// Agents editor
// ---------------------------------------------------------------------------

#[component]
fn Agents() -> impl IntoView {
    let (roles, set_roles) = signal(Vec::<Value>::new());
    let (selected, set_selected) = signal(Option::<String>::None);
    let (desc, set_desc) = signal(String::new());
    let (variant, set_variant) = signal(String::new());
    let (vtext, set_vtext) = signal(String::new());
    let (variants, set_variants) = signal(Vec::<(String, String)>::new());
    let (new_variant, set_new_variant) = signal(String::new());
    let (rename_to, set_rename_to) = signal(String::new());
    let (msg, set_msg) = signal(String::new());

    let load_roles = move || {
        let (selected, set_roles, set_selected) = (selected, set_roles, set_selected);
        spawn_local(async move {
            if let Ok(v) = api("GET", "/api/agents", None).await {
                if let Some(arr) = v.get("roles").and_then(Value::as_array) {
                    set_roles.set(arr.clone());
                    // Keep the selection if the role still exists.
                    let keep = selected.get().filter(|sel| {
                        arr.iter()
                            .any(|r| r.get("name").and_then(Value::as_str) == Some(sel.as_str()))
                    });
                    if keep.is_none() {
                        set_selected.set(
                            arr.first()
                                .and_then(|r| r.get("name").and_then(Value::as_str))
                                .map(str::to_string),
                        );
                    }
                }
            }
        });
    };
    load_roles();

    let load_role = move |name: String| {
        let (set_desc, set_variant, set_vtext, set_variants, set_msg) =
            (set_desc, set_variant, set_vtext, set_variants, set_msg);
        set_msg.set(String::new());
        spawn_local(async move {
            match api("GET", &format!("/api/agents/{name}"), None).await {
                Ok(v) => {
                    set_desc.set(cell(v.get("description").unwrap_or(&Value::Null)));
                    let mut vs: Vec<(String, String)> = v
                        .get("variants")
                        .and_then(Value::as_object)
                        .map(|obj| obj.iter().map(|(k, val)| (k.clone(), cell(val))).collect())
                        .unwrap_or_default();
                    vs.sort();
                    if let Some((first, content)) = vs.first() {
                        set_variant.set(first.clone());
                        set_vtext.set(content.clone());
                    } else {
                        set_variant.set(String::new());
                        set_vtext.set(String::new());
                    }
                    set_variants.set(vs);
                }
                Err(e) => set_msg.set(e),
            }
        });
    };

    // PUT a body for the selected role, then reload it.
    let put_role = move |body: Value| {
        let (selected, set_msg, load_role) = (selected, set_msg, load_role);
        let Some(role) = selected.get() else { return };
        spawn_local(async move {
            match api(
                "PUT",
                &format!("/api/agents/{role}"),
                Some(&body.to_string()),
            )
            .await
            {
                Ok(_) => {
                    set_msg.set("saved".into());
                    load_role(role);
                }
                Err(e) => set_msg.set(format!("failed: {e}")),
            }
        });
    };

    let save = move || {
        let (desc, variant, vtext) = (desc, variant, vtext);
        if variant.get().is_empty() {
            set_msg.set("no variant selected — create one first".into());
            return;
        }
        put_role(json!({
            "description": desc.get(),
            "set_variants": { variant.get(): vtext.get() },
        }));
    };
    let create_variant = move || {
        let (new_variant, vtext, set_new_variant) = (new_variant, vtext, set_new_variant);
        let name = new_variant.get();
        if name.is_empty() {
            set_msg.set("enter a variant name first".into());
            return;
        }
        put_role(json!({ "set_variants": { name: vtext.get() } }));
        set_new_variant.set(String::new());
    };
    let rename_variant = move || {
        let (variant, rename_to, vtext, set_rename_to) = (variant, rename_to, vtext, set_rename_to);
        let (old, new) = (variant.get(), rename_to.get());
        if new.is_empty() || new == old {
            set_msg.set("enter a different variant name".into());
            return;
        }
        put_role(json!({
            "set_variants": { new: vtext.get() },
            "delete_variants": [old],
        }));
        set_rename_to.set(String::new());
    };
    let delete_variant = move || {
        let (variant, set_variant, set_vtext) = (variant, set_variant, set_vtext);
        let old = variant.get();
        if old.is_empty() {
            set_msg.set("no variant selected".into());
            return;
        }
        put_role(json!({ "delete_variants": [old] }));
        set_variant.set(String::new());
        set_vtext.set(String::new());
    };
    let delete_role = move || {
        let (selected, set_msg) = (selected, set_msg);
        let Some(role) = selected.get() else { return };
        spawn_local(async move {
            match api("DELETE", &format!("/api/agents/{role}"), None).await {
                Ok(_) => set_msg.set(format!("deleted {role}")),
                Err(e) => set_msg.set(format!("failed: {e}")),
            }
        });
    };

    // Select a variant pill: load its content into the editor.
    let select_variant = {
        let (variants, set_variant, set_vtext) = (variants, set_variant, set_vtext);
        move |name: String| {
            set_variant.set(name.clone());
            if let Some((_, content)) = variants.get().into_iter().find(|(n, _)| *n == name) {
                set_vtext.set(content.clone());
            }
        }
    };

    view! {
        <>
            <h2>"Agents"</h2>
            <div class="grid">
                <div class="panel">
                    <h2>"Roles"</h2>
                    <For
                        each=move || roles.get()
                        key=|r| cell(r.get("name").unwrap_or(&Value::Null))
                        children=move |r| {
                            let name = cell(r.get("name").unwrap_or(&Value::Null));
                            let (selected, set_selected, load_role) =
                                (selected, set_selected, load_role);
                            let click_name = name.clone();
                            let class_name = name.clone();
                            view! {
                                <div
                                    class=move || {
                                        if selected.get().as_deref() == Some(class_name.as_str()) {
                                            "pill sel"
                                        } else {
                                            "pill"
                                        }
                                    }
                                    on:click=move |_| {
                                        set_selected.set(Some(click_name.clone()));
                                        load_role(click_name.clone());
                                    }
                                >
                                    {name}
                                </div>
                            }
                        }
                    />
                </div>
                <div class="panel">
                    <h2>"Editor"</h2>
                    <div class="row">
                        <input
                            prop:value=new_variant
                            on:input=move |ev| set_new_variant.set(event_target_value(&ev))
                            placeholder="new variant name"
                        />
                        <button class="ghost" on:click=move |_| create_variant()>
                            "+ new variant"
                        </button>
                        <input
                            prop:value=rename_to
                            on:input=move |ev| set_rename_to.set(event_target_value(&ev))
                            placeholder="rename to"
                        />
                        <button class="ghost" on:click=move |_| rename_variant()>"Rename →"</button>
                        <button class="ghost" on:click=move |_| delete_variant()>"Delete variant"</button>
                    </div>
                    <div class="row">
                        <For
                            each=move || variants.get()
                            key=|(n, _)| n.clone()
                            children=move |(n, _)| {
                                let (select_variant, variant) = (select_variant, variant);
                                let click_name = n.clone();
                                let class_name = n.clone();
                                let label = n;
                                view! {
                                    <span
                                        class=move || {
                                            if variant.get() == class_name { "pill sel" } else { "pill" }
                                        }
                                        on:click=move |_| select_variant(click_name.clone())
                                    >
                                        {label}
                                    </span>
                                }
                            }
                        />
                    </div>
                    <textarea
                        prop:value=desc
                        on:input=move |ev| set_desc.set(event_target_value(&ev))
                        placeholder="AGENT.md content"
                    />
                    <div class="dim" style="margin:.5rem 0 .2rem">"selected variant"</div>
                    <textarea
                        prop:value=vtext
                        on:input=move |ev| set_vtext.set(event_target_value(&ev))
                        placeholder="variant content (the selected one)"
                        style="min-height:8rem"
                    />
                    <div class="row" style="margin-top:.7rem">
                        <button class="act" on:click=move |_| save()>"Save AGENT.md + variant"</button>
                        <button class="act danger" on:click=move |_| delete_role()>"Delete role"</button>
                    </div>
                    {move || view! { <div class="msg">{msg.get()}</div> }}
                </div>
            </div>
        </>
    }
}

// ---------------------------------------------------------------------------
// Data browser (paginated runs + notes, /export dump with score trend)
// ---------------------------------------------------------------------------

/// Rows per page in the data browser.
const PAGE_SIZE: usize = 25;

#[component]
fn Data() -> impl IntoView {
    let (dump, set_dump) = signal(Value::Null);
    let (runs, set_runs) = signal(Vec::<Value>::new());
    let (runs_offset, set_runs_offset) = signal(0usize);
    let (runs_total, set_runs_total) = signal(0u64);
    let (notes, set_notes) = signal(Vec::<Value>::new());
    let (notes_offset, set_notes_offset) = signal(0usize);
    let (notes_total, set_notes_total) = signal(0u64);
    // Expanded run row (click a row to toggle its full details).
    let (expanded_run, set_expanded_run) = signal(Option::<i64>::None);
    // Search needles: the input draft and the committed query. The committed
    // value rides along on every page load, so Prev/Next keep the needle.
    let (runs_needle, set_runs_needle) = signal(String::new());
    let (runs_search, set_runs_search) = signal(String::new());
    let (notes_needle, set_notes_needle) = signal(String::new());
    let (notes_search, set_notes_search) = signal(String::new());
    // "Jump to iteration" inputs: draft + committed value, which rides along
    // on Prev/Next like the search needles. Empty/invalid jumps do nothing.
    let (runs_jump_needle, set_runs_jump_needle) = signal(String::new());
    let (runs_jump, set_runs_jump) = signal(Option::<String>::None);
    let (runs_jump_msg, set_runs_jump_msg) = signal(String::new());
    let (notes_jump_needle, set_notes_jump_needle) = signal(String::new());
    let (notes_jump, set_notes_jump) = signal(Option::<String>::None);
    let (notes_jump_msg, set_notes_jump_msg) = signal(String::new());
    // Scores listing: min/max range filter + API-driven page of rows.
    let (scores_min_needle, set_scores_min_needle) = signal(String::new());
    let (scores_max_needle, set_scores_max_needle) = signal(String::new());
    let (scores_range, set_scores_range) = signal(Option::<ScoreRange>::None);
    let (scores_rows, set_scores_rows) = signal(Vec::<Value>::new());
    let (scores_offset, set_scores_offset) = signal(0usize);
    // /api/scores has no total count; a full last page means "maybe more".
    let (scores_maybe_more, set_scores_maybe_more) = signal(false);
    let (scores_msg, set_scores_msg) = signal(String::new());
    // Export-dump download status.
    let (export_msg, set_export_msg) = signal(String::new());
    // Manual note composer.
    let (note_to, set_note_to) = signal(String::new());
    let (note_body, set_note_body) = signal(String::new());
    let (note_msg, set_note_msg) = signal(String::new());

    let load_dump = move || {
        let set_dump = set_dump;
        spawn_local(async move {
            if let Ok(v) = api("GET", "/export", None).await {
                set_dump.set(v);
            }
        });
    };
    let load_runs = move |off: usize| {
        let (set_runs, set_runs_total, set_runs_offset, runs_search, runs_jump) = (
            set_runs,
            set_runs_total,
            set_runs_offset,
            runs_search,
            runs_jump,
        );
        spawn_local(async move {
            if let Ok(v) = api(
                "GET",
                &list_path(
                    &format!("/runs?limit={PAGE_SIZE}&offset={off}&total=true"),
                    &runs_search.get(),
                    runs_jump.get().as_deref(),
                ),
                None,
            )
            .await
            {
                if let Some(arr) = v.get("runs").and_then(Value::as_array) {
                    set_runs.set(arr.clone());
                    set_runs_total.set(v.get("total").and_then(Value::as_u64).unwrap_or(0));
                    set_runs_offset.set(off);
                }
            }
        });
    };
    let load_notes = move |off: usize| {
        let (set_notes, set_notes_total, set_notes_offset, notes_search, notes_jump) = (
            set_notes,
            set_notes_total,
            set_notes_offset,
            notes_search,
            notes_jump,
        );
        spawn_local(async move {
            if let Ok(v) = api(
                "GET",
                &list_path(
                    &format!("/notes?limit={PAGE_SIZE}&offset={off}&total=true"),
                    &notes_search.get(),
                    notes_jump.get().as_deref(),
                ),
                None,
            )
            .await
            {
                if let Some(arr) = v.get("notes").and_then(Value::as_array) {
                    set_notes.set(arr.clone());
                    set_notes_total.set(v.get("total").and_then(Value::as_u64).unwrap_or(0));
                    set_notes_offset.set(off);
                }
            }
        });
    };
    // Commit a search box: store the needle and reload from page 1.
    let commit_runs_search = {
        let (runs_needle, set_runs_search, load_runs) = (runs_needle, set_runs_search, load_runs);
        move || {
            set_runs_search.set(runs_needle.get());
            load_runs(0);
        }
    };
    let commit_notes_search = {
        let (notes_needle, set_notes_search, load_notes) =
            (notes_needle, set_notes_search, load_notes);
        move || {
            set_notes_search.set(notes_needle.get());
            load_notes(0);
        }
    };
    // Commit a jump-to-iteration box: invalid input surfaces an error, an
    // empty box does nothing, a number jumps to page 1 of that iteration.
    let commit_runs_jump = {
        let (runs_jump_needle, set_runs_jump, set_runs_jump_msg, load_runs) = (
            runs_jump_needle,
            set_runs_jump,
            set_runs_jump_msg,
            load_runs,
        );
        move || match jump_param(&runs_jump_needle.get()) {
            Ok(None) => {}
            Ok(Some(it)) => {
                set_runs_jump_msg.set(String::new());
                set_runs_jump.set(Some(it));
                load_runs(0);
            }
            Err(e) => set_runs_jump_msg.set(e),
        }
    };
    let commit_notes_jump = {
        let (notes_jump_needle, set_notes_jump, set_notes_jump_msg, load_notes) = (
            notes_jump_needle,
            set_notes_jump,
            set_notes_jump_msg,
            load_notes,
        );
        move || match jump_param(&notes_jump_needle.get()) {
            Ok(None) => {}
            Ok(Some(it)) => {
                set_notes_jump_msg.set(String::new());
                set_notes_jump.set(Some(it));
                load_notes(0);
            }
            Err(e) => set_notes_jump_msg.set(e),
        }
    };
    // Load one page of the scores listing with the committed min/max range.
    let load_scores = move |off: usize| {
        let (set_scores_rows, set_scores_offset, set_scores_maybe_more, scores_range) = (
            set_scores_rows,
            set_scores_offset,
            set_scores_maybe_more,
            scores_range,
        );
        spawn_local(async move {
            let path = with_range_in(
                &format!("/scores?limit={PAGE_SIZE}&offset={off}"),
                scores_range.get(),
            );
            if let Ok(v) = api("GET", &path, None).await {
                if let Some(arr) = v.get("scores").and_then(Value::as_array) {
                    set_scores_maybe_more.set(arr.len() >= PAGE_SIZE);
                    set_scores_rows.set(arr.clone());
                    set_scores_offset.set(off);
                }
            }
        });
    };
    // Commit the min/max score boxes: invalid numbers show an error and are
    // not sent; empty boxes drop the corresponding param.
    let commit_scores_range = {
        let (scores_min_needle, scores_max_needle, set_scores_range, set_scores_msg, load_scores) = (
            scores_min_needle,
            scores_max_needle,
            set_scores_range,
            set_scores_msg,
            load_scores,
        );
        move || match score_range(&scores_min_needle.get(), &scores_max_needle.get()) {
            Ok(r) => {
                set_scores_msg.set(String::new());
                set_scores_range.set(r);
                load_scores(0);
            }
            Err(e) => set_scores_msg.set(e),
        }
    };
    // Fetch the full export dump and save it as a timestamped JSON download.
    let export_dump = {
        let set_export_msg = set_export_msg;
        move || {
            let set_export_msg = set_export_msg;
            spawn_local(async move {
                match api("GET", "/api/export", None).await {
                    Ok(v) => {
                        let unix = (js_sys::Date::now() / 1000.0) as u64;
                        let filename = export_filename(unix);
                        match download_text(&filename, &v.to_string()) {
                            Ok(()) => set_export_msg.set(format!("saved {filename}")),
                            Err(e) => set_export_msg.set(format!("download failed: {e}")),
                        }
                    }
                    Err(e) => set_export_msg.set(format!("export failed: {e}")),
                }
            });
        }
    };
    // Post a manual note to the current iteration, then refresh the listing.
    let post_note = {
        let (note_to, note_body, notes_offset) = (note_to, note_body, notes_offset);
        let (set_note_msg, set_note_to, set_note_body, load_notes) =
            (set_note_msg, set_note_to, set_note_body, load_notes);
        move || {
            let body = note_body.get();
            if body.trim().is_empty() {
                set_note_msg.set("note body must not be empty".into());
                return;
            }
            let payload = json!({ "to": note_to.get(), "body": body });
            let off = notes_offset.get();
            let (set_note_msg, set_note_to, set_note_body, load_notes) =
                (set_note_msg, set_note_to, set_note_body, load_notes);
            spawn_local(async move {
                match api("POST", "/api/notes", Some(&payload.to_string())).await {
                    Ok(_) => {
                        set_note_msg.set("note posted".into());
                        set_note_to.set(String::new());
                        set_note_body.set(String::new());
                        load_notes(off);
                    }
                    Err(e) => set_note_msg.set(format!("failed: {e}")),
                }
            });
        }
    };
    let refresh_all = move || {
        load_dump();
        load_runs(0);
        load_notes(0);
        load_scores(0);
    };
    load_dump();
    load_runs(0);
    load_notes(0);
    load_scores(0);

    view! {
        <>
            <h2>"Runs / notes / scores"</h2>
            <div class="panel">
                <h2>"Score trend (avg per iteration)"</h2>
                {move || {
                    let scores: Vec<Value> = dump
                        .get()
                        .get("scores")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default();
                    match sparkline(&scores, 300, 40) {
                        Some(points) => view! {
                            <svg width="300" height="40" style="display:block">
                                <polyline points=points fill="none" stroke="#58a6ff" stroke-width="2" />
                            </svg>
                        }
                        .into_any(),
                        None => view! { <span class="dim">"not enough scores yet"</span> }.into_any(),
                    }
                }}
            </div>

            <div class="panel">
                <div class="row" style="justify-content:space-between">
                    <h2 style="margin:0">"Runs"</h2>
                    <span class="row" style="margin:0">
                        <input
                            prop:value=runs_needle
                            on:input=move |ev| set_runs_needle.set(event_target_value(&ev))
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" {
                                    commit_runs_search();
                                }
                            }
                            placeholder="search summary / error"
                            style="max-width:11rem"
                        />
                        <button class="ghost" on:click=move |_| commit_runs_search()>"Search"</button>
                        <input
                            prop:value=runs_jump_needle
                            on:input=move |ev| set_runs_jump_needle.set(event_target_value(&ev))
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" {
                                    commit_runs_jump();
                                }
                            }
                            placeholder="jump to iter"
                            style="max-width:6rem"
                        />
                        <button class="ghost" on:click=move |_| commit_runs_jump()>"Go"</button>
                    </span>
                    <span class="dim">
                        {move || page_label(runs_offset.get(), runs_total.get(), PAGE_SIZE)}
                        "  "
                        <button
                            class="ghost"
                            on:click=move |_| {
                                let off = runs_offset.get();
                                if off >= PAGE_SIZE {
                                    load_runs(off - PAGE_SIZE);
                                }
                            }
                        >
                            "← Prev"
                        </button>
                        <button
                            class="ghost"
                            on:click=move |_| {
                                let off = runs_offset.get();
                                if off + PAGE_SIZE < runs_total.get() as usize {
                                    load_runs(off + PAGE_SIZE);
                                }
                            }
                        >
                            "Next →"
                        </button>
                    </span>
                </div>
                {move || view! { <div class="msg">{runs_jump_msg.get()}</div> }}
                <table>
                    <tr><th>id</th><th>iter</th><th>role</th><th>status</th><th>summary / error</th></tr>
                    <For
                        each=move || runs.get()
                        key=|r| r.get("id").and_then(Value::as_i64).unwrap_or_default()
                        children=move |r| {
                            let id = r.get("id").and_then(Value::as_i64).unwrap_or_default();
                            let ok = r.get("ok").and_then(Value::as_bool).unwrap_or(false);
                            // Failure-mode slug (timeout/output/engine) from
                            // the API's `error_kind`, badged on FAIL rows.
                            let kind = error_badge(&r);
                            let has_kind = !kind.is_empty();
                            let text = r
                                .get("error")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .map(str::to_string)
                                .unwrap_or_else(|| cell(r.get("summary").unwrap_or(&Value::Null)));
                            let (expanded_run, set_expanded_run) =
                                (expanded_run, set_expanded_run);
                            let variant = cell(r.get("variant").unwrap_or(&Value::Null));
                            let summary = cell(r.get("summary").unwrap_or(&Value::Null));
                            let error = cell(r.get("error").unwrap_or(&Value::Null));
                            let tokens = format!(
                                "{}/{}",
                                cell(r.get("prompt_tokens").unwrap_or(&Value::Null)),
                                cell(r.get("completion_tokens").unwrap_or(&Value::Null))
                            );
                            let dash = "—".to_string();
                            let variant_text =
                                if variant.is_empty() { dash.clone() } else { variant.clone() };
                            let summary_text =
                                if summary.is_empty() { dash } else { summary.clone() };
                            let error_text = if error.is_empty() {
                                String::new()
                            } else {
                                format!(" · error: {error}")
                            };
                            view! {
                                <>
                                    <tr
                                        style="cursor:pointer"
                                        title="click to expand"
                                        on:click=move |_| set_expanded_run.update(|cur| {
                                            if *cur == Some(id) {
                                                *cur = None
                                            } else {
                                                *cur = Some(id)
                                            }
                                        })
                                    >
                                        <td class="mono">{cell(r.get("id").unwrap_or(&Value::Null))}</td>
                                        <td class="mono">{cell(r.get("iteration").unwrap_or(&Value::Null))}</td>
                                        <td>{cell(r.get("role").unwrap_or(&Value::Null))}</td>
                                        <td class=if ok { "ok" } else { "fail" }>
                                            {if ok { "ok" } else { "FAIL" }}
                                            <Show when=move || !ok && has_kind>
                                                <span class="kind-badge" title="failure mode">{kind.clone()}</span>
                                            </Show>
                                        </td>
                                        <td class="mono">{text}</td>
                                    </tr>
                                    <Show when=move || expanded_run.get() == Some(id)>
                                        <tr>
                                            <td colspan="5" class="mono dim">
                                                {format!("variant: {variant_text} · tokens (p/c): {tokens} · summary: {summary_text}{error_text}")}
                                            </td>
                                        </tr>
                                    </Show>
                                </>
                            }
                        }
                    />
                </table>
            </div>

            <div class="panel">
                <div class="row" style="justify-content:space-between">
                    <h2 style="margin:0">"Notes"</h2>
                    <span class="row" style="margin:0">
                        <input
                            prop:value=notes_needle
                            on:input=move |ev| set_notes_needle.set(event_target_value(&ev))
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" {
                                    commit_notes_search();
                                }
                            }
                            placeholder="search body / recipient"
                            style="max-width:11rem"
                        />
                        <button class="ghost" on:click=move |_| commit_notes_search()>"Search"</button>
                        <input
                            prop:value=notes_jump_needle
                            on:input=move |ev| set_notes_jump_needle.set(event_target_value(&ev))
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" {
                                    commit_notes_jump();
                                }
                            }
                            placeholder="jump to iter"
                            style="max-width:6rem"
                        />
                        <button class="ghost" on:click=move |_| commit_notes_jump()>"Go"</button>
                    </span>
                    <span class="dim">
                        {move || page_label(notes_offset.get(), notes_total.get(), PAGE_SIZE)}
                        "  "
                        <button
                            class="ghost"
                            on:click=move |_| {
                                let off = notes_offset.get();
                                if off >= PAGE_SIZE {
                                    load_notes(off - PAGE_SIZE);
                                }
                            }
                        >
                            "← Prev"
                        </button>
                        <button
                            class="ghost"
                            on:click=move |_| {
                                let off = notes_offset.get();
                                if off + PAGE_SIZE < notes_total.get() as usize {
                                    load_notes(off + PAGE_SIZE);
                                }
                            }
                        >
                            "Next →"
                        </button>
                    </span>
                </div>
                {move || view! { <div class="msg">{notes_jump_msg.get()}</div> }}
                <table>
                    <tr><th>id</th><th>iter</th><th>from</th><th>to</th><th>body</th></tr>
                    <For
                        each=move || notes.get()
                        key=|n| n.get("id").and_then(Value::as_i64).unwrap_or_default()
                        children=move |n| {
                            let to = cell(n.get("to").unwrap_or(&Value::Null));
                            view! {
                                <tr>
                                    <td class="mono">{cell(n.get("id").unwrap_or(&Value::Null))}</td>
                                    <td class="mono">{cell(n.get("iteration").unwrap_or(&Value::Null))}</td>
                                    <td>{cell(n.get("from").unwrap_or(&Value::Null))}</td>
                                    <td>{if to.is_empty() { "team".to_string() } else { to }}</td>
                                    <td class="mono">{cell(n.get("body").unwrap_or(&Value::Null))}</td>
                                </tr>
                            }
                        }
                    />
                </table>
            </div>

            <div class="panel">
                <h2>"Inject note"</h2>
                <div class="row">
                    <input
                        prop:value=note_to
                        on:input=move |ev| set_note_to.set(event_target_value(&ev))
                        placeholder="to (empty = team)"
                        style="max-width:12rem"
                    />
                    <input
                        prop:value=note_body
                        on:input=move |ev| set_note_body.set(event_target_value(&ev))
                        placeholder="note body"
                    />
                    <button class="act" on:click=move |_| post_note()>"Post note"</button>
                </div>
                {move || view! { <div class="msg">{note_msg.get()}</div> }}
            </div>
            <div class="panel">
                <div class="row" style="justify-content:space-between">
                    <h2 style="margin:0">"Scores"</h2>
                    <span class="row" style="margin:0">
                        <input
                            prop:value=scores_min_needle
                            on:input=move |ev| set_scores_min_needle.set(event_target_value(&ev))
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" {
                                    commit_scores_range();
                                }
                            }
                            placeholder="min score"
                            style="max-width:6rem"
                        />
                        <input
                            prop:value=scores_max_needle
                            on:input=move |ev| set_scores_max_needle.set(event_target_value(&ev))
                            on:keydown=move |ev| {
                                if ev.key() == "Enter" {
                                    commit_scores_range();
                                }
                            }
                            placeholder="max score"
                            style="max-width:6rem"
                        />
                        <button class="ghost" on:click=move |_| commit_scores_range()>"Filter"</button>
                    </span>
                    <span class="dim">
                        <button
                            class="ghost"
                            on:click=move |_| {
                                let off = scores_offset.get();
                                if off >= PAGE_SIZE {
                                    load_scores(off - PAGE_SIZE);
                                }
                            }
                        >
                            "← Prev"
                        </button>
                        <button
                            class="ghost"
                            disabled=move || !scores_maybe_more.get()
                            on:click=move |_| {
                                let off = scores_offset.get();
                                load_scores(off + PAGE_SIZE);
                            }
                        >
                            "Next →"
                        </button>
                    </span>
                </div>
                {move || view! { <div class="msg">{scores_msg.get()}</div> }}
                <table>
                    <tr><th>id</th><th>iter</th><th>role</th><th>score</th></tr>
                    <For
                        each=move || scores_rows.get()
                        key=|r| r.get("id").and_then(Value::as_i64).unwrap_or_default()
                        children=move |r| {
                            view! {
                                <tr>
                                    <td class="mono">{cell(r.get("id").unwrap_or(&Value::Null))}</td>
                                    <td class="mono">{cell(r.get("iteration").unwrap_or(&Value::Null))}</td>
                                    <td>{cell(r.get("role").unwrap_or(&Value::Null))}</td>
                                    <td class="mono">{cell(r.get("score").unwrap_or(&Value::Null))}</td>
                                </tr>
                            }
                        }
                    />
                </table>
            </div>
            <div class="row">
                <button class="ghost" on:click=move |_| export_dump()>"Export JSON"</button>
                <button class="ghost" on:click=move |_| refresh_all()>"Refresh"</button>
                {move || view! { <span class="dim">{export_msg.get()}</span> }}
            </div>
        </>
    }
}

// ---------------------------------------------------------------------------
// Maintenance
// ---------------------------------------------------------------------------

#[component]
fn Maintenance() -> impl IntoView {
    let (msg, set_msg) = signal(String::new());
    let (older_than, set_older_than) = signal(String::new());
    let (doctor_report, set_doctor_report) = signal(Option::<Value>::None);
    let (stats_report, set_stats_report) = signal(Option::<Value>::None);

    let act = move |body: String| {
        let set_msg = set_msg;
        spawn_local(async move {
            match api("POST", "/api/db/maintenance", Some(&body)).await {
                Ok(v) => set_msg.set(v.to_string()),
                Err(e) => set_msg.set(format!("failed: {e}")),
            }
        });
    };

    // Prune dry-run preview: POST {action: prune, dry_run: true} and show
    // the would_prune counts without deleting anything.
    let preview_prune = {
        let (older_than, set_msg) = (older_than, set_msg);
        move || {
            let body = match prune_preview_body(&older_than.get()) {
                Ok(b) => b,
                Err(e) => {
                    set_msg.set(e);
                    return;
                }
            };
            let set_msg = set_msg;
            spawn_local(async move {
                match api("POST", "/api/db/maintenance", Some(&body)).await {
                    Ok(v) => match prune_preview_label(&v) {
                        Ok(label) => set_msg.set(label),
                        Err(e) => set_msg.set(format!("preview failed: {e}")),
                    },
                    Err(e) => set_msg.set(format!("preview failed: {e}")),
                }
            });
        }
    };

    // DB growth trend: sample db_file_bytes from /api/health once on open
    // and every 10s while this panel is mounted (last 30 samples kept).
    let (size_history, set_size_history) = signal(Vec::<u64>::new());
    let poll_health = {
        let set_size_history = set_size_history;
        move || {
            let set_size_history = set_size_history;
            spawn_local(async move {
                if let Ok(v) = api("GET", "/api/health", None).await {
                    if let Some(bytes) = v.get("db_file_bytes").and_then(Value::as_u64) {
                        set_size_history.update(|h| {
                            h.push(bytes);
                            if h.len() > 30 {
                                h.remove(0);
                            }
                        });
                    }
                }
            });
        }
    };
    poll_health();
    if let Ok(handle) = set_interval_with_handle(poll_health, std::time::Duration::from_secs(10)) {
        on_cleanup(move || handle.clear());
    }

    let (files, set_files) = signal(Vec::<(String, String)>::new());

    // Destructive: wipe db + STATE.md (confirm dialog first).
    let reset = {
        let set_msg = set_msg;
        move || {
            let confirmed = web_sys::window()
                .map(|w| w.confirm().unwrap_or(false))
                .unwrap_or(false);
            if !confirmed {
                return;
            }
            let set_msg = set_msg;
            spawn_local(async move {
                match api("POST", "/api/reset", Some(r#"{"confirm": true}"#)).await {
                    Ok(v) => set_msg.set(cell(v.get("note").unwrap_or(&Value::Null))),
                    Err(e) => set_msg.set(format!("reset failed: {e}")),
                }
            });
        }
    };
    let load_files = {
        let set_files = set_files;
        move || {
            let set_files = set_files;
            spawn_local(async move {
                let mut out = Vec::new();
                for name in ["PLAN.md", "STATE.md"] {
                    match api("GET", &format!("/api/files/{name}"), None).await {
                        Ok(v) => out.push((
                            name.to_string(),
                            cell(v.get("text").unwrap_or(&Value::Null)),
                        )),
                        Err(e) => out.push((name.to_string(), format!("({e})"))),
                    }
                }
                set_files.set(out);
            });
        }
    };

    let run_doctor = {
        let (set_doctor_report, set_msg) = (set_doctor_report, set_msg);
        move || {
            let (set_doctor_report, set_msg) = (set_doctor_report, set_msg);
            spawn_local(async move {
                match api("GET", "/api/doctor", None).await {
                    Ok(v) => {
                        set_msg.set(String::new());
                        set_doctor_report.set(Some(v));
                    }
                    Err(e) => set_msg.set(format!("doctor failed: {e}")),
                }
            });
        }
    };
    let load_stats = {
        let set_stats_report = set_stats_report;
        move || {
            let set_stats_report = set_stats_report;
            spawn_local(async move {
                if let Ok(v) = api("GET", "/api/db/stats", None).await {
                    set_stats_report.set(Some(v));
                }
            });
        }
    };
    let stats_rows = {
        let stats_report = stats_report;
        move || {
            stats_report
                .get()
                .and_then(|v| v.get("tables").and_then(Value::as_object).cloned())
                .map(|obj| {
                    obj.iter()
                        .map(|(k, val)| (k.clone(), cell(val)))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default()
        }
    };

    view! {
        <>
            <h2>"Maintenance"</h2>
            <div class="panel">
                <div class="row">
                    <button class="act" on:click=move |_| act(r#"{"action":"vacuum"}"#.into())>"Vacuum"</button>
                    <button class="act" on:click=move |_| act(r#"{"action":"analyze"}"#.into())>"Analyze"</button>
                    <button class="act" on:click=move |_| act(r#"{"action":"integrity"}"#.into())>"Integrity check"</button>
                </div>
                <div class="row">
                    <input
                        prop:value=older_than
                        on:input=move |ev| set_older_than.set(event_target_value(&ev))
                        placeholder="older-than iteration"
                    />
                    <button
                        class="act danger"
                        on:click=move |_| {
                            let n = older_than.get();
                            act(json!({ "action": "prune", "older_than": n.parse::<u32>().ok() }).to_string())
                        }
                    >
                        "Prune older than"
                    </button>
                    <button class="ghost" on:click=move |_| preview_prune()>"Preview"</button>
                </div>
                <div class="row">
                    <button class="act danger" on:click=move |_| reset()>
                        "Reset project (wipe db + STATE.md)"
                    </button>
                </div>
                {move || view! { <div class="msg">{msg.get()}</div> }}
            </div>
            <div class="panel">
                <h2>"DB size trend"</h2>
                <div class="dim" style="font-size:.72rem;margin:-.4rem 0 .5rem">
                    "sampled from /api/health every 10s while this page is open"
                </div>
                {move || {
                    let hist = size_history.get();
                    match trend_summary(&hist) {
                        Some(summary) => view! {
                            <div class="mono">
                                <div>{summary}</div>
                                <div style="font-size:1.2rem;letter-spacing:1px">
                                    {text_sparkline(
                                        &hist.iter().map(|v| *v as f64).collect::<Vec<f64>>()
                                    )}
                                </div>
                            </div>
                        }
                        .into_any(),
                        None => view! { <span class="dim">"collecting samples…"</span> }.into_any(),
                    }
                }}
            </div>
            <div class="panel">
                <h2>"Plan / state"</h2>
                <div class="row">
                    <button class="act" on:click=move |_| load_files()>"Load PLAN.md / STATE.md"</button>
                </div>
                <For
                    each=move || files.get()
                    key=|(name, _)| name.clone()
                    children=move |(name, text)| {
                        view! {
                            <div>
                                <div class="dim">{name.clone()}</div>
                                <pre class="mono" style="white-space:pre-wrap">{text}</pre>
                            </div>
                        }
                    }
                />
            </div>
            <div class="panel">
                <h2>"Preflight (doctor)"</h2>
                <div class="row">
                    <button class="act" on:click=move |_| run_doctor()>"Run checks"</button>
                    <span class="dim">"config, agents, and db health (no engine probe)"</span>
                </div>
                {move || match doctor_report.get() {
                    Some(report) => {
                        let checks: Vec<Value> = report
                            .get("checks")
                            .and_then(Value::as_array)
                            .cloned()
                            .unwrap_or_default();
                        view! {
                            <div>
                                <For
                                    each=move || checks.clone()
                                    key=|c| cell(c.get("message").unwrap_or(&Value::Null))
                                    children=move |c| {
                                        let severity = cell(c.get("severity").unwrap_or(&Value::Null));
                                        let class = match severity.as_str() {
                                            "ok" => "ok",
                                            "warn" => "msg",
                                            _ => "fail",
                                        };
                                        let message = cell(c.get("message").unwrap_or(&Value::Null));
                                        let fix = c.get("fix").and_then(Value::as_str).map(str::to_string);
                                        view! {
                                            <div class={class}>
                                                {format!("[{severity}] {message}")}
                                                {fix.map(|f| view! { <div class="dim">"hint: " {f}</div> })}
                                            </div>
                                        }
                                    }
                                />
                            </div>
                        }
                        .into_any()
                    }
                    None => view! { <span /> }.into_any(),
                }}
            </div>
            <div class="panel">
                <h2>"Database stats"</h2>
                <div class="row">
                    <button class="act" on:click=move |_| load_stats()>"Load stats"</button>
                </div>
                {move || match stats_report.get() {
                    Some(v) => {
                        let file_bytes = cell(v.get("db_file_bytes").unwrap_or(&Value::Null));
                        let page_count = cell(v.get("page_count").unwrap_or(&Value::Null));
                        let freelist = cell(v.get("freelist_count").unwrap_or(&Value::Null));
                        let rows = stats_rows();
                        view! {
                            <div class="mono dim">
                                <div>{format!("file: {file_bytes} bytes")}</div>
                                <div>{format!("pages: {page_count} (free: {freelist})")}</div>
                                <For
                                    each=move || rows.clone()
                                    key=|(k, _)| k.clone()
                                    children=move |(k, val)| {
                                        view! { <div>{format!("{k}: {val}")}</div> }
                                    }
                                />
                            </div>
                        }
                        .into_any()
                    }
                    None => view! { <span /> }.into_any(),
                }}
            </div>
        </>
    }
}

fn main() {
    leptos::mount::mount_to_body(App);
}
