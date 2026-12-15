//! The file manager and editor beside an agent's CLI, and git in its folder (web/js/agent-files.js, web/js/git.js),
//! as legacy/server/agent-files.js and git.ts answered them: the agent's folder and nothing outside it. Every path
//! comes from the page relative to the folder ("src/app.js"); it is resolved here and refused when it leaves the
//! folder, also through a symlink. Git runs through the desktop app's git code (crate::views::gitmenu::gitkit), as
//! the user the agent runs as.
//!
//! What only makes sense on a desktop (open a file in a program of the machine, show it in the file manager, a
//! desktop terminal, VS Code) has a web answer: a clear message that names what to use instead, or a code-server
//! link for VS Code.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::server::{on_ui, ApiError};
use crate::views::gitmenu::gitkit;
use axum::body::{Body, HttpBody};
use axum::extract::{Path as UrlPath, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::time::{Duration, Instant, UNIX_EPOCH};

mod transfer;
mod zipstream;

pub fn routes() -> Router {
    Router::new()
        .merge(transfer::routes())
        .route("/api/agents/{id}/files/list", get(list))
        .route("/api/agents/{id}/files/read", get(read))
        .route("/api/agents/{id}/files/text", put(write_text))
        .route("/api/agents/{id}/files/create", post(create))
        .route("/api/agents/{id}/files/move", post(move_entry))
        .route("/api/agents/{id}/files/duplicate", post(duplicate))
        .route("/api/agents/{id}/files/delete", post(delete))
        .route("/api/agents/{id}/files/upload", put(upload))
        .route("/api/agents/{id}/paste-image", put(paste_image))
        .route("/api/agents/{id}/files/download", get(download))
        .route("/api/agents/{id}/files/view", get(view))
        .route("/api/agents/{id}/files/find", get(find))
        .route("/api/agents/{id}/files/grep", get(grep))
        .route("/api/agents/{id}/files/watch", get(watch))
        .route("/api/agents/{id}/files/open-with", get(open_with))
        .route("/api/agents/{id}/files/open-system", post(open_system))
        .route("/api/agents/{id}/files/reveal", post(reveal))
        .route("/api/agents/{id}/open-terminal", post(open_terminal))
        .route("/api/agents/{id}/open-vscode", post(open_vscode))
        .route("/api/agents/{id}/open-explorer", post(open_explorer))
        .route("/api/agents/{id}/git", get(git_status))
        .route("/api/agents/{id}/git/diff", get(git_diff))
        .route("/api/agents/{id}/git/commit", post(git_commit))
        .route("/api/agents/{id}/git/push", post(git_push))
        .route("/api/agents/{id}/git/pull", post(git_pull))
        .route("/api/agents/{id}/git/fetch", post(git_fetch))
        .route("/api/agents/{id}/git/init", post(git_init))
}

const TEXT_LIMIT: usize = 5 * 1024 * 1024;
const UPLOAD_LIMIT: u64 = 512 * 1024 * 1024;
const FIND_LIMIT: usize = 30_000;
const GREP_MATCHES: usize = 500;
const GREP_FILE_LIMIT: u64 = 2 * 1024 * 1024;
const LINE_MAX: usize = 300;
const MAX_DIFF: usize = 400 * 1024;
/// Folders that are usually huge: the page does not open them by itself, and the walks skip them.
const HEAVY_DIRS: &[&str] = &[
    "node_modules", ".git", "vendor", "dist", "build", ".next", ".nuxt", "target", ".venv", "venv", "__pycache__", ".cache", ".gradle", ".idea", "bower_components", "coverage", ".turbo", ".svelte-kit",
];

// ---------- errors: as the pages expect them, and "needs sudo" for git run as another user ----------

/// An error answer: `{ error }`, plus `needsSudo: true` when sudo wants the password (web/js/sudo.js apiSudo asks
/// for it and sends the request again).
struct Fail {
    status: StatusCode,
    msg: String,
    sudo: bool,
}

type Res<T> = Result<T, Fail>;

fn fail(status: StatusCode, msg: impl Into<String>) -> Fail {
    Fail { status, msg: msg.into(), sudo: false }
}

fn bad(msg: impl Into<String>) -> Fail {
    fail(StatusCode::BAD_REQUEST, msg)
}

impl From<ApiError> for Fail {
    fn from(e: ApiError) -> Fail {
        fail(e.0, e.1)
    }
}

impl From<gitkit::Fail> for Fail {
    fn from(e: gitkit::Fail) -> Fail {
        match e {
            gitkit::Fail::Sudo(m) => Fail { status: StatusCode::FORBIDDEN, msg: m, sudo: true },
            gitkit::Fail::Msg(m) => bad(m),
        }
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        let body = if self.sudo { json!({ "error": self.msg, "needsSudo": true }) } else { json!({ "error": self.msg }) };
        (self.status, Json(body)).into_response()
    }
}

/// An error of the file system, in the user's words (legacy fsError).
fn fs_error(e: &std::io::Error, what: &str) -> Fail {
    let (status, why) = match e.kind() {
        ErrorKind::PermissionDenied => (StatusCode::FORBIDDEN, "permission denied".to_string()),
        ErrorKind::NotFound => (StatusCode::NOT_FOUND, "not found".to_string()),
        ErrorKind::AlreadyExists => (StatusCode::CONFLICT, "already exists".to_string()),
        _ => (StatusCode::BAD_REQUEST, e.to_string()),
    };
    fail(status, format!("{what}: {why}"))
}

/// Runs blocking work off the async threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tokio::task::spawn_blocking(f).await.unwrap_or_else(|_| Err(fail(StatusCode::INTERNAL_SERVER_ERROR, "The request failed (an error on the server).")))
}

fn no_store(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

// ---------- the agent and its folder ----------

/// The agent's folder and the user it runs as.
async fn agent_of(id: String) -> Res<(String, String)> {
    let r = on_ui(move || super::require_agent(&id).map(|a| (a.folder(), a.run_as()))).await?;
    Ok(r?)
}

/// The agent's real folder (symlinks resolved), or a clear error.
fn real_root(folder: &str) -> Res<PathBuf> {
    crate::os::fs::canonicalize(folder).map_err(|e| match e.kind() {
        ErrorKind::PermissionDenied => fail(StatusCode::FORBIDDEN, format!("Neximus cannot read {folder} (permission denied). The agent's folder may belong to another user.")),
        ErrorKind::NotFound => fail(StatusCode::NOT_FOUND, format!("The agent folder is not there: {folder}")),
        _ => fail(StatusCode::FORBIDDEN, format!("The agent folder is not there: {folder}")),
    })
}

/// A relative path from the page, checked: not absolute, no NUL, no way out with "..". Returns it cleaned, with "/"
/// separators ("" is the folder itself).
fn clean_rel(raw: &str) -> Res<String> {
    if raw.contains('\0') || raw.len() > 4096 {
        return Err(bad("Invalid path."));
    }
    let p = raw.replace('\\', "/");
    if p.starts_with('/') || (p.len() >= 2 && p.as_bytes()[1] == b':' && p.as_bytes()[0].is_ascii_alphabetic()) {
        return Err(bad("Paths are relative to the agent folder."));
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in p.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(fail(StatusCode::FORBIDDEN, "That path is outside the agent folder."));
                }
            }
            x => parts.push(x),
        }
    }
    Ok(parts.join("/"))
}

/// A path resolved in the agent's folder.
struct Resolved {
    abs: PathBuf,
    rel: String,
    /// where it really is (None: not there yet)
    real: Option<PathBuf>,
}

/// `rel` in `root`, refused when it (or what it links to) is outside. `must_exist`: false for a path about to be
/// created, whose folder is then checked instead.
fn resolve_in(root: &Path, rel: &str, must_exist: bool) -> Res<Resolved> {
    let clean = clean_rel(rel)?;
    let abs = if clean.is_empty() { root.to_path_buf() } else { root.join(&clean) };
    match crate::os::fs::canonicalize(&abs) {
        Ok(real) => {
            if !real.starts_with(root) {
                return Err(fail(StatusCode::FORBIDDEN, format!("{clean} is a link to a place outside the agent folder.")));
            }
            Ok(Resolved { abs, rel: clean, real: Some(real) })
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if must_exist {
                return Err(fail(StatusCode::NOT_FOUND, format!("{clean} is not there (any more).")));
            }
            // a new name: its folder must be inside, and the name itself must not be a dangling link out
            let parent = abs.parent().and_then(|p| crate::os::fs::canonicalize(p).ok());
            if !parent.is_some_and(|p| p.starts_with(root)) {
                return Err(fail(StatusCode::FORBIDDEN, "That path is outside the agent folder."));
            }
            if crate::os::fs::symlink_metadata(&abs).is_ok() {
                return Err(fail(StatusCode::FORBIDDEN, format!("{clean} is a link that points outside the agent folder.")));
            }
            Ok(Resolved { abs, rel: clean, real: None })
        }
        Err(e) => {
            let what = if clean.is_empty() { "." } else { clean.as_str() };
            Err(if e.kind() == ErrorKind::PermissionDenied { fail(StatusCode::FORBIDDEN, format!("{what}: permission denied")) } else { bad(format!("{what}: {e}")) })
        }
    }
}

