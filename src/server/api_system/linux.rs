//! The machines of the Linux menus (this machine or a saved SSH server: connect, disconnect, the sudo password) and
//! the Services and Cron Jobs menus (legacy/server/index.js `/api/linux/:host/...`, legacy/server/linux.js).
//!
//! The desktop app has two registries of connected machines: crate::views::services::linux::host (Services, Cron
//! Jobs, Monitor) and crate::views::firewall::netops::host (Firewall, Proxy, Sites). The pages have one connection
//! per machine, so Connect opens the first and the second follows on the first call of a netops menu
//! (`netops_ready`), with the sudo password typed in the page.
use super::{blocking, body_of, iso, no_content, no_store, ui, Fail, Res};
use crate::views::cron as cron_view;
use crate::views::firewall::netops;
use crate::views::services as svc_view;
use crate::views::services::linux::cron::{self as cr, Job, JobInput};
use crate::views::services::linux::host::{self, Host, LOCAL};
use crate::views::services::linux::systemd;
use crate::views::services::linux::{bar, now_ms};
use axum::extract::{Path, Query};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::OnceLock;

pub fn routes() -> Router {
    Router::new()
        .route("/api/linux/{host}/connect", post(connect))
        .route("/api/linux/{host}/disconnect", post(disconnect))
        .route("/api/linux/{host}/sudo", post(sudo))
        .route("/api/linux/{host}/services", get(services))
        .route("/api/linux/{host}/timers", get(timers))
        .route("/api/linux/{host}/services/bulk", post(services_bulk))
        .route("/api/linux/{host}/services/{name}", put(save_service).delete(delete_service))
        .route("/api/linux/{host}/services/{name}/file", get(service_file))
        .route("/api/linux/{host}/services/{name}/status", post(service_status))
        .route("/api/linux/{host}/services/{name}/action/{action}", post(service_action))
        .route("/api/linux/{host}/cron", get(cron_list))
        .route("/api/linux/{host}/cron/next", get(cron_next))
        .route("/api/linux/{host}/cron/log", get(cron_log))
        .route("/api/linux/{host}/cron/bulk", post(cron_bulk))
        .route("/api/linux/{host}/cron/{op}", post(cron_change))
}

type Q = Query<HashMap<String, String>>;

// ---------- the machines ----------

/// The sudo passwords typed in the page for a server (kept in memory only, until Disconnect), for the second
/// connection that the Firewall, Proxy and Sites menus open.
fn typed() -> &'static Mutex<HashMap<String, String>> {
    static T: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    T.get_or_init(Default::default)
}

/// What the bar of the pages shows for a machine (legacy LinuxManager.status).
pub fn status_json(id: &str) -> Value {
    let s = host::status(id);
    if !s.connected {
        return json!({ "connected": false, "connecting": s.connecting, "error": s.error });
    }
    let i = &s.info;
    let home = if netops::host::status(id).connected { netops::host::status(id).info.home } else { String::new() };
    json!({
        "connected": true, "user": i.user, "home": home, "hostname": i.hostname, "distro": i.distro, "root": i.root,
        "systemd": i.systemd, "crontab": i.crontab, "hasSudo": i.has_sudo, "base64": i.base64, "tzOffset": i.tz_offset,
        "tzName": i.tz_name, "local": i.local, "sudoTyped": s.sudo_typed,
    })
}

/// The `linux` list of /ws/events: `{ hosts: { id: status } }` for the machines that are connected, connecting or
/// failed. On the app's thread (it reads the saved servers).
pub fn state() -> Value {
    let mut hosts = serde_json::Map::new();
    for m in bar::machines() {
        let s = host::status(&m.id);
        if s.connected || s.connecting || s.error.is_some() {
            hosts.insert(m.id.clone(), status_json(&m.id));
        }
    }
    json!({ "hosts": hosts })
}

async fn connect(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let trust = body_of(b)["trustHostKey"].as_str().map(String::from);
    let id2 = id.clone();
    let target = ui(move || bar::target_of(&id2)).await?.ok_or_else(|| Fail::not_found("Server not found."))?;
    let id2 = id.clone();
    let trusted = blocking(move || Ok(host::connect(&id2, target, trust)?.1)).await?;
    if let Some(fp) = trusted {
        let id2 = id.clone();
        ui(move || bar::save_host_key(&id2, &fp)).await?;
    }
    Ok(Json(status_json(&id)))
}

async fn disconnect(Path(id): Path<String>) -> Response {
    host::disconnect(&id);
    netops::host::disconnect(&id);
    typed().lock().remove(&id);
    no_content()
}

