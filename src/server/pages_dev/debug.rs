//! Debug (web/js/debug.js): a debugger session on the server with the Debug Adapter Protocol client of
//! src/debug/dap.rs, the adapters and launch configurations of src/debug/adapters.rs and launch.rs, and the
//! breakpoints and watches of each project (src/debug/project.rs, the "debugProjects" collection, shared with the
//! desktop app).
//!
//! The desktop's session driver (src/debug/view/session.rs) is tied to its widgets; this module drives the same
//! protocol sequence for a page: start (initialize, launch / attach, breakpoints and exception filters on
//! "initialized", configurationDone), the events (output, stopped, continued, terminated...), the reverse requests
//! (runInTerminal: the program runs in the page's terminal "debug"; startDebugging over TCP), and the requests the
//! page makes when paused (threads, stack, scopes, variables, evaluate, setVariable). One session at a time, as on
//! the desktop. The page polls `GET /api/debug/state?since=N` (state, console lines after N, stack...).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::{on_ui, ApiError, ApiResult};
use super::{blocking, s};
use crate::app;
use crate::views::debug::debugcore::adapters;
use crate::views::debug::debugcore::dap::{self, Client, Incoming, Transport};
use crate::views::debug::debugcore::launch::{self, Ctx};
use crate::views::debug::debugcore::project::{self, Bp, Project};
use axum::extract::Query;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

pub fn routes() -> Router {
    Router::new()
        .route("/api/debug/projects", get(projects))
        .route("/api/debug/folder", post(set_folder))
        .route("/api/debug/project", get(project_get))
        .route("/api/debug/launch", get(launch_get).put(launch_put))
        .route("/api/debug/bps", post(bps_post))
        .route("/api/debug/watches", put(watches_put))
        .route("/api/debug/source", get(source))
        .route("/api/debug/processes", get(processes))
        .route("/api/debug/start", post(start))
        .route("/api/debug/control", post(control))
        .route("/api/debug/state", get(state))
        .route("/api/debug/frame", post(frame))
        .route("/api/debug/variables", get(variables))
        .route("/api/debug/evaluate", post(evaluate))
        .route("/api/debug/setvar", post(set_var))
        .route("/api/debug/exception-filter", post(exc_filter))
        .route("/api/debug/logs", get(logs_get))
        .route("/api/debug/logs/source", post(log_add))
        .route("/api/debug/logs/source/{id}", axum::routing::delete(log_remove))
        .route("/api/debug/logs/clear", post(logs_clear))
        .route("/api/debug/logs/choices", get(log_choices))
}

const CONSOLE_MAX: usize = 5000;

#[derive(Default)]
struct Sess {
    gen: u64,
    client: Option<Arc<Client>>,
    root: Option<Arc<Client>>,
    adapter: &'static str,
    name: String,
    request: String,
    cfg: Value,
    args: Value,
    folder: String,
    /// starting | running | stopped (None: no session)
    state: &'static str,
    status: String,
    reason: String,
    exception: String,
    thread: i64,
    threads: Vec<(i64, String)>,
    frames: Vec<Value>,
    frame: usize,
    exc_filters: Vec<(String, String, bool)>,
    /// "path:line" -> (verified, message)
    verified: HashMap<String, (bool, String)>,
    bp_ids: HashMap<i64, String>,
    stopping: bool,
    restart_after: bool,
    early_init: bool,
}

#[derive(Default)]
struct Dbg {
    sess: Option<Sess>,
    next_gen: u64,
    /// (seq, kind, text): 0 stdout, 1 stderr, 2 console, 3 important, 6 Neximus, 7 error
    console: Vec<(u64, u8, String)>,
    seq: u64,
    /// bumps when the stack or the state changes (the page reloads its variables)
    version: u64,
}

static DBG: LazyLock<Mutex<Dbg>> = LazyLock::new(|| Mutex::new(Dbg::default()));

fn dbg<R>(f: impl FnOnce(&mut Dbg) -> R) -> R {
    f(&mut DBG.lock().unwrap_or_else(|e| e.into_inner()))
}

fn console(kind: u8, text: &str) {
    dbg(|d| {
        for l in text.split('\n') {
            d.seq += 1;
            let seq = d.seq;
            d.console.push((seq, kind, l.trim_end_matches('\r').to_string()));
        }
        if d.console.len() > CONSOLE_MAX {
            let cut = d.console.len() - CONSOLE_MAX;
            d.console.drain(..cut);
        }
    });
}

fn current_gen() -> u64 {
    dbg(|d| d.sess.as_ref().map(|s| s.gen).unwrap_or(0))
}

fn client() -> Option<Arc<Client>> {
    dbg(|d| d.sess.as_ref().and_then(|s| s.client.clone()))
}

fn set_status(text: &str) {
    dbg(|d| {
        if let Some(s) = d.sess.as_mut() {
            s.status = text.to_string();
        }
        d.version += 1;
    });
}

// ---------- projects, configurations, breakpoints ----------

fn load_project(folder: &str) -> Project {
    let id = project::doc_id(folder);
    app::with(|a| a.store.items(project::COLLECTION)).into_iter().find(|d| d["id"].as_str() == Some(&id)).map(|d| Project::from_json(&d)).unwrap_or_else(|| Project::new(folder))
}

fn save_project(p: &Project) {
    let v = p.to_json();
    let id = v["id"].as_str().unwrap_or("").to_string();
    app::with(|a| a.store.put(project::COLLECTION, &id, &v));
}

fn folder_of(v: &str) -> ApiResult<String> {
    let f = v.trim().trim_end_matches('/').to_string();
    if f.is_empty() || !std::path::Path::new(&f).nx_is_dir() {
        return Err(ApiError::bad("Choose an existing project folder first."));
    }
    Ok(f)
}

