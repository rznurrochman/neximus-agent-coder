//! WP1 Workspace: agents, agent files, todos, notes, Konsole, accounts, usage, CLIs, settings, backup, meta, folder picker.
//!
//! The same calls (paths, bodies, answers) the web UI's pages make (web/js), done by the desktop app's Rust code.
//! Handlers that touch the app's state run it on the app's thread with `super::on_ui`; blocking work (SSH, files,
//! databases) runs in `tokio::task::spawn_blocking`.
//!
//! Split in parts (one file each, under api_workspace/): this file (agents, accounts, Konsole, CLIs, usage, settings,
//! backup, meta, folder picker, shutdown, the lists of /ws/events), `notes` (notes and todos), `files` (the agent's
//! files, editor and git), `extra` (what the desktop app has that the Electron pages lacked: history, recordings,
//! review, worktrees, plugins, shell tabs of agents).
#[allow(unused_imports)]
use crate::os::NxPath;
mod extra;
mod files;
pub(crate) mod notes;

use super::{on_ui, ApiError, ApiResult};
use crate::agents::{self, Agent};
use crate::app;
use crate::term::session::{Activity, State};
use crate::term::Session;
use crate::views::settings::local::{accounts as acc, backup, time, usage};
use axum::body::{Body, Bytes};
use axum::extract::ws::WebSocketUpgrade;
use axum::extract::{DefaultBodyLimit, Path, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

type Q = Query<HashMap<String, String>>;

/// The largest backup file taken (legacy: 300 MB).
const BACKUP_MAX: usize = 300 * 1024 * 1024;

pub fn routes() -> Router {
    let backup_files = Router::new()
        .route("/api/backup/inspect", post(backup_inspect))
        .route("/api/backup/restore", post(backup_restore))
        .layer(DefaultBodyLimit::max(BACKUP_MAX));
    Router::new()
        // agents (list, start and stop are in api.rs)
        .route("/api/agents", post(create_agent))
        .route("/api/agents/order", put(order_agents))
        .route("/api/agents/{id}", put(update_agent).delete(delete_agent))
        .route("/api/agents/{id}/account", post(agent_account))
        .route("/api/agents/{id}/restart", post(restart_agent))
        .route("/api/agents/{id}/input", post(agent_input))
        .route("/api/agents/{id}/rename", post(rename_agent))
        // settings, the folder picker, shutdown
        .route("/api/settings", put(save_settings))
        .route("/api/browse-folder", post(browse_folder).get(list_folders))
        .route("/api/shutdown", post(shutdown))
        // accounts
        .route("/api/accounts", get(accounts_view).post(create_account))
        .route("/api/accounts-settings", put(accounts_settings))
        .route("/api/accounts/usage", post(fetch_usage_all))
        .route("/api/accounts/bulk", post(accounts_bulk))
        .route("/api/accounts/{id}", put(update_account).delete(delete_account))
        .route("/api/accounts/{id}/move", post(move_account))
        .route("/api/accounts/{id}/login", post(login_account))
        .route("/api/accounts/{id}/logout", post(logout_account))
        .route("/api/accounts/{id}/stop", post(stop_account))
        .route("/api/accounts/{id}/default", post(default_account))
        .route("/api/accounts/{id}/reset", put(reset_account))
        .route("/api/accounts/{id}/usage", post(fetch_usage_one))
        .route("/ws/account", get(account_term))
        // usage
        .route("/api/usage", get(usage_view))
        // agent CLIs
        .route("/api/clis", get(clis_view))
        .route("/api/clis/{key}/install", post(install_cli))
        .route("/api/clis/{key}/stop", post(stop_cli))
        .route("/ws/install", get(install_term))
        // Konsole
        .route("/api/konsole", get(konsole_view))
        .route("/api/konsole/tabs", post(konsole_create))
        .route("/api/konsole/tabs/{id}", put(konsole_update).delete(konsole_close))
        .route("/api/konsole/tabs/{id}/start", post(konsole_start))
        .route("/api/konsole/tabs/{id}/stop", post(konsole_stop))
        .route("/api/konsole/order", put(konsole_order))
        .route("/api/konsole/profiles", post(profile_create))
        .route("/api/konsole/profiles/{id}", put(profile_update).delete(profile_delete))
        .route("/ws/konsole", get(konsole_term))
        // backup
        .route("/api/backup", get(backup_summary))
        .route("/api/backup/create", post(backup_create))
        .merge(backup_files)
        .merge(notes::routes())
        .merge(files::routes())
        .merge(extra::routes())
}

// ---------- helpers for every part ----------

/// The saved agent `id`, or 404 (on the app's thread).
pub(crate) fn require_agent(id: &str) -> Result<Agent, ApiError> {
    app::with(|x| x.agent(id)).ok_or_else(|| ApiError::not_found("Agent not found."))
}

/// Bytes for a CLI: a bracketed paste, so a prompt with line breaks arrives as one message (legacy pasteBytes);
/// the caller sends Enter on its own a moment later.
pub(crate) fn paste_bytes(text: &str) -> String {
    let clean = text.replace("\x1b[200~", "").replace("\x1b[201~", "").replace("\r\n", "\n").replace('\r', "\n");
    format!("\x1b[200~{clean}\x1b[201~")
}

/// Types `text` into the running agent's CLI as one pasted message, then (when `submit`) Enter a moment later.
/// Err (409) when the agent is not running. On the app's thread.
pub(crate) fn type_into_agent(id: &str, text: &str, submit: bool) -> Result<(), ApiError> {
    let a = require_agent(id)?;
    let session = app::with(|x| x.manager.session(id)).filter(|s| s.is_live());
    let Some(session) = session else {
        return Err(ApiError(StatusCode::CONFLICT, format!("{} is not running. Switch it ON first.", a.name())));
    };
    session.write(paste_bytes(text).as_bytes());
    if submit {
        let s = session.clone();
        crate::rt::later(0.15, move || s.write(b"\r"));
    }
    Ok(())
}

/// A terminal session as the pages show it (legacy PtySessions.status()).
pub fn pty_status(s: Option<&Session>) -> Value {
    let Some(s) = s else { return json!({ "state": "stopped", "activity": null, "hasOutput": false }) };
    let state = match s.state() {
        State::Running => "running",
        State::Stopping => "stopping",
        State::Stopped => "stopped",
        State::Exited => "exited",
    };
    let activity = match (s.state(), s.activity()) {
        (State::Running, Some(Activity::Working)) => json!("working"),
        (State::Running, Some(Activity::Waiting)) => json!("waiting"),
        (State::Running, _) => json!("idle"),
        _ => Value::Null,
    };
    json!({ "state": state, "activity": activity, "pid": s.pid(), "command": s.command, "startedAt": s.started_at, "exitCode": *s.exit_code.lock(), "hasOutput": true })
}

fn created(v: Value) -> Response {
    (StatusCode::CREATED, Json(v)).into_response()
}

fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

fn no_store(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

/// A JSON body that may be missing or empty (`{}` then).
fn body_of(b: Option<Json<Value>>) -> Value {
    b.map(|b| b.0).filter(Value::is_object).unwrap_or_else(|| json!({}))
}

fn str_in<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Runs blocking work off the async threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The work failed.".into()))
}

/// Waits (at most `secs`) until `busy` says no more: for the looks for programs, which legacy answered after.
async fn wait_while(busy: fn() -> bool, secs: u64) -> ApiResult<()> {
    for _ in 0..secs * 10 {
        if !on_ui(busy).await? {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    Ok(())
}

// ---------- what /api/meta adds, and the lists of /ws/events ----------

/// What web/js reads from /api/meta beyond what api.rs gives (legacy index.js /api/meta): called by api.rs's meta
/// on the app's thread; its keys replace the ones of the same name.
pub fn meta_extra() -> Value {
    // (the pages read the types and the shells found as objects keyed by name, as the Electron app sent them)
    let types: serde_json::Map<String, Value> = agents::TYPES
        .iter()
        .map(|t| {
            let mut v = json!({ "label": t.label, "command": t.command, "color": t.color, "resume": t.resume });
            match t.key {
                "claude" => v["resumeHint"] = json!("only added when this folder already has a Claude chat"),
                "opencode" => v["resumeHint"] = json!("only added when this folder already has an OpenCode session"),
                "none" => v["choose"] = json!(true),
                _ => {}
            }
            (t.key.to_string(), v)
        })
        .collect();
    let available: serde_json::Map<String, Value> =
        agents::SHELLS.iter().filter_map(|s| agents::which(s.exe).map(|p| (s.key.to_string(), json!({ "label": s.label, "path": p })))).collect();
    json!({
        "types": types,
        "availableShells": available,
        "settings": public_settings(),
        // VS Code: a code-server on this server (or the address of the setting codeServerUrl) is the web's VS Code
        // (see files.rs open-vscode)
        "vscode": app::with(|x| x.store.setting("codeServerUrl")).and_then(|v| v.as_str().filter(|s| !s.trim().is_empty()).map(String::from)).or_else(|| agents::which("code-server")),
        // "Open terminal" opens a terminal tab of the agent in the page (files.rs open-terminal)
        "desktopTerminals": { "installed": [{ "key": "tab", "label": "a terminal tab" }], "auto": { "key": "tab", "label": "a terminal tab" } },
        "openWith": null,
        "ohMyPosh": agents::which("oh-my-posh"),
        "promptStyles": { "neximus": "Neximus powerline (built in)", "ohmyposh": "Oh My Posh", "profile": "Plain (your own shell profile)" },
        "fileProtocols": { "ssh": "SFTP", "ftp": "FTP", "ftps": "FTPS", "ftps-implicit": "FTPS (implicit)" },
        "dockerLocal": "this server",
        "local": local_status(),
        "author": "Neximus",
    })
}

fn local_status() -> Value {
    json!({ "user": crate::sudo::user(), "root": crate::sudo::is_root(), "hasSudo": crate::sudo::has_sudo(), "sudoTyped": crate::sudo::typed() })
}

/// The settings the pages read (legacy publicSettings, without the menus' own entries that hold tokens), with the
/// defaults the Electron app had.
fn public_settings() -> Value {
    app::with(|x| {
        let mut m = serde_json::Map::new();
        let defaults = [
            ("defaultShell", json!(crate::agents::DEFAULT_SHELL)),
            ("promptStyle", json!("neximus")),
            ("terminalTheme", json!("auto")),
            ("ohMyPoshConfig", json!("")),
            ("terminalFont", json!("")),
            ("terminalFontSize", json!(14)),
            ("desktopTerminal", json!("")),
            ("keepAgentsRunning", json!(true)),
            ("accountContinue", json!("continue")),
        ];
        for (key, default) in defaults {
            m.insert(key.to_string(), x.store.setting(key).filter(|v| !v.is_null()).unwrap_or(default));
        }
        Value::Object(m)
    })
}

/// The lists of this area for /ws/events (legacy LISTS): called by ws.rs's events loop on the app's thread.
pub fn event_lists() -> Vec<(&'static str, Value)> {
    vec![
        ("todos", notes::todos_list()),
        ("notes", notes::notes_list()),
        ("clis", clis_json()),
        ("konsole", konsole_json()),
        ("accounts", accounts_json()),
        ("local", local_status()),
    ]
}

// ---------- agents ----------

/// legacy normalizeAgent: the saved agent from what the page sent, over the existing one (whose other fields, the
/// account it was moved to among them, are kept).
fn normalize_agent(input: &Value, existing: Option<&Value>) -> Result<Value, String> {
    let mut merged = existing.cloned().unwrap_or_else(|| json!({}));
    if let Some(m) = input.as_object() {
        for (k, v) in m {
            merged[k] = v.clone();
        }
    }
    let folder_input = str_in(&merged, "folder").trim().trim_matches('"').to_string();
    if folder_input.is_empty() {
        return Err("Folder is required.".into());
    }
    if !folder_input.starts_with('/') {
        return Err("Folder must be an absolute path, e.g. /home/me/projects/my-app".into());
    }
    let folder = std::path::Path::new(&folder_input).components().collect::<std::path::PathBuf>().to_string_lossy().into_owned();
    if !std::path::Path::new(&folder).nx_is_dir() {
        return Err(format!("Folder does not exist: {folder}"));
    }
    let kind = merged.get("type").and_then(Value::as_str).unwrap_or("claude").to_string();
    if agents::agent_type(&kind).is_none() {
        return Err(format!("Unknown agent type: {kind}"));
    }
    let command = str_in(&merged, "command").trim().to_string();
    if kind == "custom" && command.is_empty() {
        return Err("A custom agent needs a command.".into());
    }
    let mut shell = merged.get("shell").and_then(Value::as_str).unwrap_or("default").to_string();
    if shell != "default" && !agents::SHELLS.iter().any(|s| s.key == shell) {
        // a shell of another system (an agent restored from a Windows backup) falls back to the default
        let changed = input.get("shell").is_some() && input.get("shell") != existing.and_then(|e| e.get("shell"));
        if changed {
            return Err(format!("Unknown shell: {shell}"));
        }
        shell = "default".into();
    }
    let run_as = str_in(&merged, "runAs").trim().to_string();
    let valid_user = run_as.len() <= 32
        && run_as.chars().enumerate().all(|(i, c)| c.is_ascii_lowercase() || c == '_' || (i > 0 && (c.is_ascii_digit() || c == '-' || c == '.')) || (c == '$' && i + 1 == run_as.len()));
    if !run_as.is_empty() && !valid_user {
        return Err(format!("\"{run_as}\" is not a user name."));
    }
    let run_as = if run_as == crate::sudo::user() { String::new() } else { run_as };
    let name: String = str_in(&merged, "name").trim().chars().take(40).collect();
    let name = if name.is_empty() { std::path::Path::new(&folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.clone()) } else { name };
    let flag = |k: &str, d: bool| merged.get(k).filter(|v| !v.is_null()).map(|v| v.as_bool().unwrap_or(true)).unwrap_or(d);
    let mut out = merged.clone();
    out["id"] = json!(existing.and_then(|e| e.get("id")).and_then(Value::as_str).map(String::from).unwrap_or_else(agents::uuid));
    out["name"] = json!(name);
    out["folder"] = json!(folder);
    out["type"] = json!(kind);
    out["command"] = json!(command);
    out["args"] = json!(str_in(&merged, "args").trim());
    out["shell"] = json!(shell);
    out["runAs"] = json!(run_as);
    out["resume"] = json!(flag("resume", true));
    out["autoSwitch"] = json!(flag("autoSwitch", true));
    // an agent whose CLI is chosen when it starts cannot start by itself
    out["autoStart"] = json!(kind != "none" && flag("autoStart", false));
    out["createdAt"] = json!(existing.and_then(|e| e.get("createdAt")).and_then(Value::as_str).map(String::from).unwrap_or_else(agents::chrono_now));
    // the account is set apart (follow the default, or tied to one: see set_account)
    out["account"] = existing.and_then(|e| e.get("account")).cloned().unwrap_or(json!(""));
    match normalize_look(merged.get("look")) {
        Value::Null => {
            out.as_object_mut().map(|m| m.remove("look"));
        }
        look => out["look"] = look,
    }
    Ok(out)
}

/// legacy normalizeLook: the robot's colours and choices that are valid.
fn normalize_look(look: Option<&Value>) -> Value {
    let Some(src) = look.filter(|l| l.is_object()) else { return Value::Null };
    let mut src = src.clone();
    if src.get("accent").is_none() {
        if let Some(s) = src.get("shirt").cloned() {
            src["accent"] = s;
        }
    }
    if src.get("companion").is_none() {
        if let Some(p) = src.get("pet").and_then(Value::as_str) {
            src["companion"] = json!(match p {
                "duck" => "duck",
                "cat" => "drone",
                _ => "none",
            });
        }
    }
    let mut out = serde_json::Map::new();
    for key in ["accent", "body"] {
        if let Some(c) = src.get(key).and_then(Value::as_str) {
            if c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|h| h.is_ascii_hexdigit()) {
                out.insert(key.into(), json!(c.to_lowercase()));
            }
        }
    }
    for (key, allowed) in [("accessory", &["none", "antenna", "headphones", "cap"][..]), ("companion", &["none", "drone", "duck"][..])] {
        if let Some(c) = src.get(key).and_then(Value::as_str).filter(|c| allowed.contains(c)) {
            out.insert(key.into(), json!(c));
        }
    }
    Value::Object(out)
}

/// The account the page picked for an agent: "" or "@default" = follow the default account of its CLI, "@home" =
/// back to its own account now (after a move at a usage limit), else tied to that account. A running agent whose
/// account changes starts again with it and resumes its chat (the desktop app's rule).
fn set_account(id: &str, wanted: &str) -> Result<(), ApiError> {
    use crate::views::accounts::Choice;
    let a = require_agent(id)?;
    let choice = match wanted {
        "" | "@default" => Choice::FollowDefault,
        "@home" => Choice::Home,
        other => {
            let target = app::with(|x| acc::get(&x.store, other)).ok_or_else(|| ApiError::bad("That account does not exist any more."))?;
            // an agent without a CLI (not running) may name any account (legacy checkAccount)
            if a.kind() == "none" && app::with(|x| !x.manager.is_live(id)) {
                let mut data = a.0.clone();
                data["account"] = json!(acc::str_of(&target, "id"));
                data["accountNow"] = json!("");
                app::with(|x| {
                    x.store.put("agents", id, &data);
                    x.reload_agents();
                });
                crate::views::accounts::web::changed();
                return Ok(());
            }
            Choice::Tied(other)
        }
    };
    crate::views::accounts::change_account(id, choice, false).map_err(ApiError::bad)?;
    crate::views::accounts::web::changed();
    Ok(())
}

async fn create_agent(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Response> {
        let mut data = normalize_agent(&input, None)?;
        let id = str_in(&data, "id").to_string();
        // an account of another CLI is dropped (legacy checkAccount); "@default" or none: it follows the default
        let wanted = str_in(&input, "account").to_string();
        if !wanted.is_empty() && !wanted.starts_with('@') {
            let account = app::with(|x| acc::get(&x.store, &wanted)).ok_or_else(|| ApiError::bad("That account does not exist any more."))?;
            if str_in(&data, "type") == "none" || acc::str_of(&account, "cli") == str_in(&data, "type") {
                data["account"] = json!(wanted);
            }
        }
        app::with(|x| {
            x.store.put("agents", &id, &data);
            x.reload_agents();
        });
        crate::views::workspace::render_list();
        let a = require_agent(&id)?;
        Ok(created(super::api::agent_view(&a)))
    })
    .await?
}

async fn update_agent(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        let existing = require_agent(&id)?;
        let data = normalize_agent(&input, Some(&existing.0))?;
        app::with(|x| {
            x.store.put("agents", &id, &data);
            x.reload_agents();
        });
        if let Some(wanted) = input.get("account").and_then(Value::as_str) {
            let now = if acc::follows_default(&existing.0) { "@default".to_string() } else { str_in(&existing.0, "account").to_string() };
            let wanted = if wanted.is_empty() { "@default" } else { wanted };
            let kind = str_in(&data, "type");
            // (an agent that runs as another user, or whose CLI has no accounts, keeps none)
            if wanted != now && str_in(&data, "runAs").is_empty() && (acc::spec(kind).is_some() || kind == "none") {
                set_account(&id, wanted)?;
            }
        }
        crate::views::workspace::render_list();
        Ok(super::api::agent_view(&require_agent(&id)?))
    })
    .await?
    .map(Json)
}