fn name_of(value: &str) -> Res<String> {
    let name = value.trim();
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) || name.len() > 255 {
        return Err(bad("Invalid file name."));
    }
    Ok(name.to_string())
}

fn rel_of(root: &Path, abs: &Path) -> String {
    abs.strip_prefix(root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()
}

fn mtime_ms(m: &crate::os::fs::Metadata) -> Option<f64> {
    m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs_f64() * 1000.0)
}

fn param(q: &HashMap<String, String>, k: &str) -> String {
    q.get(k).cloned().unwrap_or_default()
}

fn s_of(v: &Value, k: &str) -> String {
    v.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn base_name(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// The body as bytes, refused (413) beyond `limit`. Read frame by frame (the default limit of the body extractors,
/// 2 MB, is lower than what the editor saves), so a too big body is not kept whole.
async fn body_bytes(mut body: Body, limit: usize, too_big: &str) -> Res<Vec<u8>> {
    let mut out = Vec::new();
    while let Some(frame) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
        let frame = frame.map_err(|e| bad(format!("The upload broke off: {e}")))?;
        if let Ok(data) = frame.into_data() {
            if out.len() + data.len() > limit {
                return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, too_big));
            }
            out.extend_from_slice(&data);
        }
    }
    Ok(out)
}

// ---------- listing, reading and saving ----------

/// Names in the order of the tree: case-insensitive, numbers by their value ("file2" before "file10").
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    let take = |it: &mut std::iter::Peekable<std::str::Chars>| {
        let mut s = String::new();
        while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
            s.push(c);
            it.next();
        }
        s
    };
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let (n, m) = (take(&mut x), take(&mut y));
                let (n2, m2) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n2.len().cmp(&m2.len()).then_with(|| n2.cmp(m2));
                if o.is_ne() {
                    return o;
                }
            }
            (Some(c), Some(d)) => {
                let o = c.to_lowercase().cmp(d.to_lowercase());
                if o.is_ne() {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

async fn list(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let rel = param(&q, "path");
    let v = blocking(move || {
        let root = real_root(&folder)?;
        let t = resolve_in(&root, &rel, true)?;
        let what = if t.rel.is_empty() { "The agent folder" } else { t.rel.as_str() };
        let rd = crate::os::fs::read_dir(&t.abs).map_err(|e| fs_error(&e, what))?;
        let mut entries: Vec<(bool, String, Value)> = Vec::new();
        for d in rd.flatten() {
            let name = d.file_name().to_string_lossy().into_owned();
            let full = t.abs.join(&name);
            let link = d.file_type().map(|f| f.is_symlink()).unwrap_or(false);
            let st = crate::os::fs::metadata(&full).ok();
            let outside = link && crate::os::fs::canonicalize(&full).map(|r| !r.starts_with(&root)).unwrap_or(false);
            let dir = st.as_ref().map(|m| m.nx_is_dir()).unwrap_or_else(|| d.file_type().map(|f| f.nx_is_dir()).unwrap_or(false));
            let size = if dir { Value::Null } else { st.as_ref().map(|m| json!(m.len())).unwrap_or(Value::Null) };
            let mtime = st.as_ref().and_then(mtime_ms).map(|t| json!(t)).unwrap_or(Value::Null);
            let heavy = dir && HEAVY_DIRS.contains(&name.as_str());
            entries.push((dir, name.clone(), json!({ "name": name, "dir": dir, "link": link, "outside": outside, "size": size, "mtime": mtime, "heavy": heavy })));
        }
        entries.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| natural_cmp(&a.1, &b.1)));
        Ok(json!({ "root": root.to_string_lossy(), "path": t.rel, "entries": entries.into_iter().map(|e| e.2).collect::<Vec<_>>() }))
    })
    .await?;
    Ok(no_store(v))
}

/// A file's bytes as text for the editor: only UTF-8 text that saving gives back byte for byte (legacy decodeText).
fn decode_text(data: Vec<u8>, name: &str) -> Res<String> {
    if data.len() > TEXT_LIMIT {
        return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, format!("{name} is too big to edit here (limit 5 MB). Download it instead.")));
    }
    if data.contains(&0) {
        return Err(fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, format!("{name} looks like a binary file. Download it instead.")));
    }
    String::from_utf8(data).map_err(|_| fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, format!("{name} is not UTF-8 text, so saving it here could damage it. Download it instead.")))
}

async fn read(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let rel = param(&q, "path");
    let v = blocking(move || {
        let root = real_root(&folder)?;
        let t = resolve_in(&root, &rel, true)?;
        let st = crate::os::fs::metadata(&t.abs).map_err(|e| fs_error(&e, &t.rel))?;
        if st.nx_is_dir() {
            return Err(bad(format!("{} is a folder.", t.rel)));
        }
        if st.len() > TEXT_LIMIT as u64 {
            return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, format!("{} is too big to edit here (limit 5 MB). Download it instead.", base_name(&t.abs))));
        }
        let data = crate::os::fs::read(&t.abs).map_err(|e| fs_error(&e, &t.rel))?;
        let size = data.len();
        let content = decode_text(data, &base_name(&t.abs))?;
        Ok(json!({ "path": t.rel, "content": content, "size": size, "mtime": mtime_ms(&st) }))
    })
    .await?;
    Ok(no_store(v))
}

/// Saves the editor's text: written into the file itself, so it keeps its owner, mode and links.
async fn write_text(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>, body: Body) -> Res<Json<Value>> {
    let (folder, _) = agent_of(id).await?;
    let data = body_bytes(body, TEXT_LIMIT, "The text is too big to save here (limit 5 MB).").await?;
    let rel = param(&q, "path");
    blocking(move || {
        let root = real_root(&folder)?;
        let t = resolve_in(&root, &rel, true)?;
        if crate::os::fs::metadata(&t.abs).is_ok_and(|m| m.nx_is_dir()) {
            return Err(bad(format!("{} is a folder.", t.rel)));
        }
        crate::os::fs::write(&t.abs, &data).map_err(|e| fs_error(&e, &t.rel))?;
        let mtime = crate::os::fs::metadata(&t.abs).ok().as_ref().and_then(mtime_ms);
        Ok(Json(json!({ "path": t.rel, "mtime": mtime })))
    })
    .await
}

