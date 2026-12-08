//! The API client (web/js/apiclient.js): src/api/ (the request model, the HTTP engine, scripts, imports, code,
//! runner, WebSocket / SSE, mock server, load test) and the store helpers of its desktop screens (src/api/view/).
//! Collections stay Postman v2.1 JSON in "apiCollections"; the page edits a request as a flat object (`req_json`).
//!
//! - `GET  /api/apiclient/state`                        workspaces, collections of the workspace, environments...
//! - `POST /api/apiclient/workspace`                    {action: set|new|rename|delete, name}
//! - `POST /api/apiclient/collections`                  {name} a new collection
//! - `POST /api/apiclient/collections/{cid}/node`       {act: newreq|newfolder|rename|dup|delete|restore|move|move-ws|mock, item?, name?}
//! - `GET|PUT /api/apiclient/collections/{cid}/settings?item=` the auth, scripts, variables, description of a collection / folder
//! - `GET  /api/apiclient/collections/{cid}/export`     a Postman file
//! - `POST /api/apiclient/import`                       {text} Postman / Insomnia / OpenAPI / HAR / curl
//! - `GET  /api/apiclient/request?col&id`               a saved request
//! - `POST /api/apiclient/save`                         {req, col?, folder?, newCollection?, asNew?}
//! - `POST /api/apiclient/send`                         {req, col?} the answer, tests, console (blocking until answered)
//! - `POST /api/apiclient/code`                         {req, col?, lang}
//! - `POST /api/apiclient/oauth`                        {req, col?} a client-credentials token
//! - `POST /api/apiclient/example`                      {req, col, resp} saves the answer as an example
//! - environments, cookies, history, runner, realtime, mock and load: see their sections below
use super::super::{on_ui, ApiError, ApiResult};
use super::{blocking, download, s, start_job};
use crate::views::api::apicore::client::{self, HttpReq};
use crate::views::api::apicore::cookies::{self, Cookie, Jar};
use crate::views::api::apicore::exec::{self, Executed};
use crate::views::api::apicore::load::{self, Config, Run, Summary};
use crate::views::api::apicore::mock::{self, Captured, Route};
use crate::views::api::apicore::model::{self, Auth, Body, Kv, Req, Settings, Var};
use crate::views::api::apicore::runner::{self, Plan, Progress};
use crate::views::api::apicore::ws as rtws;
use crate::views::api::apicore::{codegen, import, oauth, vars};
use crate::views::api::apiview as av;
use crate::views::tools::tools_core::http;
use axum::extract::{Path, Query};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex};

pub fn routes() -> Router {
    Router::new()
        .route("/api/apiclient/state", get(state))
        .route("/api/apiclient/workspace", post(workspace))
        .route("/api/apiclient/collections", post(new_collection))
        .route("/api/apiclient/collections/{cid}/node", post(node))
        .route("/api/apiclient/collections/{cid}/settings", get(settings_get).put(settings_put))
        .route("/api/apiclient/collections/{cid}/export", get(export_collection))
        .route("/api/apiclient/import", post(import_text))
        .route("/api/apiclient/request", get(request))
        .route("/api/apiclient/save", post(save))
        .route("/api/apiclient/send", post(send))
        .route("/api/apiclient/code", post(code))
        .route("/api/apiclient/oauth", post(oauth_token))
        .route("/api/apiclient/example", post(save_example))
        .route("/api/apiclient/env", post(env_new))
        .route("/api/apiclient/env/active", post(env_activate))
        .route("/api/apiclient/env/{id}", get(env_get).put(env_put).delete(env_delete))
        .route("/api/apiclient/env/{id}/action", post(env_action))
        .route("/api/apiclient/env/{id}/export", get(env_export))
        .route("/api/apiclient/cookies", get(cookies_get).post(cookie_add).delete(cookies_clear))
        .route("/api/apiclient/cookies/{i}", delete(cookie_delete))
        .route("/api/apiclient/history", get(history).delete(history_clear))
        .route("/api/apiclient/history/{id}", delete(history_delete))
        .route("/api/apiclient/run", post(run))
        .route("/api/apiclient/rt/connect", post(rt_connect))
        .route("/api/apiclient/rt/{job}/send", post(rt_send))
        .route("/api/apiclient/mock", get(mock_state))
        .route("/api/apiclient/mock/start", post(mock_start))
        .route("/api/apiclient/mock/stop", post(mock_stop))
        .route("/api/apiclient/mock/clear", post(mock_clear))
        .route("/api/apiclient/mock/routes", post(mock_routes))
        .route("/api/apiclient/mock/from-collection", post(mock_from_collection))
        .route("/api/apiclient/mock/replay", post(mock_replay))
        .route("/api/apiclient/load/start", post(load_start))
        .route("/api/apiclient/load/request", post(load_request))
        .route("/api/apiclient/load/runs", get(load_runs).delete(load_forget))
}

// ---------- a request as the page edits it ----------

fn kv_json(list: &[Kv]) -> Value {
    Value::Array(list.iter().map(|k| json!({ "key": k.key, "value": k.value, "enabled": k.enabled, "desc": k.desc, "file": k.file })).collect())
}

fn kv_from(v: &Value) -> Vec<Kv> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|x| Kv { key: s(x, "key"), value: s(x, "value"), enabled: x["enabled"].as_bool().unwrap_or(true), desc: s(x, "desc"), file: x["file"].as_bool().unwrap_or(false) })
        .collect()
}

fn auth_json(a: &Auth) -> Value {
    json!({ "kind": a.kind, "p": a.p })
}

fn auth_from(v: &Value) -> Auth {
    let mut a = Auth { kind: v["kind"].as_str().unwrap_or("inherit").to_string(), ..Default::default() };
    if let Some(o) = v["p"].as_object() {
        for (k, x) in o {
            a.set(k, x.as_str().unwrap_or(""));
        }
    }
    a
}

pub fn req_json(r: &Req) -> Value {
    json!({
        "id": r.id, "name": r.name, "method": r.method, "url": r.url, "params": kv_json(&r.params), "headers": kv_json(&r.headers),
        "auth": auth_json(&r.auth),
        "body": { "mode": r.body.mode, "raw": r.body.raw, "lang": r.body.lang, "urlencoded": kv_json(&r.body.urlencoded), "formdata": kv_json(&r.body.formdata), "file": r.body.file, "gqlQuery": r.body.gql_query, "gqlVars": r.body.gql_vars },
        "pre": r.pre, "test": r.test,
        "settings": { "timeoutMs": r.settings.timeout_ms, "follow": r.settings.follow, "verify": r.settings.verify },
        "desc": r.desc, "examples": r.examples,
    })
}

pub fn req_from(v: &Value) -> Req {
    let b = &v["body"];
    let st = &v["settings"];
    let d = Settings::default();
    let mut r = Req::new(&s(v, "name"));
    if !s(v, "id").is_empty() {
        r.id = s(v, "id");
    }
    r.method = if s(v, "method").is_empty() { "GET".into() } else { s(v, "method").to_uppercase() };
    r.url = s(v, "url");
    r.params = kv_from(&v["params"]);
    r.headers = kv_from(&v["headers"]);
    r.auth = auth_from(&v["auth"]);
    r.body = Body {
        mode: if s(b, "mode").is_empty() { "none".into() } else { s(b, "mode") },
        raw: s(b, "raw"),
        lang: if s(b, "lang").is_empty() { "json".into() } else { s(b, "lang") },
        urlencoded: kv_from(&b["urlencoded"]),
        formdata: kv_from(&b["formdata"]),
        file: s(b, "file"),
        gql_query: s(b, "gqlQuery"),
        gql_vars: s(b, "gqlVars"),
    };
    r.pre = s(v, "pre");
    r.test = s(v, "test");
    r.settings = Settings { timeout_ms: st["timeoutMs"].as_u64().unwrap_or(d.timeout_ms), follow: st["follow"].as_bool().unwrap_or(d.follow), verify: st["verify"].as_bool().unwrap_or(d.verify) };
    r.desc = s(v, "desc");
    r.examples = v["examples"].as_array().cloned().unwrap_or_default();
    r
}

