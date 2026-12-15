//! WP4 Publish and Git: flows, runs, nodes, the Git menu and GitHub.
//!
//! The same calls (paths, bodies, answers) the web UI's pages make (web/js/publish.js, web/js/gitk/), as the Electron
//! app's server answered them (legacy/server/index.js), done by the desktop app's Rust code: the Publish kit
//! (src/publish/, `crate::views::publish::kit`) and the Git kit (src/gitkit/, `crate::views::gitmenu::gitkit`).
//! Handlers that touch the app's state run it on the app's thread with `super::on_ui`; git, SSH and the agent CLIs
//! run in `tokio::task::spawn_blocking`.
//!
//! Beyond the old server: a dry run (Test) of a flow, and "Publish with the agent" (the rocket of the desktop's
//! Workspace cards, src/views/ws_publish.rs) for the browser: the questions, the request typed into the agent's
//! CLI or one background run, the preview with a dry run, Save, and the automatic fixes of a failed run. In Git:
//! the worktrees of a repository and the parallel agents (src/views/review.rs).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{on_ui, ApiError, ApiResult};
use crate::app;
use crate::views::gitmenu::gitkit::{self, github, Fail, Target};
use crate::views::publish::kit::agent::{self as pa, Answers};
use crate::views::publish::kit::flow::{self as kflow, truthy};
use crate::views::publish::kit::{engine, io, manager as mgr, nodes, ssh};
use crate::views::sql::sqlcore::nl;
use axum::body::Bytes;
use axum::extract::{Path, Query};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub fn routes() -> Router {
    // the hook on the runs that end (the agents' automatic fixes, the notifications for the browsers): registered
    // on the app's thread, once
    crate::rt::post(init_hooks);
    Router::new()
        // ---- Publish ----
        .route("/api/publish/meta", get(publish_meta))
        .route("/api/publish/state", get(publish_state_route))
        .route("/api/publish/schema", get(flow_schema))
        .route("/api/publish/agent-guide", get(agent_guide))
        .route("/api/publish/agent-guide/{agent}", post(write_agent_guide))
        .route("/api/publish/agent-file/{agent}", get(agent_file))
        .route("/api/publish/import", post(import_flows))
        .route("/api/publish/cron", get(cron_next))
        .route("/api/publish/test-server/{id}", post(test_server))
        .route("/api/publish/flows", get(list_flows).post(create_flow))
        .route("/api/publish/flows/{id}", get(get_flow).put(update_flow).delete(delete_flow))
        .route("/api/publish/flows/{id}/export", get(export_flow))
        .route("/api/publish/flows/{id}/duplicate", post(duplicate_flow))
        .route("/api/publish/flows/{id}/run", post(run_flow))
        .route("/api/publish/flows/{id}/test", post(test_flow))
        .route("/api/publish/flows/{id}/runs", get(list_runs).delete(clear_runs))
        .route("/api/publish/flows/{id}/runs/{run}", get(get_run))
        .route("/api/publish/runs/{run}/cancel", post(cancel_run))
        .route("/api/publish/dry-run", post(dry_run_flow))
        .route("/api/publish/dry-run/{run}", get(dry_run_get))
        // ---- Publish with the agent ----
        .route("/api/publish/agent/{agent}", get(pagent_status))
        .route("/api/publish/agent/{agent}/ask", post(pagent_ask))
        .route("/api/publish/agent/{agent}/stop", post(pagent_stop))
        .route("/api/publish/agent/{agent}/preview", post(pagent_preview))
        .route("/api/publish/agent/{agent}/fix", post(pagent_fix))
        .route("/api/publish/agent/{agent}/save", post(pagent_save))
        // ---- Git ----
        .route("/api/git/repos", get(git_repos).post(git_add_repo))
        .route("/api/git/repos/{id}", axum::routing::delete(git_remove_repo))
        .route("/api/git/clone", post(git_clone))
        .route("/api/git/github", get(github_status_route).put(github_connect).delete(github_disconnect))
        .route("/api/git/r/{repo}/state", get(git_state))
        .route("/api/git/r/{repo}/log", get(git_log))
        .route("/api/git/r/{repo}/commit", get(git_commit).post(git_commit_staged))
        .route("/api/git/r/{repo}/diff", get(git_diff))
        .route("/api/git/r/{repo}/history", get(git_history))
        .route("/api/git/r/{repo}/blame", get(git_blame))
        .route("/api/git/r/{repo}/conflict", get(git_conflict))
        .route("/api/git/r/{repo}/rebase-list", get(git_rebase_list))
        .route("/api/git/r/{repo}/head-message", get(git_head_message))
        .route("/api/git/r/{repo}/worktrees", get(git_worktrees))
        .route("/api/git/r/{repo}/pulls", get(git_pulls).post(git_create_pull))
        .route("/api/git/r/{repo}/pulls/{number}", get(git_pull))
        .route("/api/git/r/{repo}/{action}", post(git_action))
}

fn no_store(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

fn created(v: Value) -> Response {
    (StatusCode::CREATED, Json(v)).into_response()
}

fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The work stopped unexpectedly.".into()))
}

fn agent_of(id: &str) -> Result<crate::agents::Agent, ApiError> {
    app::with(|a| a.agent(id)).ok_or_else(|| ApiError::not_found("Agent not found."))
}

// =====================================================================================================================
// Publish: the node types
// =====================================================================================================================

/// A field as the page renders it (legacy publicNodeTypes): `type`, `options` as [value, label] pairs, `showIf` as
/// {key: [values]}, and the tree's folder / patterns fields.
fn field_view(f: &nodes::Field) -> Value {
    let mut v = json!({ "key": f.key, "label": f.label, "type": f.kind.name() });
    if !f.default.is_null() {
        v["default"] = f.default.clone();
    }
    if !f.options.is_empty() {
        v["options"] = json!(f.options.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>());
    }
    if f.required {
        v["required"] = json!(true);
    }
    if !f.show_if.is_empty() {
        let m: serde_json::Map<String, Value> = f.show_if.iter().map(|(k, want)| (k.to_string(), json!(want))).collect();
        v["showIf"] = Value::Object(m);
    }
    if !f.help.is_empty() {
        v["help"] = json!(f.help);
    }
    if !f.placeholder.is_empty() {
        v["placeholder"] = json!(f.placeholder);
    }
    if f.late {
        v["late"] = json!(true);
    }
    if f.kind == nodes::Kind::Tree {
        v["folder"] = json!(f.tree_folder);
        v["patterns"] = json!(f.tree_patterns);
    }
    v
}

/// Every node type, keyed by type. `order` keeps the desktop's order (a JSON object here is sorted by key).
fn node_types_view() -> Value {
    let m: serde_json::Map<String, Value> = nodes::types()
        .iter()
        .enumerate()
        .map(|(i, t)| {
            (
                t.key.to_string(),
                json!({
                    "label": t.label, "group": t.group, "icon": t.icon, "color": t.color, "description": t.description,
                    "outputs": t.outputs, "fields": t.fields.iter().map(field_view).collect::<Vec<_>>(), "order": i,
                }),
            )
        })
        .collect();
    Value::Object(m)
}

async fn publish_meta() -> Json<Value> {
    Json(json!({ "nodeTypes": node_types_view(), "web": true }))
}

/// The JSON Schema of an import file (legacy flowSchema), built from the node types.
async fn flow_schema() -> Json<Value> {
    let field_schema = |f: &nodes::Field| -> Value {
        let description = [f.label.as_str(), f.help.as_str()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join(". ");
        let mut base = json!({ "description": description });
        if !f.default.is_null() {
            base["default"] = f.default.clone();
        }
        match f.kind {
            nodes::Kind::Checkbox => base["type"] = json!("boolean"),
            nodes::Kind::Number => {
                base["type"] = json!("number");
                base["minimum"] = json!(0);
            }
            nodes::Kind::Select => base["enum"] = json!(f.options.iter().map(|(v, _)| v).collect::<Vec<_>>()),
            nodes::Kind::Server => {
                base["type"] = json!("string");
                base["description"] = json!(format!("{description} The name of a saved SSH server."));
            }
            _ => base["type"] = json!("string"),
        }
        base
    };
    let variants: Vec<Value> = nodes::types()
        .iter()
        .map(|t| {
            let props: serde_json::Map<String, Value> = t.fields.iter().map(|f| (f.key.to_string(), field_schema(f))).collect();
            json!({
                "title": format!("{} ({})", t.label, t.key), "description": t.description, "type": "object", "required": ["type"],
                "properties": {
                    "id": { "type": ["string", "number"], "description": "Any id, unique in this flow; only edges of this file refer to it." },
                    "type": { "const": t.key },
                    "name": { "type": "string", "maxLength": 60, "description": "Unique in this flow; templates refer to it: {{nodes[\"name\"].output}}." },
                    "x": { "type": "number", "description": "Canvas position; omit both x and y to lay the flow out automatically." },
                    "y": { "type": "number" },
                    "disabled": { "type": "boolean" },
                    "config": { "type": "object", "additionalProperties": false, "properties": props },
                },
            })
        })
        .collect();
    let mut ports: Vec<&str> = Vec::new();
    for t in nodes::types() {
        for o in &t.outputs {
            if !ports.contains(o) {
                ports.push(o);
            }
        }
    }
    Json(json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "title": "Neximus Publish flows",
        "type": "object",
        "required": ["format", "flows"],
        "properties": {
            "format": { "const": io::FORMAT },
            "version": { "const": io::FORMAT_VERSION },
            "flows": { "type": "array", "minItems": 1, "items": {
                "type": "object", "required": ["name", "nodes"],
                "properties": {
                    "name": { "type": "string", "maxLength": 60 },
                    "nodes": { "type": "array", "minItems": 1, "maxItems": 200, "items": { "oneOf": variants } },
                    "edges": { "type": "array", "maxItems": 1000, "items": {
                        "type": "object", "required": ["from", "to"],
                        "properties": {
                            "from": { "type": ["string", "number"], "description": "id or name of the node the wire leaves" },
                            "port": { "enum": ports, "description": "an output of the 'from' node; default its first output" },
                            "to": { "type": ["string", "number"], "description": "id or name of the next node (never a trigger)" },
                        },
                    } },
                },
            } },
        },
    }))
}

// =====================================================================================================================
// Publish: the flows and their runs (what /ws/events sends as "publish")
// =====================================================================================================================

fn run_summary(r: &Value) -> Value {
    json!({
        "id": r["id"], "flowId": r["flowId"], "flowName": r["flowName"], "state": r["state"], "trigger": r["trigger"],
        "startedAt": r["startedAt"], "endedAt": r["endedAt"], "error": r["error"], "handled": truthy(&r["handled"]),
        "release": r["vars"]["release"]["name"], "dryRun": truthy(&r["dryRun"]),
    })
}

