//! WP6c new pages: API client, Debug, Code (LSP), Quality, DevToys, Redis & MongoDB.
//!
//! These menus exist only in the native app (the Electron pages had none), so the calls are new; each page's module
//! (pages_dev/*.rs) lists its own. They call the desktop app's Rust code: handlers that touch the app's state run it
//! on the app's thread with `super::on_ui`; blocking work (networks, files, databases, processes) runs in
//! `tokio::task::spawn_blocking`. Long jobs (a ping, a scan, a collection run, a lint...) are started here and the
//! page polls `/api/dev/jobs/{id}` for their output.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{ApiError, ApiResult};
use axum::extract::{Path, Query};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

mod apiclient;
mod code;
mod debug;
mod devtoys;
mod nosql;
mod quality;

pub fn routes() -> Router {
    Router::new()
        .route("/api/dev/jobs/{id}", get(job_poll))
        .route("/api/dev/jobs/{id}/stop", post(job_stop))
        .route("/api/dev/dirs", get(dirs))
        .route("/api/dev/term/{key}", get(term_state))
        .route("/api/dev/term/{key}/stop", post(term_stop))
        .route("/ws/dev/term", get(term_ws))
        .merge(devtoys::routes())
        .merge(apiclient::routes())
        .merge(nosql::routes())
        .merge(quality::routes())
        .merge(code::routes())
        .merge(debug::routes())
}

// ---------- jobs: work that takes a while, its output read by polling ----------

/// The most output a job keeps (the start is dropped past it).
const JOB_OUT_MAX: usize = 4 << 20;

struct Job {
    out: String,
    /// bytes dropped from the start of `out` (the page's offsets stay valid)
    dropped: usize,
    done: bool,
    error: Option<String>,
    /// what the job gives at its end (a report, a table...)
    result: Value,
    /// live data the job updates while it runs (progress, counters...)
    progress: Value,
    cancel: Arc<AtomicBool>,
    polled: Instant,
    ended: Option<Instant>,
}

static JOBS: LazyLock<Mutex<HashMap<String, Job>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// What a running job is given: its output and its stop flag.
#[derive(Clone)]
pub struct JobCtx {
    id: String,
    pub cancel: Arc<AtomicBool>,
}

#[allow(dead_code)]
impl JobCtx {
    /// Adds output (the page shows it as it comes).
    pub fn emit(&self, text: &str) {
        if let Some(j) = JOBS.lock().unwrap().get_mut(&self.id) {
            j.out.push_str(text);
            if j.out.len() > JOB_OUT_MAX {
                let mut cut = j.out.len() - JOB_OUT_MAX / 2;
                while !j.out.is_char_boundary(cut) {
                    cut += 1;
                }
                j.out.drain(..cut);
                j.dropped += cut;
            }
        }
    }
    /// Replaces the job's live data.
    pub fn progress(&self, v: Value) {
        if let Some(j) = JOBS.lock().unwrap().get_mut(&self.id) {
            j.progress = v;
        }
    }
    pub fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Forgets jobs ended long ago, and stops the ones no page asks about any more (the page was closed).
fn sweep(jobs: &mut HashMap<String, Job>) {
    let now = Instant::now();
    jobs.retain(|_, j| j.ended.is_none_or(|e| now - e < Duration::from_secs(600)));
    for j in jobs.values() {
        if !j.done && now - j.polled > Duration::from_secs(90) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// Starts `work` on a thread of its own; its answer is the job's result (or error). Gives the job's id.
pub fn start_job(work: impl FnOnce(&JobCtx) -> Result<Value, String> + Send + 'static) -> String {
    let id = crate::views::devtoys::toyscore::gen::uuid_v4();
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let mut jobs = JOBS.lock().unwrap();
        sweep(&mut jobs);
        jobs.insert(id.clone(), Job { out: String::new(), dropped: 0, done: false, error: None, result: Value::Null, progress: Value::Null, cancel: cancel.clone(), polled: Instant::now(), ended: None });
    }
    let ctx = JobCtx { id: id.clone(), cancel };
    std::thread::Builder::new()
        .name("web-job".into())
        .spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&ctx))).unwrap_or_else(|_| Err("The job failed (an error on the server's side).".into()));
            if let Some(j) = JOBS.lock().unwrap().get_mut(&ctx.id) {
                j.done = true;
                j.ended = Some(Instant::now());
                match r {
                    Ok(v) => j.result = v,
                    Err(e) => j.error = Some(e),
                }
            }
        })
        .expect("thread");
    id
}

/// Stops a job (as its Stop button), when it still exists.
pub fn stop_job(id: &str) {
    if let Some(j) = JOBS.lock().unwrap().get(id) {
        j.cancel.store(true, Ordering::Relaxed);
    }
}

/// `GET /api/dev/jobs/{id}?from=N`: the output after byte N, whether it ended, its result or error.
async fn job_poll(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let from: usize = q.get("from").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut jobs = JOBS.lock().unwrap();
    let j = jobs.get_mut(&id).ok_or_else(|| ApiError::not_found("This job is gone (it ended a while ago, or the server restarted)."))?;
    j.polled = Instant::now();
    let start = from.saturating_sub(j.dropped).min(j.out.len());
    let start = (start..=j.out.len()).find(|&i| j.out.is_char_boundary(i)).unwrap_or(j.out.len());
    Ok(Json(json!({
        "out": &j.out[start..], "next": j.dropped + j.out.len(), "done": j.done, "error": j.error,
        "result": j.result, "progress": j.progress, "stopped": j.cancel.load(Ordering::Relaxed),
    })))
}

