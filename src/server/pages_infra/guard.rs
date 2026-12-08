//! The Guard page (the Guard tab of the desktop's Monitor menu, src/guard/view.rs): the state of the engine (the
//! terminal daemon runs it; when none runs, this machine seen by an engine that only watches), its settings (saved
//! to the store, the engine told), the commands of its process table, the limits of each agent, the history, and
//! the root helper (installed with sudo in a terminal of the page, `/ws/guard/term`).
use super::{blocking, str_of};
use crate::app;
use crate::guard::config::{Config, Limits, Rule, Thresholds};
use crate::guard::engine::EVENTS;
use crate::guard::{autostart, cgroup, install, ipc, tellenv, view};
use crate::server::{on_ui, ApiError, ApiResult};
use crate::term::{Launch, Session};
use axum::extract::{Query, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

pub fn routes() -> Router {
    Router::new()
        .route("/api/guard/status", get(status))
        .route("/api/guard/config", put(config_save))
        .route("/api/guard/start", post(start))
        .route("/api/guard/cmd", post(cmd))
        .route("/api/guard/limits", post(limits))
        .route("/api/guard/login", post(login))
        .route("/api/guard/history", get(history).delete(history_clear))
        .route("/api/guard/history/restore", post(history_restore))
        .route("/api/guard/helper", post(helper))
        .route("/ws/guard/term", get(term_ws))
}

async fn config() -> ApiResult<Config> {
    on_ui(|| app::with(|a| Config::load(&a.store))).await
}

/// Saves the settings and tells the engine (src/guard/view.rs does the same for the desktop tab).
async fn save(c: Config) -> ApiResult<()> {
    on_ui(move || view::save_config(&c)).await
}

/// Everything the page shows, in one call it makes every two seconds: the engine's state since `since` (its new
/// samples), the settings, the agents, the helper and what new sessions are told.
async fn status(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let since: i64 = q.get("since").and_then(|s| s.parse().ok()).unwrap_or(0);
    let v = blocking(move || view::fetch(since)).await?;
    let (c, agents) = on_ui(|| {
        let c = app::with(|a| Config::load(&a.store));
        let agents: Vec<Value> = app::with(|a| a.agents.iter().map(|x| json!({ "id": x.id(), "name": x.name(), "unit": cgroup::unit_id(&x.id()) })).collect());
        (c, agents)
    })
    .await?;
    let jobs = v["jobs"].as_u64().unwrap_or(1) as usize;
    let avail = v["now"]["ramTotal"].as_u64().unwrap_or(0).saturating_sub(v["now"]["ramUsed"].as_u64().unwrap_or(0));
    let vars = tellenv::vars(jobs, tellenv::node_heap_mb(avail), std::env::var("NODE_OPTIONS").ok().as_deref());
    let env = if c.tell_env { format!("A session started now gets: {}", vars.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("  ")) } else { "Off: new sessions get no build sizes.".to_string() };
    let helper_session = HELPER.lock().as_ref().map(|s| s.is_live());
    Ok(Json(json!({
        "status": v, "config": c, "login": autostart::enabled(), "agents": agents, "env": env,
        "helperFiles": view::helper_files_text(), "helperMin": crate::guard::helper::MIN_VALUE, "helperSession": helper_session,
        "defaults": { "thresholds": Thresholds::default(), "interval": 1.5, "rules": crate::guard::config::default_rules() },
    })))
}

/// A part of the settings: switches, thresholds (with the sample interval), rules, protected apps, the history's
/// retention. Checked as the desktop tab checks its form.
async fn config_save(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let mut c = config().await?;
    let was_enabled = c.enabled;
    let flag = |k: &str, cur: bool| b.get(k).and_then(Value::as_bool).unwrap_or(cur);
    c.enabled = flag("enabled", c.enabled);
    c.cgroups = flag("cgroups", c.cgroups);
    c.auto_priority = flag("autoPriority", c.auto_priority);
    c.auto_pause = flag("autoPause", c.auto_pause);
    c.notify = flag("notify", c.notify);
    c.protect = flag("protect", c.protect);
    c.tell_env = flag("tellEnv", c.tell_env);
    c.tell_type = flag("tellType", c.tell_type);
    let mut message = "Saved.";
    if let Some(t) = b.get("thresholds") {
        let t: Thresholds = serde_json::from_value(t.clone()).map_err(|_| ApiError::bad("Each threshold is a number from 1 to 100."))?;
        let vals = [t.warn_ram, t.warn_swap, t.pause_ram, t.pause_swap, t.pause_psi, t.resume_ram, t.resume_swap];
        if vals.iter().any(|v| !v.is_finite() || !(1.0..=100.0).contains(v)) {
            return Err(ApiError::bad("Each threshold is a number from 1 to 100."));
        }
        if t.pause_ram < t.warn_ram || t.pause_swap < t.warn_swap {
            return Err(ApiError::bad("Pause lines must be at or above the warn lines."));
        }
        if t.resume_ram >= t.pause_ram || t.resume_swap >= t.pause_swap {
            return Err(ApiError::bad("Resume lines must be below the pause lines."));
        }
        let interval = b["interval"].as_f64().unwrap_or(c.interval);
        if !(1.0..=10.0).contains(&interval) {
            return Err(ApiError::bad("Sample every: 1 to 10 seconds."));
        }
        c.thresholds = t;
        c.interval = interval;
        message = "Thresholds saved.";
    }
    if let Some(r) = b.get("rules") {
        let rules: Vec<Rule> = serde_json::from_value(r.clone()).map_err(|_| ApiError::bad("Bad rules."))?;
        c.rules = rules.into_iter().map(|mut r| {
            r.pattern = r.pattern.trim().to_string();
            r.args = r.args.trim().to_string();
            r
        }).filter(|r| !r.pattern.is_empty()).collect();
        message = "Rules saved.";
    }
    if b.get("protectExtra").is_some() || b.get("protectValue").is_some() {
        if let Some(x) = b["protectExtra"].as_str() {
            c.protect_extra = x.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        }
        if b.get("protectValue").is_some() {
            match b["protectValue"].as_i64().or_else(|| b["protectValue"].as_str().and_then(|s| s.trim().parse().ok())) {
                Some(v) if (crate::guard::helper::MIN_VALUE as i64..=0).contains(&v) => c.protect_value = v as i32,
                _ => return Err(ApiError::bad("oom_score_adj: a number from -900 to 0.")),
            }
        }
        message = "Protected apps saved.";
    }
    if let Some(d) = b.get("retentionDays") {
        match d.as_u64().or_else(|| d.as_str().and_then(|s| s.trim().parse().ok())) {
            Some(d) if (1..=365).contains(&d) => c.retention_days = d as u32,
            _ => return Err(ApiError::bad("Keep: 1 to 365 days.")),
        }
    }
    let now_on = c.enabled && !was_enabled;
    save(c.clone()).await?;
    if now_on {
        on_ui(view::start_now).await?;
    }
    Ok(Json(json!({ "ok": true, "message": message, "config": c })))
}

/// Starts the engine (in the terminal daemon; in this process when the daemon cannot), turning the guard on.
async fn start() -> ApiResult<Json<Value>> {
    on_ui(view::start_now).await?;
    Ok(Json(json!({ "ok": true, "message": "Starting the guard…" })))
}

/// A command for the engine: pause, resume, lower or kill a process tree (`pid`, `start`), resumeAll.
async fn cmd(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let c = str_of(&b, "cmd").to_string();
    if !matches!(c.as_str(), "pause" | "resume" | "lower" | "kill" | "resumeAll") {
        return Err(ApiError::bad("pause, resume, lower, kill or resumeAll"));
    }
    let mut req = json!({ "cmd": c });
    if let Some(p) = b["pid"].as_u64() {
        req["pid"] = json!(p);
    }
    if let Some(s) = b["start"].as_u64() {
        req["start"] = json!(s);
    }
    let r = blocking(move || ipc::request(&req)).await?.map_err(ApiError::bad)?;
    if r["ok"].as_bool() == Some(true) {
        Ok(Json(json!({ "ok": true, "message": r["message"].as_str().unwrap_or("") })))
    } else {
        Err(ApiError::bad(r["error"].as_str().unwrap_or("failed").to_string()))
    }
}

/// The limits of one agent: saved, and put on its slice now when the cgroups are on.
async fn limits(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let id = str_of(&b, "agentId").to_string();
    let read = |k: &str| -> Result<u64, ApiError> {
        match &b[k] {
            Value::Null => Ok(0),
            Value::Number(n) => n.as_u64().ok_or_else(|| ApiError::bad("Limits are whole numbers (empty: none).")),
            Value::String(s) if s.trim().is_empty() => Ok(0),
            Value::String(s) => s.trim().parse().map_err(|_| ApiError::bad("Limits are whole numbers (empty: none).")),
            _ => Err(ApiError::bad("Limits are whole numbers (empty: none).")),
        }
    };
    let (cpu, high, max, io) = (read("cpu")?, read("high")?, read("max")?, read("io")?);
    if cpu > 100 || io > 10_000 || (high > 0 && max > 0 && high > max) {
        return Err(ApiError::bad("CPU: up to 100%. IO weight: up to 10000. RAM high must not be above RAM max."));
    }
    let l = Limits { cpu: cpu as u32, mem_high: high, mem_max: max, io: io as u32 };
    let mut c = config().await?;
    if l.is_empty() {
        c.limits.remove(&id);
    } else {
        c.limits.insert(id.clone(), l.clone());
    }
    let cgroups = c.cgroups;
    save(c).await?;
    if !cgroups {
        return Ok(Json(json!({ "ok": true, "message": "Saved. Turn on \"Run agents in their own cgroup\" for them to work." })));
    }
    match blocking(move || cgroup::apply_limits(&id, &l)).await? {
        Ok(()) => Ok(Json(json!({ "ok": true, "message": "Limits applied (new terminals of this agent get them too)." }))),
        Err(e) => Err(ApiError::bad(format!("Saved, but systemd said: {e}"))),
    }
}

async fn login(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let on = b["on"].as_bool().unwrap_or(false);
    blocking(move || autostart::set(on)).await?.map_err(|e| ApiError::bad(format!("Autostart: {e}")))?;
    Ok(Json(json!({ "ok": true, "message": if on { "The guard starts at login." } else { "The guard no longer starts at login." } })))
}

// ---------- history ----------

async fn history() -> ApiResult<Json<Value>> {
    let (events, days) = on_ui(|| (app::with(|a| a.store.items(EVENTS)), app::with(|a| Config::load(&a.store)).retention_days.max(1) as usize)).await?;
    let now = super::now_ms();
    let mut warn = vec![0u32; days];
    let mut pause = vec![0u32; days];
    for e in &events {
        let age = ((now - e["at"].as_i64().unwrap_or(0)) / 86_400_000).max(0) as usize;
        if age >= days {
            continue;
        }
        match e["kind"].as_str() {
            Some("warn") | Some("critical") => warn[age] += 1,
            Some("pause") => pause[age] += 1,
            _ => {}
        }
    }
    let rows: Vec<Value> = events.iter().rev().take(300).map(|e| json!({ "at": e["at"], "kind": e["kind"], "ram": e["ram"], "swap": e["swap"], "message": e["message"] })).collect();
    Ok(Json(json!({ "count": events.len(), "days": days, "warn": warn, "pause": pause, "events": rows })))
}

/// Clears the history at once; the answer holds what was removed, for Undo.
async fn history_clear() -> ApiResult<Json<Value>> {
    let gone = on_ui(|| {
        app::with(|a| {
            let gone = a.store.items(EVENTS);
            for e in &gone {
                if let Some(id) = e["id"].as_str() {
                    a.store.delete(EVENTS, id);
                }
            }
            gone
        })
    })
    .await?;
    Ok(Json(json!({ "ok": true, "removed": gone })))
}

async fn history_restore(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let events = b["events"].as_array().cloned().unwrap_or_default();
    on_ui(move || {
        app::with(|a| {
            for e in &events {
                if let Some(id) = e["id"].as_str() {
                    a.store.put(EVENTS, id, e);
                }
            }
        })
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

// ---------- the root helper ----------

static HELPER: LazyLock<Mutex<Option<Arc<Session>>>> = LazyLock::new(|| Mutex::new(None));

/// Installs or removes the root helper: `sudo sh -c '<script>'` in a terminal of the page, where sudo asks for the
/// password (the desktop tab does the same in its own terminal).
async fn helper(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    if HELPER.lock().as_ref().is_some_and(|s| s.is_live()) {
        return Err(ApiError::bad("The terminal below still runs."));
    }
    let (title, script) = match str_of(&b, "op") {
        "install" => {
            // (only the small helper, from a place root can read: see install::helper_for_install)
            let src = blocking(install::helper_for_install).await?.map_err(ApiError::bad)?;
            ("Installing the root helper", install::install_script(&src))
        }
        "uninstall" => ("Removing the root helper", install::uninstall_script()),
        _ => return Err(ApiError::bad("install or uninstall")),
    };
    let (program, args) = install::command(&script);
    let banner = format!("\x1b[1m{title}\x1b[0m\r\n\x1b[90m$ sudo sh -c '…' (the script above); sudo asks for your password here\x1b[0m\r\n\r\n");
    let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env: vec![], banner };
    let s = blocking(move || Session::spawn(launch, 100, 14)).await?.map_err(|e| ApiError::bad(format!("Could not start sudo: {e}")))?;
    *HELPER.lock() = Some(s);
    Ok(Json(json!({ "ok": true, "id": "helper", "title": title })))
}

async fn term_ws(ws: WebSocketUpgrade) -> Response {
    let session = HELPER.lock().clone();
    ws.on_upgrade(move |socket| crate::server::ws::terminal(socket, session))
}