/// The agents' folders, the recent ones ("debugRecent"), the current one ("debugProject").
async fn projects() -> ApiResult<Json<Value>> {
    Ok(Json(
        on_ui(|| {
            let agents = app::with(|a| a.agents.clone());
            let recent: Vec<String> = app::with(|a| a.store.setting("debugRecent")).and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())).unwrap_or_default();
            let mut list: Vec<Value> = Vec::new();
            let mut seen: Vec<String> = Vec::new();
            for a in &agents {
                let f = a.folder().trim_end_matches('/').to_string();
                if f.is_empty() || seen.contains(&f) {
                    continue;
                }
                list.push(json!({ "folder": f, "label": format!("{}  ·  {}", a.name(), f) }));
                seen.push(f);
            }
            for f in recent {
                if !f.is_empty() && !seen.contains(&f) {
                    list.push(json!({ "folder": f, "label": f }));
                    seen.push(f);
                }
            }
            let current = app::with(|a| a.store.setting("debugProject")).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
            json!({ "projects": list, "current": current })
        })
        .await?,
    ))
}

async fn set_folder(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let f = folder_of(&s(&b, "folder"))?;
    let f2 = f.clone();
    on_ui(move || {
        app::with(|a| {
            a.store.set_setting("debugProject", &json!(f2));
            let mut recent: Vec<Value> = a.store.setting("debugRecent").and_then(|v| v.as_array().cloned()).unwrap_or_default();
            recent.retain(|x| x.as_str() != Some(&f2));
            recent.insert(0, json!(f2));
            recent.truncate(12);
            a.store.set_setting("debugRecent", &Value::Array(recent));
        })
    })
    .await?;
    Ok(Json(json!({ "folder": f })))
}

fn bps_json(p: &Project) -> Value {
    Value::Array(p.breakpoints.iter().map(|b| json!({ "path": b.path, "line": b.line, "condition": b.condition, "hit": b.hit, "log": b.log, "enabled": b.enabled })).collect())
}

/// The configurations of launch.json (else the suggested ones), the breakpoints and watches, the adapters.
async fn project_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let folder = folder_of(q.get("folder").map(String::as_str).unwrap_or(""))?;
    let file = q.get("file").cloned().unwrap_or_default();
    let f2 = folder.clone();
    let p = on_ui(move || load_project(&f2)).await?;
    blocking(move || {
        let (configs, error) = match launch::load(&folder) {
            Ok(c) => (c, None),
            Err(e) => (vec![], Some(e)),
        };
        let has_file = launch::launch_path(&folder).nx_exists();
        let suggested = if configs.is_empty() { launch::suggested(&folder, &file) } else { vec![] };
        Ok(Json(json!({
            "configs": configs, "launchError": error, "hasLaunch": has_file, "suggested": suggested,
            "templates": launch::templates().into_iter().map(|(l, v)| json!({ "label": l, "config": v })).collect::<Vec<_>>(),
            "breakpoints": bps_json(&p), "watches": p.watches, "lastConfig": p.last_config,
            "adapters": adapters::detect_all(&folder).into_iter().map(|(k, ok, why)| json!({ "key": k, "label": adapters::adapter(k).map(|a| a.label).unwrap_or(k), "ok": ok, "detail": why })).collect::<Vec<_>>(),
        })))
    })
    .await
}

/// launch.json as text (to edit it in the page), or a configuration added / replaced.
async fn launch_get(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let folder = folder_of(q.get("folder").map(String::as_str).unwrap_or(""))?;
    let path = launch::launch_path(&folder);
    let text = crate::os::fs::read_to_string(&path).unwrap_or_default();
    Ok(Json(json!({ "path": path, "text": text })))
}

async fn launch_put(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let folder = folder_of(&s(&b, "folder"))?;
    if b["config"].is_object() {
        // a configuration (new: index null)
        let index = b["index"].as_u64().map(|i| i as usize);
        let cfg = b["config"].clone();
        blocking(move || launch::save(&folder, index, &cfg)).await?;
    } else {
        let text = s(&b, "text");
        let path = launch::launch_path(&folder);
        blocking(move || {
            // (written only when it reads back)
            crate::views::debug::debugcore::jsonc::parse(&text).map_err(|e| format!("launch.json: {e}"))?;
            if let Some(dir) = path.parent() {
                crate::os::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            }
            crate::os::fs::write(&path, text).map_err(|e| e.to_string())
        })
        .await?;
    }
    Ok(Json(json!({ "ok": true })))
}

/// toggle {path, line} | set {path, line, condition, hit, log, enabled} | remove {path, line} | all {enabled} | clear
async fn bps_post(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let folder = folder_of(&s(&b, "folder"))?;
    let path = s(&b, "path");
    let line = b["line"].as_u64().unwrap_or(0) as u32;
    let act = s(&b, "act");
    let f2 = folder.clone();
    let p = on_ui(move || -> ApiResult<Project> {
        let mut p = load_project(&f2);
        match act.as_str() {
            "toggle" => {
                p.toggle(&path, line);
            }
            "set" => {
                let i = match p.find(&path, line) {
                    Some(i) => i,
                    None => {
                        p.breakpoints.push(Bp::new(&path, line));
                        p.breakpoints.len() - 1
                    }
                };
                let bp = &mut p.breakpoints[i];
                bp.condition = s(&b, "condition");
                bp.hit = s(&b, "hit");
                bp.log = s(&b, "log");
                bp.enabled = b["enabled"].as_bool().unwrap_or(true);
            }
            "remove" => p.breakpoints.retain(|x| !(x.path == path && x.line == line)),
            "all" => {
                let on = b["enabled"].as_bool().unwrap_or(true);
                for x in &mut p.breakpoints {
                    x.enabled = on;
                }
            }
            "clear" => p.breakpoints.clear(),
            _ => return Err(ApiError::bad("Unknown action.")),
        }
        p.sort();
        save_project(&p);
        Ok(p)
    })
    .await??;
    // a session running hears of it (every file: an "all" or a "clear" touches several)
    if let Some(c) = client() {
        std::thread::spawn(move || {
            let files = enabled_by_file(&p);
            for f in touched_files(&p, &files) {
                send_file_bps(&c, &f, files.get(&f).cloned().unwrap_or_default());
            }
        });
    }
    Ok(Json(json!({ "ok": true })))
}