async fn create(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let v = blocking(move || {
        let root = real_root(&folder)?;
        let parent = resolve_in(&root, &s_of(&b, "dir"), true)?;
        let name = name_of(&s_of(&b, "name"))?;
        let joined = if parent.rel.is_empty() { name } else { format!("{}/{name}", parent.rel) };
        let t = resolve_in(&root, &joined, false)?;
        if t.real.is_some() {
            return Err(fail(StatusCode::CONFLICT, format!("{} already exists.", t.rel)));
        }
        let r = if s_of(&b, "kind") == "folder" { crate::os::fs::create_dir(&t.abs) } else { crate::os::fs::OpenOptions::new().write(true).create_new(true).open(&t.abs).map(|_| ()) };
        r.map_err(|e| fs_error(&e, &t.rel))?;
        Ok(json!({ "path": t.rel }))
    })
    .await?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

/// Rename in place, or move into another folder of the agent.
async fn move_entry(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Json<Value>> {
    let (folder, _) = agent_of(id).await?;
    blocking(move || {
        let root = real_root(&folder)?;
        let from = resolve_in(&root, &s_of(&b, "from"), true)?;
        if from.rel.is_empty() {
            return Err(bad("The agent folder itself cannot be moved."));
        }
        let to = resolve_in(&root, &s_of(&b, "to"), false)?;
        if to.real.is_some() {
            return Err(fail(StatusCode::CONFLICT, format!("{} already exists.", to.rel)));
        }
        if to.rel == from.rel || to.rel.starts_with(&format!("{}/", from.rel)) {
            return Err(bad("A folder cannot be moved into itself."));
        }
        name_of(&base_name(&to.abs))?;
        crate::os::fs::rename(&from.abs, &to.abs).map_err(|e| fs_error(&e, &from.rel))?;
        Ok(Json(json!({ "path": to.rel })))
    })
    .await
}

/// Copies a file or a folder (links copied as links).
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = crate::os::fs::symlink_metadata(from)?;
    if meta.file_type().is_symlink() {
        crate::os::posix::fs::symlink(crate::os::fs::read_link(from)?, to)
    } else if meta.nx_is_dir() {
        crate::os::fs::create_dir(to)?;
        for e in crate::os::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        if crate::os::fs::symlink_metadata(to).is_ok() {
            return Err(std::io::Error::from(ErrorKind::AlreadyExists));
        }
        crate::os::fs::copy(from, to).map(|_| ())
    }
}

async fn duplicate(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let v = blocking(move || {
        let root = real_root(&folder)?;
        let src = resolve_in(&root, &s_of(&b, "path"), true)?;
        if src.rel.is_empty() {
            return Err(bad("The agent folder itself cannot be duplicated."));
        }
        let dir = src.abs.parent().unwrap_or(&root).to_path_buf();
        let name = base_name(&src.abs);
        let is_dir = crate::os::fs::metadata(&src.abs).is_ok_and(|m| m.nx_is_dir());
        // "a.txt" -> "a copy.txt", "a copy 2.txt"...; a folder keeps its whole name
        let (stem, ext) = match name.rfind('.') {
            Some(i) if !is_dir && i > 0 => (name[..i].to_string(), name[i..].to_string()),
            _ => (name.clone(), String::new()),
        };
        let target = (1..1000)
            .map(|i| dir.join(format!("{stem} copy{}{ext}", if i > 1 { format!(" {i}") } else { String::new() })))
            .find(|c| crate::os::fs::symlink_metadata(c).is_err())
            .ok_or_else(|| fail(StatusCode::CONFLICT, "Too many copies already."))?;
        copy_tree(&src.abs, &target).map_err(|e| fs_error(&e, &src.rel))?;
        Ok(json!({ "path": rel_of(&root, &target) }))
    })
    .await?;
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

/// To the Trash.
async fn delete(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Json<Value>> {
    let (folder, _) = agent_of(id).await?;
    blocking(move || {
        let root = real_root(&folder)?;
        let list: Vec<String> = b["paths"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
        if list.is_empty() {
            return Err(bad("Nothing to delete."));
        }
        let mut targets = Vec::new();
        for r in &list {
            let t = resolve_in(&root, r, true)?;
            if t.rel.is_empty() {
                return Err(bad("The agent folder itself cannot be deleted here."));
            }
            targets.push(t.abs.to_string_lossy().into_owned());
        }
        crate::remote::local::trash(&targets).map_err(bad)?;
        Ok(Json(json!({ "deleted": targets.len() })))
    })
    .await
}

/// The request body (the raw file) into a new file, or over an existing one with ?overwrite=1. Written to a
/// temporary name next to it first, so a broken upload leaves nothing half written.
/// Makes the missing folders above `rel` (a folder uploaded from the phone), one level at a time, each checked to
/// stay inside the agent folder.
fn make_parents(root: &Path, rel: &str) -> Res<()> {
    let clean = clean_rel(rel)?;
    let parts: Vec<&str> = clean.split('/').collect();
    let mut at = String::new();
    for p in &parts[..parts.len().saturating_sub(1)] {
        at = if at.is_empty() { p.to_string() } else { format!("{at}/{p}") };
        let t = resolve_in(root, &at, false)?;
        match &t.real {
            Some(real) if crate::os::fs::metadata(real).is_ok_and(|m| m.nx_is_dir()) => {}
            Some(_) => return Err(fail(StatusCode::CONFLICT, format!("{} is a file, not a folder.", t.rel))),
            None => {
                name_of(&base_name(&t.abs))?;
                match crate::os::fs::create_dir(&t.abs) {
                    Ok(()) => {}
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(fs_error(&e, &t.rel)),
                }
            }
        }
    }
    Ok(())
}

async fn upload(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>, mut body: Body) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let rel = param(&q, "path");
    let overwrite = param(&q, "overwrite") == "1";
    let parents = param(&q, "parents") == "1";
    let (target, tmp) = blocking(move || {
        let root = real_root(&folder)?;
        if parents {
            make_parents(&root, &rel)?;
        }
        let t = resolve_in(&root, &rel, false)?;
        name_of(&base_name(&t.abs))?;
        if t.real.is_some() {
            if !overwrite {
                return Err(fail(StatusCode::CONFLICT, format!("{} already exists.", t.rel)));
            }
            if crate::os::fs::metadata(&t.abs).is_ok_and(|m| m.nx_is_dir()) {
                return Err(fail(StatusCode::CONFLICT, format!("{} is a folder.", t.rel)));
            }
        }
        let tmp = PathBuf::from(format!("{}.neximus-upload-{}-{}", t.abs.to_string_lossy(), std::process::id(), &crate::agents::uuid()[..8]));
        Ok((t, tmp))
    })
    .await?;
    let rel = target.rel.clone();
    let result: Res<u64> = async {
        use tokio::io::AsyncWriteExt;
        let mut out = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&tmp).await.map_err(|e| fs_error(&e, &rel))?;
        let mut size: u64 = 0;
        while let Some(frame) = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await {
            let frame = frame.map_err(|e| bad(format!("The upload broke off: {e}")))?;
            if let Ok(data) = frame.into_data() {
                size += data.len() as u64;
                if size > UPLOAD_LIMIT {
                    return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, format!("Uploads are limited to {} MB.", UPLOAD_LIMIT / 1024 / 1024)));
                }
                out.write_all(&data).await.map_err(|e| fs_error(&e, &rel))?;
            }
        }
        out.flush().await.map_err(|e| fs_error(&e, &rel))?;
        drop(out);
        tokio::fs::rename(&tmp, &target.abs).await.map_err(|e| fs_error(&e, &rel))?;
        Ok(size)
    }
    .await;
    match result {
        Ok(size) => Ok((StatusCode::CREATED, Json(json!({ "path": target.rel, "size": size }))).into_response()),
        Err(e) => {
            let _ = tokio::fs::remove_file(&tmp).await;
            Err(e)
        }
    }
}

/// The largest image a phone pastes into a CLI.
const PASTE_LIMIT: usize = 30 * 1024 * 1024;
/// Pasted images older than this are removed (at the next paste).
const PASTE_KEEP: Duration = Duration::from_secs(7 * 24 * 3600);

/// The folder of images pasted into CLIs: the server's cache, outside every project (`$XDG_CACHE_HOME/neximus/pasted`).
fn paste_root() -> PathBuf {
    let cache = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| crate::store::home().join(".cache"));
    cache.join("neximus").join("pasted")
}

/// The extension of an image by its first bytes (PNG, JPEG, GIF, WebP, BMP), or None.
fn image_kind(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("png")
    } else if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("gif")
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("webp")
    } else if b.starts_with(b"BM") && b.len() > 26 {
        Some("bmp")
    } else {
        None
    }
}