/// The collection a request belongs to (app's thread).
fn col_of(b: &Value) -> Option<Value> {
    let id = s(b, "col");
    (!id.is_empty()).then(|| av::collection(&id)).flatten()
}

// ---------- the state of the page ----------

fn current_workspace() -> String {
    av::setting("apiWorkspace").as_str().filter(|s| !s.is_empty()).map(String::from).unwrap_or_else(|| model::DEFAULT_WORKSPACE.into())
}

fn workspace_names() -> Vec<String> {
    let mut names: Vec<String> = av::setting("apiWorkspaces").as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    for c in av::collections() {
        let n = c["workspace"].as_str().unwrap_or(model::DEFAULT_WORKSPACE).to_string();
        if !names.contains(&n) {
            names.push(n);
        }
    }
    for n in [model::DEFAULT_WORKSPACE.to_string(), current_workspace()] {
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names.sort_by_key(|n| n.to_lowercase());
    names
}

fn ws_collections(ws: &str) -> Vec<Value> {
    let mut cols: Vec<Value> = av::collections().into_iter().filter(|c| c["workspace"].as_str().unwrap_or(model::DEFAULT_WORKSPACE) == ws).collect();
    cols.sort_by_key(|c| model::collection_name(c).to_lowercase());
    cols
}

/// A collection's tree as the page draws it: folders and requests (method, name, id), no request details.
fn tree_json(items: &Value) -> Value {
    Value::Array(
        items
            .as_array()
            .into_iter()
            .flatten()
            .map(|x| {
                if model::is_folder(x) {
                    json!({ "id": x["id"], "name": model::s(&x["name"]), "folder": true, "item": tree_json(&x["item"]) })
                } else {
                    json!({ "id": x["id"], "name": model::s(&x["name"]), "method": x["request"]["method"].as_str().unwrap_or("GET"), "examples": x["response"].as_array().map(|a| a.len()).unwrap_or(0) })
                }
            })
            .collect(),
    )
}

fn state_json() -> Value {
    let ws = current_workspace();
    let cols: Vec<Value> = ws_collections(&ws).iter().map(|c| json!({ "id": c["id"], "name": model::collection_name(c), "item": tree_json(&c["item"]) })).collect();
    let envs: Vec<Value> = av::environments().iter().map(|e| json!({ "id": e["id"], "name": e["name"] })).collect();
    json!({
        "workspace": ws, "workspaces": workspace_names(), "collections": cols, "environments": envs,
        "activeEnv": av::active_env(), "globalsId": model::GLOBALS_ID,
        "methods": model::METHODS, "authKinds": model::AUTH_KINDS, "bodyModes": model::BODY_MODES, "rawLangs": model::RAW_LANGS,
        "langs": codegen::LANGS, "dynamic": vars::DYNAMIC, "scriptHelp": av::editor::SCRIPT_HELP, "redirect": oauth::DEFAULT_REDIRECT,
    })
}

async fn state() -> ApiResult<Json<Value>> {
    Ok(Json(on_ui(state_json).await?))
}

async fn workspace(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let name = s(&b, "name").trim().to_string();
        let cur = current_workspace();
        let mut names = workspace_names();
        let set = |n: &str| av::set_setting("apiWorkspace", &json!(n));
        match s(&b, "action").as_str() {
            "set" => set(&name),
            "new" => {
                if name.is_empty() {
                    return Err(ApiError::bad("Type a name."));
                }
                if !names.contains(&name) {
                    names.push(name.clone());
                }
                av::set_setting("apiWorkspaces", &json!(names));
                set(&name);
            }
            "rename" => {
                if name.is_empty() || name == cur {
                    return Err(ApiError::bad("Type a new name."));
                }
                for mut c in ws_collections(&cur) {
                    c["workspace"] = json!(name);
                    av::put_collection(&c);
                }
                names.retain(|x| *x != cur);
                names.push(name.clone());
                av::set_setting("apiWorkspaces", &json!(names));
                set(&name);
            }
            "delete" => {
                for c in ws_collections(&cur) {
                    crate::app::with(|a| a.store.delete(av::COLS, c["id"].as_str().unwrap_or("")));
                }
                names.retain(|x| *x != cur);
                av::set_setting("apiWorkspaces", &json!(names));
                set(names.first().map(String::as_str).unwrap_or(model::DEFAULT_WORKSPACE));
            }
            _ => return Err(ApiError::bad("Unknown action.")),
        }
        Ok(state_json())
    })
    .await?
    .map(Json)
}

async fn new_collection(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let name = s(&b, "name").trim().to_string();
        if name.is_empty() {
            return Err(ApiError::bad("Type a name."));
        }
        let c = model::new_collection(&name, &current_workspace());
        av::put_collection(&c);
        Ok(json!({ "id": c["id"] }))
    })
    .await?
    .map(Json)
}

fn collect_ids(item: &Value, out: &mut Vec<String>) {
    if let Some(id) = item["id"].as_str() {
        out.push(id.to_string());
    }
    for x in item["item"].as_array().into_iter().flatten() {
        collect_ids(x, out);
    }
}