/// The enabled breakpoints of each file.
fn enabled_by_file(p: &Project) -> HashMap<String, Vec<Bp>> {
    let mut m: HashMap<String, Vec<Bp>> = HashMap::new();
    for b in p.breakpoints.iter().filter(|b| b.enabled) {
        m.entry(b.path.clone()).or_default().push(b.clone());
    }
    m
}

/// Every file that has (or had, in this session) a breakpoint: an emptied file is sent with none.
fn touched_files(p: &Project, files: &HashMap<String, Vec<Bp>>) -> Vec<String> {
    let mut all: Vec<String> = p.breakpoints.iter().map(|b| b.path.clone()).chain(files.keys().cloned()).collect();
    all.extend(dbg(|d| d.sess.as_ref().map(|s| s.verified.keys().filter_map(|k| k.rsplit_once(':').map(|x| x.0.to_string())).collect::<Vec<_>>()).unwrap_or_default()));
    all.sort();
    all.dedup();
    all
}

async fn watches_put(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let folder = folder_of(&s(&b, "folder"))?;
    let w: Vec<String> = b["watches"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(String::from)).collect();
    on_ui(move || {
        let mut p = load_project(&folder);
        p.watches = w;
        save_project(&p);
    })
    .await?;
    Ok(Json(json!({ "ok": true })))
}

/// A source file of the server (a frame's file may be outside the project).
async fn source(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let path = q.get("path").cloned().unwrap_or_default();
    if !path.starts_with('/') {
        return Err(ApiError::bad("A full path is needed."));
    }
    blocking(move || {
        let meta = crate::os::fs::metadata(&path).map_err(|e| format!("{path}: {e}"))?;
        if meta.len() > 8 << 20 {
            return Err("The file is over 8 MB.".into());
        }
        let text = String::from_utf8_lossy(&crate::os::fs::read(&path).map_err(|e| e.to_string())?).into_owned();
        Ok(Json(json!({ "path": path, "text": text })))
    })
    .await
}

async fn processes() -> ApiResult<Json<Value>> {
    blocking(|| Ok(Json(json!(launch::processes().into_iter().take(400).map(|(p, c)| json!({ "pid": p, "cmd": c })).collect::<Vec<_>>()))))
        .await
}

// ---------- starting ----------

fn replace_pick(v: &Value, pid: u64) -> Value {
    match v {
        Value::String(s) if s.to_lowercase().contains("${command:pickprocess}") || s.contains("${command:pickMyProcess}") => json!(pid),
        Value::Array(a) => Value::Array(a.iter().map(|x| replace_pick(x, pid)).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), replace_pick(x, pid))).collect()),
        o => o.clone(),
    }
}

/// {folder, name? | config?, file?, line?, pid?}: starts a configuration (as the desktop's start_config).
async fn start(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let folder = folder_of(&s(&b, "folder"))?;
    if dbg(|d| d.sess.is_some()) {
        return Err(ApiError::bad("A session is running: stop it first (or restart it)."));
    }
    let file = s(&b, "file");
    let cfg = if b["config"].is_object() {
        b["config"].clone()
    } else {
        let name = s(&b, "name");
        let f2 = folder.clone();
        let configs = blocking(move || launch::load(&f2)).await?;
        configs.into_iter().find(|c| c["name"].as_str() == Some(name.as_str())).ok_or_else(|| ApiError::bad("No such configuration in launch.json."))?
    };
    let cfg = launch::platform(&cfg);
    let adapter = adapters::for_config(&cfg).map_err(|e| ApiError::bad(format!("{}: {e}", cfg["name"].as_str().unwrap_or("configuration"))))?;
    let mut ctx = Ctx::new(&folder, &file);
    ctx.line = b["line"].as_u64().unwrap_or(0) as usize;
    if serde_json::to_string(&cfg).unwrap_or_default().contains("${file") && file.is_empty() {
        return Err(ApiError::bad("This configuration uses ${file}: open a file in the source pane first."));
    }
    let mut unresolved = Vec::new();
    let mut cfg = launch::substitute(&cfg, &ctx, &mut unresolved);
    if unresolved.iter().any(|u| u.eq_ignore_ascii_case("command:pickProcess") || u == "command:pickMyProcess") {
        let Some(pid) = b["pid"].as_u64() else {
            return Ok(Json(json!({ "pickProcess": true })));
        };
        cfg = replace_pick(&cfg, pid);
        unresolved.retain(|u| !u.to_lowercase().contains("pickprocess") && u != "command:pickMyProcess");
    }
    if !unresolved.is_empty() {
        let list = unresolved.iter().map(|u| format!("${{{u}}}")).collect::<Vec<_>>().join(", ");
        return Err(ApiError::bad(format!("This configuration uses {list}, which Neximus cannot fill in. Replace it with a value in launch.json.")));
    }
    let name = cfg["name"].as_str().unwrap_or("session").to_string();
    let (f2, n2) = (folder.clone(), name.clone());
    on_ui(move || {
        let mut p = load_project(&f2);
        p.last_config = n2;
        save_project(&p);
    })
    .await?;
    let gen = dbg(|d| {
        d.next_gen += 1;
        let gen = d.next_gen;
        d.sess = Some(Sess { gen, adapter, name: name.clone(), request: cfg["request"].as_str().unwrap_or("launch").to_string(), cfg: cfg.clone(), folder: folder.clone(), state: "starting", status: format!("Starting {name}..."), ..Default::default() });
        d.version += 1;
        gen
    });
    let task = cfg["preLaunchTask"].as_str().filter(|t| !t.is_empty()).map(String::from);
    std::thread::spawn(move || {
        if let Some(task) = task {
            match launch::find_task(&folder, &task, &ctx) {
                Ok((line, cwd)) => {
                    if let Err(e) = run_task(gen, &task, &line, &cwd) {
                        console(7, &format!("preLaunchTask: {e}. The session was not started."));
                        end_session(gen, "the task failed");
                        return;
                    }
                }
                Err(e) => console(7, &format!("preLaunchTask: {e} — starting without it")),
            }
        }
        launch_adapter(gen, adapter, cfg, folder);
    });
    Ok(Json(json!({ "ok": true })))
}