async fn sudo(Path(id): Path<String>, b: Option<Json<Value>>) -> Res {
    let pw = body_of(b)["password"].as_str().unwrap_or("").to_string();
    let id2 = id.clone();
    blocking(move || {
        let h = host::require(&id2)?;
        h.set_sudo_password(&pw).map_err(|e| if e == "Wrong password." { Fail::new(axum::http::StatusCode::UNAUTHORIZED, e) } else { Fail::bad(e) })?;
        if !h.is_local() && !h.info.root {
            typed().lock().insert(id2.clone(), pw.clone());
        }
        // the Firewall / Proxy / Sites connection takes it too
        if netops::host::status(&id2).connected && !h.is_local() {
            let _ = netops::host::set_sudo_password(&id2, &pw);
        }
        Ok(())
    })
    .await?;
    Ok(Json(status_json(&id)))
}

/// The netops connection of a machine connected in the page: opened on the first call of the Firewall, Proxy or
/// Sites menu (the host key was trusted when the page connected).
pub async fn netops_ready(id: &str) -> Result<(), Fail> {
    if netops::host::status(id).connected {
        return Ok(());
    }
    if !host::status(id).connected {
        return Err(Fail::conflict("Not connected. Click Connect first."));
    }
    let server = if id == LOCAL {
        None
    } else {
        let id2 = id.to_string();
        Some(ui(move || netops_server(&id2)).await??)
    };
    let id2 = id.to_string();
    blocking(move || {
        netops::host::connect(&id2, server, None)?;
        if let Some(pw) = typed().lock().get(&id2).cloned() {
            let _ = netops::host::set_sudo_password(&id2, &pw);
        }
        Ok(())
    })
    .await
}

/// The saved server for the netops connection, its password decrypted (netops::bar's server_of).
fn netops_server(id: &str) -> Result<netops::ssh::Server, Fail> {
    let v = crate::app::with(|a| a.store.items("servers")).into_iter().find(|s| s["id"].as_str() == Some(id)).ok_or_else(|| Fail::not_found("Server not found."))?;
    let mut s = netops::ssh::Server::from_json(&v);
    if let Some(enc) = v["passwordEnc"].as_str().filter(|p| !p.is_empty()) {
        s.password = crate::secrets::unprotect(enc).map_err(|_| Fail::bad(netops::bar::UNDECRYPTABLE))?;
    }
    Ok(s)
}

/// Runs `f` with the connected machine, off the async threads.
async fn on_host<T: Send + 'static>(id: String, f: impl FnOnce(&Host) -> host::Result<T> + Send + 'static) -> Res<T> {
    blocking(move || {
        let h = host::require(&id)?;
        Ok(f(&h)?)
    })
    .await
}

// ---------- services ----------

fn user_scope(v: &str) -> bool {
    v == "user"
}

fn scope_of(q: &Q, b: &Value) -> bool {
    user_scope(b["scope"].as_str().or(q.get("scope").map(String::as_str)).unwrap_or("system"))
}

fn require_systemd(h: &Host) -> host::Result<()> {
    if !h.info.systemd {
        return Err("This server does not run systemd, so it has no services to manage here.".into());
    }
    Ok(())
}

fn info_json(i: &systemd::Info) -> Value {
    json!({
        "name": i.name, "description": i.description, "load": i.load, "active": i.active, "sub": i.sub, "state": i.state,
        "path": i.path, "pid": i.pid, "since": i.since, "loadError": i.load_error,
    })
}

async fn services(Path(id): Path<String>, q: Q) -> Res {
    let user = scope_of(&q, &Value::Null);
    let (list, _, note) = on_host(id, move |h| {
        require_systemd(h)?;
        svc_view::list_units(h, user, false)
    })
    .await?;
    let services: Vec<Value> = list
        .iter()
        .map(|s| json!({ "name": s.name, "description": s.description, "load": s.load, "active": s.active, "sub": s.sub, "state": s.state, "preset": s.preset, "custom": s.custom, "template": s.template }))
        .collect();
    let mut out = json!({ "scope": if user { "user" } else { "system" }, "services": services });
    if !note.is_empty() {
        out["note"] = json!(note);
    }
    Ok(Json(out))
}