/// Removes the pasted images older than [PASTE_KEEP] (and the folders they leave empty).
fn prune_pasted(root: &Path) {
    let Ok(dirs) = std::fs::read_dir(root) else { return };
    for d in dirs.flatten() {
        let dir = d.path();
        if let Ok(files) = std::fs::read_dir(&dir) {
            for f in files.flatten() {
                let old = f.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).is_some_and(|age| age > PASTE_KEEP);
                if old {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        }
        let _ = std::fs::remove_dir(&dir); // (only when empty)
    }
}

/// An image from the phone (clipboard, gallery, camera, keyboard) for an agent's CLI, which reads images only from
/// files: saved in the server's cache (not in the project; removed after 7 days), its absolute path answered for the
/// app to paste into the CLI. An agent that runs as another user cannot read this user's cache: its image goes in
/// its folder instead (`.neximus-images/`, which Git ignores).
async fn paste_image(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>, body: Body) -> Res<Json<Value>> {
    let (folder, run_as) = agent_of(id.clone()).await?;
    // (the app's `ext` is only a hint: the name gets the format the bytes are in, as the CLIs read an image by its
    // extension: a JPEG named .png is refused. A phone's picker may turn a PNG into a JPEG.)
    let hint = param(&q, "ext").to_ascii_lowercase();
    let data = axum::body::to_bytes(body, PASTE_LIMIT)
        .await
        .map_err(|_| fail(StatusCode::PAYLOAD_TOO_LARGE, format!("Images up to {} MB can be pasted.", PASTE_LIMIT / 1024 / 1024)))?;
    if data.is_empty() {
        return Err(bad("The image is empty."));
    }
    let Some(ext) = image_kind(&data) else {
        let what = if hint.is_empty() { String::new() } else { format!(" (.{hint})") };
        return Err(bad(format!("This is not a PNG, JPEG, GIF, WebP or BMP image{what}.")));
    };
    blocking(move || {
        let me = crate::views::tools::tools_core::ports::user_name(unsafe { libc::getuid() });
        let own = run_as.is_empty() || run_as == me;
        // (image-2026-12-01T10-20-30-ab12cd.png: sorted by time, never the same name)
        let stamp: String = crate::agents::chrono_now().chars().take(19).map(|c| if c == ':' { '-' } else { c }).collect();
        let name = format!("image-{stamp}-{}.{ext}", &crate::agents::uuid()[..6]);
        let path = if own {
            let root = paste_root();
            prune_pasted(&root);
            let safe_id: String = id.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
            let dir = root.join(safe_id);
            std::fs::create_dir_all(&dir).map_err(|e| fs_error(&e, "the cache folder"))?;
            #[cfg(unix)]
            {
                use crate::os::posix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700));
            }
            dir.join(&name)
        } else {
            let root = real_root(&folder)?;
            let dir = root.join(".neximus-images");
            if !dir.is_dir() {
                std::fs::create_dir(&dir).map_err(|e| fs_error(&e, ".neximus-images"))?;
                // (a folder that ignores itself: never in a commit)
                let _ = std::fs::write(dir.join(".gitignore"), "*\n");
            }
            dir.join(&name)
        };
        std::fs::write(&path, &data).map_err(|e| fs_error(&e, &name))?;
        Ok(Json(json!({ "path": path.to_string_lossy(), "size": data.len(), "inProject": !own })))
    })
    .await
}

/// A file of the agent, streamed (not read into memory whole).
async fn file_body(abs: &Path) -> Res<Body> {
    let file = tokio::fs::File::open(abs).await.map_err(|e| fs_error(&e, &base_name(abs)))?;
    Ok(Body::from_stream(tokio_util::codec::FramedRead::new(file, tokio_util::codec::BytesCodec::new())))
}

/// `attachment; filename="..."; filename*=UTF-8''...` for any name (legacy res.download).
fn disposition(kind: &str, name: &str) -> String {
    let ascii: String = name.chars().map(|c| if (' '..='~').contains(&c) && c != '"' && c != '\\' { c } else { '_' }).collect();
    let encoded: String = name.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    format!("{kind}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// The file the page asks for, as (absolute path, name, size); a folder is refused.
async fn a_file(id: String, rel: String) -> Res<(PathBuf, String, u64)> {
    let (folder, _) = agent_of(id).await?;
    blocking(move || {
        let root = real_root(&folder)?;
        let t = resolve_in(&root, &rel, true)?;
        let st = crate::os::fs::metadata(&t.abs).map_err(|e| fs_error(&e, &t.rel))?;
        if st.nx_is_dir() {
            return Err(bad(format!("{} is a folder: download a file.", t.rel)));
        }
        let name = base_name(&t.abs);
        Ok((t.abs, name, st.len()))
    })
    .await
}

/// A file's version for `If-Range`: its size and modification time (a download goes on only from the same file).
fn etag_of(abs: &Path, size: u64) -> String {
    let mtime = crate::os::fs::metadata(abs).ok().and_then(|m| m.modified().ok()).and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
    format!("\"{size:x}-{mtime:x}\"")
}

/// Where a download goes on from: `Range: bytes=N-` (or `N-M`, served to the end anyway) when `If-Range` names
/// this version (or is absent) and N is inside the file. One range only; anything else gets the whole file.
fn resume_from(headers: &HeaderMap, size: u64, etag: &str) -> Option<u64> {
    let range = headers.get(header::RANGE)?.to_str().ok()?.trim();
    if let Some(v) = headers.get(header::IF_RANGE) {
        if v.to_str().ok()?.trim() != etag {
            return None;
        }
    }
    let spec = range.strip_prefix("bytes=")?;
    if spec.contains(',') {
        return None;
    }
    let start: u64 = spec.split_once('-')?.0.trim().parse().ok()?;
    (start > 0 && start < size).then_some(start)
}

/// A file of the agent folder as an attachment. It can be resumed: `Accept-Ranges`, an `ETag`, and a 206 from the
/// byte a broken download got to (the phone app's Downloads).
async fn download(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>, headers: HeaderMap) -> Res<Response> {
    let (abs, name, size) = a_file(id, param(&q, "path")).await?;
    let etag = etag_of(&abs, size);
    let from = resume_from(&headers, size, &etag);
    let mut file = tokio::fs::File::open(&abs).await.map_err(|e| fs_error(&e, &base_name(&abs)))?;
    if let Some(n) = from {
        use tokio::io::AsyncSeekExt;
        file.seek(std::io::SeekFrom::Start(n)).await.map_err(|e| fs_error(&e, &base_name(&abs)))?;
    }
    let body = Body::from_stream(tokio_util::codec::FramedRead::new(file, tokio_util::codec::BytesCodec::new()));
    let mut resp = (
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_DISPOSITION, disposition("attachment", &name)),
            (header::CONTENT_LENGTH, (size - from.unwrap_or(0)).to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
            (header::ACCEPT_RANGES, "bytes".to_string()),
            (header::ETAG, etag),
        ],
        body,
    )
        .into_response();
    if let Some(n) = from {
        *resp.status_mut() = StatusCode::PARTIAL_CONTENT;
        resp.headers_mut().insert(header::CONTENT_RANGE, format!("bytes {n}-{}/{size}", size - 1).parse().expect("a header value"));
    }
    Ok(resp)
}

/// What the Workspace shows besides text: images and PDFs, by extension.
fn view_type(rel: &str) -> Option<&'static str> {
    let ext = rel.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

/// An image or a PDF of the agent folder, shown in the page; nothing else is served this way. An SVG opened on its
/// own (not through <img>) still runs no script.
async fn view(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let rel = param(&q, "path");
    let Some(mime) = view_type(&rel) else {
        return Err(fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, format!("{rel} is not an image or a PDF.")));
    };
    let (abs, _, size) = a_file(id, rel).await?;
    let body = file_body(&abs).await?;
    let mut resp = (
        [
            (header::CONTENT_TYPE, mime.to_string()),
            (header::CONTENT_DISPOSITION, "inline".to_string()),
            (header::CONTENT_LENGTH, size.to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        body,
    )
        .into_response();
    if mime == "image/svg+xml" {
        resp.headers_mut().insert(header::CONTENT_SECURITY_POLICY, header::HeaderValue::from_static("default-src 'none'; style-src 'unsafe-inline'; img-src data:; sandbox"));
    }
    Ok(resp)
}

// ---------- the finder (Ctrl+P) and the text search ----------

/// A program run in `cwd` with plain English messages; (exit code, stdout, stderr).
fn run_cmd(program: &str, args: &[&str], cwd: &Path) -> (i32, String, String) {
    let mut cmd = crate::os::process::Command::new(program);
    cmd.args(args).current_dir(cwd).env("LC_ALL", "C").env("GIT_OPTIONAL_LOCKS", "0").envs(crate::agents::git_trust_env()).stdin(crate::os::process::Stdio::null());
    match cmd.output() {
        Ok(o) => (o.status.code().unwrap_or(1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned()),
        Err(e) => (127, String::new(), e.to_string()),
    }
}

/// The files git knows plus the untracked ones it does not ignore; None outside a repository.
fn git_files(root: &Path) -> Option<Vec<String>> {
    let git = gitkit::find_git()?;
    let (code, out, _) = run_cmd(&git, &["ls-files", "-z", "--cached", "--others", "--exclude-standard", "--deduplicate"], root);
    (code == 0).then(|| out.split('\0').filter(|s| !s.is_empty()).map(String::from).collect())
}

/// Walks the folder (skipping .git and the heavy folders), honouring .gitignore files (the `ignore` crate the app
/// already uses). Calls `visit` for each file; false from it stops the walk. Returns true when cut off.
fn walk_files(root: &Path, limit: usize, mut visit: impl FnMut(&str) -> bool) -> bool {
    let walker = ignore::WalkBuilder::new(root)
        .hidden(false)
        .git_ignore(true)
        .git_global(false)
        .git_exclude(false)
        .require_git(false)
        .parents(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            let dir = e.file_type().is_some_and(|t| t.nx_is_dir());
            !(dir && e.depth() > 0 && (name == ".git" || HEAVY_DIRS.contains(&name.as_ref())))
        })
        .build();
    let mut count = 0;
    for e in walker.flatten() {
        if !e.file_type().is_some_and(|t| t.nx_is_file() || t.is_symlink()) {
            continue;
        }
        count += 1;
        if count > limit {
            return true;
        }
        if !visit(&rel_of(root, e.path())) {
            return true;
        }
    }
    false
}

/// How well `query` matches `file` (a relative path): None when its letters are not all there in order. Matches in
/// the file name, at the start of a word and in a row count more; shorter paths win ties (legacy fuzzyScore).
fn fuzzy_score(query: &str, file: &str) -> Option<(f64, Vec<usize>)> {
    let q: Vec<char> = query.to_lowercase().chars().filter(|c| !c.is_whitespace()).collect();
    if q.is_empty() {
        return Some((0.0, vec![]));
    }
    let orig: Vec<char> = file.chars().collect();
    let f: Vec<char> = orig.iter().map(|c| c.to_lowercase().next().unwrap_or(*c)).collect();
    let name_start = orig.iter().rposition(|c| *c == '/').map(|i| i + 1).unwrap_or(0);
    let index_of = |ch: char, from: usize| (from..f.len()).find(|&i| f[i] == ch);
    let fits = |rest: &[char], from: usize| {
        let mut i = from;
        for ch in rest {
            match index_of(*ch, i) {
                Some(at) => i = at + 1,
                None => return false,
            }
        }
        true
    };
    let (mut hits, mut score, mut fi, mut prev) = (Vec::new(), 0.0, 0usize, -2i64);
    for (k, ch) in q.iter().enumerate() {
        // the next occurrence in the file name when the rest of the query still fits
        let mut at = index_of(*ch, fi.max(name_start));
        if at.is_none_or(|a| !fits(&q[k + 1..], a + 1)) {
            at = index_of(*ch, fi);
        }
        let at = at?;
        let mut s = 1.0;
        if at as i64 == prev + 1 {
            s += 5.0;
        }
        if at == 0 || "/_-. ".contains(orig[at - 1]) || (orig[at] != f[at] && orig[at - 1] == f[at - 1]) {
            s += 4.0;
        }
        if at >= name_start {
            s += 2.0;
        }
        score += s;
        // (the page marks these characters; it counts in UTF-16 units like legacy, the same for most names)
        hits.push(at);
        prev = at as i64;
        fi = at + 1;
    }
    if f[name_start..].starts_with(&q) {
        score += 10.0;
    }
    score -= orig.len() as f64 * 0.05;
    Some((score, hits))
}

async fn find(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let query = param(&q, "q");
    let v = blocking(move || {
        let root = real_root(&folder)?;
        let (mut files, mut cut) = match git_files(&root) {
            Some(f) => (f, false),
            None => {
                let mut f = Vec::new();
                let cut = walk_files(&root, FIND_LIMIT, |r| {
                    f.push(r.to_string());
                    true
                });
                (f, cut)
            }
        };
        if files.len() > FIND_LIMIT {
            files.truncate(FIND_LIMIT);
            cut = true;
        }
        let mut out: Vec<(f64, &String, Vec<usize>)> = files.iter().filter_map(|f| fuzzy_score(&query, f).map(|(s, h)| (s, f, h))).collect();
        out.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal).then(a.1.len().cmp(&b.1.len())).then(a.1.cmp(b.1)));
        out.truncate(60);
        let results: Vec<Value> = out.into_iter().map(|(score, path, hits)| json!({ "path": path, "score": score, "hits": hits })).collect();
        Ok(json!({ "results": results, "total": files.len(), "cut": cut }))
    })
    .await?;
    Ok(no_store(v))
}

