//! The JSON API of the web UI: the same calls (paths, bodies, answers) the Electron app's server answered
//! (legacy/server/index.js), done by the Rust code of the desktop app on its thread.
use super::{on_ui, ApiError, ApiResult};
use crate::agents::{self, Agent};
use crate::app;
use crate::term::session::{Activity, State};
use crate::views::settings::local::accounts as acc;
use axum::extract::Path;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router {
    Router::new()
        .route("/api/meta", get(meta))
        .route("/api/update", get(update_check))
        .route("/api/agents", get(list_agents))
        .route("/api/agents/{id}/start", post(start_agent))
        .route("/api/agents/{id}/stop", post(stop_agent))
}

// ---------- updates ----------

/// Checks GitHub for a newer release (only when asked: the phone app's Settings › Check for updates). For a server
/// (the package) the command that updates it is given (it needs root, so it is never run from here); the desktop
/// that pairs a phone updates itself from its own Settings.
async fn update_check() -> ApiResult<Json<Value>> {
    let c = tokio::task::spawn_blocking(crate::update::check).await.map_err(|e| ApiError::bad(e.to_string()))?;
    // the server package runs `neximus --serve`; the desktop serves its paired phones from inside the app
    let serving = if std::env::args().any(|a| a == "--serve") { "server" } else { "desktop" };
    let mut v = json!({ "current": c.current, "newer": c.newer, "error": c.error, "kind": serving });
    if let Some(r) = &c.latest {
        v["latest"] = json!({ "version": r.version, "name": r.name, "notes": r.notes, "url": r.url, "published": r.published });
        if let Some(a) = r.asset("apk") {
            v["apk"] = json!({ "name": a.name, "size": a.size, "url": a.url });
        }
        if let Some(a) = r.asset("sums") {
            v["sums"] = json!(a.url);
        }
        if serving == "server" {
            v["command"] = json!(crate::update::server_command(r));
        }
    }
    Ok(Json(v))
}

// ---------- agents ----------

/// An agent as the pages show it (legacy agentView): its saved fields, the command it runs, its state and account.
pub fn agent_view(a: &Agent) -> Value {
    let id = a.id();
    let (status, account, started_as) = app::with(|x| {
        let status = match x.manager.session(&id) {
            None => json!({ "state": "stopped", "activity": null, "hasOutput": false }),
            Some(s) => {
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
                json!({
                    "state": state, "activity": activity, "pid": s.pid(), "command": s.command, "startedAt": s.started_at,
                    "exitCode": *s.exit_code.lock(), "hasOutput": true,
                })
            }
        };
        let started_as = x.manager.started_as.get(&id).cloned();
        let cli = if a.kind() == "none" { started_as.clone().unwrap_or_default() } else { a.kind() };
        let account = if !a.run_as().is_empty() || acc::spec(&cli).is_none() {
            Value::Null
        } else {
            let running = acc::running_account(&id).filter(|_| x.manager.is_live(&id)).and_then(|r| acc::get(&x.store, &r));
            match running.or_else(|| acc::for_agent(&x.store, &a.0, &cli)) {
                Some(ac) => {
                    let status = acc::login_status(&ac);
                    json!({
                        "id": acc::str_of(&ac, "id"), "name": acc::str_of(&ac, "name"), "builtin": acc::is_builtin(&ac), "cli": acc::str_of(&ac, "cli"),
                        "limited": acc::is_limited(&ac, &status, crate::views::settings::local::time::now_ms()),
                        "default": acc::is_default(&x.store, &ac), "followsDefault": acc::follows_default(&a.0),
                    })
                }
                None => Value::Null,
            }
        };
        (status, account, started_as)
    });
    let mut v = a.0.clone();
    v["resolvedCommand"] = json!(agents::build_command(a, &a.kind(), false));
    v["status"] = status;
    v["accountView"] = account;
    if a.kind() == "none" {
        v["startedAs"] = json!(started_as);
    }
    v
}

pub fn all_agents() -> Value {
    let list = app::with(|x| x.agents.clone());
    Value::Array(list.iter().map(agent_view).collect())
}

async fn list_agents() -> ApiResult<Json<Value>> {
    Ok(Json(on_ui(all_agents).await?))
}