/// The timers of a scope with their next and last runs (the desktop app's Timers view; the old pages had none).
async fn timers(Path(id): Path<String>, q: Q) -> Res {
    let user = scope_of(&q, &Value::Null);
    let (_, list, _) = on_host(id, move |h| {
        require_systemd(h)?;
        svc_view::list_units(h, user, true)
    })
    .await?;
    let ms = |us: i64| if us > 0 { json!(iso(us / 1000)) } else { Value::Null };
    let timers: Vec<Value> = list
        .iter()
        .map(|t| json!({ "name": t.name, "description": t.description, "active": t.active, "sub": t.sub, "state": t.state, "unit": t.unit, "next": ms(t.next_us), "last": ms(t.last_us), "nextRaw": t.next_raw, "lastRaw": t.last_raw, "custom": t.custom }))
        .collect();
    Ok(Json(json!({ "scope": if user { "user" } else { "system" }, "timers": timers })))
}

/// A unit name of the page: a service ("x" or "x.service") or, for the timers, "x.timer".
fn unit_name(name: &str) -> Result<String, Fail> {
    if name.ends_with(".timer") {
        let ok = name.len() <= 200 && name.chars().all(|c| c.is_ascii_alphanumeric() || ":_.@\\-".contains(c)) && !name.starts_with(['.', '-']);
        return if ok { Ok(name.to_string()) } else { Err(Fail::bad("Not a timer name.")) };
    }
    systemd::service_name(name).map_err(Fail::bad)
}

async fn service_action(Path((id, name, action)): Path<(String, String, String)>, q: Q, b: Option<Json<Value>>) -> Res {
    let user = scope_of(&q, &body_of(b));
    let unit = unit_name(&name)?;
    if !systemd::UNIT_ACTIONS.contains(&action.as_str()) {
        return Err(Fail::bad(format!("Unknown action \"{action}\".")));
    }
    let info = on_host(id, move |h| svc_view::run_action(h, user, &unit, &action)).await?;
    Ok(Json(info_json(&info)))
}

const BULK_MAX: usize = 500;

/// Bulk start / stop / restart / enable / disable (web/js/bulk.js): each unit is checked as the single route checks
/// it and runs `run_action`, one after the other. A unit that needs the sudo password first makes the whole call
/// answer as the single route does (403 needsSudo: the page asks, then sends it again); after one that worked, the
/// rest of the call says so and the page retries them.
async fn services_bulk(Path(id): Path<String>, q: Q, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let user = scope_of(&q, &b);
    let action = b["action"].as_str().unwrap_or("").to_string();
    if !["start", "stop", "restart", "enable", "disable"].contains(&action.as_str()) {
        return Err(Fail::bad(format!("Unknown action \"{action}\".")));
    }
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() {
        return Err(Fail::bad("No ids."));
    }
    if ids.len() > BULK_MAX {
        return Err(Fail::bad(format!("At most {BULK_MAX} ids in one call.")));
    }
    let results = on_host(id, move |h| {
        let mut out: Vec<Value> = Vec::new();
        for (n, name) in ids.iter().enumerate() {
            let r = unit_name(name).map_err(|e| host::Error::Msg(e.body["error"].as_str().unwrap_or("Not a unit name.").to_string())).and_then(|unit| svc_view::run_action(h, user, &unit, &action));
            match r {
                Ok(info) if info.active == "failed" && (action == "start" || action == "restart") => out.push(json!({ "id": name, "ok": false, "error": "failed: open \"Status & logs\" to see why", "result": info_json(&info) })),
                Ok(info) => out.push(json!({ "id": name, "ok": true, "detail": format!("{}{}", info.active, if info.sub.is_empty() { String::new() } else { format!(" ({})", info.sub) }), "result": info_json(&info) })),
                Err(host::Error::NeedsSudo(m)) if n == 0 => return Err(host::Error::NeedsSudo(m)),
                Err(host::Error::NeedsSudo(_)) => {
                    for rest in &ids[n..] {
                        out.push(json!({ "id": rest, "ok": false, "error": "needs the sudo password: retry it" }));
                    }
                    break;
                }
                Err(e) => out.push(json!({ "id": name, "ok": false, "error": e.to_string() })),
            }
        }
        Ok(out)
    })
    .await?;
    Ok(Json(json!({ "results": results })))
}

async fn service_status(Path((id, name)): Path<(String, String)>, q: Q, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let user = scope_of(&q, &b);
    let unit = unit_name(&name)?;
    let lines = b["lines"].as_u64().unwrap_or(200).clamp(10, 5000) as u32;
    let (status, logs, log_unit) = on_host(id, move |h| {
        require_systemd(h)?;
        svc_view::status_parts(h, user, &unit, lines)
    })
    .await?;
    Ok(Json(json!({ "status": status, "logs": logs, "logUnit": log_unit })))
}