fn live_nodes(r: &Value) -> Value {
    let m: serde_json::Map<String, Value> = r["nodes"]
        .as_object()
        .map(|o| o.iter().map(|(k, n)| (k.clone(), json!({ "state": n["state"], "startedAt": n["startedAt"], "endedAt": n["endedAt"], "error": n["error"] }))).collect())
        .unwrap_or_default();
    Value::Object(m)
}

fn flow_summary(f: &Value) -> Value {
    let id = f["id"].as_str().unwrap_or("");
    let running = mgr::live_of(id).map(|l| run_summary(&l.snapshot()));
    let last = mgr::last_run(id).map(|r| run_summary(&r));
    json!({
        "id": id, "name": f["name"], "active": truthy(&f["active"]), "nodeCount": f["nodes"].as_array().map(|a| a.len()).unwrap_or(0),
        "triggers": mgr::triggers(f), "updatedAt": f["updatedAt"], "running": running, "lastRun": last,
        "watchError": mgr::watch_error(id), "agentId": f["agentId"], "autoFix": f["agentId"].is_string().then(|| pa::auto_fix_on(f)),
    })
}

/// The Publish menu's live state, as the old server's publish.view(): every flow's summary and the runs in
/// progress; plus (web) what the agents do for their flows and the notifications of Notify nodes. Call it on the
/// app's thread (/ws/events sends it as `{type: "publish", publish: ...}`).
pub fn publish_state() -> Value {
    let flows = mgr::flows();
    let running: Vec<Value> = flows
        .iter()
        .filter_map(|f| mgr::live_of(f["id"].as_str().unwrap_or("")))
        .map(|l| {
            let r = l.snapshot();
            let mut s = run_summary(&r);
            s["nodes"] = live_nodes(&r);
            s
        })
        .collect();
    json!({
        "flows": flows.iter().map(flow_summary).collect::<Vec<_>>(),
        "running": running,
        "agents": agents_work_view(),
        "notices": PA.with(|p| p.borrow().notices.clone()),
    })
}

async fn publish_state_route() -> ApiResult<Response> {
    Ok(no_store(on_ui(publish_state).await?))
}

async fn list_flows() -> ApiResult<Json<Value>> {
    Ok(Json(on_ui(|| Value::Array(mgr::flows().iter().map(flow_summary).collect())).await?))
}

fn require_flow(id: &str) -> Result<Value, ApiError> {
    mgr::get_flow(id).ok_or_else(|| ApiError::not_found("Flow not found."))
}

async fn create_flow(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body.map(|b| b.0).unwrap_or(Value::Null);
    let f = on_ui(move || {
        let name = input["name"].as_str().unwrap_or("").trim().to_string();
        let f = mgr::create_flow(if name.is_empty() { "Untitled flow" } else { &name });
        // a flow given whole (legacy createFlow with nodes): kept as given, normalized
        if input["nodes"].is_array() {
            let mut i = input.clone();
            i["id"] = f["id"].clone();
            return mgr::update_flow(&i).unwrap_or(f);
        }
        f
    })
    .await?;
    Ok(created(f))
}

async fn get_flow(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    Ok(Json(on_ui(move || require_flow(&id)).await??))
}

async fn update_flow(Path(id): Path<String>, Json(mut body): Json<Value>) -> ApiResult<Json<Value>> {
    if !body.is_object() {
        return Err(ApiError::bad("A flow is expected."));
    }
    body["id"] = json!(id);
    Ok(Json(on_ui(move || mgr::update_flow(&body).ok_or_else(|| ApiError::not_found("Flow not found."))).await??))
}

async fn delete_flow(Path(id): Path<String>) -> ApiResult<Response> {
    on_ui(move || mgr::delete_flow(&id)).await?;
    Ok(no_content())
}

async fn duplicate_flow(Path(id): Path<String>) -> ApiResult<Response> {
    let f = on_ui(move || mgr::duplicate_flow(&id).ok_or_else(|| ApiError::not_found("Flow not found."))).await??;
    Ok(created(f))
}

async fn export_flow(Path(id): Path<String>) -> ApiResult<Response> {
    let (f, servers) = on_ui(move || require_flow(&id).map(|f| (f, mgr::servers()))).await??;
    let file = io::export_file_name(f["name"].as_str().unwrap_or(""));
    let text = serde_json::to_string_pretty(&io::export_flows(std::slice::from_ref(&f), &servers)).unwrap_or_default();
    Ok((
        [(header::CONTENT_TYPE, "application/json; charset=utf-8".to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{}\"", file.replace('"', "")))],
        text,
    )
        .into_response())
}

/// POST /api/publish/import (the file's text as the body, any type); ?dryRun=1 only checks it.
async fn import_flows(Query(q): Query<HashMap<String, String>>, body: Bytes) -> ApiResult<Response> {
    if body.len() > 8 * 1024 * 1024 {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "The file is larger than 8 MB.".into()));
    }
    let text = String::from_utf8_lossy(&body).into_owned();
    let dry = matches!(q.get("dryRun").map(String::as_str), Some("1" | "true"));
    on_ui(move || -> ApiResult<Response> {
        let r = io::parse_import(&text, &mgr::servers())?;
        if dry {
            let flows: Vec<Value> = r
                .flows
                .iter()
                .map(|f| json!({ "name": f["name"], "nodes": f["nodes"].as_array().map(|a| a.len()).unwrap_or(0), "edges": f["edges"].as_array().map(|a| a.len()).unwrap_or(0) }))
                .collect();
            return Ok(Json(json!({ "dryRun": true, "flows": flows, "warnings": r.warnings })).into_response());
        }
        let made = mgr::import_flows(&r.flows);
        Ok(created(json!({ "flows": made.iter().map(|f| json!({ "id": f["id"], "name": f["name"] })).collect::<Vec<_>>(), "warnings": r.warnings })))
    })
    .await?
}

async fn cron_next(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let expr = q.get("expr").cloned().unwrap_or_default();
    let next = kflow::next_cron_runs(&expr, 3, kflow::now_ms() / 1000)?;
    Ok(Json(json!({ "next": next.iter().map(|s| crate::agents::iso(s * 1000)).collect::<Vec<_>>() })))
}

/// "Test connection": logs in and lists the tools. 409 with the host key when it is not trusted yet.
async fn test_server(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Response> {
    let trust = body.and_then(|b| b.0["trustHostKey"].as_str().map(String::from));
    let sid = id.clone();
    let server = on_ui(move || mgr::servers().into_iter().find(|s| s["id"].as_str() == Some(sid.as_str()))).await?.ok_or_else(|| ApiError::not_found("Server not found."))?;
    let r = blocking(move || engine::test_server(&server, trust.as_deref())).await?;
    match r {
        Ok((info, trusted)) => {
            if let Some(fp) = trusted {
                // the key the user confirmed is the server's from now on (as the desktop's Test connection keeps it)
                on_ui(move || {
                    app::with(|a| {
                        if let Some(mut s) = a.store.items("servers").into_iter().find(|s| s["id"].as_str() == Some(id.as_str())) {
                            s["knownHostKey"] = json!(fp);
                            a.store.put("servers", &id, &s);
                        }
                    })
                })
                .await?;
            }
            Ok(Json(json!({ "system": info.system, "user": info.user, "tools": info.tools })).into_response())
        }
        Err(ssh::ConnectError::HostKey(k)) => Ok((
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("The host key of {}:{} is not trusted yet.", k.host, k.port),
                "hostKey": { "fingerprint": k.fingerprint, "type": k.key_type, "host": k.host, "port": k.port, "changed": k.changed },
            })),
        )
            .into_response()),
        Err(ssh::ConnectError::Other(e)) => Err(ApiError::bad(e)),
    }
}

// ----- runs -----