/// The actions of the tree's context menu (src/api/view/tree.rs node_action), without its dialogs.
async fn node(Path(cid): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let act = s(&b, "act");
        if act == "restore" {
            // the Undo of a delete: the collection as it was
            let before = b["before"].clone();
            if before["id"].as_str() != Some(cid.as_str()) {
                return Err(ApiError::bad("Nothing to restore."));
            }
            av::put_collection(&before);
            return Ok(json!({ "ok": true }));
        }
        let mut col = av::collection(&cid).ok_or_else(|| ApiError::not_found("No such collection."))?;
        let item = Some(s(&b, "item")).filter(|i| !i.is_empty());
        let item = item.as_deref();
        let name = s(&b, "name").trim().to_string();
        let mut out = json!({ "ok": true });
        match act.as_str() {
            "newreq" => {
                let r = Req::new(if name.is_empty() { "New request" } else { &name });
                out["id"] = json!(r.id);
                model::insert(&mut col["item"], item, None, r.to_item());
                av::put_collection(&col);
            }
            "newfolder" => {
                if name.is_empty() {
                    return Err(ApiError::bad("Type a name."));
                }
                let f = model::new_folder(&name);
                out["id"] = f["id"].clone();
                model::insert(&mut col["item"], item, None, f);
                av::put_collection(&col);
            }
            "rename" => {
                if name.is_empty() {
                    return Err(ApiError::bad("Type a name."));
                }
                match item {
                    None => col["info"]["name"] = json!(name),
                    Some(i) => {
                        let x = model::find_mut(&mut col["item"], i).ok_or_else(|| ApiError::not_found("No such item."))?;
                        x["name"] = json!(name);
                    }
                }
                av::put_collection(&col);
            }
            "dup" => match item {
                None => {
                    let mut c = col.clone();
                    let id = crate::agents::uuid();
                    c["id"] = json!(id);
                    c["info"]["_postman_id"] = json!(id);
                    c["info"]["name"] = json!(format!("{} copy", model::collection_name(&col)));
                    if let Some(items) = c["item"].as_array_mut() {
                        for it in items {
                            model::renew_ids(it);
                        }
                    }
                    av::put_collection(&c);
                    out["id"] = json!(id);
                }
                Some(i) => {
                    let mut copy = model::find(&col["item"], i).cloned().ok_or_else(|| ApiError::not_found("No such item."))?;
                    model::renew_ids(&mut copy);
                    copy["name"] = json!(format!("{} copy", model::s(&copy["name"])));
                    out["id"] = copy["id"].clone();
                    let parent = model::ancestors(&col["item"], i).last().and_then(|p| p["id"].as_str().map(String::from));
                    let at = model::find_path(&col["item"], i).and_then(|p| p.last().copied()).map(|x| x + 1);
                    model::insert(&mut col["item"], parent.as_deref(), at, copy);
                    av::put_collection(&col);
                }
            },
            "delete" => {
                // what is gone (the page turns the open tabs of these into unsaved requests); Undo puts `before` back
                let mut gone = vec![];
                out["before"] = col.clone();
                match item {
                    None => {
                        for x in col["item"].as_array().into_iter().flatten() {
                            collect_ids(x, &mut gone);
                        }
                        crate::app::with(|a| a.store.delete(av::COLS, &cid));
                    }
                    Some(i) => {
                        if let Some(x) = model::remove(&mut col["item"], i) {
                            collect_ids(&x, &mut gone);
                        }
                        av::put_collection(&col);
                    }
                }
                out["gone"] = json!(gone);
            }
            "move-ws" => {
                if name.is_empty() {
                    return Err(ApiError::bad("Type the name of a workspace."));
                }
                col["workspace"] = json!(name);
                av::put_collection(&col);
            }
            "move" => {
                // into a folder (or the top) of the same or another collection of the workspace
                let i = item.ok_or_else(|| ApiError::bad("Which item?"))?;
                let to_col = Some(s(&b, "toCol")).filter(|x| !x.is_empty()).unwrap_or_else(|| cid.clone());
                let to_folder = Some(s(&b, "toFolder")).filter(|x| !x.is_empty());
                if to_col == cid && (to_folder.as_deref() == Some(i) || to_folder.as_ref().is_some_and(|f| model::is_within(&col["item"], i, f))) {
                    return Err(ApiError::bad("A folder cannot go inside itself."));
                }
                let x = model::remove(&mut col["item"], i).ok_or_else(|| ApiError::not_found("No such item."))?;
                if to_col == cid {
                    if !model::insert(&mut col["item"], to_folder.as_deref(), None, x) {
                        return Err(ApiError::bad("No such folder."));
                    }
                    av::put_collection(&col);
                } else {
                    let mut other = av::collection(&to_col).ok_or_else(|| ApiError::not_found("No such collection."))?;
                    if !model::insert(&mut other["item"], to_folder.as_deref(), None, x) {
                        return Err(ApiError::bad("No such folder."));
                    }
                    av::put_collection(&other);
                    av::put_collection(&col);
                }
            }
            "mock" => {
                let n = mock_routes_from(&col);
                out["added"] = json!(n);
            }
            _ => return Err(ApiError::bad("Unknown action.")),
        }
        Ok(out)
    })
    .await?
    .map(Json)
}

async fn settings_get(Path(cid): Path<String>, Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let col = av::collection(&cid).ok_or_else(|| ApiError::not_found("No such collection."))?;
        let item = q.get("item").filter(|i| !i.is_empty());
        let target = match item {
            Some(i) => model::find(&col["item"], i).cloned().ok_or_else(|| ApiError::not_found("No such folder."))?,
            None => col.clone(),
        };
        let (pre, test) = model::scripts(&target);
        let vars: String = col["variable"].as_array().into_iter().flatten().map(|v| format!("{} = {}", model::s(&v["key"]), model::s(&v["value"]))).collect::<Vec<_>>().join("\n");
        let desc = if item.is_none() { model::s(&col["info"]["description"]) } else { model::s(&target["description"]) };
        let name = if item.is_none() { model::collection_name(&col) } else { model::s(&target["name"]) };
        Ok(json!({ "name": name, "isCollection": item.is_none(), "auth": auth_json(&Auth::from_json(&target["auth"])), "pre": pre, "test": test, "vars": vars, "desc": desc }))
    })
    .await?
    .map(Json)
}

/// Saves the settings of a collection or a folder, as the desktop's settings dialog.
async fn settings_put(Path(cid): Path<String>, Query(q): Query<HashMap<String, String>>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let mut col = av::collection(&cid).ok_or_else(|| ApiError::not_found("No such collection."))?;
        let item = q.get("item").filter(|i| !i.is_empty()).cloned();
        let a = auth_from(&b["auth"]);
        let (pre, test, desc) = (s(&b, "pre"), s(&b, "test"), s(&b, "desc"));
        let apply = |t: &mut Value| {
            let aj = a.to_json();
            if aj.is_null() {
                if let Some(o) = t.as_object_mut() {
                    o.remove("auth");
                }
            } else {
                t["auth"] = aj;
            }
            t["event"] = model::events(&pre, &test);
        };
        match item {
            None => {
                apply(&mut col);
                col["info"]["description"] = json!(desc);
                let vars: Vec<Value> = s(&b, "vars")
                    .lines()
                    .filter_map(|l| {
                        let l = l.trim();
                        if l.is_empty() || l.starts_with('#') {
                            return None;
                        }
                        let (k, v) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim())).unwrap_or((l, ""));
                        Some(json!({"key": k, "value": v}))
                    })
                    .collect();
                col["variable"] = Value::Array(vars);
            }
            Some(i) => {
                let t = model::find_mut(&mut col["item"], &i).ok_or_else(|| ApiError::not_found("No such folder."))?;
                apply(t);
                t["description"] = json!(desc);
            }
        }
        av::put_collection(&col);
        Ok(json!({ "ok": true }))
    })
    .await?
    .map(Json)
}

async fn export_collection(Path(cid): Path<String>) -> ApiResult<Response> {
    let (name, doc) = on_ui(move || av::collection(&cid).map(|c| (model::collection_name(&c), model::export_collection(&c)))).await?.ok_or_else(|| ApiError::not_found("No such collection."))?;
    Ok(download(&av::file_name(&format!("{name}.postman_collection"), "json"), "application/json", serde_json::to_string_pretty(&doc).unwrap_or_default()))
}

async fn import_text(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let text = s(&b, "text");
    on_ui(move || -> ApiResult<Value> {
        let im = import::import_text(&text, &current_workspace()).map_err(ApiError::bad)?;
        for c in &im.collections {
            av::put_collection(c);
        }
        for e in &im.environments {
            av::put_env(e);
        }
        // a curl command opens at once: the page gets its request
        let open = if im.kind == "curl" {
            im.collections.first().and_then(|c| model::requests_in(&c["item"]).first().map(|r| json!({ "col": c["id"], "req": req_json(&Req::from_item(r)) })))
        } else {
            None
        };
        Ok(json!({ "kind": im.kind, "collections": im.collections.len(), "environments": im.environments.len(), "open": open }))
    })
    .await?
    .map(Json)
}

async fn request(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let col = av::collection(q.get("col").map(String::as_str).unwrap_or("")).ok_or_else(|| ApiError::not_found("No such collection."))?;
        let item = model::find(&col["item"], q.get("id").map(String::as_str).unwrap_or("")).ok_or_else(|| ApiError::not_found("This request is not in the collection any more."))?;
        Ok(json!({ "col": col["id"], "req": req_json(&Req::from_item(item)) }))
    })
    .await?
    .map(Json)
}