async fn delete_agent(Path(id): Path<String>) -> ApiResult<Response> {
    on_ui(move || -> ApiResult<Response> {
        require_agent(&id)?;
        // as the desktop app's Delete: its shells end, its todos go, its notes become global
        crate::views::workspace::stop_shells(&id);
        app::with(|x| {
            x.manager.stop(&id);
            x.store.delete("agents", &id);
            for t in x.store.items("todos").into_iter().filter(|t| t["agentId"].as_str() == Some(id.as_str())) {
                x.store.delete("todos", t["id"].as_str().unwrap_or(""));
            }
            for mut n in x.store.items("notes").into_iter().filter(|n| n["agentId"].as_str() == Some(id.as_str())) {
                n["agentId"] = json!("");
                let nid = n["id"].as_str().unwrap_or("").to_string();
                x.store.put("notes", &nid, &n);
            }
            x.reload_agents();
        });
        crate::views::workspace::render_list();
        Ok(no_content())
    })
    .await?
}

async fn agent_account(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        set_account(&id, str_in(&input, "account"))?;
        Ok(super::api::agent_view(&require_agent(&id)?))
    })
    .await?
    .map(Json)
}

/// Stops the agent's CLI and starts it again once it is gone (resuming its chat).
async fn restart_agent(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    let idc = id.clone();
    let was_live = on_ui(move || -> ApiResult<bool> {
        require_agent(&idc)?;
        let live = app::with(|x| x.manager.is_live(&idc));
        app::with(|x| x.manager.stop(&idc));
        Ok(live)
    })
    .await??;
    if was_live {
        for _ in 0..100 {
            let idc = id.clone();
            if !on_ui(move || app::with(|x| x.manager.is_live(&idc))).await? {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    }
    on_ui(move || -> ApiResult<Value> {
        let a = require_agent(&id)?;
        if app::with(|x| x.manager.is_live(&id)) {
            return Err(ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{} did not stop: try again once it has.", a.name())));
        }
        let as_kind = app::with(|x| x.manager.started_as.get(&id).cloned());
        if a.kind() == "none" && as_kind.is_none() {
            return Err(ApiError::bad("Choose which CLI to start this agent with."));
        }
        crate::views::workspace::start(&id, as_kind.as_deref());
        Ok(super::api::agent_view(&a))
    })
    .await?
    .map(Json)
}

/// Types text into the agent's running CLI: { text, submit } (submit: Enter after it, default true).
async fn agent_input(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Response> {
        let text = str_in(&input, "text").to_string();
        if text.is_empty() {
            return Err(ApiError::bad("Nothing to send."));
        }
        type_into_agent(&id, &text, input.get("submit").and_then(Value::as_bool).unwrap_or(true))?;
        Ok(no_content())
    })
    .await?
}

async fn rename_agent(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        let a = require_agent(&id)?;
        let name: String = str_in(&input, "name").trim().chars().take(40).collect();
        if name.is_empty() {
            return Err(ApiError::bad("Type a name."));
        }
        let mut data = a.0.clone();
        data["name"] = json!(name);
        app::with(|x| {
            x.store.put("agents", &id, &data);
            x.reload_agents();
        });
        crate::views::workspace::render_list();
        Ok(super::api::agent_view(&require_agent(&id)?))
    })
    .await?
    .map(Json)
}