async fn run_flow(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Response> {
    let node = body.and_then(|b| b.0["nodeId"].as_str().map(String::from));
    let run = on_ui(move || -> ApiResult<Value> {
        require_flow(&id)?;
        let mut trigger = json!({ "type": "manual" });
        if let Some(n) = node {
            trigger["nodeId"] = json!(n);
        }
        match mgr::start(&id, trigger)? {
            Some(live) => Ok(run_summary(&live.snapshot())),
            None => Ok(json!({ "queued": true })),
        }
    })
    .await??;
    Ok(created(run))
}

async fn list_runs(Path(id): Path<String>) -> ApiResult<Response> {
    let list = on_ui(move || {
        let mut list: Vec<Value> = mgr::runs(&id).iter().map(run_summary).collect();
        // the latest dry run (Test) of this flow is listed too, while it is kept
        let dry = DRY.with(|d| d.borrow().values().filter(|x| x.live.flow_id() == id).map(|x| x.live.snapshot()).max_by_key(|r| r["startedAt"].as_i64().unwrap_or(0)));
        if let Some(d) = dry {
            list.insert(0, run_summary(&d));
        }
        Value::Array(list)
    })
    .await?;
    Ok(no_store(list))
}

async fn clear_runs(Path(id): Path<String>) -> ApiResult<Response> {
    on_ui(move || {
        mgr::clear_runs(&id);
        DRY.with(|d| d.borrow_mut().retain(|_, x| x.live.flow_id() != id));
    })
    .await?;
    Ok(no_content())
}

async fn get_run(Path((id, run)): Path<(String, String)>) -> ApiResult<Response> {
    let r = on_ui(move || {
        if let Some(d) = dry_of(&run) {
            return Ok(d.live.snapshot());
        }
        mgr::get_run(&id, &run).ok_or_else(|| ApiError::not_found("Run not found."))
    })
    .await??;
    Ok(no_store(r))
}

async fn cancel_run(Path(run): Path<String>) -> ApiResult<Response> {
    on_ui(move || {
        if let Some(d) = dry_of(&run) {
            d.live.cancel.store(true, Ordering::SeqCst);
            return;
        }
        // the manager cancels by flow: the flow whose live run this is
        for f in mgr::flows() {
            let fid = f["id"].as_str().unwrap_or("").to_string();
            if mgr::live_of(&fid).is_some_and(|l| l.id() == run) {
                mgr::cancel(&fid);
            }
        }
    })
    .await?;
    Ok(no_content())
}

// ----- dry runs (Test): every node checks what it would need, nothing is changed, not kept in the history -----

struct Dry {
    live: Arc<engine::Live>,
    /// "Publish with the agent": the agent whose preview this tests (its fix attempts start again when it passes)
    agent: Option<String>,
}

thread_local! {
    static DRY: RefCell<HashMap<String, Dry>> = RefCell::new(HashMap::new());
}

fn dry_of(run: &str) -> Option<Dry> {
    DRY.with(|d| d.borrow().get(run).map(|x| Dry { live: x.live.clone(), agent: x.agent.clone() }))
}

/// Starts a dry run of `flow` (saved or not) from its Manual trigger (else its first trigger).
fn start_dry(flow: &Value, agent: Option<String>) -> Result<Value, String> {
    let list = flow["nodes"].as_array().cloned().unwrap_or_default();
    let start = list
        .iter()
        .find(|n| n["type"] == "trigger.manual" && !truthy(&n["disabled"]))
        .or_else(|| list.iter().find(|n| nodes::node_type(n["type"].as_str().unwrap_or("")).is_some_and(|t| t.is_trigger())))
        .or_else(|| list.first())
        .cloned()
        .ok_or("The flow has no nodes.")?;
    let env = engine::RunEnv { servers: mgr::servers(), default_shell: app::with(|a| a.setting_str("defaultShell", crate::agents::DEFAULT_SHELL)), dry: true };
    let live = engine::spawn_run(flow, &json!({ "type": "dry-run" }), &start, env);
    let snap = live.snapshot();
    let id = live.id();
    DRY.with(|d| {
        let mut d = d.borrow_mut();
        // the finished ones of more than 10 minutes ago go
        let now = kflow::now_ms();
        d.retain(|_, x| !x.live.done.load(Ordering::SeqCst) || x.live.snapshot()["endedAt"].as_i64().is_none_or(|e| now - e < 600_000));
        d.insert(id, Dry { live, agent });
    });
    Ok(snap)
}

/// POST /api/publish/flows/:id/test: a dry run of the saved flow, shown like a run (GET .../runs/:run).
async fn test_flow(Path(id): Path<String>) -> ApiResult<Response> {
    let snap = on_ui(move || -> ApiResult<Value> {
        let f = require_flow(&id)?;
        if DRY.with(|d| d.borrow().values().any(|x| x.live.flow_id() == id && !x.live.done.load(Ordering::SeqCst))) {
            return Err(ApiError::bad("A dry run of this flow is in progress."));
        }
        Ok(start_dry(&f, None)?)
    })
    .await??;
    Ok(created(run_summary(&snap)))
}

/// POST /api/publish/dry-run {flow, agentId?}: a dry run of a flow that is not saved (the agent's preview).
async fn dry_run_flow(Json(body): Json<Value>) -> ApiResult<Response> {
    let snap = on_ui(move || -> ApiResult<Value> {
        let flow = &body["flow"];
        if !flow["nodes"].is_array() {
            return Err(ApiError::bad("Which flow?"));
        }
        let f = kflow::normalize_flow(flow, None);
        Ok(start_dry(&f, body["agentId"].as_str().map(String::from))?)
    })
    .await??;
    Ok(created(json!({ "id": snap["id"], "run": snap })))
}

/// GET /api/publish/dry-run/:run: the run, one line per node and, when it failed, what goes to the agent.
async fn dry_run_get(Path(run): Path<String>) -> ApiResult<Response> {
    let v = on_ui(move || -> ApiResult<Value> {
        let d = dry_of(&run).ok_or_else(|| ApiError::not_found("Run not found."))?;
        let r = d.live.snapshot();
        let done = d.live.done.load(Ordering::SeqCst);
        if done && r["state"] == "success" {
            if let Some(a) = &d.agent {
                with_agent(a, |s| s.attempts = 0);
            }
        }
        let lines: Vec<Value> = pa::run_lines(&r).into_iter().map(|(name, state, note)| json!({ "name": name, "state": state, "note": note })).collect();
        let failure = if r["state"] == "failed" { pa::failure_summary(&r) } else { String::new() };
        Ok(json!({ "run": r, "done": done, "lines": lines, "failure": failure }))
    })
    .await??;
    Ok(no_store(v))
}

// ----- agent guide and the file an agent wrote -----

async fn agent_guide(Query(q): Query<HashMap<String, String>>) -> ApiResult<Response> {
    let agent = q.get("agentId").cloned();
    let text = on_ui(move || -> ApiResult<String> {
        let folder = match agent {
            Some(id) => agent_of(&id)?.folder(),
            None => String::new(),
        };
        Ok(io::agent_guide(&mgr::servers(), &folder))
    })
    .await??;
    Ok(([(header::CONTENT_TYPE, "text/markdown; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], text).into_response())
}

async fn write_agent_guide(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let (folder, guide) = on_ui(move || -> ApiResult<(String, String)> {
        let folder = agent_of(&id)?.folder();
        Ok((folder.clone(), io::agent_guide(&mgr::servers(), &folder)))
    })
    .await??;
    let path = blocking(move || io::write_guide(&folder, &guide)).await??;
    Ok(Json(json!({ "path": path })))
}

async fn agent_file(Path(id): Path<String>) -> ApiResult<Response> {
    let (folder, name) = on_ui(move || agent_of(&id).map(|a| (a.folder(), a.name()))).await??;
    let (path, text) = blocking(move || io::read_agent_flow_file(&folder, &name)).await??;
    Ok(no_store(json!({ "path": path, "text": text })))
}

// =====================================================================================================================
// Publish with the agent (the desktop's Workspace rocket, src/views/ws_publish.rs, for the browser)
// =====================================================================================================================

/// The answers given last, per agent (the desktop's setting).
const ANSWERS_KEY: &str = "publishAgentAnswers";
/// How long Neximus waits for the agent to write its file.
const WAIT_LIMIT_MS: i64 = 30 * 60 * 1000;
/// How long a background run may take.
const BACKGROUND_TIMEOUT: Duration = Duration::from_secs(300);
/// Notifications of Notify nodes kept for the browsers.
const NOTICES: usize = 20;

#[derive(Clone, Default)]
struct Purpose {
    /// the linked flow the result replaces (Edit with the agent, a fix of a saved flow)
    replace: Option<String>,
    /// a fix after a failed dry run or run: the preview tests the corrected flow by itself
    retest: bool,
}

enum Work {
    /// typed into its CLI: waiting for neximus-flows.json written after `since`
    File { since: i64, seen: i64, problem: String, timer: raven::Rid },
    /// one background run of an agent CLI
    Background { stop: Arc<AtomicBool>, cli: String },
}

/// What the agent wrote, waiting for the user to look at it (the preview).
struct Ready {
    text: String,
    source: String,
    purpose: Purpose,
    at: i64,
}

#[derive(Default)]
struct AgentSt {
    work: Option<(Work, Purpose)>,
    ready: Option<Ready>,
    /// a line for the user (an error, the auto-fix limit...), and whether it is bad news
    note: Option<(String, bool)>,
    /// automatic fixes in a row
    attempts: u32,
}

#[derive(Default)]
struct PaState {
    agents: HashMap<String, AgentSt>,
    notices: Vec<Value>,
    hooked: bool,
}

thread_local! {
    static PA: RefCell<PaState> = RefCell::new(PaState::default());
}

fn with_agent<R>(id: &str, f: impl FnOnce(&mut AgentSt) -> R) -> R {
    PA.with(|p| f(p.borrow_mut().agents.entry(id.to_string()).or_default()))
}

fn note(id: &str, text: &str, bad: bool) {
    with_agent(id, |s| s.note = if text.is_empty() { None } else { Some((text.to_string(), bad)) });
}

fn now() -> i64 {
    kflow::now_ms()
}

fn init_hooks() {
    if PA.with(|p| std::mem::replace(&mut p.borrow_mut().hooked, true)) {
        return;
    }
    mgr::on_finished(run_finished);
}

/// What each agent is doing for its flow (for the page's badges).
fn agents_work_view() -> Value {
    PA.with(|p| {
        let p = p.borrow();
        let m: serde_json::Map<String, Value> = p
            .agents
            .iter()
            .filter_map(|(id, s)| {
                let mut v = match (&s.work, &s.ready) {
                    (Some((Work::File { problem, .. }, _)), _) => json!({ "state": "waiting", "mode": "cli", "problem": problem }),
                    (Some((Work::Background { cli, .. }, _)), _) => json!({ "state": "waiting", "mode": "background", "cli": cli }),
                    (None, Some(r)) => json!({ "state": "ready", "source": r.source, "at": r.at, "retest": r.purpose.retest }),
                    (None, None) if s.note.is_some() => json!({ "state": "idle" }),
                    _ => return None,
                };
                if let Some((t, bad)) = &s.note {
                    v["note"] = json!(t);
                    v["bad"] = json!(bad);
                }
                v["attempts"] = json!(s.attempts);
                Some((id.clone(), v))
            })
            .collect();
        Value::Object(m)
    })
}

fn saved_answers(id: &str, folder: &str) -> Answers {
    let saved = app::with(|a| a.store.setting(ANSWERS_KEY)).and_then(|v| v.get(id).cloned()).and_then(|v| serde_json::from_value::<Answers>(v).ok());
    saved.unwrap_or_else(|| Answers { branch: pa::current_branch(folder), ..Default::default() })
}

fn save_answers(id: &str, a: &Answers) {
    app::with(|x| {
        let mut all = x.store.setting(ANSWERS_KEY).filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
        all[id] = serde_json::to_value(a).unwrap_or(Value::Null);
        x.store.set_setting(ANSWERS_KEY, &all);
    });
}

/// The agent can only work in the background (a shell, no agent CLI).
fn only_background(kind: &str) -> bool {
    kind == "terminal"
}

fn export_json(flow: &Value) -> String {
    serde_json::to_string_pretty(&io::export_flows(std::slice::from_ref(flow), &mgr::servers())).unwrap_or_default()
}

fn pairs(list: &[(&str, &str)]) -> Value {
    json!(list.iter().map(|(a, b)| json!([a, b])).collect::<Vec<_>>())
}

/// GET /api/publish/agent/:agent: the questions' choices and last answers, the linked flow, what is going on.
async fn pagent_status(Path(id): Path<String>) -> ApiResult<Response> {
    let v = on_ui(move || -> ApiResult<Value> {
        let a = agent_of(&id)?;
        let answers = saved_answers(&id, &a.folder());
        let linked = pa::linked_flow(&mgr::flows(), &id);
        let linked_view = linked.as_ref().map(|f| {
            let fid = f["id"].as_str().unwrap_or("");
            let running = mgr::live_of(fid).is_some();
            let last = mgr::last_run(fid);
            let (state, text) = pa::card_state(last.as_ref(), running, now());
            json!({ "id": fid, "name": f["name"], "autoFix": pa::auto_fix_on(f), "state": state, "text": text, "running": running })
        });
        let servers: Vec<Value> = mgr::ssh_servers().iter().map(|s| json!({ "id": s["id"], "name": s["name"], "host": s["host"], "username": s["username"] })).collect();
        let work = agents_work_view().get(&id).cloned().unwrap_or(Value::Null);
        let live = app::with(|x| x.manager.is_live(&id));
        Ok(json!({
            "agent": { "id": id, "name": a.name(), "folder": a.folder(), "type": a.kind(), "live": live },
            "answers": answers,
            "onlyBackground": only_background(&a.kind()),
            "clis": nl::available(),
            "methods": pairs(pa::METHODS), "triggers": pairs(pa::TRIGGERS), "restarts": pairs(pa::RESTARTS),
            "cronPresets": pairs(crate::views::publish::CRON_PRESETS),
            "servers": servers,
            "linked": linked_view,
            "work": work,
            "maxAutoFix": pa::MAX_AUTO_FIX,
            "flowFile": io::AGENT_FLOW_FILE,
        }))
    })
    .await??;
    Ok(no_store(v))
}

/// POST /api/publish/agent/:agent/ask {answers, edit}: the agent writes (or, with edit, changes) its flow.
async fn pagent_ask(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let mut ans: Answers = serde_json::from_value(body["answers"].clone()).map_err(|e| ApiError::bad(format!("The answers are not valid: {e}")))?;
    let edit = truthy(&body["edit"]);
    on_ui(move || -> ApiResult<Value> {
        let a = agent_of(&id)?;
        if only_background(&a.kind()) {
            ans.mode = "background".into();
        }
        if ans.background() && ans.cli.is_empty() {
            ans.cli = pa::background_cli(&a.kind(), &nl::available(), "").unwrap_or_default();
        }
        // the checks of the desktop's questions
        if ans.trigger == "schedule" && kflow::parse_cron(if ans.cron.is_empty() { "0 2 * * *" } else { &ans.cron }).is_err() {
            return Err(ApiError::bad("The cron expression is not valid: minute hour day month weekday, e.g. 0 2 * * *."));
        }
        if ans.background() && ans.cli.is_empty() {
            return Err(ApiError::bad("No agent CLI (claude, codex, gemini) is installed for a background run."));
        }
        if !ans.health_url.is_empty() && !(ans.health_url.starts_with("http://") || ans.health_url.starts_with("https://")) {
            return Err(ApiError::bad("The health check URL starts with http:// or https://."));
        }
        save_answers(&id, &ans);
        let current = if edit { pa::linked_flow(&mgr::flows(), &id) } else { None };
        with_agent(&id, |s| {
            s.attempts = 0;
            s.ready = None;
        });
        note(&id, "", false);
        let folder = a.folder();
        let servers = mgr::servers();
        let current_json = current.as_ref().map(export_json);
        let purpose = Purpose { replace: current.as_ref().and_then(|c| c["id"].as_str().map(String::from)), retest: false };
        if ans.background() {
            let guide = io::agent_guide(&servers, &folder);
            let prompt = pa::create_prompt(&a.name(), &folder, &ans, &servers, current_json.as_deref(), &guide);
            background(&id, &ans.cli, prompt, purpose)?;
            Ok(json!({ "mode": "background", "cli": ans.cli }))
        } else {
            let prompt = pa::create_prompt(&a.name(), &folder, &ans, &servers, current_json.as_deref(), "");
            in_cli(&id, prompt, current_json, purpose)?;
            Ok(json!({ "mode": "cli", "file": io::AGENT_FLOW_FILE }))
        }
    })
    .await?
    .map(Json)
}

fn mtime(path: &std::path::Path) -> i64 {
    crate::os::fs::metadata(path).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn take_work(id: &str) -> Option<(Work, Purpose)> {
    let w = with_agent(id, |s| s.work.take())?;
    match &w.0 {
        Work::File { timer, .. } => crate::rt::cancel(*timer),
        Work::Background { stop, .. } => stop.store(true, Ordering::SeqCst),
    }
    Some(w)
}

/// Typed into the agent's CLI: the guide into its folder, the agent started when needed, the request typed once
/// its CLI is quiet, then neximus-flows.json watched (once a second, only while waiting).
fn in_cli(id: &str, prompt: String, write_first: Option<String>, purpose: Purpose) -> Result<(), String> {
    let a = app::with(|x| x.agent(id)).ok_or("Agent not found.")?;
    take_work(id);
    let folder = a.folder();
    io::write_guide(&folder, &io::agent_guide(&mgr::servers(), &folder))?;
    let file = std::path::Path::new(&folder).join(io::AGENT_FLOW_FILE);
    if let Some(text) = write_first {
        crate::os::fs::write(&file, text).map_err(|e| format!("Cannot write {}: {e}", file.display()))?;
    }
    let since = mtime(&file).max(now());
    if !app::with(|x| x.manager.is_live(id)) {
        let kind = a.kind();
        let as_kind = (kind == "none").then(|| crate::agents::START_TYPES.iter().copied().find(|k| *k != "terminal" && crate::agents::agent_type(k).is_some_and(|t| crate::agents::which(t.command).is_some()))).flatten();
        if kind == "none" && as_kind.is_none() {
            return Err("No agent CLI is installed to start this agent with.".into());
        }
        crate::views::workspace::start(id, as_kind);
        if !app::with(|x| x.manager.is_live(id)) {
            return Err(format!("{} could not be started.", a.name()));
        }
    }
    let idc = id.to_string();
    let timer = crate::rt::every(1.0, move || poll_file(&idc));
    with_agent(id, |s| s.work = Some((Work::File { since, seen: 0, problem: String::new(), timer }, purpose)));
    type_when_ready(id, prompt, since);
    Ok(())
}

/// Types `text` into the agent's CLI once it is quiet (a CLI that just started draws its screen first), then Enter.
fn type_when_ready(id: &str, text: String, since: i64) {
    let id = id.to_string();
    let asked = now();
    crate::rt::every(0.5, move || {
        let current = with_agent(&id, |s| matches!(&s.work, Some((Work::File { since: t, .. }, _)) if *t == since));
        if !current {
            return false;
        }
        let Some(s) = app::with(|a| a.manager.session(&id)) else { return false };
        if !s.is_live() {
            take_work(&id);
            note(&id, "The agent stopped before the request could be typed.", true);
            return false;
        }
        let settled = now() - s.started_at > 3000 && s.activity() != Some(crate::term::Activity::Working);
        if !settled && now() - asked < 25_000 {
            return true;
        }
        s.write(format!("\x1b[200~{}\x1b[201~", text.replace("\x1b[201~", "")).as_bytes());
        let s2 = s.clone();
        crate::rt::later(0.3, move || s2.write(b"\r"));
        false
    });
}

/// Once a second while waiting: the file written after the request, parsed without errors, is ready to preview.
fn poll_file(id: &str) -> bool {
    let Some((since, seen)) = with_agent(id, |s| match &s.work {
        Some((Work::File { since, seen, .. }, _)) => Some((*since, *seen)),
        _ => None,
    }) else {
        return false;
    };
    if now() - since > WAIT_LIMIT_MS {
        take_work(id);
        note(id, &format!("Stopped waiting for {} after 30 minutes.", io::AGENT_FLOW_FILE), true);
        return false;
    }
    let Some(folder) = app::with(|a| a.agent(id)).map(|a| a.folder()) else {
        take_work(id);
        return false;
    };
    let file = std::path::Path::new(&folder).join(io::AGENT_FLOW_FILE);
    let m = mtime(&file);
    if !pa::fresh(m, since) {
        return true;
    }
    // written: wait until it stays the same for a second (the agent may still be writing)
    if m != seen {
        with_agent(id, |s| {
            if let Some((Work::File { seen, .. }, _)) = s.work.as_mut() {
                *seen = m;
            }
        });
        return true;
    }
    let text = crate::os::fs::read_to_string(&file).unwrap_or_default();
    match io::parse_import(&text, &mgr::servers()) {
        Ok(_) => {
            // (the timer ends by returning false: take the work without cancelling it)
            let purpose = with_agent(id, |s| s.work.take()).map(|w| w.1).unwrap_or_default();
            with_agent(id, |s| s.ready = Some(Ready { text, source: format!("its file {}", io::AGENT_FLOW_FILE), purpose, at: now() }));
            false
        }
        Err(e) => {
            // the first problem itself (the list starts with "The file has 3 problems:")
            let first = e.lines().map(|l| l.trim_start_matches("- ")).find(|l| !l.ends_with(':')).or_else(|| e.lines().next()).unwrap_or("");
            let first = first.split("; use one of").next().unwrap_or(first);
            let first: String = if first.chars().count() > 120 { format!("{}…", first.chars().take(120).collect::<String>()) } else { first.to_string() };
            with_agent(id, |s| {
                if let Some((Work::File { problem, .. }, _)) = s.work.as_mut() {
                    *problem = format!("{} has problems: {first}", io::AGENT_FLOW_FILE);
                }
            });
            true
        }
    }
}

/// One run of an agent CLI in the project folder; its answer holds the flow.
fn background(id: &str, cli: &str, prompt: String, purpose: Purpose) -> Result<(), String> {
    let a = app::with(|x| x.agent(id)).ok_or("Agent not found.")?;
    take_work(id);
    let (program, args) = nl::command(cli, &prompt).ok_or("No agent CLI (claude, codex, gemini) is installed for a background run.")?;
    let stop = Arc::new(AtomicBool::new(false));
    with_agent(id, |s| s.work = Some((Work::Background { stop: stop.clone(), cli: cli.to_string() }, purpose)));
    let folder = a.folder();
    let idc = id.to_string();
    let source = format!("{cli}, in the background");
    std::thread::spawn(move || {
        let r = nl::run_in(&program, &args, Some(std::path::Path::new(&folder)), BACKGROUND_TIMEOUT, stop.clone());
        crate::rt::post(move || background_done(&idc, &stop, r, source));
    });
    Ok(())
}

fn background_done(id: &str, run: &Arc<AtomicBool>, r: Result<String, String>, source: String) {
    // stopped, or another request of the agent took its place
    let current = with_agent(id, |s| matches!(&s.work, Some((Work::Background { stop, .. }, _)) if Arc::ptr_eq(stop, run)));
    if !current || run.load(Ordering::SeqCst) {
        return;
    }
    let purpose = with_agent(id, |s| s.work.take()).map(|w| w.1).unwrap_or_default();
    match r.and_then(|answer| pa::extract_flow_json(&answer)) {
        Ok(text) => with_agent(id, |s| s.ready = Some(Ready { text, source, purpose, at: now() })),
        Err(e) => {
            let short: String = e.chars().take(300).collect();
            note(id, &format!("The background run gave no flow: {short}"), true);
        }
    }
}

async fn pagent_stop(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || {
        take_work(&id);
        with_agent(&id, |s| s.ready = None);
        note(&id, "", false);
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

/// The flow of a file as a flow to show and test (ids, positions, the link to the agent); Err lists the problems.
fn parse_for(text: &str, agent_id: &str, replace: Option<&str>) -> Result<(Value, Vec<String>, usize), String> {
    let r = io::parse_import(text, &mgr::servers())?;
    let count = r.flows.len();
    let first = r.flows.into_iter().next().ok_or("The file has no flows.")?;
    let existing = replace.and_then(mgr::get_flow);
    let flow = kflow::normalize_flow(&pa::prepare_save(&first, agent_id, true, existing.as_ref()), existing.as_ref());
    Ok((flow, r.warnings, count))
}

/// POST /api/publish/agent/:agent/preview {from: "ready" | "file" | "linked"}: what to show in the preview.
/// "ready": what the agent wrote last (taken), "file": its neximus-flows.json even with problems, "linked": its
/// saved flow (Test (dry run)).
async fn pagent_preview(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Response> {
    let from = body.and_then(|b| b.0["from"].as_str().map(String::from)).unwrap_or_else(|| "ready".into());
    let v = on_ui(move || -> ApiResult<Value> {
        let a = agent_of(&id)?;
        let (text, source, purpose) = match from.as_str() {
            "linked" => {
                let f = pa::linked_flow(&mgr::flows(), &id).ok_or_else(|| ApiError::not_found("This agent has no flow yet."))?;
                (export_json(&f), "its saved flow".to_string(), Purpose { replace: f["id"].as_str().map(String::from), retest: true })
            }
            "file" => {
                let file = std::path::Path::new(&a.folder()).join(io::AGENT_FLOW_FILE);
                let text = crate::os::fs::read_to_string(&file).map_err(|_| ApiError::not_found(format!("{} is not there.", file.display())))?;
                let purpose = take_work(&id).map(|w| w.1).unwrap_or_default();
                (text, format!("its file {}", io::AGENT_FLOW_FILE), purpose)
            }
            _ => {
                let r = with_agent(&id, |s| s.ready.take()).ok_or_else(|| ApiError::not_found("The agent has not written a flow yet."))?;
                (r.text, r.source, r.purpose)
            }
        };
        let replace_flow = purpose.replace.as_deref().and_then(mgr::get_flow);
        let attempts = with_agent(&id, |s| s.attempts);
        let mut v = json!({
            "agent": { "id": id, "name": a.name() }, "source": source, "text": text,
            "replace": purpose.replace, "replaceName": replace_flow.as_ref().map(|f| f["name"].clone()),
            "retest": purpose.retest, "attempts": attempts, "maxAutoFix": pa::MAX_AUTO_FIX,
            "autoFix": replace_flow.as_ref().map(pa::auto_fix_on).unwrap_or(true),
        });
        match parse_for(&text, &id, purpose.replace.as_deref()) {
            Ok((flow, warnings, count)) => {
                v["flow"] = flow;
                v["warnings"] = json!(warnings);
                v["count"] = json!(count);
                v["problems"] = json!([]);
            }
            Err(e) => {
                v["flow"] = Value::Null;
                v["warnings"] = json!([]);
                v["problems"] = json!(e.lines().map(|l| l.trim_start_matches("- ").to_string()).filter(|l| !l.is_empty()).collect::<Vec<_>>());
            }
        }
        Ok(v)
    })
    .await??;
    Ok(no_store(v))
}

/// Sends a failure back to the agent: typed into its CLI (the flow written to its file first) or one background run.
fn ask_fix(id: &str, flow: &Value, why: &str, dry: bool, attempt: u32, replace: Option<String>) -> Result<(), String> {
    let a = app::with(|x| x.agent(id)).ok_or("Agent not found.")?;
    let ans = saved_answers(id, &a.folder());
    let text = export_json(flow);
    let name = flow["name"].as_str().unwrap_or("Publish").to_string();
    // the corrected flow is tested at once (a dry run changes nothing), so the fixes go on by themselves
    let purpose = Purpose { replace, retest: true };
    if ans.background() || only_background(&a.kind()) {
        let cli = pa::background_cli(&a.kind(), &nl::available(), &ans.cli).ok_or("No agent CLI is installed to fix the flow in the background.")?;
        let guide = io::agent_guide(&mgr::servers(), &a.folder());
        background(id, &cli, pa::fix_prompt(&name, &text, why, dry, attempt, true, &guide), purpose)
    } else {
        in_cli(id, pa::fix_prompt(&name, &text, why, dry, attempt, false, ""), Some(text), purpose)
    }
}

/// POST /api/publish/agent/:agent/fix {flow, why, dry, replace, auto}: the agent fixes the flow. `auto`: an
/// automatic fix (counted; refused after the limit), else the user asked (the count starts again).
async fn pagent_fix(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        agent_of(&id)?;
        let why = body["why"].as_str().unwrap_or("").trim().to_string();
        if why.is_empty() {
            return Err(ApiError::bad("Nothing to fix: run Test (dry run) first."));
        }
        let auto = truthy(&body["auto"]);
        let attempt = with_agent(&id, |s| {
            if !auto {
                s.attempts = 0;
            }
            if s.attempts >= pa::MAX_AUTO_FIX {
                return None;
            }
            s.attempts += 1;
            Some(s.attempts)
        });
        let Some(n) = attempt else {
            let text = format!("Auto-fix stopped after {} attempts in a row: fix the flow in Publish after saving, or ask the agent again.", pa::MAX_AUTO_FIX);
            note(&id, &text, true);
            return Err(ApiError(StatusCode::CONFLICT, text));
        };
        let replace = body["replace"].as_str().filter(|s| !s.is_empty()).map(String::from);
        // the flow as shown; a file with problems has none: the agent gets the problems and rewrites its file
        let flow = if body["flow"].is_object() { body["flow"].clone() } else { json!({ "name": "Publish", "nodes": [], "edges": [] }) };
        ask_fix(&id, &flow, &why, truthy(&body["dry"]), n, replace)?;
        Ok(json!({ "attempt": n, "max": pa::MAX_AUTO_FIX }))
    })
    .await?
    .map(Json)
}

/// POST /api/publish/agent/:agent/save {flow, autoFix, replace}: kept inactive and linked to the agent.
async fn pagent_save(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        agent_of(&id)?;
        let mut f = body["flow"].clone();
        if !f["nodes"].is_array() {
            return Err(ApiError::bad("Which flow?"));
        }
        f["autoFix"] = json!(body["autoFix"].as_bool().unwrap_or(true));
        f["active"] = json!(false);
        f["agentId"] = json!(id);
        let replace = body["replace"].as_str().and_then(mgr::get_flow);
        let saved = match replace {
            Some(r) => {
                f["id"] = r["id"].clone();
                mgr::update_flow(&f)
            }
            None => {
                if let Some(o) = f.as_object_mut() {
                    o.remove("id");
                }
                mgr::import_flows(std::slice::from_ref(&f)).into_iter().next()
            }
        };
        let saved = saved.ok_or_else(|| ApiError::bad("The flow could not be saved."))?;
        note(&id, "", false);
        Ok(json!({ "id": saved["id"], "name": saved["name"] }))
    })
    .await?
    .map(Json)
}

/// A run ended: the Notify nodes become notifications for the browsers; a failed run of a flow linked to an agent
/// goes back to that agent (auto-fix, at most 3 times in a row).
fn run_finished(run: &Value) {
    // Notify nodes: the engine logs "Notification: <title>\n<message>"
    for n in run["snapshot"]["nodes"].as_array().cloned().unwrap_or_default() {
        if n["type"] != "notify.desktop" {
            continue;
        }
        let st = &run["nodes"][n["id"].as_str().unwrap_or("")];
        if st["state"] != "success" {
            continue;
        }
        if let Some(rest) = st["log"].as_str().unwrap_or("").strip_prefix("Notification: ") {
            let (title, message) = rest.split_once('\n').unwrap_or((rest, ""));
            let notice = json!({ "id": format!("{}:{}", run["id"].as_str().unwrap_or(""), n["id"].as_str().unwrap_or("")), "title": title, "message": message.trim_end(), "at": now(), "flowId": run["flowId"] });
            PA.with(|p| {
                let mut p = p.borrow_mut();
                p.notices.push(notice);
                let extra = p.notices.len().saturating_sub(NOTICES);
                p.notices.drain(..extra);
            });
        }
    }
    if truthy(&run["dryRun"]) {
        return;
    }
    let fid = run["flowId"].as_str().unwrap_or("").to_string();
    let Some(flow) = mgr::get_flow(&fid) else { return };
    let Some(id) = flow["agentId"].as_str().map(String::from) else { return };
    match run["state"].as_str() {
        Some("success") => {
            with_agent(&id, |s| s.attempts = 0);
            note(&id, "", false);
        }
        Some("failed") => {
            let name = flow["name"].as_str().unwrap_or("").to_string();
            if !pa::auto_fix_on(&flow) || with_agent(&id, |s| s.work.is_some()) {
                return;
            }
            let n = with_agent(&id, |s| {
                (s.attempts < pa::MAX_AUTO_FIX).then(|| {
                    s.attempts += 1;
                    s.attempts
                })
            });
            match n {
                Some(n) => match ask_fix(&id, &flow, &pa::failure_summary(run), false, n, Some(fid)) {
                    Ok(()) => note(&id, &format!("{name} failed: the agent is fixing it ({n}/{})", pa::MAX_AUTO_FIX), false),
                    Err(e) => note(&id, &e, true),
                },
                None => note(&id, &format!("{name} failed again: auto-fix stopped after {} attempts in a row. Fix it in Publish or ask the agent again.", pa::MAX_AUTO_FIX), true),
            }
        }
        _ => {}
    }
}

// =====================================================================================================================
// Git: the repositories, GitHub, and one repository's view (legacy git-kit.ts through src/gitkit/)
// =====================================================================================================================

/// Marks an ApiError whose git ran as another user through sudo that wants the password (see `git_reply`).
const SUDO_MARK: &str = "\u{0}sudo";

fn fail(f: Fail) -> ApiError {
    match f {
        Fail::Sudo(m) => ApiError(StatusCode::FORBIDDEN, format!("{m}{SUDO_MARK}")),
        Fail::Msg(m) => ApiError::bad(m),
    }
}

/// A git answer as the pages expect it; a sudo failure is a 403 with `needsSudo` (web/js/sudo.js asks for the
/// password and sends the request again).
fn git_reply(r: Result<Value, ApiError>) -> Response {
    match r {
        Ok(v) => no_store(v),
        Err(ApiError(code, msg)) if msg.ends_with(SUDO_MARK) => (code, Json(json!({ "error": msg.trim_end_matches(SUDO_MARK), "needsSudo": true }))).into_response(),
        Err(e) => e.into_response(),
    }
}

fn github_view() -> Value {
    let saved = app::with(|a| a.store.setting(github::SETTING)).unwrap_or(Value::Null);
    let st = github::load();
    if !st.connected {
        return json!({ "connected": false });
    }
    json!({ "connected": true, "login": st.login, "name": st.name, "avatar": saved["avatar"], "scopes": saved["scopes"] })
}

fn custom_repos() -> Vec<Value> {
    app::with(|a| a.store.setting("gitRepos")).and_then(|v| v.as_array().cloned()).unwrap_or_default()
}

fn repo_list() -> Value {
    let agents: Vec<Value> = app::with(|a| a.agents.clone())
        .iter()
        .map(|a| json!({ "id": format!("a-{}", a.id()), "agentId": a.id(), "name": a.name(), "folder": a.folder(), "type": a.kind(), "worktreeOf": a.0["worktreeOf"], "branch": a.0["branch"] }))
        .collect();
    json!({
        "agents": agents,
        "custom": custom_repos().iter().map(|r| json!({ "id": r["id"], "name": r["name"], "folder": r["folder"] })).collect::<Vec<_>>(),
        "github": github_view(),
        "git": gitkit::find_git().is_some(),
    })
}

/// Where git runs for a repository id: "a-<agent>" is an agent's folder (as its "Run as" user), else a folder
/// added in the Git menu.
fn target_of(id: &str) -> Result<Target, ApiError> {
    // (the GitHub token, decrypted once into memory, for push / pull / fetch)
    github::load();
    if let Some(agent) = id.strip_prefix("a-") {
        let a = agent_of(agent)?;
        return Ok(Target { folder: a.folder(), run_as: a.run_as() });
    }
    let r = custom_repos().into_iter().find(|r| r["id"].as_str() == Some(id)).ok_or_else(|| ApiError::not_found("Repository not found."))?;
    Ok(Target { folder: r["folder"].as_str().unwrap_or("").to_string(), run_as: String::new() })
}

async fn git_repos() -> ApiResult<Response> {
    Ok(no_store(on_ui(repo_list).await?))
}

/// Adds a folder to the "gitRepos" setting (as the desktop's Git menu keeps it, with the time it was added).
fn add_custom_repo(folder: &str, name: &str) -> Value {
    let repo = json!({ "id": crate::agents::uuid(), "name": name, "folder": folder, "addedAt": kflow::now_ms() });
    let mut list = custom_repos();
    list.push(repo.clone());
    app::with(|a| a.store.set_setting("gitRepos", &Value::Array(list)));
    json!({ "id": repo["id"], "name": name, "folder": folder })
}

fn base_name(folder: &str) -> String {
    std::path::Path::new(folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.to_string())
}

async fn git_add_repo(Json(body): Json<Value>) -> ApiResult<Response> {
    let input = body["folder"].as_str().unwrap_or("").trim().trim_matches('"').to_string();
    if input.is_empty() || !input.starts_with('/') {
        return Err(ApiError::bad("Give the full path of the folder."));
    }
    let folder = std::path::Path::new(&input).canonicalize().map(|p| p.to_string_lossy().into_owned()).unwrap_or(input.clone());
    if !std::path::Path::new(&folder).nx_is_dir() {
        return Err(ApiError::bad(format!("Folder does not exist: {folder}")));
    }
    let name: String = body["name"].as_str().unwrap_or("").trim().chars().take(80).collect();
    on_ui(move || {
        if let Some(r) = custom_repos().iter().find(|r| r["folder"].as_str() == Some(folder.as_str())) {
            let mut v = repo_list();
            v["repo"] = json!({ "id": r["id"], "name": r["name"], "folder": r["folder"] });
            return Json(v).into_response();
        }
        let repo = add_custom_repo(&folder, if name.is_empty() { base_name(&folder) } else { name }.as_str());
        let mut v = repo_list();
        v["repo"] = repo;
        created(v)
    })
    .await
}

async fn git_remove_repo(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || {
        let list: Vec<Value> = custom_repos().into_iter().filter(|r| r["id"].as_str() != Some(id.as_str())).collect();
        app::with(|a| a.store.set_setting("gitRepos", &Value::Array(list)));
        Json(repo_list())
    })
    .await
}

async fn git_clone(Json(body): Json<Value>) -> Response {
    let r = async {
        let parent = body["parent"].as_str().unwrap_or("").trim().to_string();
        if parent.is_empty() || !std::path::Path::new(&parent).nx_is_dir() {
            return Err(ApiError::bad("Choose an existing folder to clone into."));
        }
        let (url, name) = (body["url"].as_str().unwrap_or("").to_string(), body["name"].as_str().unwrap_or("").to_string());
        on_ui(|| github::load()).await?;
        let folder = blocking(move || gitkit::clone(&parent, &url, &name)).await?.map_err(fail)?;
        on_ui(move || {
            let mut v = repo_list();
            v["repo"] = add_custom_repo(&folder, &base_name(&folder));
            v["github"] = github_view();
            v
        })
        .await
    }
    .await;
    match r {
        Ok(v) => created(v),
        Err(e) => git_reply(Err(e)),
    }
}

async fn github_status_route() -> ApiResult<Response> {
    Ok(no_store(on_ui(github_view).await?))
}

async fn github_connect(Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let token = body["token"].as_str().unwrap_or("").to_string();
    let saved = blocking(move || github::connect(&token)).await??;
    on_ui(move || {
        app::with(|a| a.store.set_setting(github::SETTING, &saved));
        Json(github_view())
    })
    .await
}

async fn github_disconnect() -> ApiResult<Json<Value>> {
    on_ui(|| {
        app::with(|a| a.store.set_setting(github::SETTING, &json!({})));
        github::forget();
        Json(github_view())
    })
    .await
}

// ----- one repository -----

fn status_view(s: &gitkit::Status, root: &str, last: Option<Value>) -> Value {
    let files: Vec<Value> = s
        .files
        .iter()
        .map(|f| {
            let mut v = json!({ "path": f.path, "index": f.index.to_string(), "worktree": f.worktree.to_string(), "staged": f.index != '.' && !f.untracked, "untracked": f.untracked, "conflict": f.conflict });
            if let Some(from) = &f.from {
                v["from"] = json!(from);
            }
            v
        })
        .collect();
    json!({
        "repo": true, "root": root, "branch": s.branch, "head": s.head, "upstream": s.upstream, "ahead": s.ahead, "behind": s.behind,
        "files": files, "more": s.more, "remotes": s.remotes, "identity": s.identity, "merging": s.merging, "lastCommit": last,
    })
}

fn state_view(t: &Target) -> Result<Value, ApiError> {
    let st = gitkit::state(t).map_err(fail)?;
    if !st.status.repo {
        return Ok(json!({ "status": { "repo": false } }));
    }
    let root = gitkit::run0(t, &["rev-parse", "--show-toplevel"]).map(|p| p.stdout.trim().to_string()).unwrap_or_default();
    let last = gitkit::run0(t, &["log", "-1", "--format=%h%x00%s%x00%an%x00%cI"]).ok().filter(|p| p.code == 0).and_then(|p| {
        let f: Vec<&str> = p.stdout.trim().split('\0').collect();
        (!f[0].is_empty()).then(|| json!({ "hash": f[0], "subject": f.get(1).unwrap_or(&""), "author": f.get(2).unwrap_or(&""), "date": f.get(3).unwrap_or(&"") }))
    });
    Ok(json!({
        "status": status_view(&st.status, &root, last),
        "headSha": st.head_sha,
        "branches": st.branches.iter().map(|b| json!({ "name": b.name, "sha": b.sha, "upstream": b.upstream, "gone": b.gone, "ahead": b.ahead, "behind": b.behind, "current": b.current, "date": b.date })).collect::<Vec<_>>(),
        "remoteBranches": st.remote_branches.iter().map(|b| json!({ "name": b.name, "remote": b.remote, "branch": b.branch, "sha": b.sha, "date": b.date })).collect::<Vec<_>>(),
        "tags": st.tags.iter().map(|t| json!({ "name": t.name, "sha": t.sha, "annotated": t.annotated })).collect::<Vec<_>>(),
        "stashes": st.stashes.iter().map(|s| json!({ "ref": s.r#ref, "sha": s.sha, "date": s.date, "message": s.message })).collect::<Vec<_>>(),
        "remotes": st.remotes.iter().map(|r| json!({ "name": r.name, "fetch": r.fetch, "push": r.push, "github": r.github.as_ref().map(|(o, n)| json!({ "owner": o, "repo": n })) })).collect::<Vec<_>>(),
        "operation": st.operation,
    }))
}

/// Runs `f` with the repository's target, off the app's thread.
async fn with_repo(repo: String, f: impl FnOnce(&Target) -> Result<Value, ApiError> + Send + 'static) -> Response {
    let r = async {
        let t = on_ui(move || target_of(&repo)).await??;
        blocking(move || f(&t)).await?
    }
    .await;
    git_reply(r)
}

type Q = Query<HashMap<String, String>>;

fn q(q: &HashMap<String, String>, k: &str) -> String {
    q.get(k).cloned().unwrap_or_default()
}

fn file_arg(path: &str) -> Result<(), ApiError> {
    if path.is_empty() || path.contains('\0') {
        return Err(ApiError::bad("Which file?"));
    }
    Ok(())
}

async fn git_state(Path(repo): Path<String>) -> Response {
    with_repo(repo, state_view).await
}

async fn git_log(Path(repo): Path<String>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let skip = qs.get("skip").and_then(|s| s.parse().ok()).unwrap_or(0);
        let limit = qs.get("limit").and_then(|s| s.parse().ok()).unwrap_or(gitkit::LOG_PAGE);
        let (commits, more) = gitkit::log(t, skip, limit).map_err(fail)?;
        Ok(json!({ "commits": commits.iter().map(|c| json!({ "sha": c.sha, "parents": c.parents, "author": c.author, "email": c.email, "date": c.date, "subject": c.subject })).collect::<Vec<_>>(), "more": more }))
    })
    .await
}

async fn git_commit(Path(repo): Path<String>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let d = gitkit::commit_detail(t, &q(&qs, "sha")).map_err(|e| match e {
            Fail::Msg(m) => ApiError::not_found(m),
            other => fail(other),
        })?;
        // (the committer's e-mail, which the kit does not keep)
        let cemail = gitkit::run0(t, &["show", "-s", "--format=%ce", &d.sha, "--"]).map(|p| p.stdout.trim().to_string()).unwrap_or_default();
        Ok(json!({
            "sha": d.sha, "parents": d.parents, "author": d.author, "email": d.email, "date": d.date, "committer": d.committer,
            "committerEmail": cemail, "committerDate": d.committer_date, "message": d.message,
            "files": d.files.iter().map(|f| json!({ "path": f.path, "from": f.from, "status": f.status.to_string(), "add": f.add, "del": f.del })).collect::<Vec<_>>(),
        }))
    })
    .await
}

async fn git_diff(Path(repo): Path<String>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let path = q(&qs, "path");
        let dq = gitkit::DiffQuery {
            path: path.clone(),
            from: qs.get("from").cloned().filter(|s| !s.is_empty()),
            sha: qs.get("sha").cloned().filter(|s| !s.is_empty()),
            staged: matches!(qs.get("staged").map(String::as_str), Some("1" | "true")),
            // the page asks for 3 lines of context, or the whole file
            full: qs.get("context").and_then(|c| c.parse::<u32>().ok()).is_some_and(|c| c > 3),
        };
        let d = gitkit::diff(t, &dq).map_err(fail)?;
        let mut v = json!({ "path": path, "diff": d.diff, "cut": d.cut, "binary": d.binary });
        if d.untracked {
            v["untracked"] = json!(true);
        }
        Ok(v)
    })
    .await
}

async fn git_history(Path(repo): Path<String>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let path = q(&qs, "path");
        file_arg(&path)?;
        let list = gitkit::history(t, &path).map_err(fail)?;
        Ok(json!({ "path": path, "commits": list.iter().map(|c| json!({ "sha": c.sha, "author": c.author, "email": c.email, "date": c.date, "subject": c.subject, "status": c.status.to_string(), "path": c.path, "from": c.from })).collect::<Vec<_>>() }))
    })
    .await
}