fn short_line(text: &str) -> String {
    if text.chars().count() > LINE_MAX {
        format!("{}…", text.chars().take(LINE_MAX).collect::<String>())
    } else {
        text.to_string()
    }
}

/// "path<NUL>line<NUL>text" (git grep -z) or "path<NUL>line:text" (rg --null) lines.
fn parse_grep(out: &str, map_path: impl Fn(&str) -> String) -> (Vec<Value>, bool) {
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mut matches = Vec::new();
    for line in out.split('\n') {
        let Some((file, rest)) = line.split_once('\0') else { continue };
        let (n, text) = match rest.split_once('\0') {
            Some((n, t)) if digits(n) => (n, t),
            _ => match rest.split_once(':') {
                Some((n, t)) if digits(n) => (n, t),
                _ => continue,
            },
        };
        if matches.len() >= GREP_MATCHES {
            return (matches, true);
        }
        matches.push(json!({ "path": map_path(file), "line": n.parse::<u64>().unwrap_or(0), "text": short_line(text) }));
    }
    (matches, false)
}

/// Text search: git grep in a repository, else ripgrep, else a walk here. All three skip what .gitignore ignores.
async fn grep(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let query = param(&q, "q");
    let case = param(&q, "case") == "1";
    let regex = param(&q, "regex") == "1";
    let v = blocking(move || {
        let root = real_root(&folder)?;
        if query.trim().is_empty() {
            return Ok(json!({ "matches": [], "engine": "", "cut": false }));
        }
        if query.len() > 500 {
            return Err(bad("The search text is too long."));
        }
        let re = if regex {
            Some(regex::RegexBuilder::new(&query).case_insensitive(!case).build().map_err(|e| bad(format!("Not a valid regular expression: {e}")))?)
        } else {
            None
        };
        if let Some(git) = gitkit::find_git() {
            if run_cmd(&git, &["rev-parse", "--is-inside-work-tree"], &root).1.trim() == "true" {
                let mut args: Vec<&str> = vec!["grep", "-n", "-I", "--no-color", "--untracked", "--full-name", "-z"];
                if !case {
                    args.push("-i");
                }
                args.push(if regex { "-P" } else { "-F" });
                args.extend(["-e", query.as_str(), "--", "."]);
                let mut res = run_cmd(&git, &args, &root);
                // -P needs PCRE compiled in; -E is close enough without it
                if regex && res.0 > 1 && (res.2.contains("PCRE") || res.2.to_lowercase().contains("perl")) {
                    let args2: Vec<&str> = args.iter().map(|a| if *a == "-P" { "-E" } else { a }).collect();
                    res = run_cmd(&git, &args2, &root);
                }
                if res.0 <= 1 {
                    // --full-name paths are relative to the repository's top, which may be above the agent folder
                    let top = run_cmd(&git, &["rev-parse", "--show-toplevel"], &root).1.trim().to_string();
                    let top = if top.is_empty() { root.clone() } else { crate::os::fs::canonicalize(&top).unwrap_or_else(|_| PathBuf::from(top)) };
                    let (matches, cut) = parse_grep(&res.1, |p| match top.join(p).strip_prefix(&root) {
                        Ok(r) => r.to_string_lossy().into_owned(),
                        Err(_) => p.to_string(),
                    });
                    return Ok(json!({ "engine": "git grep", "matches": matches, "cut": cut }));
                }
            }
        }
        if let Some(rg) = crate::agents::which("rg") {
            let mut args: Vec<&str> = vec!["-n", "--no-heading", "--color", "never", "--null", "-M", "400", if case { "-s" } else { "-i" }];
            if !regex {
                args.push("-F");
            }
            args.extend(["-e", query.as_str(), "."]);
            let res = run_cmd(&rg, &args, &root);
            if res.0 <= 1 {
                let (matches, cut) = parse_grep(&res.1, |p| p.trim_start_matches("./").to_string());
                return Ok(json!({ "engine": "ripgrep", "matches": matches, "cut": cut }));
            }
        }
        // built in: text files up to 2 MB
        let re = match re {
            Some(r) => r,
            None => regex::RegexBuilder::new(&regex::escape(&query)).case_insensitive(!case).build().map_err(|e| bad(e.to_string()))?,
        };
        let mut matches = Vec::new();
        let mut cut = false;
        walk_files(&root, FIND_LIMIT, |rel| {
            let abs = root.join(rel);
            if !crate::os::fs::metadata(&abs).is_ok_and(|m| m.nx_is_file() && m.len() <= GREP_FILE_LIMIT) {
                return true;
            }
            let Ok(data) = crate::os::fs::read(&abs) else { return true };
            if data[..data.len().min(8000)].contains(&0) {
                return true;
            }
            for (i, line) in String::from_utf8_lossy(&data).lines().enumerate() {
                if !re.is_match(line) {
                    continue;
                }
                if matches.len() >= GREP_MATCHES {
                    cut = true;
                    return false;
                }
                matches.push(json!({ "path": rel, "line": i + 1, "text": short_line(line) }));
            }
            true
        });
        Ok(json!({ "engine": "built-in", "matches": matches, "cut": cut }))
    })
    .await?;
    Ok(no_store(v))
}