/// The order of the agents ("Sort: Manual" of the desktop app's dashboard): { ids }.
async fn order_agents(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    let ids: Vec<String> =
        input.get("ids").and_then(Value::as_array).ok_or_else(|| ApiError::bad("ids must be a list."))?.iter().filter_map(|v| v.as_str().map(String::from)).collect();
    on_ui(move || {
        app::with(|x| x.store.set_setting("agentOrder", &json!(ids)));
        crate::views::workspace::render_list();
    })
    .await?;
    Ok(no_content())
}

// ---------- settings ----------

/// legacy normalizeSettings: only the fields sent are checked and saved. Answers the settings as they are now.
async fn save_settings(body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        let mut out: Vec<(&str, Value)> = Vec::new();
        if let Some(v) = input.get("defaultShell") {
            let k = v.as_str().unwrap_or("");
            if !agents::SHELLS.iter().any(|s| s.key == k) {
                return Err(ApiError::bad(format!("Unknown shell: {k}")));
            }
            out.push(("defaultShell", json!(k)));
        }
        if let Some(v) = input.get("promptStyle") {
            let k = v.as_str().unwrap_or("");
            if !["neximus", "ohmyposh", "profile"].contains(&k) {
                return Err(ApiError::bad(format!("Unknown prompt style: {k}")));
            }
            out.push(("promptStyle", json!(k)));
        }
        if let Some(v) = input.get("terminalTheme") {
            let k = v.as_str().unwrap_or("");
            const LEGACY: &[&str] = &["auto", "neximus", "neximus-light", "one-half-light", "one-half-dark", "dracula", "catppuccin", "tokyo-night", "campbell"];
            if !LEGACY.contains(&k) && !crate::term::palette::all().iter().any(|p| p.key == k) {
                return Err(ApiError::bad(format!("Unknown terminal theme: {k}")));
            }
            out.push(("terminalTheme", json!(k)));
        }
        if let Some(v) = input.get("ohMyPoshConfig") {
            out.push(("ohMyPoshConfig", json!(v.as_str().unwrap_or("").trim().chars().take(500).collect::<String>())));
        }
        if let Some(v) = input.get("terminalFont") {
            let f: String = v.as_str().unwrap_or("").chars().filter(|c| !"'\";{}\\".contains(*c)).collect();
            out.push(("terminalFont", json!(f.trim().chars().take(80).collect::<String>())));
        }
        if let Some(v) = input.get("terminalFontSize") {
            let size = v.as_f64().unwrap_or(0.0);
            if size.fract() != 0.0 || !(8.0..=32.0).contains(&size) {
                return Err(ApiError::bad("The terminal font size must be 8 to 32."));
            }
            out.push(("terminalFontSize", json!(size as i64)));
        }
        if let Some(v) = input.get("desktopTerminal") {
            // (no desktop terminal on a server: kept as sent, for the desktop app on this machine)
            out.push(("desktopTerminal", json!(v.as_str().unwrap_or("").chars().take(40).collect::<String>())));
        }
        if let Some(v) = input.get("keepAgentsRunning") {
            out.push(("keepAgentsRunning", json!(v.as_bool().unwrap_or(true))));
        }
        app::with(|x| {
            for (k, v) in &out {
                x.store.set_setting(k, v);
            }
        });
        crate::views::settings::apply_terminal_settings();
        crate::views::workspace::render_list();
        Ok(public_settings())
    })
    .await?
    .map(Json)
}