async fn git_blame(Path(repo): Path<String>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let path = q(&qs, "path");
        file_arg(&path)?;
        let rev = qs.get("rev").cloned();
        let b = gitkit::blame(t, &path, rev.as_deref()).map_err(fail)?;
        let commits: serde_json::Map<String, Value> = b.commits.iter().map(|(k, c)| (k.clone(), json!({ "author": c.author, "date": c.date, "summary": c.summary }))).collect();
        Ok(json!({ "path": path, "commits": commits, "lines": b.lines.iter().map(|(sha, line, text)| json!({ "sha": sha, "line": line, "text": text })).collect::<Vec<_>>() }))
    })
    .await
}

async fn git_conflict(Path(repo): Path<String>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let path = q(&qs, "path");
        file_arg(&path)?;
        let c = gitkit::conflict(t, &path).map_err(fail)?;
        // the common base (stage 1), which the kit does not read
        let base = gitkit::run0(t, &["show", &format!(":1:{path}")]).ok().filter(|p| p.code == 0).map(|p| p.stdout);
        Ok(json!({ "path": c.path, "base": base, "ours": c.ours, "theirs": c.theirs, "working": c.working }))
    })
    .await
}

async fn git_rebase_list(Path(repo): Path<String>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let (base, commits, merges) = gitkit::rebase_list(t, &q(&qs, "sha")).map_err(fail)?;
        Ok(json!({ "base": base, "commits": commits.iter().map(|c| json!({ "sha": c.sha, "merge": c.merge, "subject": c.subject })).collect::<Vec<_>>(), "merges": merges }))
    })
    .await
}

