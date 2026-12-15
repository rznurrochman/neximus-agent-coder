//! The Tools page: for one project folder of this machine, the ports that listen here and their processes, the
//! project's tasks run in a terminal (with their history), an HTTP client with saved requests, and the .env files
//! with the encrypted vault. The logic is src/tools (crate::views::tools::tools_core); the runs of the tasks, which
//! the desktop view keeps in its widgets, are kept here.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{blocking, download, flag, ok, s, R};
use crate::app;
use crate::server::{on_ui, ApiError};
use crate::term::session::State;
use crate::term::{Launch, Session};
use crate::views::tools::tools_core::{self as core, env, http, norm, ports, tasks};
use axum::extract::{Path, Query, WebSocketUpgrade};
use axum::response::Response;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Finished runs whose terminal is kept in memory (their output can still be shown), as in the desktop view.
const SESSIONS_KEPT: usize = 12;
const KEY_RULE: &str = "A key is letters, digits, _ . or - (not starting with a digit).";

pub fn routes() -> Router {
    Router::new()
        .route("/api/tools/projects", get(projects).post(add_project))
        .route("/api/tools/ports", get(list_ports))
        .route("/api/tools/process/{pid}", get(process_info))
        .route("/api/tools/process/{pid}/signal", post(signal_process))
        .route("/api/tools/tasks", get(list_tasks))
        .route("/api/tools/tasks/run", post(run_task))
        .route("/api/tools/runs/clear", post(clear_runs))
        .route("/api/tools/runs/{id}/stop", post(stop_run))
        .route("/api/tools/runs/{id}/again", post(run_again))
        .route("/api/tools/runs/{id}/output", get(run_output))
        .route("/ws/tools/term", get(run_term))
        .route("/api/tools/http", get(list_requests).post(save_request))
        .route("/api/tools/http/{id}", delete(delete_request))
        .route("/api/tools/http/send", post(send_request))
        .route("/api/tools/http/curl", post(curl_request))
        .route("/api/tools/env", get(env_get))
        .route("/api/tools/env/set", post(env_set))
        .route("/api/tools/env/delete", post(env_delete))
        .route("/api/tools/env/new-file", post(env_new_file))
        .route("/api/tools/env/gitignore", post(env_gitignore))
        .route("/api/tools/env/download", get(env_download))
        .route("/api/tools/vault", get(vault_list).post(vault_put))
        .route("/api/tools/vault/{id}", delete(vault_delete))
        .route("/api/tools/vault/{id}/reveal", post(vault_reveal))
}

type Q = Query<HashMap<String, String>>;

/// A project folder from the page: an existing absolute folder of this machine.
fn folder_arg(f: &str) -> Result<String, ApiError> {
    let f = norm(f);
    if f.is_empty() {
        return Err(ApiError::bad("Choose a project first."));
    }
    if !f.starts_with('/') || f.split('/').any(|p| p == "..") {
        return Err(ApiError::bad("The project is an absolute folder of this machine."));
    }
    if !std::path::Path::new(&f).nx_is_dir() {
        return Err(ApiError::bad(format!("{f} is not a folder of this machine.")));
    }
    Ok(f)
}

fn q_folder(q: &HashMap<String, String>) -> Result<String, ApiError> {
    folder_arg(q.get("folder").map(String::as_str).unwrap_or(""))
}

// ---------- the project list ----------