/// Saves a request: in place when it is in `col`, else into `col` (or a new collection) under `folder`.
async fn save(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let mut req = req_from(&b["req"]);
        if req.name.trim().is_empty() {
            req.name = "Untitled request".into();
        }
        // (the trailing empty rows are not kept)
        let clean = Req::from_item(&req.to_item());
        let mut req = Req { examples: req.examples.clone(), ..clean };
        if let Some(mut col) = col_of(&b) {
            if b["asNew"].as_bool() != Some(true) {
                if let Some(item) = model::find_mut(&mut col["item"], &req.id) {
                    *item = req.to_item();
                    av::put_collection(&col);
                    return Ok(json!({ "col": col["id"], "req": req_json(&req) }));
                }
            }
        }
        let mut col = match col_of(&b) {
            Some(c) => c,
            None => {
                let n = s(&b, "newCollection").trim().to_string();
                if n.is_empty() {
                    return Err(ApiError::bad("Choose a collection, or name a new one."));
                }
                model::new_collection(&n, &current_workspace())
            }
        };
        let folder = Some(s(&b, "folder")).filter(|f| !f.is_empty());
        if model::find(&col["item"], &req.id).is_some() {
            req.id = crate::agents::uuid();
        }
        if !model::insert(&mut col["item"], folder.as_deref(), None, req.to_item()) {
            return Err(ApiError::bad("No such folder."));
        }
        av::put_collection(&col);
        Ok(json!({ "col": col["id"], "req": req_json(&req) }))
    })
    .await?
    .map(Json)
}

// ---------- sending ----------

/// The most of an answer's body put in the page's JSON as text.
const TEXT_MAX: usize = 4 << 20;

fn pairs(list: &[(String, String)]) -> Value {
    Value::Array(list.iter().map(|(k, v)| json!([k, v])).collect())
}

fn cut(t: &str, max: usize) -> String {
    if t.len() <= max {
        return t.to_string();
    }
    let mut c = max;
    while !t.is_char_boundary(c) {
        c -= 1;
    }
    t[..c].to_string()
}

/// What the page shows of a request that was sent (the desktop's response pane and console).
fn executed_json(ex: &Executed) -> Value {
    let outcome = |o: &crate::views::api::apicore::script::Outcome| {
        json!({
            "tests": o.tests.iter().map(|t| json!({ "name": t.name, "passed": t.passed, "message": t.message, "line": t.line })).collect::<Vec<_>>(),
            "logs": o.logs, "errors": o.errors,
        })
    };
    let mut out = json!({
        "sent": { "method": ex.http.method, "url": ex.http.url, "headers": pairs(&ex.http.headers), "bodySize": ex.http.body.len(), "body": client::printable(&ex.http.body).map(|t| cut(&t, 20_000)) },
        "pre": outcome(&ex.pre), "tests": outcome(&ex.tests), "missing": ex.missing, "skipped": ex.skipped, "notSent": ex.error,
    });
    match &ex.resp {
        Some(Ok(r)) => {
            let ctype = r.header("content-type").unwrap_or("").to_lowercase();
            let text = client::printable(&r.body);
            let (host, target) = http::parse_url(&r.url).map(|u| (u.host, u.target)).unwrap_or_default();
            let set_cookies: Vec<Value> = r
                .headers
                .iter()
                .filter(|(k, _)| k.eq_ignore_ascii_case("set-cookie"))
                .filter_map(|(_, v)| cookies::parse_set_cookie(v, &host, &target))
                .map(|c| json!({ "name": c.name, "value": c.value, "domain": c.domain, "path": c.path, "expires": c.expires.map(|e| crate::agents::iso(e * 1000)) }))
                .collect();
            let lower_start = text.as_deref().map(|t| t.trim_start().chars().take(20).collect::<String>().to_lowercase()).unwrap_or_default();
            let is_html = ctype.contains("html") || lower_start.starts_with("<!doctype html") || lower_start.starts_with("<html");
            let pretty = text.as_deref().and_then(|t| {
                if t.len() > TEXT_MAX {
                    None
                } else if ctype.contains("json") || t.trim_start().starts_with(['{', '[']) {
                    http::pretty_json(t)
                } else if !is_html && (ctype.contains("xml") || t.trim_start().starts_with('<')) && t.len() < 512 * 1024 {
                    Some(av::editor::pretty_xml(t))
                } else {
                    None
                }
            });
            let t = &r.timing;
            use base64::Engine;
            out["resp"] = json!({
                "status": r.status, "reason": r.reason, "headers": pairs(&r.headers), "url": r.url, "redirects": r.redirects,
                "size": r.body.len(), "wireSize": r.wire_size, "ctype": ctype, "isHtml": is_html,
                "timing": { "dns": t.dns, "connect": t.connect, "tls": t.tls, "firstByte": t.first_byte, "download": t.download, "total": t.total },
                "text": text.as_deref().map(|t| cut(t, TEXT_MAX)),
                "truncated": text.as_deref().is_some_and(|t| t.len() > TEXT_MAX),
                "pretty": pretty,
                "base64": (r.body.len() <= 16 << 20).then(|| base64::engine::general_purpose::STANDARD.encode(&r.body)),
                "cookies": set_cookies, "sentHeaders": pairs(&r.sent_headers),
            });
        }
        Some(Err(e)) => out["error"] = json!({ "kind": e.kind, "msg": e.msg }),
        None => {}
    }
    out
}

/// Keeps a token fetched for OAuth 2.0 where the auth is defined (the request, a folder or the collection), as the
/// desktop editor does. Gives the request's auth after it (the page updates its tab) when it is the request's own.
fn store_token(req: &Req, col_id: Option<&str>, tok: &str) -> Option<Value> {
    if req.auth.kind == "oauth2" {
        let mut a = req.auth.clone();
        a.set("accessToken", tok);
        if let Some(mut c) = col_id.and_then(av::collection) {
            if let Some(item) = model::find_mut(&mut c["item"], &req.id) {
                let mut r = Req::from_item(item);
                r.auth.set("accessToken", tok);
                item["request"]["auth"] = r.auth.to_json();
                av::put_collection(&c);
            }
        }
        return Some(auth_json(&a));
    }
    let mut c = col_id.and_then(av::collection)?;
    let holder = model::ancestors(&c["item"], &req.id).into_iter().rev().find(|f| Auth::from_json(&f["auth"]).kind != "inherit").and_then(|f| f["id"].as_str().map(String::from));
    let target = match &holder {
        Some(fid) => model::find_mut(&mut c["item"], fid),
        None => Some(&mut c),
    };
    if let Some(t) = target {
        let mut a = Auth::from_json(&t["auth"]);
        a.set("accessToken", tok);
        t["auth"] = a.to_json();
    }
    av::put_collection(&c);
    None
}

async fn send(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let req = req_from(&b["req"]);
    if req.url.trim().is_empty() {
        return Err(ApiError::bad("Type a URL first."));
    }
    let b2 = b.clone();
    let (col, mut scope, mut jar) = on_ui(move || {
        let col = col_of(&b2);
        let scope = av::scope_for(col.as_ref());
        (col, scope, av::jar())
    })
    .await?;
    let before = scope.clone();
    let col_id = col.as_ref().and_then(|c| c["id"].as_str().map(String::from));
    let req2 = req.clone();
    let (ex, scope, jar) = blocking(move || {
        let ex = exec::execute(&req2, col.as_ref(), &mut scope, &mut jar);
        Ok((ex, scope, jar))
    })
    .await?;
    let mut out = executed_json(&ex);
    let token = ex.token.clone();
    let doc = exec::history_doc(&req, &ex);
    let auth = on_ui(move || {
        // what the scripts set, the cookies, a token, the history (as the desktop's send)
        av::store_changes(&before, &scope, col_id.as_deref());
        av::put_jar(&jar);
        let auth = token.as_deref().and_then(|t| store_token(&req, col_id.as_deref(), t));
        av::side::add_history(&doc);
        auth
    })
    .await?;
    if let Some(a) = auth {
        out["auth"] = a;
    }
    Ok(Json(out))
}