/// Agents keep running when the browser closes; this is the explicit way to stop everything (legacy): every agent's
/// CLI stops, then the server ends.
async fn shutdown() -> ApiResult<Response> {
    on_ui(|| {
        app::with(|x| {
            let ids: Vec<String> = x.manager.sessions.keys().cloned().collect();
            for id in ids {
                x.manager.stop(&id);
            }
        });
        crate::rt::later(1.5, || unsafe { raven::Rquit(0) });
    })
    .await?;
    Ok((StatusCode::ACCEPTED, Json(json!({ "ok": true }))).into_response())
}

// ---------- the folder picker ----------

/// legacy POST /api/browse-folder opened a folder dialog on the desktop. A server has none: the page's own picker
/// (web/js/folder-picker.js) lists the folders with GET, and answers the pages' POST itself; a POST that still
/// reaches the server answers the folder it was given when it exists.
async fn browse_folder(body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    let initial = str_in(&input, "initial").to_string();
    let path = blocking(move || {
        let p = crate::views::settings::local::env::expand_home(initial.trim());
        if !p.is_empty() && std::path::Path::new(&p).nx_is_dir() {
            p
        } else {
            String::new()
        }
    })
    .await?;
    Ok(Json(json!({ "path": path })))
}

/// The folders in `path` (the home folder when empty; the nearest existing parent of a missing one), for the
/// page's folder picker. `hidden=1` lists the dot folders too.
async fn list_folders(Query(q): Q) -> ApiResult<Response> {
    let want = q.get("path").cloned().unwrap_or_default();
    let hidden = q.get("hidden").is_some_and(|v| v == "1");
    let v = blocking(move || -> Result<Value, String> {
        let home = crate::store::home().to_string_lossy().into_owned();
        let raw = crate::views::settings::local::env::expand_home(want.trim());
        let mut dir = if raw.is_empty() { std::path::PathBuf::from(&home) } else { std::path::PathBuf::from(&raw) };
        if !dir.is_absolute() {
            return Err("Type an absolute path, e.g. /home/me/projects".into());
        }
        while !dir.nx_is_dir() {
            match dir.parent() {
                Some(p) => dir = p.to_path_buf(),
                None => break,
            }
        }
        let dir = dir.canonicalize().unwrap_or(dir);
        let mut folders: Vec<(String, bool)> = crate::os::fs::read_dir(&dir)
            .map_err(|e| format!("{}: {e}", dir.display()))?
            .flatten()
            .filter(|e| e.path().nx_is_dir())
            .map(|e| {
                let n = e.file_name().to_string_lossy().into_owned();
                let dot = n.starts_with('.');
                (n, dot)
            })
            .filter(|(_, dot)| hidden || !dot)
            .collect();
        folders.sort_by_key(|(n, _)| n.to_lowercase());
        folders.truncate(3000);
        Ok(json!({
            "path": dir.to_string_lossy(),
            "parent": dir.parent().map(|p| p.to_string_lossy().into_owned()),
            "home": home,
            "folders": folders.into_iter().map(|(n, dot)| json!({ "name": n, "hidden": dot })).collect::<Vec<_>>(),
        }))
    })
    .await?
    .map_err(ApiError::bad)?;
    Ok(no_store(v))
}