fn require_agent(id: &str) -> Result<Agent, ApiError> {
    app::with(|x| x.agent(id)).ok_or_else(|| ApiError::not_found("Agent not found."))
}

/// body { as, remember }: an agent without a CLI (type none) starts as the CLI `as`; remember: that becomes its type.
/// A start that fails answers with its error (the desktop shows it in a dialog).
async fn start_agent(Path(id): Path<String>, body: Option<Json<Value>>) -> ApiResult<Json<Value>> {
    let body = body.map(|b| b.0).unwrap_or(Value::Null);
    let as_kind = body["as"].as_str().filter(|s| !s.is_empty()).map(String::from);
    let remember = body["remember"].as_bool().unwrap_or(false);
    on_ui(move || -> ApiResult<Value> {
        let mut a = require_agent(&id)?;
        if a.kind() == "none" {
            let Some(kind) = as_kind.as_deref().filter(|k| crate::agents::START_TYPES.contains(k)) else {
                return Err(ApiError::bad(format!("Choose the CLI to start it with: {}.", crate::agents::START_TYPES.join(", "))));
            };
            if remember {
                let mut saved = a.0.clone();
                saved["type"] = json!(kind);
                app::with(|x| {
                    x.store.put("agents", &id, &saved);
                    x.reload_agents();
                });
                a = require_agent(&id)?;
            }
        }
        app::with(|x| {
            let store = &x.store;
            x.manager.start(store, &a, as_kind.as_deref(), false)
        })
        .map_err(ApiError::bad)?;
        Ok(agent_view(&a))
    })
    .await?
    .map(Json)
}

async fn stop_agent(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    on_ui(move || -> ApiResult<Value> {
        let a = require_agent(&id)?;
        app::with(|x| x.manager.stop(&id));
        Ok(agent_view(&a))
    })
    .await?
    .map(Json)
}

// ---------- what the page needs to know first ----------

async fn meta() -> ApiResult<Json<Value>> {
    // (read here, not on the app's thread)
    let android = super::devices::android_info();
    on_ui(move || {
        let settings: serde_json::Map<String, Value> = app::with(|x| {
            // (the menus' own entries, with tokens in them, are not the page's business)
            let mut m = serde_json::Map::new();
            for key in ["defaultShell", "promptStyle", "terminalTheme", "keepAgentsRunning", "accountContinue", "ohMyPoshConfig"] {
                if let Some(v) = x.store.setting(key) {
                    m.insert(key.to_string(), v);
                }
            }
            m
        });
        let types: Vec<Value> = agents::TYPES.iter().map(|t| json!({ "key": t.key, "label": t.label, "command": t.command, "color": t.color })).collect();
        let shells: serde_json::Map<String, Value> = agents::SHELLS.iter().map(|s| (s.key.to_string(), json!({ "label": s.label }))).collect();
        let available: Vec<&str> = agents::SHELLS.iter().filter(|s| agents::which(s.exe).is_some()).map(|s| s.key).collect();
        let user = crate::sudo::user();
        let mut v = json!({
            "types": types,
            "shells": shells,
            "availableShells": available,
            "settings": settings,
            "platform": "linux",
            "machine": "this server",
            "hostname": crate::os::fs::read_to_string("/etc/hostname").unwrap_or_default().trim(),
            "pathSep": "/",
            "user": user,
            "linuxLocal": true,
            "git": agents::which("git").is_some(),
            "ssh": agents::which("ssh").is_some(),
            "version": env!("CARGO_PKG_VERSION"),
            // Settings > Version: the details of this build (src/version.rs)
            "build": crate::version::lines(true).into_iter().map(|(k, v)| json!({ "label": k, "value": v })).collect::<Vec<_>>(),
            "web": true,
            "apiVersion": super::API_VERSION,
            // the phone app this server offers (Settings > Mobile app; the app compares its versionCode)
            "android": android,
        });
        // what the Workspace pages read too: settings, shells, code-server, prompt styles...
        if let (Some(m), Value::Object(extra)) = (v.as_object_mut(), super::api_workspace::meta_extra()) {
            m.extend(extra);
        }
        Json(v)
    })
    .await
}