async fn code(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let req = req_from(&b["req"]);
        let col = col_of(&b);
        let lang = if s(&b, "lang").is_empty() { "curl".to_string() } else { s(&b, "lang") };
        // as the desktop's code_for: the variables filled in; files of a form are named, not read
        let scope = av::scope_for(col.as_ref());
        let auth = match &col {
            Some(c) => model::effective_auth(c, &req.id, &req.auth),
            None if req.auth.kind == "inherit" => Auth { kind: "noauth".into(), ..Default::default() },
            None => req.auth.clone(),
        };
        let mut probe = req.clone();
        if probe.body.mode == "formdata" {
            probe.body.mode = "none".into();
        }
        let (http_req, _) = exec::build(&probe, &auth, &scope, &[]).map_err(ApiError::bad)?;
        let spec = codegen::spec(&req, &http_req, &|t| scope.r(t));
        let inherited = col.as_ref().filter(|_| req.auth.kind == "inherit").map(|c| av::editor::inherited_from(c, &req.id).1);
        Ok(json!({ "code": codegen::generate(&lang, &spec), "inheritedFrom": inherited }))
    })
    .await?
    .map(Json)
}

/// "Get new access token": the client-credentials grant. (The PKCE grant opens a browser on the server's machine
/// and waits for its redirect there: not something a page in another browser can finish.)
async fn oauth_token(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let b2 = b.clone();
    let (req, col, scope) = on_ui(move || {
        let req = req_from(&b2["req"]);
        let col = col_of(&b2);
        let scope = av::scope_for(col.as_ref());
        (req, col, scope)
    })
    .await?;
    let auth = match &col {
        Some(c) => model::effective_auth(c, &req.id, &req.auth),
        None => req.auth.clone(),
    };
    if auth.kind != "oauth2" {
        return Err(ApiError::bad("The auth of this request is not OAuth 2.0."));
    }
    if auth.get("grant_type") == "authorization_code_with_pkce" {
        return Err(ApiError::bad("The authorization-code grant needs a browser on the server's machine: in the web version, get the token elsewhere and paste it in \"Access token\", or use client credentials."));
    }
    let verify = req.settings.verify;
    let t = blocking(move || oauth::client_credentials(&auth, &|x| scope.r(x), verify)).await?;
    let col_id = col.as_ref().and_then(|c| c["id"].as_str().map(String::from));
    let access = t.access.clone();
    let auth = on_ui(move || store_token(&req, col_id.as_deref(), &access)).await?;
    Ok(Json(json!({ "kind": t.kind, "expiresIn": t.expires_in, "accessToken": t.access, "auth": auth })))
}

/// Saves the answer shown as an example of the saved request (as the desktop's "Example" button).
async fn save_example(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let mut col = col_of(&b).ok_or_else(|| ApiError::bad("Save the request in a collection first."))?;
        let req = req_from(&b["req"]);
        let resp = &b["resp"];
        let item = model::find_mut(&mut col["item"], &req.id).ok_or_else(|| ApiError::bad("Save the request in a collection first."))?;
        let name = if s(&b, "name").trim().is_empty() { format!("{} {}", resp["status"], s(resp, "reason")) } else { s(&b, "name") };
        let headers: Vec<Value> = resp["headers"].as_array().into_iter().flatten().map(|p| json!({ "key": p[0], "value": p[1] })).collect();
        let example = json!({
            "id": crate::agents::uuid(), "name": name, "originalRequest": req.to_item()["request"].clone(),
            "status": s(resp, "reason"), "code": resp["status"], "header": headers, "body": s(resp, "text"),
            "_postman_previewlanguage": if s(resp, "ctype").contains("json") { "json" } else { "text" },
        });
        match item["response"].as_array_mut() {
            Some(l) => l.push(example),
            None => item["response"] = json!([example]),
        }
        let saved = Req::from_item(item);
        av::put_collection(&col);
        Ok(json!({ "req": req_json(&saved) }))
    })
    .await?
    .map(Json)
}

// ---------- environments and globals ----------

fn env_or_globals(id: &str) -> Option<Value> {
    if id == model::GLOBALS_ID {
        Some(av::globals_doc())
    } else {
        av::env_doc(id)
    }
}

fn vars_json(vars: &[Var]) -> Value {
    Value::Array(vars.iter().map(|v| json!({ "key": v.key, "initial": v.initial, "current": v.current, "enabled": v.enabled, "secret": v.secret })).collect())
}

async fn env_get(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let doc = env_or_globals(&id).ok_or_else(|| ApiError::not_found("No such environment."))?;
        Ok(json!({ "id": doc["id"], "name": doc["name"], "values": vars_json(&model::vars_from(&doc, &av::unseal)), "globals": id == model::GLOBALS_ID }))
    })
    .await?
    .map(Json)
}

async fn env_put(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let mut doc = env_or_globals(&id).ok_or_else(|| ApiError::not_found("No such environment."))?;
        let vars: Vec<Var> = b["values"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|v| Var { key: s(v, "key").trim().to_string(), initial: s(v, "initial"), current: s(v, "current"), enabled: v["enabled"].as_bool().unwrap_or(true), secret: v["secret"].as_bool().unwrap_or(false) })
            .filter(|v| !v.key.is_empty())
            .collect();
        doc["values"] = model::vars_to(&vars, &av::seal);
        if id != model::GLOBALS_ID && !s(&b, "name").trim().is_empty() {
            doc["name"] = json!(s(&b, "name").trim());
        }
        av::put_env(&doc);
        Ok(json!({ "ok": true }))
    })
    .await?
    .map(Json)
}

async fn env_new(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let name = s(&b, "name").trim().to_string();
        if name.is_empty() {
            return Err(ApiError::bad("Type a name."));
        }
        let e = model::new_environment(&name);
        av::put_env(&e);
        Ok(json!({ "id": e["id"] }))
    })
    .await?
    .map(Json)
}

async fn env_delete(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        if id == model::GLOBALS_ID {
            return Err(ApiError::bad("The globals cannot be deleted."));
        }
        crate::app::with(|a| a.store.delete(av::ENVS, &id));
        if av::setting("apiEnvironment").as_str() == Some(id.as_str()) {
            av::set_setting("apiEnvironment", &json!(""));
        }
        Ok(json!({ "ok": true }))
    })
    .await?
    .map(Json)
}

/// dup (a copy) | reset (current values back to the initial ones)
async fn env_action(Path(id): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let mut doc = env_or_globals(&id).ok_or_else(|| ApiError::not_found("No such environment."))?;
        match s(&b, "act").as_str() {
            "dup" => {
                let mut c = doc.clone();
                c["id"] = json!(crate::agents::uuid());
                c["name"] = json!(format!("{} copy", model::s(&doc["name"])));
                c["cookies"] = json!([]);
                c["_postman_variable_scope"] = json!("environment");
                av::put_env(&c);
                Ok(json!({ "id": c["id"] }))
            }
            "reset" => {
                let mut vars = model::vars_from(&doc, &av::unseal);
                for v in &mut vars {
                    v.current = v.initial.clone();
                }
                doc["values"] = model::vars_to(&vars, &av::seal);
                av::put_env(&doc);
                Ok(json!({ "ok": true }))
            }
            _ => Err(ApiError::bad("Unknown action.")),
        }
    })
    .await?
    .map(Json)
}