// ---------- accounts ----------

/// What the web was told of accounts lately (a usage read): shown once by the Accounts page as toasts.
fn notices() -> &'static parking_lot::Mutex<Vec<Value>> {
    static N: std::sync::OnceLock<parking_lot::Mutex<Vec<Value>>> = std::sync::OnceLock::new();
    N.get_or_init(Default::default)
}

fn notice(text: String, kind: &str) {
    let mut n = notices().lock();
    let id = format!("{}-{}", time::now_ms(), n.len());
    n.push(json!({ "id": id, "text": text, "kind": kind, "at": time::now_ms() }));
    let over = n.len().saturating_sub(30);
    n.drain(..over);
}

fn limits_json(l: &acc::Limits) -> Value {
    json!({ "at": l.at, "list": l.list.iter().map(|x| json!({ "kind": x.kind, "percent": x.percent, "resetsAt": x.resets_at })).collect::<Vec<_>>() })
}

fn status_json(s: &acc::LoginStatus) -> Value {
    json!({ "loggedIn": s.logged_in, "email": s.email, "plan": s.plan, "limits": s.limits.as_ref().map(limits_json) })
}

fn reset_json(r: &acc::Reset) -> Value {
    json!({ "kind": r.kind, "hour": r.hour, "minute": r.minute, "weekday": r.weekday, "day": r.day })
}

/// legacy AccountManager.view(), with what the desktop menu adds: the default of each CLI, the reset schedule, and
/// whether its usage can be (or is being) read again.
fn accounts_json() -> Value {
    let installed = usage::installed_clis();
    let now = time::now_ms();
    let (lists, continue_text) = app::with(|x| {
        let lists: Vec<(String, Vec<Value>, Option<String>)> = acc::CLI_ORDER
            .iter()
            .map(|cli| (cli.to_string(), acc::list(&x.store, Some(cli)), acc::default_of(&x.store, cli).map(|d| acc::str_of(&d, "id").to_string())))
            .collect();
        (lists, x.setting_str("accountContinue", "continue"))
    });
    let mut clis = serde_json::Map::new();
    for (cli, list, default) in lists {
        let Some(spec) = acc::spec(&cli) else { continue };
        let accounts: Vec<Value> = list
            .iter()
            .map(|a| {
                let id = acc::str_of(a, "id").to_string();
                let status = acc::login_status(a);
                let reset = acc::reset_of(a);
                let mut v = a.clone();
                v["limited"] = json!(acc::is_limited(a, &status, now));
                // (the effective end of a limit: the CLI's word or the account's own schedule, whichever is earlier)
                v["limitedUntil"] = json!(acc::limited_until(a));
                v["dir"] = json!(acc::dir_of(a).map(|d| d.to_string_lossy().into_owned()));
                v["shell"] = json!(acc::shell_command(a));
                v["status"] = status_json(&status);
                v["terminal"] = pty_status(crate::views::accounts::web::session(&id).as_deref());
                v["inUse"] = json!(crate::views::accounts::web::in_use(&id));
                v["default"] = json!(default.as_deref() == Some(id.as_str()));
                v["reset"] = reset.as_ref().map(reset_json).unwrap_or(Value::Null);
                v["resetText"] = json!(reset.as_ref().map(acc::reset_text));
                v["nextReset"] = json!(reset.as_ref().and_then(|r| acc::next_reset(r, now)));
                v["canFetchUsage"] = json!(acc::can_fetch_usage(a));
                v["fetching"] = json!(crate::views::accounts::web::fetching(&id));
                v
            })
            .collect();
        let methods = spec.web_login_methods();
        let methods = if methods.is_empty() { Value::Null } else { json!(methods.iter().map(|(k, l)| json!([k, l])).collect::<Vec<_>>()) };
        clis.insert(
            cli.clone(),
            json!({ "label": spec.label, "command": spec.command, "installed": installed.get(&cli).copied(), "loginMethods": methods, "default": default, "accounts": accounts }),
        );
    }
    json!({
        "supported": true,
        "profileRoot": crate::views::settings::local::env::profile_root().to_string_lossy(),
        "continueText": continue_text,
        "notices": notices().lock().clone(),
        "weekdays": acc::WEEKDAYS,
        "clis": clis,
    })
}

async fn accounts_view() -> ApiResult<Response> {
    Ok(no_store(on_ui(accounts_json).await?))
}

async fn create_account(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Response> {
        let a = app::with(|x| acc::create(&x.store, str_in(&input, "cli"), str_in(&input, "name"))).map_err(ApiError::bad)?;
        crate::views::accounts::web::changed();
        Ok(created(a))
    })
    .await?
}

async fn accounts_settings(body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || {
        let text: String = str_in(&input, "continueText").chars().take(500).collect();
        app::with(|x| x.store.set_setting("accountContinue", &json!(text)));
        crate::views::accounts::web::changed();
        Json(accounts_json())
    })
    .await
}

fn require_account(id: &str) -> Result<Value, ApiError> {
    app::with(|x| acc::get(&x.store, id)).ok_or_else(|| ApiError::not_found("Account not found."))
}