/// Runs a preLaunchTask, its output in the console (blocking).
fn run_task(gen: u64, label: &str, line: &str, cwd: &str) -> Result<(), String> {
    use std::io::BufRead;
    set_status(&format!("Running the task {label}..."));
    console(6, &format!("▶ preLaunchTask \"{label}\": {line}"));
    let mut child = crate::os::process::Command::new("sh").args(["-c", &format!("{line} 2>&1")]).current_dir(cwd).stdout(crate::os::process::Stdio::piped()).stdin(crate::os::process::Stdio::null()).spawn().map_err(|e| e.to_string())?;
    if let Some(out) = child.stdout.take() {
        for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if current_gen() != gen {
                let _ = child.kill();
                return Err("stopped".into());
            }
            console(2, &l);
        }
    }
    match child.wait() {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("the task failed ({s})")),
        Err(e) => Err(e.to_string()),
    }
}

fn handler(gen: u64, child: bool) -> impl Fn(Incoming) + Send + Sync + 'static {
    move |m: Incoming| {
        // (each message on a thread of its own: answering it may make requests, which wait for the reader)
        std::thread::spawn(move || on_incoming(gen, child, m));
    }
}

/// Starts the adapter, initializes it and sends launch / attach (blocking: a thread of its own).
fn launch_adapter(gen: u64, adapter: &'static str, cfg: Value, folder: String) {
    let label = adapters::adapter(adapter).map(|a| a.label).unwrap_or(adapter);
    let name = cfg["name"].as_str().unwrap_or("session").to_string();
    console(6, &format!("▶ {name} — {label}"));
    let request = cfg["request"].as_str().unwrap_or("launch").to_string();
    let args = adapters::request_args(adapter, &cfg, &folder);
    let direct = (request == "attach").then(|| cfg["connect"].clone()).filter(|c| c.is_object()).map(|c| format!("{}:{}", c["host"].as_str().unwrap_or("127.0.0.1"), c["port"].as_u64().unwrap_or(5678)));
    let t = match direct {
        Some(addr) => Ok(Transport::Tcp { addr }),
        None => adapters::transport(adapter, &folder, &cfg),
    };
    let t = match t {
        Ok(t) => t,
        Err(m) => {
            console(7, &m.text);
            return end_session(gen, "could not start");
        }
    };
    let c = match Client::start(t, handler(gen, false)) {
        Ok(c) => c,
        Err(e) => {
            console(7, &format!("Could not start: {e}"));
            return end_session(gen, "could not start");
        }
    };
    let caps = match c.request_wait("initialize", dap::initialize_args(adapters::adapter_id(adapter)), Duration::from_secs(20)) {
        Ok(x) => x,
        Err(e) => {
            c.kill();
            console(7, &format!("initialize: {e}"));
            return end_session(gen, "could not start");
        }
    };
    if let Ok(mut cc) = c.caps.lock() {
        *cc = caps.clone();
    }
    let exc: Vec<(String, String, bool)> = caps["exceptionBreakpointFilters"].as_array().map(|a| a.iter().map(|f| (f["filter"].as_str().unwrap_or("").to_string(), f["label"].as_str().unwrap_or("").to_string(), f["default"].as_bool().unwrap_or(false))).collect()).unwrap_or_default();
    let early = dbg(|d| match d.sess.as_mut().filter(|s| s.gen == gen) {
        Some(s) => {
            s.client = Some(c.clone());
            s.root = Some(c.clone());
            s.args = args.clone();
            s.exc_filters = exc;
            s.status = format!("{name}: starting");
            d.version += 1;
            Some(std::mem::take(&mut s.early_init))
        }
        None => None,
    });
    let Some(early) = early else {
        c.kill();
        return;
    };
    let c2 = c.clone();
    let n2 = name.clone();
    let rq = request.clone();
    c.request(&rq, args, move |r| match r {
        Ok(_) => {
            dbg(|d| {
                if let Some(s) = d.sess.as_mut().filter(|s| s.gen == gen && s.state == "starting") {
                    s.state = "running";
                    s.status = format!("{n2}: running");
                    d.version += 1;
                }
            });
        }
        Err(e) => {
            if dbg(|d| d.sess.as_ref().is_some_and(|s| s.stopping)) {
                return;
            }
            console(7, &format!("{request} failed: {e}"));
            let _ = &c2;
            end_session(gen, &format!("{request} failed"));
        }
    });
    if early {
        configure(gen, &c);
    }
}

/// The configuration sequence: the breakpoints of every file, the exception filters, configurationDone.
fn configure(gen: u64, c: &Arc<Client>) {
    let Some(folder) = dbg(|d| d.sess.as_ref().filter(|s| s.gen == gen).map(|s| s.folder.clone())) else { return };
    let (tx, rx) = std::sync::mpsc::channel();
    crate::rt::post(move || {
        let _ = tx.send(load_project(&folder));
    });
    let p = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
    for (path, bps) in enabled_by_file(&p) {
        send_file_bps(c, &path, bps);
    }
    send_exception_filters(c);
    if c.cap("supportsConfigurationDoneRequest") {
        if let Err(e) = c.request_wait("configurationDone", Value::Null, Duration::from_secs(10)) {
            console(7, &format!("configurationDone: {e}"));
        }
    }
}

fn send_file_bps(c: &Arc<Client>, path: &str, bps: Vec<Bp>) {
    let args = json!({
        "source": {"path": path, "name": std::path::Path::new(path).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()},
        "breakpoints": bps.iter().map(|b| b.to_dap()).collect::<Vec<_>>(),
        "lines": bps.iter().map(|b| b.line).collect::<Vec<_>>(),
        "sourceModified": false
    });
    match c.request_wait("setBreakpoints", args, Duration::from_secs(10)) {
        Ok(body) => {
            let got = body["breakpoints"].as_array().cloned().unwrap_or_default();
            dbg(|d| {
                if let Some(s) = d.sess.as_mut() {
                    s.verified.retain(|k, _| !k.starts_with(&format!("{path}:")));
                    for (i, b) in got.iter().enumerate() {
                        let Some(bp) = bps.get(i) else { continue };
                        let key = format!("{path}:{}", bp.line);
                        if let Some(id) = b["id"].as_i64() {
                            s.bp_ids.insert(id, key.clone());
                        }
                        s.verified.insert(key, (b["verified"].as_bool().unwrap_or(false), b["message"].as_str().or(b["reason"].as_str()).unwrap_or("").to_string()));
                    }
                }
                d.version += 1;
            });
        }
        Err(e) => console(7, &format!("setBreakpoints {path}: {e}")),
    }
}