async fn env_export(Path(id): Path<String>) -> ApiResult<Response> {
    let (name, doc) = on_ui(move || env_or_globals(&id).map(|d| (model::s(&d["name"]), model::export_environment(&d, &av::unseal)))).await?.ok_or_else(|| ApiError::not_found("No such environment."))?;
    Ok(download(&av::file_name(&format!("{name}.postman_environment"), "json"), "application/json", serde_json::to_string_pretty(&doc).unwrap_or_default()))
}

async fn env_activate(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || av::set_setting("apiEnvironment", &json!(s(&b, "id")))).await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- cookies (of the active environment, else the globals) ----------

fn jar_json(j: &Jar) -> Value {
    Value::Array(
        j.cookies
            .iter()
            .map(|c| json!({ "name": c.name, "value": c.value, "domain": c.domain, "path": c.path, "expires": c.expires.map(|e| crate::agents::iso(e * 1000)), "secure": c.secure, "httpOnly": c.http_only }))
            .collect(),
    )
}

async fn cookies_get() -> ApiResult<Json<Value>> {
    Ok(Json(on_ui(|| json!({ "cookies": jar_json(&av::jar()), "of": av::jar_doc()["name"] })).await?))
}

async fn cookie_add(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let (name, domain) = (s(&b, "name").trim().to_string(), s(&b, "domain").trim().trim_start_matches('.').to_lowercase());
        if name.is_empty() || domain.is_empty() {
            return Err(ApiError::bad("A cookie needs a name and a domain."));
        }
        let mut j = av::jar();
        let path = if s(&b, "path").trim().is_empty() { "/".to_string() } else { s(&b, "path").trim().to_string() };
        j.cookies.retain(|c| !(c.name == name && c.domain == domain && c.path == path));
        j.cookies.push(Cookie { name, value: s(&b, "value"), domain, path, expires: None, secure: b["secure"].as_bool().unwrap_or(false), http_only: false, host_only: false });
        av::put_jar(&j);
        Ok(json!({ "cookies": jar_json(&j) }))
    })
    .await?
    .map(Json)
}

async fn cookie_delete(Path(i): Path<usize>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let mut j = av::jar();
        if i >= j.cookies.len() {
            return Err(ApiError::not_found("No such cookie."));
        }
        j.cookies.remove(i);
        av::put_jar(&j);
        Ok(json!({ "cookies": jar_json(&j) }))
    })
    .await?
    .map(Json)
}

async fn cookies_clear() -> ApiResult<Json<Value>> {
    on_ui(|| av::put_jar(&Jar::default())).await?;
    Ok(Json(json!({ "cookies": [] })))
}

// ---------- history ----------

async fn history(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let q = q.get("q").map(|s| s.to_lowercase()).unwrap_or_default();
    let all = on_ui(|| crate::app::with(|a| a.store.items(av::HIST))).await?;
    let mut list: Vec<&Value> = all
        .iter()
        .filter(|d| {
            let line = format!("{} {} {} {}", s(d, "method"), d["status"], s(d, "url"), s(d, "name")).to_lowercase();
            q.is_empty() || line.contains(&q)
        })
        .collect();
    list.sort_by_key(|d| std::cmp::Reverse(d["time"].as_i64().unwrap_or(0)));
    let rows: Vec<Value> = list
        .iter()
        .take(300)
        .map(|d| json!({ "id": d["id"], "time": d["time"], "method": d["method"], "status": d["status"], "url": d["url"], "name": d["name"], "ms": d["ms"], "error": d["error"], "req": req_json(&Req::from_item(&d["item"])) }))
        .collect();
    Ok(Json(json!({ "history": rows, "total": all.len() })))
}