async fn job_stop(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !JOBS.lock().unwrap().contains_key(&id) {
        return Err(ApiError::not_found("This job is gone."));
    }
    stop_job(&id);
    Ok(Json(json!({ "ok": true })))
}

// ---------- terminals of the pages (updates, act, gh auth login, a debugged program...) ----------

/// One terminal per key ("quality", "debug"...): a program run for a page, shown by `/ws/dev/term?key=`.
struct Term {
    session: Arc<crate::term::Session>,
    title: String,
}

static TERMS: LazyLock<Mutex<HashMap<String, Term>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The user's login shell (as the desktop's Quality terminal uses).
pub fn login_shell() -> String {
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

/// Runs a command of the login shell in `dir` in the terminal `key` (what ran there before is stopped).
pub fn run_in_term(key: &str, title: &str, dir: &str, command: &str, env: Vec<(String, String)>) -> Result<(), String> {
    if !std::path::Path::new(dir).nx_is_dir() {
        return Err("Choose an existing project folder first.".into());
    }
    let banner = format!("\x1b[90m[neximus] {command}  ·  {dir}\x1b[0m\r\n");
    let launch = crate::term::Launch { program: login_shell(), args: vec!["-l".into(), "-c".into(), command.to_string()], cwd: dir.to_string(), env, banner };
    let session = crate::term::Session::spawn(launch, 120, 30)?;
    let old = TERMS.lock().unwrap().insert(key.to_string(), Term { session, title: title.to_string() });
    if let Some(t) = old {
        if t.session.is_live() {
            t.session.stop();
        }
    }
    Ok(())
}

/// Shows an existing session in the terminal `key` (a program the page started another way).
#[allow(dead_code)]
pub fn put_term(key: &str, title: &str, session: Arc<crate::term::Session>) {
    let old = TERMS.lock().unwrap().insert(key.to_string(), Term { session, title: title.to_string() });
    if let Some(t) = old {
        if t.session.is_live() {
            t.session.stop();
        }
    }
}

/// What runs in a terminal: {title, live, exitCode} (null when nothing ran there).
async fn term_state(Path(key): Path<String>) -> Json<Value> {
    let terms = TERMS.lock().unwrap();
    Json(match terms.get(&key) {
        Some(t) => json!({ "title": t.title, "live": t.session.is_live(), "exitCode": *t.session.exit_code.lock() }),
        None => Value::Null,
    })
}

async fn term_stop(Path(key): Path<String>) -> Json<Value> {
    let s = TERMS.lock().unwrap().get(&key).map(|t| t.session.clone());
    if let Some(s) = s {
        s.stop();
    }
    Json(json!({ "ok": true }))
}

/// `/ws/dev/term?id=KEY`: the terminal of a page, with the protocol of every web terminal (super::ws::terminal).
async fn term_ws(ws: axum::extract::WebSocketUpgrade, Query(q): Query<HashMap<String, String>>) -> axum::response::Response {
    let key = q.get("id").or_else(|| q.get("key")).cloned().unwrap_or_default();
    let session = TERMS.lock().unwrap().get(&key).map(|t| t.session.clone());
    ws.on_upgrade(move |socket| super::ws::terminal(socket, session))
}

// ---------- the folder picker of the pages (a project folder of the server) ----------

/// `GET /api/dev/dirs?path=`: the folders in a folder of the server (default: home), to pick a project with.
async fn dirs(Query(q): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let home = crate::store::home().to_string_lossy().into_owned();
    let path = q.get("path").map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).unwrap_or(home.clone());
    blocking(move || {
        let p = std::path::Path::new(&path);
        let rd = crate::os::fs::read_dir(p).map_err(|e| format!("{path}: {e}"))?;
        let mut list: Vec<String> = rd.filter_map(|e| e.ok()).filter(|e| e.file_type().map(|t| t.nx_is_dir()).unwrap_or(false) || e.path().nx_is_dir()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        list.sort_by_key(|n| (n.starts_with('.'), n.to_lowercase()));
        let real = p.canonicalize().map(|x| x.to_string_lossy().into_owned()).unwrap_or(path.clone());
        let parent = std::path::Path::new(&real).parent().map(|x| x.to_string_lossy().into_owned());
        let marks: Vec<&str> = [".git", "Cargo.toml", "package.json", "go.mod", "pyproject.toml", "composer.json"].into_iter().filter(|m| std::path::Path::new(&real).join(m).nx_exists()).collect();
        Ok(Json(json!({ "path": real, "parent": parent, "dirs": list, "home": home, "project": marks })))
    })
    .await
}

// ---------- small helpers of the pages' modules ----------

/// Runs blocking work off the async threads; its error string becomes a 400.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(|_| ApiError(axum::http::StatusCode::INTERNAL_SERVER_ERROR, "The work failed on the server's side.".into()))?.map_err(ApiError::bad)
}

/// A string field of a JSON body ("" when missing; a number or a boolean as its text).
pub fn s(v: &Value, k: &str) -> String {
    match &v[k] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// A file download.
#[allow(dead_code)]
pub fn download(name: &str, mime: &str, body: impl Into<axum::body::Body>) -> axum::response::Response {
    use axum::http::header;
    use axum::response::IntoResponse;
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    ([(header::CONTENT_TYPE, mime.to_string()), (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{safe}\""))], body.into()).into_response()
}