fn send_exception_filters(c: &Arc<Client>) {
    let filters: Vec<String> = dbg(|d| d.sess.as_ref().map(|s| s.exc_filters.iter().filter(|f| f.2).map(|f| f.0.clone()).collect()).unwrap_or_default());
    if let Err(e) = c.request_wait("setExceptionBreakpoints", json!({"filters": filters}), Duration::from_secs(10)) {
        console(7, &format!("setExceptionBreakpoints: {e}"));
    }
}

// ---------- what comes from the adapter ----------

fn on_incoming(gen: u64, child: bool, m: Incoming) {
    if current_gen() != gen {
        return;
    }
    match m {
        Incoming::Event(name, body) => on_event(gen, child, &name, &body),
        Incoming::Request(r) => on_reverse(gen, child, r),
        Incoming::Stderr(line) => {
            if !line.trim().is_empty() {
                console(2, &line);
            }
        }
        Incoming::Closed(why) => {
            if !child {
                end_session(gen, &why);
            }
        }
    }
}

fn on_event(gen: u64, child: bool, name: &str, body: &Value) {
    let from = dbg(|d| d.sess.as_ref().and_then(|s| if child { s.client.clone() } else { s.root.clone() }));
    match name {
        "initialized" => match from {
            Some(c) => configure(gen, &c),
            None => dbg(|d| {
                if let Some(s) = d.sess.as_mut() {
                    s.early_init = true;
                }
            }),
        },
        "output" => {
            let cat = body["category"].as_str().unwrap_or("console");
            if cat == "telemetry" {
                return;
            }
            let kind = match cat {
                "stdout" => 0,
                "stderr" => 1,
                "important" => 3,
                _ => 2,
            };
            let text = body["output"].as_str().unwrap_or("");
            console(kind, text.strip_suffix('\n').unwrap_or(text));
        }
        "stopped" => on_stopped(body),
        "continued" => set_running(),
        "exited" => console(6, &format!("Program exited with code {}", body["exitCode"].as_i64().unwrap_or(0))),
        "terminated" => {
            if !child && (body["restart"].is_null() || body["restart"] == false) {
                end_session(gen, "terminated");
            }
        }
        "process" => {
            let pid = body["systemProcessId"].as_i64().map(|p| format!(" (pid {p})")).unwrap_or_default();
            console(6, &format!("Process {}{pid}", body["name"].as_str().unwrap_or("")));
        }
        "breakpoint" => {
            let b = &body["breakpoint"];
            if let Some(id) = b["id"].as_i64() {
                dbg(|d| {
                    if let Some(s) = d.sess.as_mut() {
                        if let Some(place) = s.bp_ids.get(&id).cloned() {
                            s.verified.insert(place, (b["verified"].as_bool().unwrap_or(false), b["message"].as_str().unwrap_or("").to_string()));
                        }
                    }
                    d.version += 1;
                });
            }
        }
        "capabilities" => {
            if let (Some(c), Some(m)) = (from, body["capabilities"].as_object()) {
                if let Ok(mut caps) = c.caps.lock() {
                    if let Some(cm) = caps.as_object_mut() {
                        for (k, v) in m {
                            cm.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
        }
        "thread" | "invalidated" => {
            if dbg(|d| d.sess.as_ref().is_some_and(|s| s.state == "stopped")) {
                load_threads();
            }
        }
        _ => {}
    }
}

fn on_reverse(gen: u64, child: bool, r: Value) {
    let Some((c, root)) = dbg(|d| d.sess.as_ref().and_then(|s| Some((if child { s.client.clone()? } else { s.root.clone()? }, s.root.clone()?)))) else { return };
    match r["command"].as_str().unwrap_or("") {
        "runInTerminal" => {
            // the program runs in the page's terminal "debug" (its input is typed there)
            let a = &r["arguments"];
            let argv: Vec<String> = a["args"].as_array().map(|x| x.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default();
            if argv.is_empty() {
                return c.respond(&r, false, Value::Null, "no command");
            }
            let cwd = a["cwd"].as_str().filter(|d| std::path::Path::new(d).nx_is_dir()).map(String::from).unwrap_or_else(|| dbg(|d| d.sess.as_ref().map(|s| s.folder.clone()).unwrap_or_default()));
            let env: Vec<(String, String)> = a["env"].as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect()).unwrap_or_default();
            let banner = format!("\x1b[90m[neximus] {}\x1b[0m\r\n", argv.join(" "));
            let launch = crate::term::Launch { program: argv[0].clone(), args: argv[1..].to_vec(), cwd, env, banner };
            match crate::term::Session::spawn(launch, 120, 30) {
                Ok(sess) => {
                    let pid = sess.pid();
                    super::put_term("debug", &format!("Debuggee: {}", argv[0]), sess);
                    console(6, &format!("Started in the terminal: {} (pid {})", argv.join(" "), pid.map(|p| p.to_string()).unwrap_or_default()));
                    c.respond(&r, true, json!({"processId": pid}), "");
                }
                Err(e) => c.respond(&r, false, Value::Null, &e),
            }
        }
        "startDebugging" => {
            let Some(addr) = root.addr.clone() else {
                return c.respond(&r, false, Value::Null, "child sessions need an adapter reached over TCP");
            };
            let a = r["arguments"].clone();
            let request = a["request"].as_str().unwrap_or("launch").to_string();
            let conf = a["configuration"].clone();
            let adapter = dbg(|d| d.sess.as_ref().map(|s| s.adapter).unwrap_or("jsdebug"));
            c.respond(&r, true, Value::Null, "");
            let child = match Client::start(Transport::Tcp { addr }, handler(gen, true)) {
                Ok(c) => c,
                Err(e) => return console(7, &format!("child session: {e}")),
            };
            match child.request_wait("initialize", dap::initialize_args(adapters::adapter_id(adapter)), Duration::from_secs(20)) {
                Ok(caps) => {
                    if let Ok(mut cc) = child.caps.lock() {
                        *cc = caps;
                    }
                }
                Err(e) => return console(7, &format!("child session: {e}")),
            }
            if current_gen() != gen {
                child.kill();
                return;
            }
            dbg(|d| {
                if let Some(s) = d.sess.as_mut() {
                    s.client = Some(child.clone());
                }
            });
            console(6, "Child session started");
            child.request(&request, conf, |r| {
                if let Err(e) = r {
                    console(7, &format!("child session: {e}"));
                }
            });
        }
        other => c.respond(&r, false, Value::Null, &format!("{other} is not supported by Neximus")),
    }
}

fn set_running() {
    dbg(|d| {
        if let Some(s) = d.sess.as_mut() {
            s.state = "running";
            s.frames.clear();
            s.exception.clear();
            s.status = format!("{}: running", s.name);
        }
        d.version += 1;
    });
}

fn on_stopped(body: &Value) {
    let reason = body["reason"].as_str().unwrap_or("paused").to_string();
    let desc = body["description"].as_str().or(body["text"].as_str()).unwrap_or("").to_string();
    let thread = body["threadId"].as_i64();
    let what = match reason.as_str() {
        "breakpoint" | "function breakpoint" | "data breakpoint" | "instruction breakpoint" => "paused on a breakpoint".to_string(),
        "exception" => "paused on an exception".to_string(),
        "step" => "paused after a step".to_string(),
        "entry" => "paused at the entry".to_string(),
        "pause" => "paused".to_string(),
        other => format!("paused ({other})"),
    };
    dbg(|d| {
        if let Some(s) = d.sess.as_mut() {
            s.state = "stopped";
            s.reason = reason.clone();
            s.exception = if reason == "exception" { desc.clone() } else { String::new() };
            if let Some(t) = thread {
                s.thread = t;
            }
            s.status = format!("{}: {what}{}", s.name, if desc.is_empty() || desc == reason { String::new() } else { format!(" — {desc}") });
        }
        d.version += 1;
    });
    if reason == "exception" {
        if let (Some(c), Some(t)) = (client(), thread) {
            if c.cap("supportsExceptionInfoRequest") {
                if let Ok(b) = c.request_wait("exceptionInfo", json!({"threadId": t}), Duration::from_secs(10)) {
                    let mut text = format!("{}: {}", b["exceptionId"].as_str().unwrap_or("exception"), b["description"].as_str().unwrap_or(""));
                    if let Some(stk) = b["details"]["stackTrace"].as_str() {
                        text.push('\n');
                        text.push_str(stk);
                    }
                    console(7, &text);
                    dbg(|d| {
                        if let Some(s) = d.sess.as_mut() {
                            s.exception = text;
                        }
                    });
                }
            }
        }
    }
    load_threads();
}

/// The threads, then the stack of the current one (blocking).
fn load_threads() {
    let Some(c) = client() else { return };
    let threads: Vec<(i64, String)> = c
        .request_wait("threads", Value::Null, Duration::from_secs(10))
        .ok()
        .and_then(|b| b["threads"].as_array().cloned())
        .unwrap_or_default()
        .iter()
        .map(|t| (t["id"].as_i64().unwrap_or(0), t["name"].as_str().unwrap_or("").to_string()))
        .collect();
    let cur = dbg(|d| {
        let s = d.sess.as_mut()?;
        s.threads = threads.clone();
        if !threads.iter().any(|t| t.0 == s.thread) {
            s.thread = threads.first().map(|t| t.0).unwrap_or(s.thread);
        }
        Some(s.thread)
    });
    if let Some(t) = cur {
        load_stack(t);
    }
}

fn load_stack(thread: i64) {
    let Some(c) = client() else { return };
    let frames: Vec<Value> = match c.request_wait("stackTrace", json!({"threadId": thread, "startFrame": 0, "levels": 200}), Duration::from_secs(15)) {
        Ok(b) => b["stackFrames"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|f| json!({ "id": f["id"], "name": f["name"].as_str().unwrap_or("?"), "path": f["source"]["path"].as_str().unwrap_or(""), "line": f["line"], "hint": f["presentationHint"].as_str().unwrap_or("") }))
            .collect(),
        Err(e) => {
            console(7, &format!("stackTrace: {e}"));
            vec![]
        }
    };
    let first = frames.iter().position(|f| f["path"].as_str().is_some_and(|p| !p.is_empty() && std::path::Path::new(p).nx_exists()) && f["hint"] != "subtle").unwrap_or(0);
    dbg(|d| {
        if let Some(s) = d.sess.as_mut() {
            s.thread = thread;
            s.frames = frames;
            s.frame = first;
        }
        d.version += 1;
    });
}

/// The session is over: the adapter ended; a restart starts it again.
fn end_session(gen: u64, why: &str) {
    let Some(sess) = dbg(|d| {
        if d.sess.as_ref().is_some_and(|s| s.gen == gen) {
            d.version += 1;
            d.sess.take()
        } else {
            None
        }
    }) else {
        return;
    };
    let (root, c) = (sess.root.clone(), sess.client.clone());
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        if let Some(c) = c {
            c.kill();
        }
        if let Some(r) = root {
            r.kill();
        }
    });
    console(6, &format!("■ Session ended ({why})"));
    if sess.restart_after {
        let (adapter, cfg, folder) = (sess.adapter, sess.cfg.clone(), sess.folder.clone());
        let g = dbg(|d| {
            d.next_gen += 1;
            let g = d.next_gen;
            d.sess = Some(Sess { gen: g, adapter, name: sess.name.clone(), request: sess.request.clone(), cfg: cfg.clone(), folder: folder.clone(), state: "starting", status: format!("Restarting {}...", sess.name), ..Default::default() });
            g
        });
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            launch_adapter(g, adapter, cfg, folder);
        });
    }
}