async fn git_head_message(Path(repo): Path<String>) -> Response {
    with_repo(repo, |t| Ok(json!({ "message": gitkit::head_message(t).map_err(fail)? }))).await
}

/// The worktrees of the repository (`git worktree list --porcelain`), for the parallel agents.
async fn git_worktrees(Path(repo): Path<String>) -> Response {
    with_repo(repo, |t| {
        let out = gitkit::ok0(t, &["worktree", "list", "--porcelain"]).map_err(fail)?;
        let mut list: Vec<Value> = Vec::new();
        for block in out.split("\n\n") {
            let mut w = json!({});
            for line in block.lines() {
                if let Some(p) = line.strip_prefix("worktree ") {
                    w["path"] = json!(p);
                } else if let Some(h) = line.strip_prefix("HEAD ") {
                    w["head"] = json!(h);
                } else if let Some(b) = line.strip_prefix("branch ") {
                    w["branch"] = json!(b.strip_prefix("refs/heads/").unwrap_or(b));
                } else if let Some(word) = ["detached", "bare", "locked", "prunable"].iter().find(|w| line.starts_with(**w)) {
                    w[*word] = json!(true);
                }
            }
            if w["path"].is_string() {
                list.push(w);
            }
        }
        Ok(json!({ "worktrees": list }))
    })
    .await
}