// ---------- what changes in the folder, as server-sent events ----------

/// The folders watched at most (inotify watches are a limited resource of the user); beyond, the page polls.
const MAX_WATCHES: usize = 4000;

/// inotify on the agent's folder: every folder but the inside of the heavy ones (their top is watched, so a new or
/// removed entry there still shows), and the top of .git (HEAD, index: "git status may have changed").
struct Watcher {
    fd: crate::os::posix::fd::RawFd,
    dirs: HashMap<i32, String>,
}

/// (no inotify on Windows: the page polls; ReadDirectoryChangesW would be the watcher there)
#[cfg(windows)]
impl Watcher {
    fn new() -> Option<Watcher> {
        None
    }
    fn add(&mut self, _root: &Path, _rel: &str) -> Result<(), ()> {
        Err(())
    }
    fn read(&mut self, _root: &Path) -> Result<Vec<String>, ()> {
        Err(())
    }
}

#[cfg(unix)]
impl Watcher {
    fn new() -> Option<Watcher> {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        (fd >= 0).then(|| Watcher { fd, dirs: HashMap::new() })
    }

    /// Watches `rel` (and, unless it is a heavy folder or .git, the folders in it). Err: too many folders, or the
    /// system's limit of watches is reached.
    fn add(&mut self, root: &Path, rel: &str) -> Result<(), ()> {
        use crate::os::posix::ffi::OsStrExt;
        const MASK: u32 = libc::IN_CREATE | libc::IN_DELETE | libc::IN_MODIFY | libc::IN_CLOSE_WRITE | libc::IN_MOVED_FROM | libc::IN_MOVED_TO | libc::IN_ATTRIB | libc::IN_ONLYDIR;
        if self.dirs.len() >= MAX_WATCHES {
            return Err(());
        }
        let abs = if rel.is_empty() { root.to_path_buf() } else { root.join(rel) };
        let Ok(c) = std::ffi::CString::new(abs.as_os_str().as_bytes()) else { return Ok(()) };
        let wd = unsafe { libc::inotify_add_watch(self.fd, c.as_ptr(), MASK) };
        if wd < 0 {
            return match std::io::Error::last_os_error().raw_os_error() {
                Some(libc::ENOENT) | Some(libc::ENOTDIR) | Some(libc::EACCES) => Ok(()),
                _ => Err(()),
            };
        }
        self.dirs.insert(wd, rel.to_string());
        let name = rel.rsplit('/').next().unwrap_or("");
        if !rel.is_empty() && HEAVY_DIRS.contains(&name) {
            return Ok(());
        }
        let Ok(rd) = crate::os::fs::read_dir(&abs) else { return Ok(()) };
        for e in rd.flatten() {
            // (not through links: they may lead out of the folder, or round in a circle)
            if e.file_type().is_ok_and(|t| t.nx_is_dir()) {
                let child = e.file_name().to_string_lossy().into_owned();
                self.add(root, &if rel.is_empty() { child } else { format!("{rel}/{child}") })?;
            }
        }
        Ok(())
    }

    /// The relative paths reported since the last call; folders made meanwhile are watched from now on. Err: the
    /// watching cannot go on.
    fn read(&mut self, root: &Path) -> Result<Vec<String>, ()> {
        let mut buf = vec![0u8; 64 * 1024];
        let head = std::mem::size_of::<libc::inotify_event>();
        let mut out = Vec::new();
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n <= 0 {
                break;
            }
            let mut i = 0usize;
            while i + head <= n as usize {
                let ev: libc::inotify_event = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(i) as *const libc::inotify_event) };
                let name_bytes = &buf[i + head..(i + head + ev.len as usize).min(n as usize)];
                let name = String::from_utf8_lossy(name_bytes.split(|b| *b == 0).next().unwrap_or(&[])).into_owned();
                i += head + ev.len as usize;
                if ev.mask & libc::IN_Q_OVERFLOW != 0 {
                    // too much at once: the page reloads what it shows
                    out.push(".".into());
                    continue;
                }
                let Some(dir) = self.dirs.get(&ev.wd).cloned() else { continue };
                if ev.mask & libc::IN_IGNORED != 0 {
                    self.dirs.remove(&ev.wd);
                    continue;
                }
                let rel = match (dir.is_empty(), name.is_empty()) {
                    (_, true) => dir.clone(),
                    (true, false) => name,
                    (false, false) => format!("{dir}/{name}"),
                };
                // a new folder (made or moved in) is watched from now on, unless it is inside .git or a heavy one
                let inside_skipped = dir == ".git" || dir.rsplit('/').next().is_some_and(|n| !dir.is_empty() && HEAVY_DIRS.contains(&n));
                if ev.mask & libc::IN_ISDIR != 0 && ev.mask & (libc::IN_CREATE | libc::IN_MOVED_TO) != 0 && !inside_skipped {
                    self.add(root, &rel)?;
                }
                out.push(rel);
            }
        }
        Ok(out)
    }
}

#[cfg(unix)]
impl Drop for Watcher {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

/// Watches until the page goes (the channel closes); sends the changes in batches, after a quarter second of quiet.
fn watch_loop(root: PathBuf, tx: tokio::sync::mpsc::Sender<Value>) {
    let poll = |tx: &tokio::sync::mpsc::Sender<Value>| {
        let _ = tx.blocking_send(json!({ "type": "mode", "mode": "poll" }));
    };
    let Some(mut w) = Watcher::new() else { return poll(&tx) };
    if w.add(&root, "").is_err() {
        return poll(&tx);
    }
    if tx.blocking_send(json!({ "type": "mode", "mode": "watch" })).is_err() {
        return;
    }
    let mut pending: Vec<String> = Vec::new();
    let mut last = Instant::now();
    while !tx.is_closed() {
        let mut pfd = libc::pollfd { fd: w.fd, events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut pfd, 1, 250) } > 0 {
            match w.read(&root) {
                Ok(list) if !list.is_empty() => {
                    pending.extend(list);
                    last = Instant::now();
                }
                Ok(_) => {}
                Err(()) => return poll(&tx),
            }
        }
        if !pending.is_empty() && last.elapsed() >= Duration::from_millis(250) {
            let all = std::mem::take(&mut pending);
            // .git only says "git status may have changed"
            let git = all.iter().any(|p| p == ".git" || p.starts_with(".git/"));
            let mut seen = HashSet::new();
            let files: Vec<String> = all.into_iter().filter(|p| !p.is_empty() && p != ".git" && !p.starts_with(".git/")).filter(|p| seen.insert(p.clone())).collect();
            let many = files.len() > 400;
            let files: Vec<String> = files.into_iter().take(400).collect();
            if tx.blocking_send(json!({ "type": "changes", "files": files, "many": many, "git": git })).is_err() {
                return;
            }
        }
    }
}

async fn watch(UrlPath(id): UrlPath<String>) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let root = blocking(move || real_root(&folder)).await?;
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(64);
    tokio::task::spawn_blocking(move || watch_loop(root, tx));
    // the events go through a pipe whose reading end is the body: when the page goes, the body is dropped, the
    // writes fail, this task ends and the watcher (its channel closed) stops
    let (mut writer, reader) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        loop {
            let chunk = tokio::select! {
                msg = rx.recv() => match msg {
                    Some(m) => format!("data: {m}\n\n"),
                    None => break,
                },
                _ = tokio::time::sleep(Duration::from_secs(25)) => ": ping\n\n".to_string(),
            };
            if writer.write_all(chunk.as_bytes()).await.is_err() || writer.flush().await.is_err() {
                break;
            }
        }
    });
    let body = Body::from_stream(tokio_util::codec::FramedRead::new(reader, tokio_util::codec::BytesCodec::new()));
    Ok((
        [(header::CONTENT_TYPE, "text/event-stream"), (header::CACHE_CONTROL, "no-store"), (header::HeaderName::from_static("x-accel-buffering"), "no")],
        body,
    )
        .into_response())
}

// ---------- desktop-only: their web answers ----------

const ON_SERVER: &str = "Neximus runs on a server here, so it cannot open programs on your computer.";

/// "Open with…": no program of the server's desktop can show a file in the browser. The list is empty, so the page
/// says so (Download is in the same menu).
async fn open_with(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let (_, name, _) = a_file(id, param(&q, "path")).await?;
    let mime = view_type(&name).unwrap_or("application/octet-stream");
    Ok(no_store(json!({ "apps": [], "mime": mime })))
}