// ---------- the page's requests ----------

/// {cmd: continue | next | stepIn | stepOut | pause | stop | restart}
async fn control(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let cmd = s(&b, "cmd");
    blocking(move || {
        let Some((c, root, thread, state, gen, request, threads)) = dbg(|d| d.sess.as_ref().map(|s| (s.client.clone(), s.root.clone(), s.thread, s.state, s.gen, s.request.clone(), s.threads.clone()))) else {
            return Err("No session.".to_string());
        };
        let Some(c) = c else {
            // still starting: stop cancels it
            if cmd == "stop" {
                console(6, "■ Start cancelled");
                end_session(gen, "cancelled");
                return Ok(Json(json!({ "ok": true })));
            }
            return Err("The session is still starting.".into());
        };
        match cmd.as_str() {
            "continue" | "next" | "stepIn" | "stepOut" => {
                if state != "stopped" {
                    return Err("The program is not paused.".into());
                }
                set_running();
                if cmd != "continue" {
                    set_status("stepping...");
                }
                let what = cmd.clone();
                c.request(&cmd, json!({"threadId": thread}), move |r| {
                    if let Err(e) = r {
                        console(7, &format!("{what}: {e}"));
                    }
                });
            }
            "pause" => {
                let t = if thread != 0 { thread } else { threads.first().map(|x| x.0).unwrap_or(1) };
                c.request("pause", json!({"threadId": t}), |r| {
                    if let Err(e) = r {
                        console(7, &format!("pause: {e}"));
                    }
                });
            }
            "stop" | "restart" => {
                if cmd == "restart" && c.cap("supportsRestartRequest") {
                    console(6, "↻ Restart");
                    let args = dbg(|d| d.sess.as_ref().map(|s| s.args.clone()).unwrap_or_default());
                    c.request("restart", json!({"arguments": args}), |r| {
                        if let Err(e) = r {
                            console(7, &format!("restart: {e}"));
                        }
                    });
                    set_running();
                    return Ok(Json(json!({ "ok": true })));
                }
                dbg(|d| {
                    if let Some(s) = d.sess.as_mut() {
                        s.stopping = true;
                        s.restart_after = cmd == "restart";
                    }
                });
                set_status("Stopping...");
                let attach = request == "attach";
                let root = root.unwrap_or(c.clone());
                let disconnect = move || root.request("disconnect", json!({"terminateDebuggee": !attach, "restart": false}), |_| {});
                if !attach && c.cap("supportsTerminateRequest") {
                    let d = disconnect.clone();
                    c.request("terminate", json!({}), move |_| d());
                } else {
                    disconnect();
                }
                // an adapter that does not end by itself is ended
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_secs(4));
                    end_session(gen, "stopped");
                });
            }
            _ => return Err("Unknown command.".into()),
        }
        Ok(Json(json!({ "ok": true })))
    })
    .await
}