/// { name, rotate, clearLimit, default: true, reset: {kind,time,weekday,day} | null }
async fn update_account(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        let mut a = require_account(&id)?;
        if let Some(name) = input.get("name").and_then(Value::as_str) {
            let name: String = name.trim().chars().take(40).collect();
            if name.is_empty() {
                return Err(ApiError::bad("Type a name."));
            }
            a["name"] = json!(name);
        }
        if let Some(r) = input.get("rotate").and_then(Value::as_bool) {
            a["rotate"] = json!(r);
        }
        if input.get("clearLimit").and_then(Value::as_bool) == Some(true) {
            a["limitedUntil"] = Value::Null;
            a["limitNote"] = json!("");
        }
        if input.get("reset").is_some() {
            let r = parse_reset(&input["reset"])?;
            acc::set_reset(&mut a, r.as_ref());
        }
        app::with(|x| acc::put(&x.store, &a));
        if input.get("default").and_then(Value::as_bool) == Some(true) {
            app::with(|x| acc::set_default(&x.store, &id));
        }
        crate::views::accounts::web::changed();
        require_account(&id)
    })
    .await?
    .map(Json)
}

/// A reset schedule from the page: null (none) or { kind: daily|weekly|monthly, time: "HH:MM" (or hour and
/// minute), weekday 0-6 (Monday first), day 1-31 }.
fn parse_reset(v: &Value) -> Result<Option<acc::Reset>, ApiError> {
    if v.is_null() {
        return Ok(None);
    }
    let kind = str_in(v, "kind");
    if kind.is_empty() || kind == "none" {
        return Ok(None);
    }
    if !matches!(kind, "daily" | "weekly" | "monthly") {
        return Err(ApiError::bad(format!("Unknown schedule: {kind}")));
    }
    let n = |k: &str| v.get(k).and_then(|x| x.as_u64().or_else(|| x.as_str().and_then(|s| s.trim().parse().ok())));
    let bad_time = || ApiError::bad("The time is not one: write it as HH:MM, e.g. 19:00.");
    let (hour, minute) = match v.get("time").and_then(Value::as_str) {
        Some(t) => {
            let (h, m) = t.trim().split_once([':', '.']).unwrap_or((t.trim(), "0"));
            (h.trim().parse::<u64>().ok(), m.trim().parse::<u64>().ok())
        }
        None => (n("hour"), n("minute").or(Some(0))),
    };
    let (Some(hour), Some(minute)) = (hour, minute) else { return Err(bad_time()) };
    if hour > 23 || minute > 59 {
        return Err(bad_time());
    }
    let weekday = n("weekday").unwrap_or(0);
    if weekday > 6 {
        return Err(ApiError::bad("The weekday is 0 (Monday) to 6 (Sunday)."));
    }
    let day = n("day").unwrap_or(1);
    if kind == "monthly" && !(1..=31).contains(&day) {
        return Err(ApiError::bad("The day of the month is a number from 1 to 31."));
    }
    Ok(Some(acc::Reset { kind: kind.into(), hour: hour as u32, minute: minute as u32, weekday: weekday as u32, day: day.clamp(1, 31) as u32 }))
}

async fn reset_account(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        let mut a = require_account(&id)?;
        let r = parse_reset(&input)?;
        acc::set_reset(&mut a, r.as_ref());
        app::with(|x| acc::put(&x.store, &a));
        crate::views::accounts::web::changed();
        require_account(&id)
    })
    .await?
    .map(Json)
}

/// "Set as default": the account the agents of its CLI use unless tied to another, and come back to.
async fn default_account(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        require_account(&id)?;
        let a = app::with(|x| acc::set_default(&x.store, &id)).ok_or_else(|| ApiError::not_found("Account not found."))?;
        crate::views::accounts::web::changed();
        Ok(a)
    })
    .await?
    .map(Json)
}

async fn move_account(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        require_account(&id)?;
        let dir = input.get("dir").and_then(Value::as_i64).unwrap_or(1);
        app::with(|x| acc::move_by(&x.store, &id, if dir < 0 { -1 } else { 1 }));
        crate::views::accounts::web::changed();
        require_account(&id)
    })
    .await?
    .map(Json)
}

async fn delete_account(Path(id): Path<String>) -> ApiResult<Response> {
    on_ui(move || -> ApiResult<Response> {
        require_account(&id)?;
        crate::views::accounts::web::delete(&id).map_err(ApiError::bad)?;
        Ok(no_content())
    })
    .await?
}

/// `POST /api/accounts/bulk {action: "delete", ids}` -> `{results: [{id, ok, error}]}`: each id as
/// `DELETE /api/accounts/{id}` does it (refused while a running agent uses it; a CLI's own login never goes), one
/// after the other; the lists are drawn again once at the end.
async fn accounts_bulk(body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    let ids: Vec<String> = input["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(ApiError::bad("No ids."));
    }
    if ids.len() > 500 {
        return Err(ApiError::bad("At most 500 ids in one call."));
    }
    if str_in(&input, "action") != "delete" {
        return Err(ApiError::bad(format!("Unknown action \"{}\".", str_in(&input, "action"))));
    }
    let results = on_ui(move || {
        let out: Vec<Value> = ids
            .iter()
            .map(|id| match require_account(id).map_err(|e| e.1).and_then(|_| crate::views::accounts::web::delete_quiet(id)) {
                Ok(()) => json!({ "id": id, "ok": true }),
                Err(e) => json!({ "id": id, "ok": false, "error": e }),
            })
            .collect();
        crate::views::accounts::web::changed();
        out
    })
    .await?;
    Ok(Json(json!({ "results": results })))
}

async fn login_account(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        require_account(&id)?;
        crate::views::accounts::web::login(&id, true, str_in(&input, "method")).map_err(ApiError::bad)?;
        Ok(pty_status(crate::views::accounts::web::session(&id).as_deref()))
    })
    .await?
    .map(Json)
}

async fn logout_account(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        require_account(&id)?;
        crate::views::accounts::web::login(&id, false, "").map_err(ApiError::bad)?;
        Ok(pty_status(crate::views::accounts::web::session(&id).as_deref()))
    })
    .await?
    .map(Json)
}

async fn stop_account(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        require_account(&id)?;
        crate::views::accounts::web::stop(&id);
        Ok(pty_status(crate::views::accounts::web::session(&id).as_deref()))
    })
    .await?
    .map(Json)
}

/// The lines of what `/usage` printed that tell how much of the plan is used.
fn usage_lines(text: &str) -> Vec<String> {
    text.lines().map(str::trim).filter(|l| l.contains("% used")).map(|l| l.chars().take(120).collect()).collect()
}