async fn open_system(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Json<Value>> {
    let (_, name, _) = a_file(id, s_of(&b, "path")).await?;
    Err(bad(format!("{ON_SERVER} Download {name} instead (right-click > Download), or open it in the editor of the Workspace.")))
}

async fn reveal(UrlPath(id): UrlPath<String>, Json(b): Json<Value>) -> Res<Response> {
    let (folder, _) = agent_of(id).await?;
    let rel = s_of(&b, "path");
    blocking(move || resolve_in(&real_root(&folder)?, &rel, true).map(|_| ())).await?;
    Err(bad(format!("{ON_SERVER} The file tree of the Workspace shows the agent's files.")))
}

async fn open_terminal(UrlPath(id): UrlPath<String>, b: Option<Json<Value>>) -> Res<Json<Value>> {
    let (folder, _) = agent_of(id.clone()).await?;
    let dir = b.map(|b| s_of(&b, "dir")).unwrap_or_default();
    let abs = blocking(move || resolve_in(&real_root(&folder)?, &dir, true)).await?;
    if !abs.abs.nx_is_dir() {
        return Err(bad(format!("{} is not a folder.", abs.rel)));
    }
    // a server has no desktop terminal: a shell tab of the agent in that folder instead (the Terminals tab of the
    // agent window shows it, see web/js/ws-extra.js)
    let dir = abs.abs.to_string_lossy().into_owned();
    let d = dir.clone();
    let (key, title) = on_ui(move || crate::views::workspace::add_shell(&id, &d)).await?.map_err(bad)?;
    Ok(Json(json!({ "terminal": "a terminal tab", "dir": dir, "id": key, "title": title })))
}

async fn open_explorer(UrlPath(id): UrlPath<String>) -> Res<Response> {
    agent_of(id).await?;
    Err(bad(format!("{ON_SERVER} Use the file tree of the agent window, or Files in the menu.")))
}

/// VS Code: a code-server on the server, at the address of the setting codeServerUrl (else its usual local
/// address when code-server is installed), opened in the agent's folder. Without it, the Workspace's editor.
async fn open_vscode(UrlPath(id): UrlPath<String>) -> Res<Json<Value>> {
    let (folder, _) = agent_of(id).await?;
    let base = on_ui(|| crate::app::with(|a| a.store.setting("codeServerUrl")).and_then(|v| v.as_str().map(String::from)).filter(|s| !s.trim().is_empty())).await?;
    let base = match base {
        Some(b) => b,
        None if crate::agents::which("code-server").is_some() => "http://127.0.0.1:8080".to_string(),
        None => return Err(bad("VS Code is not on this server; use the editor of the Workspace.")),
    };
    let enc: String = folder.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~/".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    Ok(Json(json!({ "url": format!("{}/?folder={enc}", base.trim_end_matches('/')), "folder": folder })))
}

// ---------- git in the agent's folder (legacy git.ts) ----------

async fn git_target(id: String) -> Res<gitkit::Target> {
    let (folder, run_as) = agent_of(id).await?;
    Ok(gitkit::Target { folder, run_as })
}

/// `git status` as legacy git.ts answered it (with the top folder and the last commit).
fn status_json(t: &gitkit::Target) -> Res<Value> {
    let st = gitkit::status(t)?;
    if !st.repo {
        return Ok(json!({ "repo": false }));
    }
    let root = gitkit::run0(t, &["rev-parse", "--show-toplevel"])?.stdout.trim().to_string();
    let files: Vec<Value> = st
        .files
        .iter()
        .map(|f| {
            let mut v = json!({
                "path": f.path, "index": f.index.to_string(), "worktree": f.worktree.to_string(),
                "staged": f.index != '.' && !f.untracked, "untracked": f.untracked, "conflict": f.conflict,
            });
            if let Some(from) = &f.from {
                v["from"] = json!(from);
            }
            v
        })
        .collect();
    let last = gitkit::run0(t, &["log", "-1", "--format=%h%x00%s%x00%an%x00%cI"])?;
    let last_commit = if last.code == 0 && !last.stdout.trim().is_empty() {
        let p: Vec<&str> = last.stdout.trim().split('\0').collect();
        json!({ "hash": p.first().copied().unwrap_or(""), "subject": p.get(1).copied().unwrap_or(""), "author": p.get(2).copied().unwrap_or(""), "date": p.get(3).copied().unwrap_or("") })
    } else {
        Value::Null
    };
    Ok(json!({
        "repo": true, "root": root, "branch": st.branch, "head": st.head, "upstream": st.upstream, "ahead": st.ahead, "behind": st.behind,
        "merging": st.merging, "files": files, "more": st.more, "remotes": st.remotes, "lastCommit": last_commit, "identity": st.identity,
    }))
}

/// The output of a command, and the status after it.
fn done(t: &gitkit::Target, output: String) -> Res<Json<Value>> {
    Ok(Json(json!({ "output": output, "status": status_json(t)? })))
}

fn network() -> gitkit::Opts<'static> {
    gitkit::Opts { timeout: Some(gitkit::NETWORK), ..Default::default() }
}

async fn git_status(UrlPath(id): UrlPath<String>) -> Res<Response> {
    let t = git_target(id).await?;
    Ok(no_store(blocking(move || status_json(&t)).await?))
}

/// What changed in one file, as a unified diff against the last commit. An untracked file is shown as all new.
async fn git_diff(UrlPath(id): UrlPath<String>, Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let t = git_target(id).await?;
    let name = param(&q, "path");
    let v = blocking(move || {
        if name.is_empty() || name.contains('\0') {
            return Err(bad("Which file?"));
        }
        let st = status_json(&t)?;
        let entry = st["files"].as_array().and_then(|l| l.iter().find(|f| f["path"].as_str() == Some(name.as_str()))).cloned();
        let Some(entry) = entry.filter(|_| st["repo"] == json!(true)) else {
            return Err(fail(StatusCode::NOT_FOUND, format!("{name} is not among the changed files (any more).")));
        };
        if entry["untracked"] == json!(true) {
            let top = PathBuf::from(st["root"].as_str().unwrap_or_default());
            if name.split('/').any(|p| p == "..") || name.starts_with('/') {
                return Err(bad("Which file?"));
            }
            let Ok(data) = crate::os::fs::read(top.join(&name)) else {
                return Ok(json!({ "path": name, "diff": "(a folder, or a file that cannot be read)", "cut": false, "binary": false }));
            };
            if data[..data.len().min(8000)].contains(&0) {
                return Ok(json!({ "path": name, "diff": "", "cut": false, "binary": true }));
            }
            let body = String::from_utf8_lossy(&data[..data.len().min(MAX_DIFF)]).into_owned();
            let text = format!("new file\n{}", body.split('\n').map(|l| format!("+{l}")).collect::<Vec<_>>().join("\n"));
            return Ok(json!({ "path": name, "diff": text, "cut": data.len() > MAX_DIFF, "binary": false }));
        }
        let mut specs = vec![gitkit::spec(&name)];
        if let Some(from) = entry["from"].as_str() {
            specs.push(gitkit::spec(from));
        }
        // staged and unstaged changes together; a repository without commits has no HEAD to compare with
        let mut args: Vec<&str> = if st["head"].is_null() { vec!["diff", "--cached", "--no-color", "--"] } else { vec!["diff", "HEAD", "--no-color", "-M", "--"] };
        args.extend(specs.iter().map(String::as_str));
        let res = gitkit::run0(&t, &args)?;
        if res.code != 0 {
            return Err(bad(format!("{}{}", gitkit::last_lines(&res.stderr, 12), gitkit::hint(&res.stderr))));
        }
        let text = res.stdout;
        let mut end = text.len().min(MAX_DIFF);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let binary = text.lines().any(|l| l.starts_with("Binary files ") && l.ends_with(" differ"));
        Ok(json!({ "path": name, "diff": &text[..end], "cut": text.len() > MAX_DIFF, "binary": binary }))
    })
    .await?;
    Ok(no_store(v))
}