/// The session as the page shows it, and the console lines after `since`.
async fn state(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let since: u64 = q.get("since").and_then(|v| v.parse().ok()).unwrap_or(0);
    Json(dbg(|d| {
        let lines: Vec<Value> = d.console.iter().filter(|l| l.0 > since).map(|l| json!([l.0, l.1, l.2])).collect();
        let sess = d.sess.as_ref().map(|s| {
            json!({
                "name": s.name, "state": s.state, "status": s.status, "reason": s.reason, "exception": s.exception, "folder": s.folder,
                "adapter": s.adapter, "request": s.request, "thread": s.thread, "threads": s.threads, "frames": s.frames, "frame": s.frame,
                "excFilters": s.exc_filters.iter().map(|f| json!({ "filter": f.0, "label": f.1, "on": f.2 })).collect::<Vec<_>>(),
                "verified": s.verified.iter().map(|(k, v)| (k.clone(), json!({ "ok": v.0, "message": v.1 }))).collect::<serde_json::Map<_, _>>(),
            })
        });
        json!({ "session": sess, "console": lines, "seq": d.seq, "version": d.version })
    }))
}

/// Picks a frame {index} or a thread {thread}.
async fn frame(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    if let Some(t) = b["thread"].as_i64() {
        blocking(move || {
            load_stack(t);
            Ok(())
        })
        .await?;
    } else {
        let i = b["index"].as_u64().unwrap_or(0) as usize;
        dbg(|d| {
            if let Some(s) = d.sess.as_mut() {
                if i < s.frames.len() {
                    s.frame = i;
                }
            }
            d.version += 1;
        });
    }
    Ok(Json(json!({ "ok": true })))
}

fn frame_id() -> Option<i64> {
    dbg(|d| d.sess.as_ref().filter(|s| s.state == "stopped").and_then(|s| s.frames.get(s.frame).and_then(|f| f["id"].as_i64())))
}

/// The scopes of the selected frame (no ref), or the children of a variable (ref).
async fn variables(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let r: Option<i64> = q.get("ref").and_then(|v| v.parse().ok());
    blocking(move || {
        let c = client().ok_or("No session.")?;
        match r {
            None => {
                let fid = frame_id().ok_or("The program is not paused.")?;
                let b = c.request_wait("scopes", json!({"frameId": fid}), Duration::from_secs(15))?;
                Ok(Json(json!({ "scopes": b["scopes"].as_array().cloned().unwrap_or_default().iter().map(|s| json!({ "name": s["name"], "ref": s["variablesReference"], "expensive": s["expensive"] })).collect::<Vec<_>>() })))
            }
            Some(r) => {
                let b = c.request_wait("variables", json!({"variablesReference": r}), Duration::from_secs(15))?;
                Ok(Json(json!({ "vars": b["variables"].as_array().cloned().unwrap_or_default().iter().map(|v| json!({ "name": v["name"], "value": v["value"], "type": v["type"], "ref": v["variablesReference"], "eval": v["evaluateName"] })).collect::<Vec<_>>() })))
            }
        }
    })
    .await
}