/// Asks the CLI of each account for its usage, one after the other in a thread (as the desktop menu): the accounts
/// show `fetching` meanwhile, and each result becomes a notice of the Accounts page. Answers at once.
fn start_fetch(ids: Vec<String>) -> Vec<String> {
    let accounts: Vec<Value> = app::with(|x| ids.iter().filter_map(|id| acc::get(&x.store, id)).collect());
    let accounts: Vec<Value> = accounts.into_iter().filter(|a| acc::can_fetch_usage(a) && crate::views::accounts::web::begin_fetch(acc::str_of(a, "id"))).collect();
    let started: Vec<String> = accounts.iter().map(|a| acc::str_of(a, "id").to_string()).collect();
    if accounts.is_empty() {
        return started;
    }
    std::thread::spawn(move || {
        for a in accounts {
            let r = acc::fetch_usage(&a);
            crate::rt::post(move || {
                let (id, name) = (acc::str_of(&a, "id").to_string(), acc::str_of(&a, "name").to_string());
                crate::views::accounts::web::end_fetch(&id);
                match r {
                    Ok(text) => {
                        let freed = app::with(|x| acc::clear_if_free(&x.store, &id));
                        let lines = usage_lines(&text);
                        let what = if lines.is_empty() { "its usage was read again".to_string() } else { lines.join(" · ") };
                        notice(format!("{name}: {what}{}", if freed { " (no longer limited)" } else { "" }), "ok");
                    }
                    Err(e) => notice(format!("{name}: {e}"), "error"),
                }
                crate::views::accounts::web::changed();
            });
        }
    });
    started
}

async fn fetch_usage_one(Path(id): Path<String>) -> ApiResult<Response> {
    on_ui(move || -> ApiResult<Response> {
        let a = require_account(&id)?;
        if !acc::can_fetch_usage(&a) {
            let label = acc::spec(acc::str_of(&a, "cli")).map(|s| s.label).unwrap_or("This CLI");
            return Err(ApiError::bad(format!(
                "{label} has no command that tells the usage of an account without spending some of it. Its numbers here come from what it logged while it ran."
            )));
        }
        let started = start_fetch(vec![id.clone()]);
        Ok((StatusCode::ACCEPTED, Json(json!({ "started": started }))).into_response())
    })
    .await?
}

/// "Get usage" for every account whose CLI can tell it (or the `ids` sent).
async fn fetch_usage_all(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    on_ui(move || {
        let ids: Vec<String> = match input.get("ids").and_then(Value::as_array) {
            Some(list) => list.iter().filter_map(|v| v.as_str().map(String::from)).collect(),
            None => app::with(|x| acc::list(&x.store, None)).iter().filter(|a| acc::can_fetch_usage(a)).map(|a| acc::str_of(a, "id").to_string()).collect(),
        };
        let started = start_fetch(ids);
        (StatusCode::ACCEPTED, Json(json!({ "started": started }))).into_response()
    })
    .await
}

async fn account_term(ws: WebSocketUpgrade, Query(q): Q) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| async move {
        let session = on_ui(move || crate::views::accounts::web::session(&id)).await.ok().flatten();
        super::ws::terminal(socket, session).await;
    })
}

// ---------- usage ----------

fn window_json(w: &usage::Window) -> Value {
    json!({ "total": w.total, "input": w.input, "output": w.output, "cache": w.cache, "requests": w.requests })
}

fn summary_json(s: &usage::Summary) -> Value {
    json!({
        "h5": window_json(&s.h5), "today": window_json(&s.today), "d7": window_json(&s.d7), "d30": window_json(&s.d30),
        "lastAt": s.last_at,
        "topModels": s.top_models.iter().map(|(m, t)| json!({ "model": m, "total": t })).collect::<Vec<_>>(),
    })
}

fn plan_json(p: &Option<usage::PlanWindow>) -> Value {
    p.as_ref().map(|p| json!({ "usedPercent": p.used_percent, "windowMinutes": p.window_minutes, "resetsAt": p.resets_at })).unwrap_or(Value::Null)
}

/// legacy usageView + byAccount
fn usage_json(v: &usage::UsageView) -> Value {
    let mut tools = serde_json::Map::new();
    for t in &v.tools {
        let mut x = summary_json(&t.summary);
        x["installed"] = json!(t.installed);
        x["available"] = json!(t.available);
        x["note"] = json!(t.note);
        if let Some(rl) = &t.rate_limits {
            x["rateLimits"] = json!({ "at": rl.at, "primary": plan_json(&rl.primary), "secondary": plan_json(&rl.secondary) });
        }
        tools.insert(t.key.clone(), x);
    }
    let by_agent: serde_json::Map<String, Value> = v
        .by_agent
        .iter()
        .map(|(id, (tool, s))| {
            let mut x = summary_json(s);
            x["tool"] = json!(tool);
            (id.clone(), x)
        })
        .collect();
    let by_account: serde_json::Map<String, Value> = v.by_account.iter().map(|(id, s)| (id.clone(), summary_json(s))).collect();
    json!({ "generatedAt": v.generated_at, "tools": tools, "byAgent": by_agent, "byAccount": by_account })
}

async fn usage_view() -> ApiResult<Response> {
    let (tx, rx) = tokio::sync::oneshot::channel::<Value>();
    on_ui(move || {
        usage::refresh(move |v| {
            let _ = tx.send(usage_json(&v));
        });
    })
    .await?;
    let v = tokio::time::timeout(std::time::Duration::from_secs(90), rx)
        .await
        .map_err(|_| ApiError(StatusCode::GATEWAY_TIMEOUT, "Reading the usage took too long.".into()))?
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "Reading the usage failed.".into()))?;
    Ok(no_store(v))
}

// ---------- agent CLIs ----------

/// legacy AgentClis.view()
fn clis_json() -> Value {
    use crate::views::settings::local::clis;
    let found = crate::views::settings::found_clis().unwrap_or_default();
    let list: serde_json::Map<String, Value> = clis::AGENT_CLIS
        .iter()
        .map(|c| {
            let f = found.get(c.key);
            let installer = crate::views::settings::web::installer(c.key);
            let v = json!({
                "label": c.label, "command": c.command, "docs": c.docs, "install": c.shown(),
                "path": f.and_then(|f| f.path.clone()), "version": f.map(|f| f.version.clone()).unwrap_or_default(),
                "installer": pty_status(installer.as_deref()),
            });
            (c.key.to_string(), v)
        })
        .collect();
    json!({ "checkedAt": crate::views::settings::web::checked_at(), "checking": crate::views::settings::web::checking(), "clis": list })
}

async fn clis_view(Query(q): Q) -> ApiResult<Json<Value>> {
    let refresh = q.contains_key("refresh");
    let look = on_ui(move || {
        let never = crate::views::settings::found_clis().is_none();
        if refresh || never {
            crate::views::settings::web::refresh();
        }
        refresh || never
    })
    .await?;
    if look {
        // (as legacy: the answer waits for the look)
        wait_while(crate::views::settings::web::checking, 30).await?;
    }
    Ok(Json(on_ui(clis_json).await?))
}

async fn install_cli(Path(key): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        if crate::views::settings::local::clis::agent_cli(&key).is_none() {
            return Err(ApiError::not_found(format!("Unknown CLI: {key}")));
        }
        crate::views::settings::web::install(&key).map_err(ApiError::bad)?;
        Ok(clis_json())
    })
    .await?
    .map(Json)
}