async fn service_file(Path((id, name)): Path<(String, String)>, q: Q) -> Result<Response, Fail> {
    let user = scope_of(&q, &Value::Null);
    let f = on_host(id, move |h| {
        require_systemd(h)?;
        svc_view::unit_file(h, user, &name)
    })
    .await?;
    let mut v = info_json(&f.info);
    v["text"] = json!(f.text);
    v["admin"] = json!(f.admin);
    v["custom"] = json!(f.custom);
    Ok(no_store(v))
}

async fn save_service(Path((id, name)): Path<(String, String)>, q: Q, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let user = scope_of(&q, &b);
    let unit = systemd::service_name(&name).map_err(Fail::bad)?;
    let text = b["text"].as_str().unwrap_or("").replace("\r\n", "\n");
    let content = systemd::check_unit(&text).map_err(Fail::bad)?;
    let (create, enable, start) = (b["create"].as_bool() == Some(true), b["enable"].as_bool() == Some(true), b["start"].as_bool() == Some(true));
    let (info, warning) = on_host(id, move |h| svc_view::save_unit(h, user, &unit, &content, create, enable, start)).await.map_err(|e| {
        // the name is taken: 409, as the old server
        if e.message().contains("already exists") {
            Fail::conflict(e.message())
        } else {
            e
        }
    })?;
    let mut v = info_json(&info);
    v["warning"] = json!(warning);
    Ok(Json(v))
}

async fn delete_service(Path((id, name)): Path<(String, String)>, q: Q) -> Res {
    let user = scope_of(&q, &Value::Null);
    let unit = unit_name(&name)?;
    let reverted = on_host(id, move |h| {
        require_systemd(h)?;
        svc_view::delete_unit(h, user, &unit)
    })
    .await?;
    Ok(Json(json!({ "reverted": reverted })))
}

// ---------- cron ----------

fn job_json(j: &Job, tz_offset: i64) -> Value {
    let next: Vec<String> = if j.enabled { cr::next_runs(&j.schedule, tz_offset, now_ms(), 3).into_iter().map(iso).collect() } else { Vec::new() };
    json!({
        "file": j.file, "line": j.line, "raw": j.raw, "enabled": j.enabled, "schedule": j.schedule, "user": j.user,
        "command": j.command, "name": j.name, "nameLine": j.name_line, "next": next,
    })
}

/// A job as the page sends it back (jobRef): where it is and the line it showed.
fn job_of(v: &Value) -> Job {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    Job {
        file: s("file"),
        line: v["line"].as_u64().unwrap_or(u64::MAX) as usize,
        raw: v["raw"].as_str().map(String::from).unwrap_or_else(|| "\u{0}".into()),
        enabled: v["enabled"].as_bool().unwrap_or(true),
        schedule: s("schedule"),
        user: v["user"].as_str().map(String::from),
        command: s("command"),
        name: s("name"),
        name_line: v["nameLine"].as_u64().map(|n| n as usize),
    }
}

fn input_of(v: &Value) -> JobInput {
    let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
    JobInput { name: s("name"), schedule: s("schedule").split_whitespace().collect::<Vec<_>>().join(" "), command: s("command"), user: v["user"].as_str().filter(|u| !u.is_empty()).map(String::from), enabled: v["enabled"].as_bool() != Some(false) }
}

fn source_of(q: &Q, b: &Value) -> String {
    b["source"].as_str().or(q.get("source").map(String::as_str)).unwrap_or("").to_string()
}

async fn cron_list(Path(id): Path<String>, q: Q) -> Result<Response, Fail> {
    let source = source_of(&q, &Value::Null);
    let (data, user, tz) = on_host(id, move |h| Ok((cron_view::load(h, &source)?, h.info.user.clone(), h.info.tz_offset))).await?;
    let src = source_of(&q, &Value::Null);
    let jobs: Vec<Value> = data.jobs.iter().map(|j| job_json(j, tz)).collect();
    if src == "system" {
        let mut files: Vec<String> = data.jobs.iter().map(|j| j.file.clone()).collect();
        files.extend(data.unreadable.iter().cloned());
        files.dedup();
        return Ok(no_store(json!({ "source": "system", "users": data.users, "files": files, "unreadable": data.unreadable, "jobs": jobs, "env": data.env, "newFile": cr::NEW_SYSTEM_FILE })));
    }
    let who = src.strip_prefix("user:").map(String::from).unwrap_or(user);
    Ok(no_store(json!({ "source": format!("user:{who}"), "user": who, "users": data.users, "jobs": jobs, "env": data.env })))
}