// ----- GitHub pull requests of a repository whose remote is on github.com -----

/// (remote name, owner, repository) of the GitHub remote to use: the one asked for, else upstream, origin, any.
fn github_remote(t: &Target, name: &str) -> Result<(String, String, String), ApiError> {
    let st = gitkit::state(t).map_err(fail)?;
    let gh: Vec<&gitkit::Remote> = st.remotes.iter().filter(|r| r.github.is_some()).collect();
    let r = gh
        .iter()
        .find(|r| r.name == name)
        .or_else(|| gh.iter().find(|r| r.name == "upstream"))
        .or_else(|| gh.iter().find(|r| r.name == "origin"))
        .or_else(|| gh.first())
        .ok_or_else(|| ApiError::bad("This repository has no GitHub remote."))?;
    let (o, n) = r.github.clone().unwrap_or_default();
    Ok((r.name.clone(), o, n))
}

fn pull_json(p: &github::Pull) -> Value {
    json!({
        "number": p.number, "title": p.title, "state": p.state, "draft": p.draft, "user": p.user, "head": p.head, "headRepo": p.head_repo,
        "base": p.base, "baseRepo": p.base_repo, "url": p.url,
    })
}

async fn git_pulls(Path(repo): Path<String>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let (remote, owner, name) = github_remote(t, &q(&qs, "remote"))?;
        let pulls = github::pulls(&owner, &name)?;
        Ok(json!({ "remote": remote, "slug": { "owner": owner, "repo": name }, "pulls": pulls.iter().map(pull_json).collect::<Vec<_>>() }))
    })
    .await
}