async fn stop_cli(Path(key): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || {
        crate::views::settings::web::stop(&key);
        Json(clis_json())
    })
    .await
}

async fn install_term(ws: WebSocketUpgrade, Query(q): Q) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| async move {
        let session = on_ui(move || crate::views::settings::web::installer(&id)).await.ok().flatten();
        super::ws::terminal(socket, session).await;
    })
}

// ---------- Konsole ----------

fn konsole_json() -> Value {
    let home = crate::store::home().to_string_lossy().into_owned();
    let mut folders: Vec<String> = app::with(|x| x.agents.iter().map(|a| a.folder()).filter(|f| !f.is_empty()).collect());
    folders.sort();
    folders.dedup();
    crate::views::konsole::web::view(&home, folders)
}

async fn konsole_view(Query(q): Q) -> ApiResult<Json<Value>> {
    let refresh = q.contains_key("refresh");
    let look = on_ui(move || {
        let start = refresh || !crate::views::konsole::web::checked();
        if start {
            crate::views::konsole::web::refresh();
        }
        start
    })
    .await?;
    if look {
        wait_while(crate::views::konsole::web::checking, 30).await?;
    }
    Ok(Json(on_ui(konsole_json).await?))
}

fn require_tab(id: &str) -> Result<(), ApiError> {
    if crate::views::konsole::web::has(id) {
        Ok(())
    } else {
        Err(ApiError::not_found("Tab not found."))
    }
}

fn tab_json(id: &str) -> Value {
    let v = konsole_json();
    v["tabs"].as_array().and_then(|l| l.iter().find(|t| str_in(t, "id") == id).cloned()).unwrap_or(Value::Null)
}

async fn konsole_create(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Response> {
        let start = input.get("start").and_then(Value::as_bool) != Some(false);
        let t = crate::views::konsole::web::create_tab(&input, start).map_err(ApiError::bad)?;
        Ok(created(tab_json(str_in(&t, "id"))))
    })
    .await?
}

async fn konsole_update(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        require_tab(&id)?;
        crate::views::konsole::web::update_tab(&id, &input).map_err(ApiError::bad)?;
        Ok(tab_json(&id))
    })
    .await?
    .map(Json)
}

async fn konsole_close(Path(id): Path<String>) -> ApiResult<Response> {
    on_ui(move || -> ApiResult<Response> {
        require_tab(&id)?;
        crate::views::konsole::web::close_tab(&id).map_err(ApiError::bad)?;
        Ok(no_content())
    })
    .await?
}

async fn konsole_start(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        require_tab(&id)?;
        crate::views::konsole::web::start_tab(&id).map_err(ApiError::bad)?;
        Ok(crate::views::konsole::web::status(&id))
    })
    .await?
    .map(Json)
}

async fn konsole_stop(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        require_tab(&id)?;
        crate::views::konsole::web::stop_tab(&id);
        Ok(crate::views::konsole::web::status(&id))
    })
    .await?
    .map(Json)
}

async fn konsole_order(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    let ids: Vec<String> = input
        .get("ids")
        .and_then(Value::as_array)
        .ok_or_else(|| ApiError::bad("ids must be a list."))?
        .iter()
        .map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string()))
        .collect();
    on_ui(move || crate::views::konsole::web::reorder_tabs(&ids)).await?;
    Ok(no_content())
}

async fn profile_create(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Response> { Ok(created(crate::views::konsole::web::save(&input, None).map_err(ApiError::bad)?)) }).await?
}

async fn profile_update(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let input = body_of(body);
    on_ui(move || -> ApiResult<Value> {
        crate::views::konsole::web::save(&input, Some(&id)).map_err(|e| if e.contains("not found") { ApiError::not_found(e) } else { ApiError::bad(e) })
    })
    .await?
    .map(Json)
}

async fn profile_delete(Path(id): Path<String>) -> ApiResult<Response> {
    on_ui(move || -> ApiResult<Response> {
        crate::views::konsole::web::delete_profile(&id).map_err(ApiError::not_found)?;
        Ok(no_content())
    })
    .await?
}

async fn konsole_term(ws: WebSocketUpgrade, Query(q): Q) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| async move {
        let session = on_ui(move || crate::views::konsole::web::session(&id)).await.ok().flatten();
        super::ws::terminal(socket, session).await;
    })
}

// ---------- backup and restore ----------

fn counts_json(counts: &[(String, usize)]) -> Value {
    Value::Object(counts.iter().map(|(k, n)| (k.clone(), json!(n))).collect())
}

async fn backup_summary() -> ApiResult<Json<Value>> {
    let s = blocking(backup::summary).await?.map_err(ApiError::bad)?;
    Ok(Json(json!({ "counts": counts_json(&s.counts), "passwords": s.passwords, "files": { "notes": s.notes } })))
}

async fn backup_create(body: Option<Json<Value>>) -> ApiResult<Response> {
    let input = body_of(body);
    let pass = str_in(&input, "passphrase").to_string();
    let history = input.get("history").and_then(Value::as_bool) != Some(false);
    let bytes = blocking(move || backup::create(&pass, history)).await?.map_err(ApiError::bad)?;
    let name = backup::file_name();
    Ok(Response::builder()
        .header(header::CONTENT_TYPE, "application/gzip")
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"{name}\""))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from(bytes))
        .unwrap())
}

async fn backup_inspect(bytes: Bytes) -> ApiResult<Json<Value>> {
    let i = blocking(move || backup::inspect(&bytes)).await?.map_err(ApiError::bad)?;
    Ok(Json(json!({
        "createdAt": i.created_at,
        "from": { "user": i.from_user, "host": i.from_host, "platform": i.from_platform },
        "counts": counts_json(&i.counts),
        "passwords": i.passwords,
        "needsPassphrase": i.needs_passphrase,
        "files": { "runs": i.runs, "sql": i.sql, "notes": i.notes },
        "otherSystem": i.other_system,
    })))
}

async fn backup_restore(Query(q): Q, headers: HeaderMap, bytes: Bytes) -> ApiResult<Json<Value>> {
    use base64::Engine;
    let replace = match q.get("mode").map(String::as_str).unwrap_or("merge") {
        "merge" => false,
        "replace" => true,
        other => return Err(ApiError::bad(format!("Unknown mode: {other}"))),
    };
    // the passphrase travels in a header (base64 of its UTF-8 text)
    let pass = headers
        .get("x-neximus-passphrase")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| base64::engine::general_purpose::STANDARD.decode(v.trim()).ok())
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default();
    let done = blocking(move || backup::restore(&bytes, replace, &pass)).await?.map_err(ApiError::bad)?;
    let answer = json!({ "passwords": done.passwords, "passwordsSkipped": done.passwords_skipped, "files": done.files, "counts": counts_json(&done.counts) });
    // what is no longer saved stops running, and the app reads its data again (on its thread)
    on_ui(move || crate::views::settings::after_restore(done)).await?;
    Ok(Json(answer))
}