/// The agents' folders, the folders chosen here before, the last one used (as the desktop view's list).
fn project_list() -> Value {
    let agents = app::with(|a| a.agents.clone());
    let extra: Vec<String> = app::with(|a| a.store.setting("toolsFolders")).and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())).unwrap_or_default();
    let mut list: Vec<Value> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    for a in &agents {
        let f = norm(&a.folder());
        if f.is_empty() || seen.contains(&f) {
            continue;
        }
        list.push(json!({ "folder": f, "label": format!("{}  ·  {}", a.name(), f), "agent": a.name() }));
        seen.push(f);
    }
    for f in extra.iter().map(|f| norm(f)) {
        if !f.is_empty() && !seen.contains(&f) {
            list.push(json!({ "folder": f, "label": f }));
            seen.push(f);
        }
    }
    let current = app::with(|a| a.setting_str("toolsFolder", ""));
    let current = if current.is_empty() { seen.first().cloned().unwrap_or_default() } else { norm(&current) };
    if !current.is_empty() && !seen.contains(&current) {
        list.push(json!({ "folder": current, "label": current }));
    }
    json!({ "projects": list, "current": current, "home": crate::store::home().to_string_lossy() })
}

async fn projects() -> R {
    ok(on_ui(project_list).await?)
}

/// A folder chosen in the page (typed, or picked in the folder browser): kept in the list and made the current one.
async fn add_project(Json(b): Json<Value>) -> R {
    let f = folder_arg(s(&b, "folder"))?;
    let remember = !flag(&b, "select");
    let v = on_ui(move || {
        app::with(|a| {
            if remember {
                let mut extra: Vec<Value> = a.store.setting("toolsFolders").and_then(|v| v.as_array().cloned()).unwrap_or_default();
                if !extra.iter().any(|x| x.as_str() == Some(&f)) {
                    extra.push(json!(f));
                    a.store.set_setting("toolsFolders", &Value::Array(extra));
                }
            }
            a.store.set_setting("toolsFolder", &json!(f));
        });
        project_list()
    })
    .await?;
    ok(v)
}

// ---------- ports and processes ----------

fn url_host(addr: &str) -> String {
    let a = addr.split(", ").next().unwrap_or("");
    if a.is_empty() || a == "0.0.0.0" || a == "::" || a == "::1" || a.starts_with("127.") {
        "localhost".into()
    } else if a.contains(':') {
        format!("[{a}]")
    } else {
        a.to_string()
    }
}

async fn list_ports(Query(q): Q) -> R {
    let folder = q.get("folder").map(|f| norm(f)).unwrap_or_default();
    let list = blocking(move || {
        let mut users: HashMap<u32, String> = HashMap::new();
        let mut rows: Vec<ports::Listen> = ports::scan();
        rows.sort_by_key(|l| (!l.in_folder(&folder), l.socket.port));
        let in_project = rows.iter().filter(|l| l.in_folder(&folder)).count();
        let out: Vec<Value> = rows
            .iter()
            .map(|l| {
                let uid = l.process.as_ref().map(|p| p.uid).unwrap_or(l.socket.uid);
                let user = users.entry(uid).or_insert_with_key(|u| ports::user_name(*u)).clone();
                json!({
                    "proto": l.socket.proto, "addr": l.socket.addr, "port": l.socket.port, "tcp": l.is_tcp(), "user": user,
                    "inProject": l.in_folder(&folder),
                    "url": if l.is_tcp() { format!("http://{}:{}", url_host(&l.socket.addr), l.socket.port) } else { String::new() },
                    "process": l.process.as_ref().map(|p| json!({ "pid": p.pid, "ppid": p.ppid, "name": p.name, "cmdline": ports::short(&p.cmdline, 240), "cwd": p.cwd })),
                })
            })
            .collect();
        json!({ "ports": out, "inProject": in_project, "self": std::process::id() })
    })
    .await?;
    ok(list)
}

async fn process_info(Path(pid): Path<u32>) -> R {
    let v = blocking(move || -> Result<Value, String> {
        let p = ports::process(pid).ok_or("That process is gone (or belongs to another user).")?;
        let listens: Vec<String> = ports::scan().into_iter().filter(|l| l.process.as_ref().is_some_and(|x| x.pid == pid)).map(|l| format!("{} {}:{}", l.socket.proto, l.socket.addr, l.socket.port)).collect();
        Ok(json!({
            "pid": p.pid, "ppid": p.ppid, "name": p.name, "cmdline": p.cmdline, "cwd": p.cwd, "exe": p.exe, "user": ports::user_name(p.uid),
            "listens": listens, "tree": ports::tree(p.pid),
        }))
    })
    .await?
    .map_err(ApiError::not_found)?;
    ok(v)
}