/// files: the changed files to commit (paths as the status lists them); all of them when omitted.
async fn git_commit(UrlPath(id): UrlPath<String>, body: Body) -> Res<Json<Value>> {
    let t = git_target(id).await?;
    // (a commit's list of files can be long: more than the 2 MB of the JSON extractor is allowed, like legacy)
    let raw = body_bytes(body, 2 * 1024 * 1024, "The request is too big.").await?;
    let b: Value = serde_json::from_slice(&raw).unwrap_or(Value::Null);
    blocking(move || {
        let text = s_of(&b, "message").replace("\r\n", "\n").trim().to_string();
        if text.is_empty() {
            return Err(bad("Write a commit message."));
        }
        let st = status_json(&t)?;
        if st["repo"] != json!(true) {
            return Err(bad("This folder is not a git repository."));
        }
        let changed: Vec<Value> = st["files"].as_array().cloned().unwrap_or_default();
        let wanted: Option<HashSet<String>> = b["files"].as_array().map(|a| a.iter().map(|v| v.as_str().map(String::from).unwrap_or_else(|| v.to_string())).collect());
        let chosen: Vec<&Value> = match &wanted {
            Some(w) => changed.iter().filter(|f| w.contains(f["path"].as_str().unwrap_or_default())).collect(),
            None => changed.iter().collect(),
        };
        if chosen.is_empty() {
            return Err(bad(if wanted.is_some() { "Tick the files to commit." } else { "There is nothing to commit." }));
        }
        let more = st["more"].as_u64().unwrap_or(0);
        if more > 0 && wanted.is_none() {
            return Err(bad(format!("Too many changed files to list ({}). Commit this one in the terminal.", changed.len() as u64 + more)));
        }
        let stdin = gitkit::Opts { stdin: Some(&text), ..Default::default() };
        if wanted.is_none() || chosen.len() == changed.len() {
            gitkit::ok0(&t, &["add", "-A"])?;
            let out = gitkit::ok(&t, &["commit", "-F", "-"], &stdin)?;
            return done(&t, out);
        }
        // only the ticked files: what else is staged stays staged, for a later commit. A rename is both its paths.
        let specs: Vec<String> = chosen
            .iter()
            .flat_map(|f| [f["path"].as_str(), f["from"].as_str()].into_iter().flatten().map(gitkit::spec).collect::<Vec<_>>())
            .collect();
        let mut add: Vec<&str> = vec!["add", "-A", "--"];
        add.extend(specs.iter().map(String::as_str));
        gitkit::ok0(&t, &add)?;
        let mut commit: Vec<&str> = vec!["commit", "-F", "-", "--"];
        commit.extend(specs.iter().map(String::as_str));
        let out = gitkit::ok(&t, &commit, &stdin)?;
        done(&t, out)
    })
    .await
}

async fn git_push(UrlPath(id): UrlPath<String>) -> Res<Json<Value>> {
    let t = git_target(id).await?;
    blocking(move || {
        let st = status_json(&t)?;
        if st["repo"] != json!(true) {
            return Err(bad("This folder is not a git repository."));
        }
        if st["branch"].is_null() {
            return Err(bad("HEAD is detached (not on a branch), so there is nothing to push. Check out a branch first."));
        }
        if st["head"].is_null() {
            return Err(bad("There are no commits to push yet."));
        }
        if !st["upstream"].is_null() {
            let out = gitkit::ok(&t, &["push"], &network())?;
            return done(&t, out);
        }
        // a new branch: publish it on "origin" (or the only remote) and remember that as its upstream
        let remotes: Vec<String> = st["remotes"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
        let remote = if remotes.iter().any(|r| r == "origin") { Some("origin".to_string()) } else { remotes.first().cloned() };
        let Some(remote) = remote else {
            return Err(bad("This repository has no remote to push to. Add one:  git remote add origin <url>"));
        };
        let out = gitkit::ok(&t, &["push", "-u", &remote, "HEAD"], &network())?;
        done(&t, out)
    })
    .await
}

async fn git_pull(UrlPath(id): UrlPath<String>, b: Option<Json<Value>>) -> Res<Json<Value>> {
    let t = git_target(id).await?;
    let mode = b.map(|b| s_of(&b, "mode")).unwrap_or_default();
    blocking(move || {
        let how: &[&str] = match mode.as_str() {
            "merge" => &["--no-rebase", "--no-edit"],
            "rebase" => &["--rebase"],
            _ => &["--ff-only"],
        };
        let st = status_json(&t)?;
        if st["repo"] != json!(true) {
            return Err(bad("This folder is not a git repository."));
        }
        if st["upstream"].is_null() {
            return Err(bad(match st["branch"].as_str() {
                Some(b) => format!("The branch \"{b}\" does not follow a remote branch yet. Push it first."),
                None => "HEAD is detached (not on a branch), so there is nothing to pull.".to_string(),
            }));
        }
        let mut args = vec!["pull"];
        args.extend(how);
        let out = gitkit::ok(&t, &args, &network())?;
        done(&t, out)
    })
    .await
}

async fn git_fetch(UrlPath(id): UrlPath<String>) -> Res<Json<Value>> {
    let t = git_target(id).await?;
    blocking(move || {
        let out = gitkit::ok(&t, &["fetch", "--prune"], &network())?;
        done(&t, if out.is_empty() { "Fetched.".to_string() } else { out })
    })
    .await
}

async fn git_init(UrlPath(id): UrlPath<String>) -> Res<Json<Value>> {
    let t = git_target(id).await?;
    blocking(move || {
        let out = gitkit::ok0(&t, &["init"])?;
        done(&t, out)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_download_resumes_only_from_the_same_file() {
        let h = |pairs: &[(&str, &str)]| {
            let mut m = HeaderMap::new();
            for (k, v) in pairs {
                m.insert(axum::http::HeaderName::from_bytes(k.as_bytes()).unwrap(), v.parse().unwrap());
            }
            m
        };
        assert_eq!(resume_from(&h(&[("range", "bytes=100-")]), 1000, "\"e\""), Some(100));
        assert_eq!(resume_from(&h(&[("range", "bytes=100-"), ("if-range", "\"e\"")]), 1000, "\"e\""), Some(100));
        assert_eq!(resume_from(&h(&[("range", "bytes=100-"), ("if-range", "\"old\"")]), 1000, "\"e\""), None);
        assert_eq!(resume_from(&h(&[("range", "bytes=1000-")]), 1000, "\"e\""), None);
        assert_eq!(resume_from(&h(&[("range", "bytes=0-10,20-30")]), 1000, "\"e\""), None);
        assert_eq!(resume_from(&h(&[]), 1000, "\"e\""), None);
    }

    #[test]
    fn agent_files_paths_stay_in_the_folder() {
        assert_eq!(clean_rel("a/./b/../c").ok(), Some("a/c".into()));
        assert!(clean_rel("../x").is_err());
        assert!(clean_rel("/etc/passwd").is_err());
        assert!(clean_rel("a/../../x").is_err());
        let dir = std::env::temp_dir().join(format!("nx-afiles-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join("root/sub")).unwrap();
        crate::os::posix::fs::symlink("/etc", dir.join("root/out")).unwrap();
        let root = crate::os::fs::canonicalize(dir.join("root")).unwrap();
        assert!(resolve_in(&root, "sub", true).is_ok());
        assert!(resolve_in(&root, "out", true).is_err());
        assert!(resolve_in(&root, "out/passwd", true).is_err());
        assert!(resolve_in(&root, "sub/new.txt", false).is_ok_and(|r| r.real.is_none()));
        assert!(resolve_in(&root, "out/new.txt", false).is_err());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_files_finder_and_order() {
        assert!(fuzzy_score("apjs", "src/app.js").is_some());
        assert!(fuzzy_score("zz", "src/app.js").is_none());
        let a = fuzzy_score("app", "src/app.js").unwrap().0;
        let b = fuzzy_score("app", "a/p/p/other.js").unwrap().0;
        assert!(a > b);
        assert_eq!(natural_cmp("file2", "file10"), std::cmp::Ordering::Less);
        assert_eq!(natural_cmp("B", "a"), std::cmp::Ordering::Greater);
        let (m, cut) = parse_grep("src/a.rs\x0012\x00fn x()\nb.txt\x003:hello\n", |p| p.to_string());
        assert_eq!(m.len(), 2);
        assert!(!cut);
        assert_eq!(m[1]["line"], json!(3));
    }

    #[test]
    fn pasted_images_are_named_by_their_bytes() {
        assert_eq!(image_kind(b"\x89PNG\r\n\x1a\n...."), Some("png"));
        assert_eq!(image_kind(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0]), Some("jpg"));
        assert_eq!(image_kind(b"GIF89a...."), Some("gif"));
        assert_eq!(image_kind(b"RIFF\x10\0\0\0WEBPVP8 "), Some("webp"));
        assert_eq!(image_kind(b"#!/bin/sh\nrm -rf /\n"), None);
        assert_eq!(image_kind(b""), None);
    }
}