/// {expr, context: repl | watch | hover}: the result in the selected frame.
async fn evaluate(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let expr = s(&b, "expr");
    let context = if s(&b, "context").is_empty() { "repl".to_string() } else { s(&b, "context") };
    blocking(move || {
        let c = client().ok_or("No session.")?;
        let adapter = dbg(|d| d.sess.as_ref().map(|s| s.adapter).unwrap_or(""));
        let mut args = json!({"expression": expr, "context": context});
        if let Some(fid) = frame_id() {
            args["frameId"] = json!(fid);
        }
        let r = match c.request_wait("evaluate", args.clone(), Duration::from_secs(15)) {
            Err(e) if context == "repl" && adapters::repl_retry_as_watch(adapter, &e) => {
                args["context"] = json!("watch");
                c.request_wait("evaluate", args, Duration::from_secs(15))
            }
            other => other,
        };
        Ok(Json(match r {
            Ok(b) => json!({ "result": b["result"], "ref": b["variablesReference"] }),
            Err(e) => json!({ "error": e }),
        }))
    })
    .await
}

/// {container, name, eval, value}: setVariable, else setExpression.
async fn set_var(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    blocking(move || {
        let c = client().ok_or("No session.")?;
        let container = b["container"].as_i64().unwrap_or(0);
        if c.cap("supportsSetVariable") && container > 0 {
            c.request_wait("setVariable", json!({"variablesReference": container, "name": s(&b, "name"), "value": s(&b, "value")}), Duration::from_secs(15))?;
        } else if c.cap("supportsSetExpression") && !s(&b, "eval").is_empty() {
            c.request_wait("setExpression", json!({"expression": s(&b, "eval"), "value": s(&b, "value"), "frameId": frame_id()}), Duration::from_secs(15))?;
        } else {
            return Err("This debugger cannot change values.".into());
        }
        dbg(|d| d.version += 1);
        Ok(Json(json!({ "ok": true })))
    })
    .await
}

async fn exc_filter(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let i = b["index"].as_u64().unwrap_or(0) as usize;
    blocking(move || {
        dbg(|d| {
            if let Some(f) = d.sess.as_mut().and_then(|s| s.exc_filters.get_mut(i)) {
                f.2 = !f.2;
            }
            d.version += 1;
        });
        if let Some(c) = client() {
            send_exception_filters(&c);
        }
        Ok(Json(json!({ "ok": true })))
    })
    .await
}

// ---------- the log viewer (src/debug/sources.rs and logs.rs): sources followed on the server ----------

use crate::views::debug::debugcore::logs::{self as dlogs, Buffer};
use crate::views::debug::debugcore::sources::{self as dsources, Kind as SrcKind, Running};

struct Logs {
    sources: Vec<(u32, SrcKind, Running)>,
    buf: Buffer,
    next: u32,
}

static LOGS: LazyLock<Mutex<Logs>> = LazyLock::new(|| Mutex::new(Logs { sources: Vec::new(), buf: Buffer::new(50_000), next: 1 }));

fn logs<R>(f: impl FnOnce(&mut Logs) -> R) -> R {
    f(&mut LOGS.lock().unwrap_or_else(|e| e.into_inner()))
}

/// The lines after `since` (by their number; the page sorts them by time), the sources, and how many were dropped.
async fn logs_get(Query(q): Query<HashMap<String, String>>) -> Json<Value> {
    let since: u64 = q.get("since").and_then(|v| v.parse().ok()).unwrap_or(0);
    Json(logs(|l| {
        let mut list: Vec<&dlogs::Entry> = l.buf.entries.iter().filter(|e| e.seq >= since).collect();
        list.sort_by_key(|e| e.seq);
        let more = list.len() > 5000;
        list.truncate(5000);
        let next = list.last().map(|e| e.seq + 1).unwrap_or(since);
        json!({
            "entries": list.iter().map(|e| json!([e.seq, e.ts, e.src, e.level.label(), e.text])).collect::<Vec<_>>(),
            "next": next, "more": more, "dropped": l.buf.dropped,
            "sources": l.sources.iter().map(|(id, k, _)| json!({ "id": id, "label": k.label(), "detail": k.detail(), "kind": k.to_json() })).collect::<Vec<_>>(),
        })
    }))
}

/// A source: {kind: file | journal | docker | agent | command, ...} (src/debug/sources.rs Kind::from_json).
async fn log_add(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let kind = SrcKind::from_json(&b).ok_or_else(|| ApiError::bad("Unknown kind of source."))?;
    if let SrcKind::File(p) = &kind {
        if !std::path::Path::new(p).nx_is_file() {
            return Err(ApiError::bad(format!("{p}: no such file")));
        }
    }
    let id = logs(|l| {
        let id = l.next;
        l.next += 1;
        id
    });
    let sink: dsources::Sink = Arc::new(move |batch| {
        let now = dlogs::now_ms();
        logs(|l| {
            for raw in batch {
                l.buf.push(id, raw, now);
            }
        });
    });
    let running = dsources::start(&kind, sink);
    logs(|l| l.sources.push((id, kind, running)));
    Ok(Json(json!({ "id": id })))
}

async fn log_remove(axum::extract::Path(id): axum::extract::Path<u32>) -> Json<Value> {
    let gone = logs(|l| {
        l.buf.remove_source(id);
        l.sources.iter().position(|s| s.0 == id).map(|i| l.sources.remove(i))
    });
    if let Some((_, _, r)) = gone {
        r.stop();
    }
    Json(json!({ "ok": true }))
}

async fn logs_clear() -> Json<Value> {
    logs(|l| l.buf.clear());
    Json(json!({ "ok": true }))
}

/// What the "+ Source" dialog offers: the containers, the journal's units, the agents.
async fn log_choices() -> ApiResult<Json<Value>> {
    let agents = on_ui(|| app::with(|a| a.agents.iter().map(|x| json!({ "id": x.id(), "name": x.name() })).collect::<Vec<_>>())).await?;
    blocking(move || {
        Ok(Json(json!({
            "containers": dsources::docker_containers().unwrap_or_default(),
            "units": dsources::units(true).into_iter().take(500).collect::<Vec<_>>(),
            "userUnits": dsources::units(false).into_iter().take(500).collect::<Vec<_>>(),
            "agents": agents,
        })))
    })
    .await
}