/// SIGTERM, then (asked by the page when it is still alive two seconds later) SIGKILL.
async fn signal_process(Path(pid): Path<u32>, Json(b): Json<Value>) -> R {
    if pid == std::process::id() {
        return Err(ApiError::bad("This is Neximus itself."));
    }
    let sig = if s(&b, "signal").eq_ignore_ascii_case("KILL") { libc::SIGKILL } else { libc::SIGTERM };
    let v = blocking(move || -> Result<Value, String> {
        ports::signal(pid, sig).map_err(|e| format!("pid {pid}: {e}"))?;
        // a moment for it to go, so the page knows at once whether it went
        for _ in 0..20 {
            if !ports::alive(pid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(json!({ "alive": ports::alive(pid) }))
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(v)
}

// ---------- tasks and their runs ----------

struct Run {
    id: String,
    folder: String,
    task: tasks::Task,
    session: Arc<Session>,
    started: Instant,
    started_ms: i64,
    /// (duration ms, exit code, stopped) once it ended
    done: Option<(i64, Option<i32>, bool)>,
}

fn runs() -> &'static Mutex<Vec<Run>> {
    static RUNS: OnceLock<Mutex<Vec<Run>>> = OnceLock::new();
    RUNS.get_or_init(|| Mutex::new(Vec::new()))
}

/// The runs that ended since the last look go to the history ("taskRuns"); only the last terminals are kept.
/// Called by the watcher thread (on the app's thread) and before each answer about the runs.
fn sweep() {
    let ended: Vec<Value> = {
        let mut list = runs().lock();
        let mut out = Vec::new();
        for r in list.iter_mut().filter(|r| r.done.is_none()) {
            if r.session.is_live() {
                continue;
            }
            let ms = r.started.elapsed().as_millis() as i64;
            let code = *r.session.exit_code.lock();
            let stopped = r.session.state() == State::Stopped;
            r.done = Some((ms, code, stopped));
            out.push(core::run_doc(&r.id, &r.folder, &r.task, r.started_ms, ms, code, stopped));
        }
        if !out.is_empty() {
            let mut finished: Vec<usize> = list.iter().enumerate().filter(|(_, r)| r.done.is_some()).map(|(i, _)| i).collect();
            if finished.len() > SESSIONS_KEPT {
                finished.truncate(finished.len() - SESSIONS_KEPT);
                for i in finished.into_iter().rev() {
                    list.remove(i);
                }
            }
        }
        out
    };
    for doc in &ended {
        app::with(|a| core::record_run(&a.store, doc));
    }
}

/// A run's end is recorded even when no page looks (the history says whether it passed).
fn start_watcher() {
    static ON: OnceLock<()> = OnceLock::new();
    ON.get_or_init(|| {
        std::thread::Builder::new()
            .name("tools-runs".into())
            .spawn(|| loop {
                std::thread::sleep(Duration::from_secs(1));
                if runs().lock().iter().any(|r| r.done.is_none()) {
                    crate::rt::post(sweep);
                }
            })
            .ok();
    });
}

fn run_json(r: &Run) -> Value {
    let (state, ms, code) = match r.done {
        None => ("running", r.started.elapsed().as_millis() as i64, None),
        Some((ms, _, true)) => ("stopped", ms, None),
        Some((ms, code, false)) => (if code == Some(0) { "passed" } else { "failed" }, ms, code),
    };
    json!({ "id": r.id, "folder": r.folder, "task": r.task.name, "command": r.task.command, "source": r.task.source, "state": state, "durationMs": ms, "duration": tasks::duration(ms), "exitCode": code, "startedMs": r.started_ms })
}

/// The login shell of the user (passwd), else $SHELL, else bash (as the desktop view runs the tasks).
fn login_shell() -> String {
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_shell.is_null() {
            let s = std::ffi::CStr::from_ptr((*pw).pw_shell).to_string_lossy().into_owned();
            if !s.is_empty() && std::path::Path::new(&s).nx_exists() && !s.ends_with("nologin") {
                return s;
            }
        }
    }
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/bash".into())
}

async fn list_tasks(Query(q): Q) -> R {
    let folder = q_folder(&q)?;
    let f2 = folder.clone();
    let found = blocking(move || tasks::detect(&f2)).await?;
    let v = on_ui(move || {
        sweep();
        let history = app::with(|a| core::runs(&a.store, &folder));
        let list = runs().lock();
        let live: Vec<Value> = list.iter().filter(|r| r.folder == folder && r.done.is_none()).map(run_json).collect();
        let kept: Vec<String> = list.iter().map(|r| r.id.clone()).collect();
        let shown: Vec<Value> = list.iter().filter(|r| r.folder == folder).map(run_json).collect();
        let tasks: Vec<Value> = found
            .iter()
            .map(|t| {
                let last = history.iter().find(|r| r["task"].as_str() == Some(&t.name)).map(|r| r["passed"].as_bool().unwrap_or(false));
                let running = live.iter().any(|r| r["task"].as_str() == Some(&t.name));
                json!({ "name": t.name, "command": t.command, "source": t.source, "last": last, "running": running })
            })
            .collect();
        let history: Vec<Value> = history
            .into_iter()
            .map(|mut r| {
                let ms = r["durationMs"].as_i64().unwrap_or(0);
                r["duration"] = json!(tasks::duration(ms));
                r["kept"] = json!(kept.iter().any(|k| Some(k.as_str()) == r["id"].as_str()));
                r
            })
            .collect();
        json!({ "tasks": tasks, "live": live, "runs": shown, "history": history })
    })
    .await?;
    ok(v)
}

/// Starts a task (or any command typed in the page) in the login shell, in the project folder, with the vault's
/// values in its environment.
fn start(folder: String, task: tasks::Task) -> Result<Value, String> {
    if task.command.trim().is_empty() {
        return Err("Write the command first.".into());
    }
    let vault = app::with(|a| core::agent_env(&a.store, &folder));
    let banner = format!(
        "\x1b[90m[neximus] {}  ·  {}{}\x1b[0m\r\n",
        task.command,
        folder,
        if vault.is_empty() { String::new() } else { format!("  ·  {} vault value{}", vault.len(), if vault.len() == 1 { "" } else { "s" }) }
    );
    let launch = Launch { program: login_shell(), args: vec!["-l".into(), "-c".into(), task.command.clone()], cwd: folder.clone(), env: vault, banner };
    let session = Session::spawn(launch, 120, 32)?;
    let run = Run { id: crate::agents::uuid(), folder, task, session, started: Instant::now(), started_ms: crate::term::session::now_ms(), done: None };
    let v = run_json(&run);
    runs().lock().push(run);
    start_watcher();
    Ok(v)
}

async fn run_task(Json(b): Json<Value>) -> R {
    let folder = folder_arg(s(&b, "folder"))?;
    let command = s(&b, "command").trim().to_string();
    let name = if s(&b, "name").is_empty() { ports::short(&command, 40) } else { s(&b, "name").to_string() };
    let source = if s(&b, "source").is_empty() { "custom".to_string() } else { s(&b, "source").to_string() };
    let task = tasks::Task { name, command, source };
    ok(on_ui(move || start(folder, task)).await?.map_err(ApiError::bad)?)
}

/// Runs a task of the history (or a kept run) again.
async fn run_again(Path(id): Path<String>) -> R {
    let v = on_ui(move || -> Result<Value, String> {
        let kept = runs().lock().iter().find(|r| r.id == id).map(|r| (r.folder.clone(), r.task.clone()));
        let (folder, task) = match kept {
            Some(x) => x,
            None => {
                let doc = app::with(|a| a.store.items("taskRuns")).into_iter().find(|r| r["id"].as_str() == Some(id.as_str())).ok_or("That run is no longer in the history.")?;
                (norm(doc["folder"].as_str().unwrap_or("")), tasks::Task { name: s(&doc, "task").into(), command: s(&doc, "command").into(), source: s(&doc, "source").into() })
            }
        };
        start(folder, task)
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(v)
}

async fn stop_run(Path(id): Path<String>) -> R {
    let session = runs().lock().iter().find(|r| r.id == id).map(|r| r.session.clone()).ok_or_else(|| ApiError::not_found("That run is no longer kept."))?;
    on_ui(move || session.stop()).await?;
    ok(json!({ "ok": true }))
}

/// The output of a run as plain text (Copy output).
async fn run_output(Path(id): Path<String>) -> R {
    let session = runs().lock().iter().find(|r| r.id == id).map(|r| r.session.clone()).ok_or_else(|| ApiError::not_found("That run is no longer kept."))?;
    let text = blocking(move || session.text(5000)).await?;
    ok(json!({ "text": text }))
}

async fn clear_runs(Json(b): Json<Value>) -> R {
    let folder = norm(s(&b, "folder"));
    on_ui(move || {
        app::with(|a| {
            for r in core::runs(&a.store, &folder) {
                if let Some(id) = r["id"].as_str() {
                    a.store.delete("taskRuns", id);
                }
            }
        });
        runs().lock().retain(|r| r.folder != folder || r.done.is_none());
    })
    .await?;
    ok(json!({ "ok": true }))
}

async fn run_term(ws: WebSocketUpgrade, Query(q): Q) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| async move {
        let session = runs().lock().iter().find(|r| r.id == id).map(|r| r.session.clone());
        crate::server::ws::terminal(socket, session).await;
    })
}

// ---------- HTTP ----------

fn request_of(b: &Value) -> http::Request {
    let method = s(b, "method").to_uppercase();
    http::Request {
        method: if method.is_empty() { "GET".into() } else { method },
        url: s(b, "url").trim().to_string(),
        headers: http::parse_headers(s(b, "headers")),
        body: s(b, "body").to_string(),
        follow: b.get("follow").and_then(Value::as_bool).unwrap_or(true),
        insecure: flag(b, "insecure"),
    }
}

/// {{NAME}} values: .env, .env.local, then the vault (app's thread for the vault).
fn variables(folder: &str) -> Vec<(String, String)> {
    if folder.is_empty() {
        return Vec::new();
    }
    let mut vars = env::variables(folder);
    vars.extend(app::with(|a| core::agent_env(&a.store, folder)));
    vars
}

fn resolved(req: &http::Request, vars: &[(String, String)]) -> (http::Request, Vec<String>) {
    let mut req = req.clone();
    let mut missing = Vec::new();
    let mut sub = |s: &str| {
        let (out, miss) = http::substitute(s, vars);
        missing.extend(miss);
        out
    };
    req.url = sub(&req.url);
    req.body = sub(&req.body);
    req.headers = req.headers.iter().map(|(k, v)| (sub(k), sub(v))).collect();
    missing.sort();
    missing.dedup();
    (req, missing)
}

async fn list_requests(Query(q): Q) -> R {
    let folder = q.get("folder").map(|f| norm(f)).unwrap_or_default();
    let v = on_ui(move || {
        let docs = app::with(|a| core::requests(&a.store, &folder));
        let n_env = if folder.is_empty() { 0 } else { env::variables(&folder).len() };
        let n_vault = if folder.is_empty() { 0 } else { app::with(|a| core::vault(&a.store, &folder).len()) };
        json!({ "requests": docs, "envVars": n_env, "vaultVars": n_vault })
    })
    .await?;
    ok(v)
}

async fn save_request(Json(b): Json<Value>) -> R {
    let folder = folder_arg(s(&b, "folder"))?;
    let req = request_of(&b);
    if req.url.is_empty() {
        return Err(ApiError::bad("Type a URL first."));
    }
    let mut name = s(&b, "name").trim().to_string();
    if name.is_empty() {
        name = format!("{} {}", req.method, req.url);
    }
    let current = s(&b, "id").to_string();
    let v = on_ui(move || {
        let now = crate::agents::chrono_now();
        let id = if current.is_empty() { crate::agents::uuid() } else { current.clone() };
        let old = (!current.is_empty()).then(|| app::with(|a| core::requests(&a.store, &folder)).into_iter().find(|d| d["id"].as_str() == Some(&current))).flatten();
        let created = old.as_ref().and_then(|d| d["createdAt"].as_str().map(String::from)).unwrap_or_else(|| now.clone());
        let mut doc = json!({
            "id": id, "folder": folder, "name": name, "method": req.method, "url": req.url,
            "headers": req.headers.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect::<Vec<_>>(),
            "body": req.body, "follow": req.follow, "insecure": req.insecure, "createdAt": created, "updatedAt": now,
        });
        if let Some(used) = old.as_ref().and_then(|d| d.get("lastUsed")).filter(|u| !u.is_null()) {
            doc["lastUsed"] = used.clone();
        }
        app::with(|a| a.store.put("httpRequests", &id, &doc));
        doc
    })
    .await?;
    ok(v)
}

async fn delete_request(Path(id): Path<String>) -> R {
    on_ui(move || app::with(|a| a.store.delete("httpRequests", &id))).await?;
    ok(json!({ "ok": true }))
}

async fn send_request(Json(b): Json<Value>) -> R {
    let folder = norm(s(&b, "folder"));
    let typed = request_of(&b);
    if typed.url.is_empty() {
        return Err(ApiError::bad("Type a URL first."));
    }
    let saved = s(&b, "id").to_string();
    let vars = on_ui(move || {
        // a saved request was sent: its "Last sent" order
        crate::views::sort::touch("httpRequests", &saved);
        variables(&folder)
    })
    .await?;
    let (req, missing) = resolved(&typed, &vars);
    http::parse_url(&req.url).map_err(ApiError::bad)?;
    let resp = blocking(move || http::send(&req)).await?.map_err(|e| ApiError(axum::http::StatusCode::BAD_GATEWAY, e))?;
    let ctype = resp.header("content-type").unwrap_or("").to_string();
    let (text, pretty) = match String::from_utf8(resp.body.clone()) {
        Ok(t) => {
            let p = http::pretty_json(&t);
            (Some(t), p)
        }
        Err(_) => (None, None),
    };
    ok(json!({
        "status": resp.status, "reason": resp.reason, "headers": resp.headers.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
        "body": text, "pretty": pretty, "binary": text.is_none(), "size": http::size(resp.body.len()), "bytes": resp.body.len(),
        "elapsedMs": resp.elapsed_ms as u64, "url": resp.url, "redirects": resp.redirects, "contentType": ctype, "missing": missing,
    }))
}

async fn curl_request(Json(b): Json<Value>) -> R {
    let folder = norm(s(&b, "folder"));
    let typed = request_of(&b);
    let vars = on_ui(move || variables(&folder)).await?;
    let (req, missing) = resolved(&typed, &vars);
    ok(json!({ "curl": http::curl(&req), "missing": missing }))
}

// ---------- .env files ----------

/// An .env file name of the page: .env or .env.* in the project folder itself.
fn env_name(name: &str) -> Result<String, ApiError> {
    let n = name.trim();
    if !(n == ".env" || n.starts_with(".env.")) || n.contains('/') || n.contains('\0') || n.len() > 64 {
        return Err(ApiError::bad("The name is .env or starts with .env. (like .env.local)."));
    }
    Ok(n.to_string())
}

async fn env_get(Query(q): Q) -> R {
    let folder = q_folder(&q)?;
    let want = q.get("file").cloned().unwrap_or_default();
    let v = blocking(move || {
        let files = env::files(&folder);
        let file = if files.contains(&want) { want } else { files.first().cloned().unwrap_or_default() };
        let (entries, comments, error) = if file.is_empty() {
            (Vec::new(), 0, None)
        } else {
            match crate::os::fs::read_to_string(std::path::Path::new(&folder).join(&file)) {
                Ok(t) => {
                    let parsed = env::parse(&t);
                    let comments = parsed.lines.iter().filter(|l| matches!(l, env::Line::Other(t) if t.trim_start().starts_with('#'))).count();
                    (parsed.entries().iter().map(|e| json!({ "key": e.key, "value": e.value, "export": e.export, "comment": e.comment })).collect(), comments, None)
                }
                Err(e) => (Vec::new(), 0, Some(e.to_string())),
            }
        };
        let ignored = file.is_empty() || env::is_template(&file) || env::ignored(&folder, &file);
        json!({ "files": files, "file": file, "entries": entries, "comments": comments, "ignored": ignored, "template": env::is_template(&file), "error": error })
    })
    .await?;
    ok(v)
}

/// Reads the file again (an agent may have changed it), applies `f`, writes it back (a new file is 0600).
fn edit_env(folder: &str, file: &str, f: impl FnOnce(&mut env::EnvFile) -> Result<(), String>) -> Result<(), String> {
    let path = std::path::Path::new(folder).join(file);
    let mut parsed = match crate::os::fs::read_to_string(&path) {
        Ok(t) => env::parse(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => env::EnvFile { trailing_newline: true, ..Default::default() },
        // a file that is there but is not readable text is not empty: writing one line over it would lose the rest
        Err(e) => {
            let why = if e.kind() == std::io::ErrorKind::InvalidData { "it is not UTF-8 text".to_string() } else { e.to_string() };
            return Err(format!("{} cannot be read ({why}), so it was left as it is.", path.display()));
        }
    };
    if parsed.lines.is_empty() {
        parsed.trailing_newline = true;
    }
    f(&mut parsed)?;
    let text = parsed.to_text();
    if path.nx_exists() {
        crate::os::fs::write(&path, &text).map_err(|e| format!("{}: {e}", path.display()))
    } else {
        use std::io::Write;
        use crate::os::posix::fs::OpenOptionsExt;
        crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).and_then(|mut h| h.write_all(text.as_bytes())).map_err(|e| format!("{}: {e}", path.display()))
    }
}

/// Sets a key (`from`: the key it had, for a rename). `replace`: false refuses a key that is already there.
async fn env_set(Json(b): Json<Value>) -> R {
    let folder = folder_arg(s(&b, "folder"))?;
    let file = env_name(if s(&b, "file").is_empty() { ".env" } else { s(&b, "file") })?;
    let key = s(&b, "key").trim().to_string();
    if !env::is_valid_key(&key) {
        return Err(ApiError::bad(KEY_RULE));
    }
    let value = s(&b, "value").to_string();
    let from = s(&b, "from").to_string();
    let replace = flag(&b, "replace");
    blocking(move || {
        edit_env(&folder, &file, |f| {
            if !from.is_empty() && from != key {
                if f.get(&key).is_some() {
                    return Err(format!("{key} is already in the file."));
                }
                f.rename(&from, &key);
            } else if from.is_empty() && !replace && f.get(&key).is_some() {
                return Err(format!("{key} is already set."));
            }
            f.set(&key, &value);
            Ok(())
        })
    })
    .await?
    .map_err(|e| if e.ends_with("is already set.") { ApiError(axum::http::StatusCode::CONFLICT, e) } else { ApiError::bad(e) })?;
    ok(json!({ "ok": true }))
}

async fn env_delete(Json(b): Json<Value>) -> R {
    let folder = folder_arg(s(&b, "folder"))?;
    let file = env_name(s(&b, "file"))?;
    let key = s(&b, "key").to_string();
    blocking(move || {
        edit_env(&folder, &file, |f| {
            f.remove(&key);
            Ok(())
        })
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(json!({ "ok": true }))
}

async fn env_new_file(Json(b): Json<Value>) -> R {
    let folder = folder_arg(s(&b, "folder"))?;
    let name = env_name(s(&b, "name"))?;
    blocking(move || -> Result<(), String> {
        let path = std::path::Path::new(&folder).join(&name);
        if !path.nx_exists() {
            use crate::os::posix::fs::OpenOptionsExt;
            crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        }
        Ok(())
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(json!({ "file": s(&b, "name").trim() }))
}

async fn env_gitignore(Json(b): Json<Value>) -> R {
    let folder = folder_arg(s(&b, "folder"))?;
    let file = env_name(s(&b, "file"))?;
    blocking(move || -> Result<(), String> {
        let path = std::path::Path::new(&folder).join(".gitignore");
        let mut text = match crate::os::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{} cannot be read ({e}), so it was left as it is.", path.display())),
        };
        if !text.is_empty() && !text.ends_with('\n') {
            text.push('\n');
        }
        text.push_str(&format!("{file}\n"));
        crate::os::fs::write(&path, text).map_err(|e| e.to_string())
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(json!({ "ok": true }))
}

/// The file itself (the web replacement of "Open with the default app").
async fn env_download(Query(q): Q) -> R {
    let folder = q_folder(&q)?;
    let file = env_name(q.get("file").map(String::as_str).unwrap_or(""))?;
    let data = blocking(move || crate::os::fs::read(std::path::Path::new(&folder).join(&file))).await?.map_err(|e| ApiError::not_found(e.to_string()))?;
    download(q.get("file").map(String::as_str).unwrap_or(".env"), "text/plain; charset=utf-8", data)
}

// ---------- the vault ----------

async fn vault_list(Query(q): Q) -> R {
    let folder = norm(q.get("folder").map(String::as_str).unwrap_or(""));
    let v = on_ui(move || {
        let docs = app::with(|a| core::vault(&a.store, &folder));
        docs.iter().map(|d| json!({ "id": d["id"], "key": d["key"], "createdAt": d["createdAt"], "updatedAt": d["updatedAt"] })).collect::<Vec<_>>()
    })
    .await?;
    ok(json!({ "vault": v }))
}

async fn vault_put(Json(b): Json<Value>) -> R {
    let folder = folder_arg(s(&b, "folder"))?;
    let key = s(&b, "key").trim().to_string();
    if !env::is_valid_key(&key) {
        return Err(ApiError::bad(KEY_RULE));
    }
    let value = s(&b, "value").to_string();
    // (a rename: the old key goes)
    let old_id = s(&b, "id").to_string();
    on_ui(move || {
        app::with(|a| {
            if !old_id.is_empty() {
                if let Some(d) = core::vault(&a.store, &folder).into_iter().find(|d| d["id"].as_str() == Some(&old_id)) {
                    if d["key"].as_str() != Some(&key) {
                        a.store.delete("envVault", &old_id);
                    }
                }
            }
            core::vault_put(&a.store, &folder, &key, &value)
        })
    })
    .await?
    .map_err(ApiError::bad)?;
    ok(json!({ "ok": true }))
}

async fn vault_delete(Path(id): Path<String>) -> R {
    on_ui(move || app::with(|a| a.store.delete("envVault", &id))).await?;
    ok(json!({ "ok": true }))
}

async fn vault_reveal(Path(id): Path<String>) -> R {
    let v = on_ui(move || app::with(|a| a.store.items("envVault")).into_iter().find(|d| d["id"].as_str() == Some(&id))).await?.ok_or_else(|| ApiError::not_found("Not in the vault."))?;
    let value = blocking(move || crate::secrets::unprotect(v["value"].as_str().unwrap_or(""))).await?.map_err(|e| ApiError::bad(format!("Cannot decrypt: {e}")))?;
    super::no_store(json!({ "value": value }))
}