async fn cron_next(Path(id): Path<String>, q: Q) -> Res {
    let h = host::require(&id)?;
    let s = q.get("expr").map(String::as_str).unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    if s.eq_ignore_ascii_case("@reboot") {
        return Ok(Json(json!({ "next": [], "reboot": true })));
    }
    cr::parse(&s).map_err(Fail::bad)?;
    let next: Vec<String> = cr::next_runs(&s, h.info.tz_offset, now_ms(), 3).into_iter().map(iso).collect();
    Ok(Json(json!({ "next": next })))
}

async fn cron_log(Path(id): Path<String>, q: Q) -> Res {
    let n = q.get("lines").and_then(|l| l.parse::<u32>().ok()).unwrap_or(200).clamp(10, 5000);
    let logs = on_host(id, move |h| cron_view::cron_log(h, n)).await?;
    Ok(Json(json!({ "logs": logs })))
}

/// `POST …/cron/bulk {action: enable|disable|delete, ids: [file#line], jobs: {id: jobRef}, source}` ->
/// `{results: [{id, ok, error}]}`: the jobs as the page showed them (as the single routes take them), each file
/// written once (src/views/cron.rs `bulk_change`). sudo wanted: 403 needsSudo, as the single routes.
async fn cron_bulk(Path(id): Path<String>, q: Q, b: Option<Json<Value>>) -> Res {
    let b = body_of(b);
    let source = source_of(&q, &b);
    let op = cr::BulkOp::of(b["action"].as_str().unwrap_or("")).ok_or_else(|| Fail::bad("Unknown action."))?;
    let ids: Vec<String> = b["ids"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if ids.is_empty() || ids.len() > 500 {
        return Err(Fail::bad("Send 1 to 500 ids."));
    }
    // each id must come with its job, at the place the id names
    let jobs: Vec<Option<Job>> = ids.iter().map(|k| Some(job_of(&b["jobs"][k])).filter(|j| j.key() == *k)).collect();
    let known: Vec<Job> = jobs.iter().flatten().cloned().collect();
    let res = if known.is_empty() { Vec::new() } else { on_host(id, move |h| cron_view::bulk_change(h, &source, &known, op)).await? };
    let mut res = res.into_iter();
    let results: Vec<Value> = ids
        .iter()
        .zip(&jobs)
        .map(|(k, j)| match j.as_ref().map(|_| res.next().unwrap_or_else(|| Err("not run".into()))) {
            Some(Ok(())) => json!({ "id": k, "ok": true }),
            Some(Err(e)) => json!({ "id": k, "ok": false, "error": e }),
            None => json!({ "id": k, "ok": false, "error": "Unknown job: refresh." }),
        })
        .collect();
    Ok(Json(json!({ "results": results })))
}

/// add / update / toggle / delete / run.
async fn cron_change(Path((id, op)): Path<(String, String)>, q: Q, b: Option<Json<Value>>) -> Result<Response, Fail> {
    let b = body_of(b);
    let source = source_of(&q, &b);
    let job = job_of(&b["job"]);
    let input = input_of(&b["input"]);
    let enabled = b["enabled"].as_bool() != Some(false);
    // a job of the system files is changed in its own file; a user's crontab is one file
    let file = (!job.file.is_empty() && !job.file.starts_with("crontab:")).then(|| job.file.clone());
    if op == "run" {
        let (code, output, secs, user) = on_host(id, move |h| {
            let user = if source == "system" { job.user.clone().unwrap_or_default() } else { source.strip_prefix("user:").map(String::from).unwrap_or_else(|| h.info.user.clone()) };
            let (code, out, secs) = cron_view::run_now(h, &user, &job.command)?;
            Ok((code, out, secs, user))
        })
        .await?;
        return Ok(Json(json!({ "code": code, "output": output, "ms": (secs * 1000.0).round() as i64, "user": user })).into_response());
    }
    let changed = |e: String| if e.contains("changed on the server meanwhile") { Fail::conflict(e) } else { Fail::bad(e) };
    let res = match op.as_str() {
        "add" => on_host(id, move |h| cron_view::change(h, &source, None, &|lines, with_user| cr::add(lines, &input, with_user))).await,
        "update" => on_host(id, move |h| cron_view::change(h, &source, file.as_deref(), &|lines, with_user| cr::update(lines, &job, &input, with_user))).await,
        "toggle" => on_host(id, move |h| cron_view::change(h, &source, file.as_deref(), &|lines, _| cr::toggle(lines, &job, enabled))).await,
        "delete" => on_host(id, move |h| cron_view::change(h, &source, file.as_deref(), &|lines, _| cr::delete(lines, &job))).await,
        _ => return Err(Fail::not_found("Not found")),
    };
    res.map_err(|e| if e.status == axum::http::StatusCode::BAD_REQUEST { changed(e.message()) } else { e })?;
    Ok(no_content())
}