async fn history_clear() -> ApiResult<Json<Value>> {
    on_ui(|| {
        crate::app::with(|a| {
            for d in a.store.items(av::HIST) {
                a.store.delete(av::HIST, d["id"].as_str().unwrap_or(""));
            }
        })
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

async fn history_delete(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || crate::app::with(|a| a.store.delete(av::HIST, &id))).await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- the collection runner (a job: its rows as progress) ----------

async fn run(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let b2 = b.clone();
    let (col, scope, jar) = on_ui(move || {
        let col = col_of(&b2);
        let scope = av::scope_for(col.as_ref());
        (col, scope, av::jar())
    })
    .await?;
    let col = col.ok_or_else(|| ApiError::bad("Choose a collection."))?;
    let folder = Some(s(&b, "folder")).filter(|f| !f.is_empty());
    let items = runner::items_of(&col, folder.as_deref());
    if items.is_empty() {
        return Err(ApiError::bad("There is no request to run there."));
    }
    let data = if s(&b, "data").trim().is_empty() { vec![] } else { runner::parse_data(&s(&b, "data")).map_err(ApiError::bad)? };
    let iterations = if data.is_empty() { b["iterations"].as_u64().unwrap_or(1).clamp(1, 10_000) as usize } else { data.len() };
    let planned = items.len() * iterations;
    let plan = Plan { col: col.clone(), items, iterations, delay_ms: b["delay"].as_u64().unwrap_or(0).min(600_000), data, stop_on_failure: b["stopOnFailure"].as_bool().unwrap_or(false) };
    let keep = b["keep"].as_bool().unwrap_or(false);
    let col_id = col["id"].as_str().map(String::from);
    let id = start_job(move |job| {
        let before = scope.clone();
        let rows: Mutex<Vec<runner::Row>> = Mutex::new(vec![]);
        let started = std::time::Instant::now();
        let end: Mutex<Option<(crate::views::api::apicore::vars::Scope, Jar)>> = Mutex::new(None);
        runner::run(plan, scope, jar, job.cancel.clone(), &|p| match p {
            Progress::Row(r) => {
                let mut list = rows.lock().unwrap();
                list.push(r);
                job.progress(json!({ "rows": runner::rows_json(&list), "planned": planned }));
            }
            Progress::Done(sc, j) => *end.lock().unwrap() = Some((sc, j)),
        });
        if keep {
            if let Some((sc, j)) = end.lock().unwrap().take() {
                let col_id = col_id.clone();
                crate::rt::post(move || {
                    av::store_changes(&before, &sc, col_id.as_deref());
                    av::put_jar(&j);
                });
            }
        }
        let list = rows.lock().unwrap();
        Ok(json!({ "rows": runner::rows_json(&list), "csv": runner::rows_csv(&list), "planned": planned, "seconds": started.elapsed().as_secs_f64(), "stopped": job.stopped() }))
    });
    Ok(Json(json!({ "job": id, "planned": planned })))
}

// ---------- WebSocket / Server-Sent Events (a job: one JSON line per message) ----------

static RT: LazyLock<Mutex<HashMap<String, mpsc::Sender<rtws::Out>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn rt_line(job: &super::JobCtx, dir: &str, text: &str) {
    job.emit(&format!("{}\n", json!({ "dir": dir, "text": text, "time": vars::now_ms() })));
}

async fn rt_connect(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let scope = on_ui(|| av::scope_for(None)).await?;
    let url = scope.r(s(&b, "url").trim());
    if url.is_empty() {
        return Err(ApiError::bad("Type an address."));
    }
    let headers = http::parse_headers(&scope.r(&s(&b, "headers")));
    let sse = s(&b, "mode") == "sse";
    // the job lives as long as the connection; its id is how the page sends
    let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let slot2 = slot.clone();
    let id = start_job(move |job| {
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let me = loop {
            if let Some(id) = slot2.lock().unwrap().clone() {
                break id;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        if sse {
            let url2 = if url.contains("://") { url.clone() } else { format!("http://{url}") };
            rt_line(job, "·", &format!("GET {url2} (event stream)"));
            let j = job.clone();
            let done = done_tx.clone();
            let opened = AtomicBool::new(false);
            rtws::sse(&url2, headers, true, job.cancel.clone(), move |ev| {
                if !opened.swap(true, Ordering::Relaxed) {
                    j.progress(json!({ "state": "Streaming", "connected": true }));
                }
                match ev {
                    Ok(e) => {
                        let head = if e.event == "message" { String::new() } else { format!("[{}] ", e.event) };
                        let id = if e.id.is_empty() { String::new() } else { format!(" (id {})", e.id) };
                        rt_line(&j, "↓", &format!("{head}{}{id}", e.data));
                    }
                    Err(e) => {
                        rt_line(&j, "✗", &e);
                        let _ = done.send(());
                    }
                }
            });
        } else {
            let ws_url = if url.starts_with("ws://") || url.starts_with("wss://") {
                url.clone()
            } else if let Some(r) = url.strip_prefix("https://") {
                format!("wss://{r}")
            } else if let Some(r) = url.strip_prefix("http://") {
                format!("ws://{r}")
            } else {
                format!("ws://{url}")
            };
            rt_line(job, "·", &format!("connecting to {ws_url}"));
            let j = job.clone();
            let done = done_tx.clone();
            let conn = rtws::connect(&ws_url, headers, true, move |ev| match ev {
                rtws::Event::Open(h) => {
                    let proto = h.iter().find(|(k, _)| k.eq_ignore_ascii_case("sec-websocket-protocol")).map(|(_, v)| format!(" · {v}")).unwrap_or_default();
                    j.progress(json!({ "state": format!("Connected{proto}"), "connected": true }));
                    rt_line(&j, "·", "connected");
                }
                rtws::Event::Text(t) => rt_line(&j, "↓", &t),
                rtws::Event::Binary(b) => rt_line(&j, "↓", &format!("(binary, {}) {}", http::size(b.len()), b.iter().take(32).map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" "))),
                rtws::Event::Ping => {}
                rtws::Event::Closed(code, reason) => {
                    rt_line(&j, "·", &format!("closed{}{}", code.map(|c| format!(" {c}")).unwrap_or_default(), if reason.is_empty() { String::new() } else { format!(": {reason}") }));
                    let _ = done.send(());
                }
                rtws::Event::Error(e) => {
                    rt_line(&j, "✗", &e);
                    let _ = done.send(());
                }
            });
            RT.lock().unwrap().insert(me.clone(), conn.tx.clone());
        }
        // until it closes, or the page disconnects (Stop)
        loop {
            if done_rx.recv_timeout(std::time::Duration::from_millis(200)).is_ok() {
                break;
            }
            if job.stopped() {
                if let Some(tx) = RT.lock().unwrap().get(&me) {
                    let _ = tx.send(rtws::Out::Close);
                }
                rt_line(job, "·", if sse { "stopped" } else { "closing" });
                if !sse {
                    // (the close handshake, briefly)
                    let _ = done_rx.recv_timeout(std::time::Duration::from_secs(2));
                }
                break;
            }
        }
        RT.lock().unwrap().remove(&me);
        Ok(json!({ "closed": true }))
    });
    *slot.lock().unwrap() = Some(id.clone());
    Ok(Json(json!({ "job": id })))
}

async fn rt_send(Path(job): Path<String>, Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let tx = RT.lock().unwrap().get(&job).cloned().ok_or_else(|| ApiError::bad("Not connected (Server-Sent Events only receive)."))?;
    let text = on_ui(|| av::scope_for(None)).await?.r(&s(&b, "text"));
    let out = match s(&b, "kind").as_str() {
        "ping" => rtws::Out::Ping,
        "json" => rtws::Out::Text(serde_json::from_str::<Value>(&text).map_err(|e| ApiError::bad(format!("Not JSON: {e}")))?.to_string()),
        _ => {
            if text.is_empty() {
                return Err(ApiError::bad("Type a message."));
            }
            rtws::Out::Text(text)
        }
    };
    let shown = match &out {
        rtws::Out::Text(t) => t.clone(),
        _ => "(ping)".into(),
    };
    tx.send(out).map_err(|_| ApiError::bad("The connection is closed."))?;
    Ok(Json(json!({ "sent": shown })))
}

// ---------- the mock server and webhook catcher (one per server, as in the desktop app) ----------

#[derive(Default)]
struct MockSt {
    server: Option<mock::Server>,
    bind: String,
    received: Vec<Captured>,
}

static MOCK: LazyLock<Mutex<MockSt>> = LazyLock::new(|| Mutex::new(MockSt::default()));
const MOCK_KEPT: usize = 2000;

fn mock_routes_stored() -> Vec<Route> {
    av::setting("apiMockRoutes").as_array().into_iter().flatten().map(Route::from_json).collect()
}

fn mock_routes_set(routes: &[Route]) {
    av::set_setting("apiMockRoutes", &Value::Array(routes.iter().map(|r| r.to_json()).collect()));
    if let Some(srv) = &MOCK.lock().unwrap().server {
        srv.set_routes(routes.to_vec());
    }
}

/// One route per saved example of a collection (app's thread); how many were added.
fn mock_routes_from(col: &Value) -> usize {
    let mut routes = mock_routes_stored();
    let mut n = 0;
    for item in model::requests_in(&col["item"]) {
        let r = Req::from_item(&item);
        for ex in &r.examples {
            let route = Route::from_example(ex, &r.method, &r.url);
            if !routes.iter().any(|x| x.method == route.method && x.path == route.path && x.status == route.status && x.body == route.body) {
                routes.push(route);
                n += 1;
            }
        }
    }
    mock_routes_set(&routes);
    n
}

async fn mock_state(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let after: u64 = q.get("after").and_then(|v| v.parse().ok()).unwrap_or(0);
    let (routes, port) = on_ui(|| (mock_routes_stored(), av::setting("apiMockPort").as_u64())).await?;
    let m = MOCK.lock().unwrap();
    let received: Vec<Value> = m.received.iter().filter(|c| c.n > after).map(|c| c.to_json()).collect();
    Ok(Json(json!({
        "running": m.server.is_some(), "port": m.server.as_ref().map(|s| s.port).or(port.map(|p| p as u16)).unwrap_or(8089), "bind": m.bind,
        "received": received, "count": m.received.len(), "first": m.received.first().map(|c| c.n),
        "routes": routes.iter().map(|r| r.to_json()).collect::<Vec<_>>(),
    })))
}

async fn mock_start(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let bind = if s(&b, "bind") == "0.0.0.0" { "0.0.0.0" } else { "127.0.0.1" };
    let port = b["port"].as_u64().unwrap_or(8089).clamp(1, 65535) as u16;
    let routes = on_ui(mock_routes_stored).await?;
    if MOCK.lock().unwrap().server.is_some() {
        return Err(ApiError::bad("The mock server is already running."));
    }
    let srv = blocking(move || {
        mock::start(bind, port, routes, |c| {
            let mut m = MOCK.lock().unwrap();
            m.received.push(c);
            if m.received.len() > MOCK_KEPT {
                m.received.remove(0);
            }
        })
    })
    .await?;
    let p = srv.port;
    {
        let mut m = MOCK.lock().unwrap();
        m.server = Some(srv);
        m.bind = bind.to_string();
    }
    on_ui(move || av::set_setting("apiMockPort", &json!(p))).await?;
    Ok(Json(json!({ "port": p, "bind": bind })))
}

async fn mock_stop() -> ApiResult<Json<Value>> {
    let srv = MOCK.lock().unwrap().server.take();
    if let Some(s) = srv {
        s.stop();
    }
    Ok(Json(json!({ "ok": true })))
}

async fn mock_clear() -> ApiResult<Json<Value>> {
    MOCK.lock().unwrap().received.clear();
    Ok(Json(json!({ "ok": true })))
}

/// The whole list of routes, as the page edits it (add, change, on / off, order, delete).
async fn mock_routes(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let routes: Vec<Route> = b["routes"].as_array().into_iter().flatten().map(Route::from_json).collect();
    on_ui(move || mock_routes_set(&routes)).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn mock_from_collection(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let col = col_of(&b).ok_or_else(|| ApiError::not_found("No such collection."))?;
        Ok(json!({ "added": mock_routes_from(&col) }))
    })
    .await?
    .map(Json)
}

/// Sends a received request again to another address (as the desktop's Replay).
async fn mock_replay(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let n = b["n"].as_u64().unwrap_or(0);
    let c = MOCK.lock().unwrap().received.iter().find(|c| c.n == n).cloned().ok_or_else(|| ApiError::not_found("That request is not kept any more."))?;
    let base = s(&b, "base").trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        return Err(ApiError::bad("Type where to send it: http://localhost:3000"));
    }
    let base = on_ui(|| av::scope_for(None)).await?.r(&base);
    let skip = |k: &str| ["host", "content-length", "connection", "transfer-encoding", "accept-encoding"].contains(&k.to_lowercase().as_str());
    let req = HttpReq { method: c.method.clone(), url: exec::clean_url(&format!("{base}{}", c.target)), headers: c.headers.iter().filter(|(k, _)| !skip(k)).cloned().collect(), body: c.body.clone(), timeout_ms: 30_000, follow: false, verify: true };
    let url = req.url.clone();
    let r = blocking(move || client::send(&req, None).map_err(|e| e.msg)).await?;
    Ok(Json(json!({ "url": url, "status": r.status, "ms": r.timing.total, "size": r.body.len() })))
}

// ---------- the load test (a job: the live numbers as progress) ----------

fn summary_json(s: &Summary, active: usize) -> Value {
    json!({
        "requests": s.requests, "errors": s.errors, "seconds": s.seconds, "rps": s.rps, "mean": s.mean, "min": s.min, "max": s.max,
        "p50": s.p50, "p90": s.p90, "p95": s.p95, "p99": s.p99, "statuses": s.statuses, "errorsByKind": s.errors_by_kind, "bytes": s.bytes, "active": active,
    })
}

/// The URL, headers and body of a saved request, its variables filled in (scripts do not run in a load test).
async fn load_request(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let req = req_from(&b["req"]);
        let col = col_of(&b);
        let scope = av::scope_for(col.as_ref());
        let auth = match &col {
            Some(c) => model::effective_auth(c, &req.id, &req.auth),
            None if req.auth.kind == "inherit" => Auth { kind: "noauth".into(), ..Default::default() },
            None => req.auth.clone(),
        };
        let (h, missing) = exec::build(&req, &auth, &scope, &[]).map_err(ApiError::bad)?;
        use base64::Engine;
        let label = format!("Using \"{}\": {}, {} body{}", req.name, av::plural(h.headers.len(), "header"), http::size(h.body.len()), if missing.is_empty() { String::new() } else { format!(" · no value for {}", missing.join(", ")) });
        Ok(json!({ "label": label, "http": { "method": h.method, "url": h.url, "headers": pairs(&h.headers), "body": base64::engine::general_purpose::STANDARD.encode(&h.body), "timeoutMs": h.timeout_ms, "follow": h.follow, "verify": h.verify } }))
    })
    .await?
    .map(Json)
}