async fn git_pull(Path((repo, number)): Path<(String, String)>, Query(qs): Q) -> Response {
    with_repo(repo, move |t| {
        let (_, owner, name) = github_remote(t, &q(&qs, "remote"))?;
        let n: u64 = number.parse().map_err(|_| ApiError::bad("Which pull request?"))?;
        let d = github::pull(&owner, &name, n)?;
        let mut v = pull_json(&d.pull);
        v["body"] = json!(d.body);
        v["mergeableState"] = json!(d.mergeable_state);
        v["additions"] = json!(d.additions);
        v["deletions"] = json!(d.deletions);
        v["changedFiles"] = json!(d.changed_files);
        v["commits"] = json!(d.commits);
        v["checks"] = json!(d.checks.iter().map(|c| json!({ "name": c.name, "status": c.status, "conclusion": c.conclusion, "url": c.url })).collect::<Vec<_>>());
        v["reviews"] = json!(d.reviews.iter().map(|(u, s)| json!({ "user": u, "state": s })).collect::<Vec<_>>());
        Ok(v)
    })
    .await
}

async fn git_create_pull(Path(repo): Path<String>, Json(b): Json<Value>) -> Response {
    let mut r = with_repo(repo, move |t| {
        let (_, owner, name) = github_remote(t, b["remote"].as_str().unwrap_or(""))?;
        let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
        let p = github::create_pull(&owner, &name, &s("title"), &s("head"), &s("base"), &s("body"), truthy(&b["draft"]))?;
        Ok(pull_json(&p))
    })
    .await;
    if r.status() == StatusCode::OK {
        *r.status_mut() = StatusCode::CREATED;
    }
    r
}

// ----- every other action: POST /api/git/r/<repo>/<action> with its arguments as JSON -----

fn output(r: gitkit::R<String>) -> Result<Value, ApiError> {
    r.map(|o| json!({ "output": o })).map_err(fail)
}

fn done(r: gitkit::R<gitkit::Done>) -> Result<Value, ApiError> {
    r.map(|d| if d.conflicts { json!({ "output": d.output, "conflicts": true }) } else { json!({ "output": d.output }) }).map_err(fail)
}

fn ok(r: gitkit::R<String>) -> Result<Value, ApiError> {
    r.map(|_| json!({ "ok": true })).map_err(fail)
}

fn paths(b: &Value) -> Vec<String> {
    b["paths"].as_array().map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).collect()).unwrap_or_default()
}

fn run_action(t: &Target, action: &str, b: &Value) -> Result<Value, ApiError> {
    let s = |k: &str| b[k].as_str().unwrap_or("").to_string();
    let opt = |k: &str| b[k].as_str().filter(|v| !v.is_empty()).map(String::from);
    let flag = |k: &str| truthy(&b[k]);
    let remote_or_origin = || opt("remote").unwrap_or_else(|| "origin".into());
    match action {
        "init" => output(gitkit::init(t)),
        "stage" => ok(gitkit::stage(t, &paths(b))),
        "unstage" => ok(gitkit::unstage(t, &paths(b))),
        "stage-all" => ok(gitkit::stage_all(t)),
        "unstage-all" => ok(gitkit::unstage_all(t)),
        "discard" => ok(gitkit::discard(t, &paths(b))),
        "discard-all" => ok(gitkit::discard_all(t)),
        "patch" => ok(gitkit::apply_patch(t, &s("patch"), &s("mode"))),
        "commit" => output(gitkit::commit_staged(t, &s("message"), flag("amend"))),
        "checkout" => output(gitkit::checkout(t, &s("name"), opt("remote").as_deref(), flag("detach"))),
        "branch" => output(gitkit::create_branch(t, &s("name"), opt("start").as_deref(), flag("checkout"))),
        "delete-branch" => output(gitkit::delete_branch(t, &s("name"), flag("force"))),
        "rename-branch" => output(gitkit::rename_branch(t, &s("name"), &s("to"))),
        "upstream" => output(gitkit::set_upstream(t, &s("name"), opt("upstream").as_deref())),
        "tag" => output(gitkit::create_tag(t, &s("name"), opt("at").as_deref(), &s("message"))),
        "delete-tag" => output(gitkit::delete_tag(t, &s("name"))),
        "fetch" => output(gitkit::fetch(t, opt("remote").as_deref())),
        "pull" => output(gitkit::pull(t, &s("mode"))),
        "push" => output(gitkit::push(t, opt("branch").as_deref(), opt("remote").as_deref(), flag("force"))),
        "delete-remote-branch" => output(gitkit::delete_remote_branch(t, &s("name"))),
        "push-tag" => output(gitkit::push_tag(t, &s("name"), &remote_or_origin())),
        "delete-remote-tag" => output(gitkit::delete_remote_tag(t, &s("name"), &remote_or_origin())),
        "add-remote" => output(gitkit::add_remote(t, &s("name"), &s("url"))),
        "remove-remote" => output(gitkit::remove_remote(t, &s("name"))),
        "checkout-pr" => {
            let n = b["number"].as_u64().or_else(|| b["number"].as_str().and_then(|n| n.parse().ok())).unwrap_or(0);
            output(gitkit::checkout_pull(t, &remote_or_origin(), n, &s("head"), flag("sameRepo")))
        }
        "merge" => done(gitkit::merge(t, &s("name"), flag("noFf"), flag("squash"))),
        "rebase" => done(gitkit::rebase(t, &s("onto"))),
        "cherry-pick" => done(gitkit::cherry_pick(t, &s("sha"))),
        "revert" => done(gitkit::revert(t, &s("sha"))),
        "reset" => output(gitkit::reset(t, &s("sha"), &opt("mode").unwrap_or_else(|| "mixed".into()))),
        "operation" => done(gitkit::operation(t, &s("op"), &s("action"))),
        "stash-save" => output(gitkit::stash_save(t, &s("message"), flag("untracked"), flag("keepIndex"))),
        "stash" => done(gitkit::stash(t, &s("action"), &s("ref"))),
        "resolve" => ok(gitkit::resolve(t, &s("path"), b["content"].as_str(), opt("side").as_deref())),
        "rebase-interactive" => {
            let steps: Vec<gitkit::RebaseStep> = b["steps"]
                .as_array()
                .map(|a| a.iter().map(|st| gitkit::RebaseStep { sha: st["sha"].as_str().unwrap_or("").into(), action: st["action"].as_str().unwrap_or("pick").into(), message: st["message"].as_str().unwrap_or("").into() }).collect())
                .unwrap_or_default();
            done(gitkit::rebase_interactive(t, opt("base").as_deref(), &steps))
        }
        "merge-info" => git_merge_info(t),
        "bulk" => git_bulk(t, b),
        _ => Err(ApiError::not_found(format!("Unknown git action: {action}"))),
    }
}

/// POST .../merge-info: the default branch and which local branches are merged (into HEAD, into the default
/// branch), for the warnings of a bulk branch delete; `merged` is what "Delete merged branches" offers.
fn git_merge_info(t: &Target) -> Result<Value, ApiError> {
    let st = gitkit::state(t).map_err(fail)?;
    let m = gitkit::bulk::merge_info(t, &st).map_err(fail)?;
    Ok(json!({ "default": m.default, "mergedHead": m.merged_head, "mergedDefault": m.merged_default, "merged": gitkit::bulk::merged_branches(&st, &m) }))
}

/// The most ids one bulk call takes (the page sends a long run in chunks, for its progress and Cancel).
const GIT_BULK_MAX: usize = 500;

/// POST .../bulk {action, ids, options} -> {results: [{id, ok, error, detail}]}: each id through the function of
/// its single action (gitkit::bulk::bulk_one), one after the other. Actions: branch.delete (option force),
/// branch.delete-merged (only branches merged into the default branch), remote-branch.delete, tag.delete (options
/// local, remote: also on the default remote), stash.drop (ids are stash SHAs, dropped from the highest index down,
/// so the results come in that order).
fn git_bulk(t: &Target, b: &Value) -> Result<Value, ApiError> {
    use gitkit::bulk::{self as gb, BulkOpts};
    let action = b["action"].as_str().unwrap_or("");
    let mut ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(ApiError::bad("No ids."));
    }
    if ids.len() > GIT_BULK_MAX {
        return Err(ApiError::bad(format!("At most {GIT_BULK_MAX} ids in one call.")));
    }
    if !gb::ACTIONS.contains(&action) {
        return Err(ApiError::bad(format!("Unknown action \"{action}\".")));
    }
    let opt = |k: &str| truthy(&b["options"][k]);
    let mut o = BulkOpts { force: opt("force"), local: opt("local"), ..Default::default() };
    match action {
        "tag.delete" if opt("remote") => {
            let remotes = gitkit::parse_remotes(&gitkit::run0(t, &["remote", "-v"]).map_err(fail)?.stdout);
            let r = remotes.iter().find(|r| r.name == "origin").or(remotes.first()).ok_or_else(|| ApiError::bad("This repository has no remote."))?;
            o.remote = Some(r.name.clone());
        }
        "branch.delete-merged" => {
            let st = gitkit::state(t).map_err(fail)?;
            o.default = gb::merge_info(t, &st).map_err(fail)?.default;
        }
        "stash.drop" => ids = gb::stash_order(&ids, &gb::stash_list(t).map_err(fail)?),
        _ => {}
    }
    let results: Vec<Value> = ids
        .iter()
        .map(|i| match gb::bulk_one(t, action, i, &o) {
            Ok(d) if d.is_empty() => json!({ "id": i, "ok": true }),
            Ok(d) => json!({ "id": i, "ok": true, "detail": d }),
            Err(e) => json!({ "id": i, "ok": false, "error": e.to_string() }),
        })
        .collect();
    Ok(json!({ "results": results }))
}

/// POST .../commit (the path of GET .../commit, one commit's details): commits what is staged.
async fn git_commit_staged(Path(repo): Path<String>, body: Option<Json<Value>>) -> Response {
    git_action(Path((repo, "commit".to_string())), body).await
}

async fn git_action(Path((repo, action)): Path<(String, String)>, body: Option<Json<Value>>) -> Response {
    let b = body.map(|b| b.0).unwrap_or_else(|| json!({}));
    match action.as_str() {
        // parallel agents change the agents' list (the app's thread) around git in a worktree
        "parallel-agent" => git_reply(parallel_agent(repo, b).await),
        "finish-parallel" => git_reply(finish_parallel(repo).await),
        _ => with_repo(repo, move |t| run_action(t, &action, &b)).await,
    }
}

// ----- parallel agents: a new agent on a new branch in a git worktree of an agent's repository -----

/// POST /api/git/r/a-<agent>/parallel-agent {branch}: the desktop's "Parallel agent" (src/views/review.rs).
async fn parallel_agent(repo: String, b: Value) -> Result<Value, ApiError> {
    let agent_id = repo.strip_prefix("a-").ok_or_else(|| ApiError::bad("Parallel agents start from an agent's folder."))?.to_string();
    let branch = b["branch"].as_str().unwrap_or("").trim().replace(' ', "-");
    gitkit::new_name(&branch, "branch").map_err(fail)?;
    let aid = agent_id.clone();
    let (folder, name, data) = on_ui(move || agent_of(&aid).map(|a| (a.folder(), a.name(), a.0.clone()))).await??;
    let (top, dir) = blocking({
        let folder = folder.clone();
        let branch = branch.clone();
        move || -> Result<(String, std::path::PathBuf), String> {
            let top = crate::views::git::git(&folder, &["rev-parse", "--show-toplevel"]).map_err(|_| format!("{folder} is not in a git repository."))?.trim().to_string();
            let dir = crate::views::review::add_worktree(&top, &branch)?;
            Ok((top, dir))
        }
    })
    .await??;
    on_ui(move || {
        // the same CLI and settings, in the worktree (the sub-folder of the repository the agent was in)
        let sub = std::path::Path::new(&folder).strip_prefix(&top).map(|p| p.to_path_buf()).unwrap_or_default();
        let mut data = data;
        let id = crate::agents::uuid();
        data["id"] = json!(id);
        data["name"] = json!(format!("{name} · {branch}"));
        let folder = if sub.as_os_str().is_empty() { dir.clone() } else { dir.join(sub) };
        data["folder"] = json!(folder.to_string_lossy());
        data["worktreeOf"] = json!(agent_id);
        data["branch"] = json!(branch);
        data["autoStart"] = json!(false);
        data["createdAt"] = json!(crate::agents::chrono_now());
        app::with(|a| {
            a.store.put("agents", &id, &data);
            a.reload_agents();
        });
        json!({ "agent": { "id": id, "name": data["name"], "folder": data["folder"] }, "output": format!("New agent on branch {branch} in {}", dir.display()) })
    })
    .await
}

/// POST /api/git/r/a-<agent>/finish-parallel: merges a parallel agent's branch into its parent's branch, then removes
/// the worktree, the branch and the agent (the desktop's "Merge and remove").
async fn finish_parallel(repo: String) -> Result<Value, ApiError> {
    let agent_id = repo.strip_prefix("a-").ok_or_else(|| ApiError::bad("Which agent?"))?.to_string();
    let aid = agent_id.clone();
    let (folder, parent_folder, parent_name, branch) = on_ui(move || -> ApiResult<_> {
        let a = agent_of(&aid)?;
        let parent = a.0["worktreeOf"].as_str().and_then(|p| app::with(|x| x.agent(p))).ok_or_else(|| ApiError::bad("This agent is not a parallel agent (no worktree)."))?;
        Ok((a.folder(), parent.folder(), parent.name(), a.0["branch"].as_str().unwrap_or("").to_string()))
    })
    .await??;
    let (top, wt) = blocking(move || -> Result<(String, String), String> {
        if let Ok(s) = crate::views::git::git(&folder, &["status", "--porcelain"]) {
            if !s.trim().is_empty() {
                return Err("The worktree has uncommitted changes: review and commit them first.".into());
            }
        }
        let top = crate::views::git::git(&parent_folder, &["rev-parse", "--show-toplevel"]).map(|t| t.trim().to_string()).unwrap_or(parent_folder);
        let wt = crate::views::git::git(&folder, &["rev-parse", "--show-toplevel"]).map(|t| t.trim().to_string()).unwrap_or(folder);
        Ok((top, wt))
    })
    .await??;
    // the CLI leaves the worktree before it is removed (it runs inside the folder being deleted)
    let aid = agent_id.clone();
    on_ui(move || {
        app::with(|a| a.manager.stop(&aid));
        crate::views::workspace::stop_shells(&aid);
    })
    .await?;
    let b2 = branch.clone();
    blocking(move || crate::views::review::merge_worktree(&top, &wt, &b2)).await?.map_err(|e| ApiError::bad(format!("{e}\nResolve it in {parent_name}.")))?;
    on_ui(move || {
        app::with(|a| {
            a.store.delete("agents", &agent_id);
            a.reload_agents();
        });
    })
    .await?;
    Ok(json!({ "output": format!("Merged {branch}") }))
}