async fn load_start(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    use base64::Engine;
    let scope = on_ui(|| av::scope_for(None)).await?;
    let method = if s(&b, "method").is_empty() { "GET".to_string() } else { s(&b, "method").to_uppercase() };
    // a request taken from a collection (load/request), else the URL typed
    let req = if b["http"].is_object() {
        let h = &b["http"];
        HttpReq {
            method,
            url: s(h, "url"),
            headers: h["headers"].as_array().into_iter().flatten().map(|p| (p[0].as_str().unwrap_or("").to_string(), p[1].as_str().unwrap_or("").to_string())).collect(),
            body: base64::engine::general_purpose::STANDARD.decode(s(h, "body")).unwrap_or_default(),
            timeout_ms: h["timeoutMs"].as_u64().unwrap_or(30_000),
            follow: h["follow"].as_bool().unwrap_or(false),
            verify: h["verify"].as_bool().unwrap_or(true),
        }
    } else {
        let typed = s(&b, "url").trim().to_string();
        if typed.is_empty() {
            return Err(ApiError::bad("Type a URL, or take a request of a collection."));
        }
        HttpReq { method, url: exec::clean_url(&scope.r(&typed)), timeout_ms: 30_000, follow: false, verify: true, ..Default::default() }
    };
    http::parse_url(&req.url).map_err(ApiError::bad)?;
    let by_count = s(&b, "mode") == "count";
    let amount = b["amount"].as_f64().unwrap_or(10.0).max(1.0);
    let cfg = Config {
        req,
        users: b["users"].as_u64().unwrap_or(10).clamp(1, 2000) as usize,
        duration_s: if by_count { 0.0 } else { amount.min(3600.0) },
        count: if by_count { amount as u64 } else { 0 },
        ramp_s: b["ramp"].as_f64().unwrap_or(0.0).clamp(0.0, 3600.0),
        think_ms: b["think"].as_u64().unwrap_or(0).min(60_000),
    };
    let name = s(&b, "name");
    let id = start_job(move |job| {
        let url = cfg.req.url.clone();
        let run = Run::start(cfg);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if job.stopped() {
                run.stop.store(true, Ordering::Relaxed);
            }
            let finished = run.finished();
            let series: Vec<Value> = run.series().iter().map(|(rps, mean, p95, users)| json!([rps, mean, p95, users])).collect();
            job.progress(json!({ "summary": summary_json(&run.summary(), run.active_users()), "series": series, "elapsed": run.started.elapsed().as_secs_f64(), "finished": finished }));
            if finished {
                break;
            }
        }
        let summary = run.summary();
        let saved = summary.to_json(&name, &url);
        let keep = saved.clone();
        crate::rt::post(move || {
            let mut all = av::setting("apiLoadRuns").as_array().cloned().unwrap_or_default();
            all.insert(0, keep);
            all.truncate(30);
            av::set_setting("apiLoadRuns", &Value::Array(all));
        });
        Ok(json!({ "summary": summary_json(&summary, 0), "run": saved }))
    });
    Ok(Json(json!({ "job": id })))
}

/// The earlier runs, and how the newest compares with the one asked for (else the one before of the same URL).
async fn load_runs(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let all = on_ui(|| av::setting("apiLoadRuns").as_array().cloned().unwrap_or_default()).await?;
    let with: Option<usize> = q.get("with").and_then(|v| v.parse().ok());
    let compare = all.first().and_then(|this| {
        let url = this["url"].as_str().unwrap_or("");
        let other = match with {
            Some(i) => all.get(i),
            None => all.iter().skip(1).find(|r| r["url"].as_str() == Some(url)).or_else(|| all.get(1)),
        }?;
        Some(
            load::compare(&Summary::from_json(this), &Summary::from_json(other))
                .into_iter()
                .map(|(label, a, b, change, better)| json!({ "label": label, "this": a, "other": b, "change": change, "better": better }))
                .collect::<Vec<_>>(),
        )
    });
    Ok(Json(json!({ "runs": all, "compare": compare })))
}

async fn load_forget() -> ApiResult<Json<Value>> {
    on_ui(|| av::set_setting("apiLoadRuns", &json!([]))).await?;
    Ok(Json(json!({ "ok": true })))
}
