//! WP2 Remote: saved SSH servers and their terminals, Files (SFTP/FTP/this machine) and transfers, SSH keys, ssh config, known_hosts, authorized_keys.
//!
//! The same calls (paths, bodies, answers) the web UI's pages make (web/js), done by the desktop app's Rust code.
//! Handlers that touch the app's state run it on the app's thread with `super::on_ui`; blocking work (SSH, files,
//! databases) runs in `tokio::task::spawn_blocking`.
//!
//! What the browser adds to the desktop app: files go up from the browser in chunks (a staging folder on this machine,
//! then the transfer queue, so a folder still goes as one tar stream), and come down as a download (a folder as a
//! .tar.gz made on the side it is on). Every path is checked by the Rust code's own rules (`fs::remote_path`,
//! `local::local_path`, `local::valid_name`); names from the browser never climb out of the staging folder.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{on_ui, ApiError};
use crate::remote::local::RootError;
use crate::remote::ssh::{ConnectError, HostKey, Login};
use crate::remote::transfers::{Direction, Job, JobState};
use crate::remote::{self, fs, keys, local, server, sessions, ssh, transfers, xfer};
use crate::term::session::{Activity, State};
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, WebSocketUpgrade};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// One piece of a browser upload. Small enough for any proxy in front (Cloudflare refuses bodies over 100 MB), big
/// enough to keep the link busy.
const CHUNK_LIMIT: usize = 16 * 1024 * 1024;
/// The text editor saves at most 5 MB (fs::TEXT_LIMIT); a little more passes so the size check can say why.
const TEXT_BODY_LIMIT: usize = 6 * 1024 * 1024;
/// The old one-request upload of a dropped file (the page now sends chunks).
const SINGLE_UPLOAD_LIMIT: usize = 100 * 1024 * 1024;

pub fn routes() -> Router {
    Router::new()
        // saved servers and their terminals
        .route("/api/servers", get(list_servers).post(create_server))
        .route("/api/servers/{id}", put(update_server).delete(delete_server))
        .route("/api/servers/{id}/connect", post(connect_server))
        .route("/api/servers/{id}/disconnect", post(disconnect_server))
        .route("/api/servers/{id}/password", post(server_password))
        .route("/api/servers/{id}/duplicate", post(duplicate_server))
        .route("/api/servers/{id}/test", post(test_server))
        .route("/api/ssh-config", get(ssh_config_hosts))
        .route("/ws/ssh", get(ssh_terminal))
        // Files: a saved server's side
        .route("/api/files/{id}/connect", post(files_connect))
        .route("/api/files/{id}/disconnect", post(files_disconnect))
        .route("/api/files/{id}/list", post(files_list))
        .route("/api/files/{id}/mkdir", post(files_mkdir))
        .route("/api/files/{id}/rename", post(files_rename))
        .route("/api/files/{id}/chmod", post(files_chmod))
        .route("/api/files/{id}/delete", post(files_delete))
        .route("/api/files/{id}/read-text", post(files_read_text))
        .route("/api/files/{id}/text", put(files_write_text).layer(DefaultBodyLimit::max(TEXT_BODY_LIMIT)))
        .route("/api/files/{id}/transfer", post(files_transfer))
        .route("/api/files/{id}/upload", put(files_upload_single).layer(DefaultBodyLimit::max(SINGLE_UPLOAD_LIMIT)))
        .route("/api/files/{id}/upload-commit", post(files_upload_commit))
        .route("/api/files/{id}/download", get(files_download))
        // the transfer queue
        .route("/api/transfers", get(list_transfers))
        .route("/api/transfers/clear", post(clear_transfers))
        .route("/api/transfers/{job}/cancel", post(cancel_transfer))
        .route("/api/transfers/{job}/retry", post(retry_transfer))
        // browser uploads (chunks into a staging folder, for either side)
        .route("/api/uploads/{batch}", put(upload_chunk).delete(upload_cancel).layer(DefaultBodyLimit::max(CHUNK_LIMIT)))
        // Files: this machine's side (the machine the server runs on)
        .route("/api/local/list", get(local_list))
        .route("/api/local/home", get(local_home))
        .route("/api/local/mkdir", post(local_mkdir))
        .route("/api/local/rename", post(local_rename))
        .route("/api/local/chmod", post(local_chmod))
        .route("/api/local/delete", post(local_delete))
        .route("/api/local/read-text", post(local_read_text))
        .route("/api/local/text", put(local_write_text).layer(DefaultBodyLimit::max(TEXT_BODY_LIMIT)))
        .route("/api/local/upload-commit", post(local_upload_commit))
        .route("/api/local/download", get(local_download))
        .route("/api/local/sudo", post(local_sudo))
        .route("/api/local/sudo/forget", post(local_sudo_forget))
        // SSH keys and ~/.ssh files
        .route("/api/ssh-keys", get(keys_list).post(keys_generate))
        .route("/api/ssh-keys/import", post(keys_import))
        .route("/api/ssh-keys/{name}", delete(keys_delete))
        .route("/api/ssh-keys/{name}/public", get(keys_public))
        .route("/api/ssh-keys/{name}/private", post(keys_private))
        .route("/api/ssh-keys/{name}/comment", put(keys_comment))
        .route("/api/ssh-keys/{name}/passphrase", put(keys_passphrase))
        .route("/api/ssh-keys/{name}/make-public", post(keys_make_public))
        .route("/api/ssh-keys/{name}/fix-permissions", post(keys_fix_permissions))
        .route("/api/ssh-keys/{name}/rename", post(keys_rename))
        .route("/api/ssh-keys/{name}/install", post(keys_install))
        .route("/api/ssh-keys/{name}/test", post(keys_test))
        .route("/api/ssh-authorized", get(authorized_list).post(authorized_add))
        .route("/api/ssh-authorized/{index}", put(authorized_toggle).delete(authorized_remove))
        .route("/api/ssh-known-hosts", get(known_list))
        .route("/api/ssh-known-hosts/forget", post(known_forget))
        .route("/api/ssh-known-hosts/{index}", delete(known_remove))
        .route("/api/ssh-config-file", get(config_get).put(config_save_text))
        .route("/api/ssh-config-file/hosts", post(config_add_host))
        .route("/api/ssh-config-file/hosts/{index}", put(config_save_host).delete(config_remove_host))
}

// ---------- answers ----------

/// A failed call as the pages expect it: `{ "error": "..." }`, sometimes with more fields (`hostKey`,
/// `needsPassword`, `needsSudo`, `needsPassphrase`) the page acts on.
struct Fail(Response);

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        self.0
    }
}

impl From<ApiError> for Fail {
    fn from(e: ApiError) -> Fail {
        Fail(e.into_response())
    }
}

impl From<String> for Fail {
    fn from(e: String) -> Fail {
        fail(StatusCode::BAD_REQUEST, e)
    }
}

impl From<RootError> for Fail {
    fn from(e: RootError) -> Fail {
        match e {
            RootError::NeedsPassword(m) => fail_with(StatusCode::FORBIDDEN, m, json!({ "needsSudo": true })),
            RootError::Failed(m) => fail(StatusCode::BAD_REQUEST, m),
        }
    }
}

type R<T = Response> = Result<T, Fail>;

fn fail(status: StatusCode, msg: impl Into<String>) -> Fail {
    Fail((status, Json(json!({ "error": msg.into() }))).into_response())
}

fn fail_with(status: StatusCode, msg: impl Into<String>, extra: Value) -> Fail {
    let mut v = json!({ "error": msg.into() });
    if let (Value::Object(o), Value::Object(e)) = (&mut v, extra) {
        o.extend(e);
    }
    Fail((status, Json(v)).into_response())
}

fn ok(v: Value) -> R {
    Ok(Json(v).into_response())
}

fn created(v: Value) -> R {
    Ok((StatusCode::CREATED, Json(v)).into_response())
}

fn no_content() -> R {
    Ok(StatusCode::NO_CONTENT.into_response())
}

/// For answers that hold secrets or change all the time.
fn no_store(v: Value) -> R {
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response())
}

/// Runs blocking work (SSH, disks, ssh-keygen) on tokio's blocking threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> R<T> {
    tokio::task::spawn_blocking(f).await.map_err(|_| fail(StatusCode::INTERNAL_SERVER_ERROR, "The work stopped with an error."))
}

/// An error of a Files session: "not connected" ones are 409 (the page then shows the Connect button again).
fn session_fail(e: String) -> Fail {
    if e.starts_with("Not connected") || e.starts_with("The connection to") {
        fail(StatusCode::CONFLICT, e)
    } else {
        fail(StatusCode::BAD_REQUEST, e)
    }
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// A body that may be empty or missing (some pages post nothing): `{}` then.
fn loose(b: &Bytes) -> Value {
    serde_json::from_slice(b).unwrap_or_else(|_| json!({}))
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn host_key_json(k: &HostKey) -> Value {
    json!({ "fingerprint": k.fingerprint, "type": k.key_type, "host": k.host, "port": k.port, "changed": k.changed })
}

/// Saves a host key the user trusted on the way with the server (as the desktop app does).
async fn remember_trusted(server_id: &str, trusted: Option<String>) {
    if let Some(t) = trusted {
        let id = server_id.to_string();
        let _ = on_ui(move || ssh::remember_host_key(&id, &t)).await;
    }
}

/// A failed SSH login: 409 with the host key to confirm, 401 when the server wants a (better) password.
async fn connect_fail(server_id: &str, e: ConnectError) -> Fail {
    match e {
        ConnectError::HostKey(k) => {
            let msg = if k.changed { format!("The host key of {} has changed.", k.host) } else { format!("{} is not known yet: check its host key.", k.host) };
            fail_with(StatusCode::CONFLICT, msg, json!({ "hostKey": host_key_json(&k) }))
        }
        ConnectError::Auth { message, trusted } => {
            remember_trusted(server_id, trusted).await;
            fail_with(StatusCode::UNAUTHORIZED, message, json!({ "needsPassword": true }))
        }
        ConnectError::Failed(m) => fail(StatusCode::BAD_GATEWAY, m),
    }
}

// ---------- the live lists (for /ws/events) ----------

/// A server as the pages show it (app's thread): no password, whether one is saved, the command line, the state of
/// the terminal session and of the Files session.
pub fn server_view(v: &Value) -> Value {
    let id = server::id(v);
    let mut o = v.clone();
    if let Value::Object(m) = &mut o {
        m.remove("passwordEnc");
    }
    o["hasPassword"] = json!(server::has_password(v));
    o["protocol"] = json!(server::protocol(v));
    o["resolvedCommand"] = json!(server::describe(v));
    o["status"] = ssh_status(&id);
    o["files"] = match sessions::get(&id) {
        Some(s) => json!({ "connected": true, "home": s.home }),
        None => json!({ "connected": false }),
    };
    o
}

fn ssh_status(id: &str) -> Value {
    match crate::views::ssh::session(id) {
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
            json!({ "state": state, "activity": activity, "pid": s.pid(), "command": s.command, "startedAt": s.started_at, "exitCode": *s.exit_code.lock(), "hasOutput": true })
        }
    }
}

/// Every saved server in the order the SSH menu's sort says (app's thread).
pub fn servers_list() -> Value {
    let mut list = remote::servers();
    crate::views::ssh::sort_servers(&mut list);
    Value::Array(list.iter().map(server_view).collect())
}

/// The transfer queue (any thread).
pub fn transfers_list() -> Value {
    let staging = staging_root().to_string_lossy().into_owned();
    Value::Array(transfers::list().iter().map(|j| job_json(j, &staging)).collect())
}

/// Root on this machine: who Neximus runs as, and whether the sudo password is typed (any thread).
pub fn local_status() -> Value {
    json!({ "user": crate::sudo::user(), "root": crate::sudo::is_root(), "hasSudo": crate::sudo::has_sudo(), "sudoTyped": crate::sudo::typed() })
}

/// The lists of this package for /ws/events (call it on the app's thread, with the other lists).
pub fn event_lists() -> Vec<(&'static str, Value)> {
    vec![("servers", servers_list()), ("transfers", transfers_list()), ("local", local_status())]
}

fn job_json(j: &Job, staging: &str) -> Value {
    let state = match j.state {
        JobState::Queued => "queued",
        JobState::Running => "running",
        JobState::Done => "done",
        JobState::Error => "error",
        JobState::Cancelled => "cancelled",
    };
    json!({
        "id": j.id, "serverId": j.server_id, "serverName": j.server_name, "color": j.color,
        "direction": if j.direction == Direction::Upload { "upload" } else { "download" },
        "name": j.name, "local": j.local, "remote": j.remote, "state": state, "dir": j.dir,
        "bytes": j.bytes, "total": j.total, "files": j.files, "filesDone": j.files_done, "speed": j.speed,
        "error": j.error, "createdAt": j.created_at, "startedAt": j.started_at, "endedAt": j.ended_at,
        "root": j.root, "method": j.method,
        // sent from the browser (the local path is a staging folder, not one of this machine's own)
        "fromBrowser": j.local.starts_with(&format!("{staging}/")),
    })
}

// ---------- saved servers ----------

async fn find_server(id: String) -> R<Value> {
    on_ui(move || remote::find_server(&id)).await?.ok_or_else(|| fail(StatusCode::NOT_FOUND, "Server not found."))
}

async fn list_servers() -> R {
    ok(on_ui(servers_list).await?)
}

/// The dialog's fields checked and the password encrypted, off the app's thread (key files are looked at).
async fn normalized(body: Value, existing: Option<Value>) -> R<Value> {
    blocking(move || -> Result<Value, String> {
        let v = server::normalize(&body, existing.as_ref())?;
        let password = str_of(&body, "password").to_string();
        server::set_password(v, &password, flag(&body, "clearPassword"))
    })
    .await?
    .map_err(Fail::from)
}

async fn create_server(Json(body): Json<Value>) -> R {
    let v = normalized(body, None).await?;
    let view = on_ui(move || {
        let id = server::id(&v);
        crate::app::with(|a| a.store.put("servers", &id, &v));
        server_view(&v)
    })
    .await?;
    created(view)
}

async fn update_server(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let existing = find_server(id.clone()).await?;
    let v = normalized(body, Some(existing)).await?;
    let view = on_ui(move || -> Option<Value> {
        // the record as it is now (it may have changed meanwhile): fields this form does not know are kept
        let current = remote::find_server(&id)?;
        let mut v = v;
        if let (Value::Object(old), Value::Object(new)) = (&current, &mut v) {
            for (k, x) in old {
                new.entry(k.clone()).or_insert_with(|| x.clone());
            }
        }
        crate::app::with(|a| a.store.put("servers", &id, &v));
        Some(server_view(&v))
    })
    .await?
    .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Server not found."))?;
    ok(view)
}

async fn delete_server(Path(id): Path<String>) -> R {
    let found = on_ui(move || {
        if remote::find_server(&id).is_none() {
            return false;
        }
        crate::views::ssh::end_session(&id);
        transfers::cancel_server(&id);
        sessions::disconnect(&id);
        crate::app::with(|a| a.store.delete("servers", &id));
        true
    })
    .await?;
    if !found {
        return Err(fail(StatusCode::NOT_FOUND, "Server not found."));
    }
    no_content()
}

async fn connect_server(Path(id): Path<String>) -> R {
    let r = on_ui(move || -> Result<Value, (StatusCode, String)> {
        if remote::find_server(&id).is_none() {
            return Err((StatusCode::NOT_FOUND, "Server not found.".into()));
        }
        crate::views::sort::touch("servers", &id);
        let warning = crate::views::ssh::start_session(&id).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        let mut view = server_view(&remote::find_server(&id).unwrap_or_default());
        view["warning"] = json!(warning);
        Ok(view)
    })
    .await?;
    match r {
        Ok(v) => ok(v),
        Err((s, m)) => Err(fail(s, m)),
    }
}

async fn disconnect_server(Path(id): Path<String>) -> R {
    let view = on_ui(move || {
        let v = remote::find_server(&id)?;
        if let Some(s) = crate::views::ssh::session(&id) {
            s.stop();
        }
        Some(server_view(&v))
    })
    .await?
    .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Server not found."))?;
    ok(view)
}

// POST, not GET: the origin check of writes applies, and nothing caches it.
async fn server_password(Path(id): Path<String>) -> R {
    let v = find_server(id).await?;
    if !server::has_password(&v) {
        return Err(fail(StatusCode::NOT_FOUND, "This server has no saved password."));
    }
    let password = blocking(move || server::reveal_password(&v)).await?.map_err(|e| fail(StatusCode::INTERNAL_SERVER_ERROR, e))?;
    no_store(json!({ "password": password }))
}

/// A copy under a new name (no host key carried over), as the SSH menu's Duplicate.
async fn duplicate_server(Path(id): Path<String>) -> R {
    let view = on_ui(move || {
        let s = remote::find_server(&id)?;
        let names: Vec<String> = remote::servers().iter().map(server::name).collect();
        let mut copy = server::duplicate(&s, &names);
        copy["knownHostKey"] = json!("");
        let cid = server::id(&copy);
        crate::app::with(|a| a.store.put("servers", &cid, &copy));
        Some(server_view(&copy))
    })
    .await?
    .ok_or_else(|| fail(StatusCode::NOT_FOUND, "Server not found."))?;
    created(view)
}

/// Logs in once (SFTP's SSH login, or FTP) to check the settings, as the SSH menu's Test.
async fn test_server(Path(id): Path<String>, body: Bytes) -> R {
    let trust = loose(&body).get("trustHostKey").and_then(Value::as_str).map(String::from);
    let srv = find_server(id.clone()).await?;
    let s2 = srv.clone();
    let r = blocking(move || -> Result<(String, Option<String>), ConnectError> {
        if server::is_ssh(&s2) {
            let login = Login::saved(&s2, trust).map_err(ConnectError::Failed)?;
            let c = ssh::connect(&s2, &login)?;
            let who = c.exec("whoami 2>/dev/null || id -un", Duration::from_secs(10)).map(|o| o.stdout.trim().to_string()).unwrap_or_default();
            Ok((if who.is_empty() { c.target.username.clone() } else { who }, c.trusted.clone()))
        } else {
            let pw = if server::has_password(&s2) { server::reveal_password(&s2).map_err(ConnectError::Failed)? } else { String::new() };
            let mut f = fs::open_ftp(&s2, &pw).map_err(|e| if e.starts_with("Login failed") { ConnectError::Auth { message: e, trusted: None } } else { ConnectError::Failed(e) })?;
            let home = f.home().unwrap_or_else(|_| "/".into());
            let user = if server::s(&s2, "username").is_empty() { "anonymous" } else { server::s(&s2, "username") };
            Ok((format!("{user} (in {home})"), None))
        }
    })
    .await?;
    match r {
        Ok((user, trusted)) => {
            remember_trusted(&id, trusted).await;
            ok(json!({ "ok": true, "user": user, "message": format!("It works: {} accepted the login as {user}.", server::name(&srv)) }))
        }
        Err(e) => Err(connect_fail(&id, e).await),
    }
}

/// The concrete Host entries of ~/.ssh/config, to fill the add-server form.
async fn ssh_config_hosts() -> R {
    let hosts = blocking(server::config_hosts).await?;
    ok(Value::Array(
        hosts
            .into_iter()
            .map(|h| json!({ "alias": h.alias, "hostName": h.host_name, "user": h.user, "port": h.port, "identityFile": h.identity_file, "proxyCommand": h.proxy_command, "proxyJump": h.proxy_jump }))
            .collect(),
    ))
}

/// A server's SSH session in a browser terminal (/ws/ssh?id=SERVER), as the SSH menu's tab shows it.
async fn ssh_terminal(ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>) -> Response {
    let id = q.get("id").cloned().unwrap_or_default();
    ws.on_upgrade(move |socket| async move {
        let session = on_ui(move || crate::views::ssh::session(&id)).await.ok().flatten();
        super::ws::terminal(socket, session).await;
    })
}

// ---------- Files: a saved server ----------

fn need_session(id: &str) -> R<Arc<sessions::FileSession>> {
    sessions::get(id).ok_or_else(|| fail(StatusCode::CONFLICT, "Not connected. Click Connect first."))
}

/// Runs `f` on the browsing connection of a Files session, off the async threads.
async fn with_session<T: Send + 'static>(id: String, f: impl Fn(&mut dyn fs::RemoteFs) -> Result<T, String> + Send + 'static) -> R<T> {
    blocking(move || sessions::with(&id, f)).await?.map_err(session_fail)
}

fn remote_arg(v: &Value, key: &str) -> R<String> {
    fs::remote_path(str_of(v, key)).map_err(Fail::from)
}

fn entry_json(e: &fs::Entry) -> Value {
    json!({ "name": e.name, "dir": e.dir, "link": e.link, "size": e.size, "mtime": e.mtime, "mode": e.mode, "perms": e.perms() })
}

/// A name from a listing that a page may join to its folder: never one that climbs out of it.
fn listable(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0'])
}

async fn files_connect(Path(id): Path<String>, body: Bytes) -> R {
    let trust = loose(&body).get("trustHostKey").and_then(Value::as_str).map(String::from);
    let v = find_server(id.clone()).await?;
    match blocking(move || sessions::connect(&v, trust)).await? {
        Ok((home, trusted)) => {
            remember_trusted(&id, trusted).await;
            ok(json!({ "connected": true, "home": home }))
        }
        Err(e) => Err(connect_fail(&id, e).await),
    }
}

async fn files_disconnect(Path(id): Path<String>) -> R {
    find_server(id.clone()).await?;
    transfers::cancel_server(&id);
    sessions::disconnect(&id);
    no_content()
}

async fn files_list(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let s = need_session(&id)?;
    let path = match str_of(&body, "path") {
        "" => s.home.clone(),
        p => fs::remote_path(p)?,
    };
    let p = path.clone();
    let entries = with_session(id, move |f| f.list(&p)).await?;
    let list: Vec<Value> = entries.iter().filter(|e| listable(&e.name)).map(entry_json).collect();
    no_store(json!({ "path": path, "parent": fs::remote_parent(&path), "entries": list }))
}

async fn files_mkdir(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let p = remote_arg(&body, "path")?;
    local::valid_name(fs::remote_name(&p))?;
    with_session(id, move |f| f.mkdir(&p)).await?;
    no_content()
}

async fn files_rename(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let (from, to) = (remote_arg(&body, "from")?, remote_arg(&body, "to")?);
    if from == "/" || to == "/" {
        return Err(fail(StatusCode::BAD_REQUEST, "The root folder cannot be renamed."));
    }
    if to.starts_with(&format!("{from}/")) {
        return Err(fail(StatusCode::BAD_REQUEST, "A folder cannot go inside itself."));
    }
    local::valid_name(fs::remote_name(&to))?;
    with_session(id, move |f| f.rename(&from, &to)).await?;
    no_content()
}

/// "755", 493 or "0755".
fn mode_of(v: &Value) -> R<u32> {
    let m = match v.get("mode") {
        Some(Value::String(t)) => u32::from_str_radix(t.trim(), 8).ok(),
        Some(Value::Number(n)) => n.as_u64().map(|x| x as u32),
        _ => None,
    };
    m.filter(|m| *m <= 0o7777).ok_or_else(|| fail(StatusCode::BAD_REQUEST, "Mode must be octal, e.g. 755."))
}

async fn files_chmod(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let p = remote_arg(&body, "path")?;
    let mode = mode_of(&body)?;
    with_session(id, move |f| f.chmod(&p, mode)).await?;
    no_content()
}

async fn files_delete(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let mut items = Vec::new();
    for it in body.get("items").and_then(Value::as_array).cloned().unwrap_or_default() {
        let p = remote_arg(&it, "path")?;
        if p == "/" {
            return Err(fail(StatusCode::BAD_REQUEST, "The root folder cannot be deleted."));
        }
        // a link to a folder is removed as a link, never emptied
        items.push((p, flag(&it, "dir") && !flag(&it, "link")));
    }
    if items.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "Nothing to delete."));
    }
    with_session(id, move |f| items.iter().try_for_each(|(p, dir)| if *dir { f.remove_dir(p) } else { f.remove_file(p) })).await?;
    no_content()
}

async fn files_read_text(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let p = remote_arg(&body, "path")?;
    let p2 = p.clone();
    let (content, size) = with_session(id, move |f| {
        let name = fs::remote_name(&p2).to_string();
        let (dir, size) = f.stat(&p2).ok_or_else(|| format!("{name} does not exist."))?;
        if dir {
            return Err(format!("{name} is a folder."));
        }
        if size.unwrap_or(0) > fs::TEXT_LIMIT {
            return Err(format!("{name} is too big to edit here (limit 5 MB). Download it instead."));
        }
        let data = f.read(&p2, fs::TEXT_LIMIT)?;
        Ok((fs::decode_text(&data, &name)?, data.len()))
    })
    .await?;
    no_store(json!({ "path": p, "content": content, "size": size }))
}

async fn files_write_text(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>, data: Bytes) -> R {
    let p = fs::remote_path(q.get("path").map(String::as_str).unwrap_or(""))?;
    if data.len() as u64 > fs::TEXT_LIMIT {
        return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "The text is too big to save here (limit 5 MB)."));
    }
    with_session(id, move |f| f.write(&p, &data)).await?;
    no_content()
}

/// Queues transfers and answers with the new jobs.
fn queue(server: &Value, direction: Direction, items: &[(String, String)], root: bool) -> R<Value> {
    let before: std::collections::HashSet<String> = transfers::list().into_iter().map(|j| j.id).collect();
    transfers::transfer(&server::id(server), &server::name(server), &server::color(server), direction, items, root).map_err(session_fail)?;
    let staging = staging_root().to_string_lossy().into_owned();
    Ok(Value::Array(transfers::list().iter().filter(|j| !before.contains(&j.id)).map(|j| job_json(j, &staging)).collect()))
}

fn needs_sudo_for_root() -> Option<Fail> {
    (!crate::sudo::is_root() && !crate::sudo::typed()).then(|| fail_with(StatusCode::FORBIDDEN, "Transfers as root need the sudo password.", json!({ "needsSudo": true })))
}

async fn files_transfer(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let direction = match str_of(&body, "direction") {
        "upload" => Direction::Upload,
        "download" => Direction::Download,
        _ => return Err(fail(StatusCode::BAD_REQUEST, "direction must be upload or download.")),
    };
    let root = flag(&body, "root");
    if root {
        // asked now, not from inside a queued transfer
        if let Some(f) = needs_sudo_for_root() {
            return Err(f);
        }
    }
    let items: Vec<(String, String)> = body.get("items").and_then(Value::as_array).cloned().unwrap_or_default().iter().map(|i| (str_of(i, "local").to_string(), str_of(i, "remote").to_string())).collect();
    let srv = find_server(id).await?;
    created(queue(&srv, direction, &items, root)?)
}

// ---------- the transfer queue ----------

async fn list_transfers() -> R {
    no_store(transfers_list())
}

async fn clear_transfers() -> R {
    transfers::clear_finished();
    no_content()
}

async fn cancel_transfer(Path(job): Path<String>) -> R {
    transfers::cancel(&job);
    no_content()
}

/// Queues a failed or cancelled transfer again (an interrupted SFTP file goes on from where it stopped).
async fn retry_transfer(Path(job): Path<String>) -> R {
    let staging = format!("{}/", staging_root().display());
    let gone = transfers::list().into_iter().find(|j| j.id == job).is_some_and(|j| j.local.starts_with(&staging) && !std::path::Path::new(&j.local).nx_exists());
    if gone {
        return Err(fail(StatusCode::GONE, "The file sent from the browser is no longer here: send it again."));
    }
    transfers::retry(&job).map_err(session_fail)?;
    no_content()
}

// ---------- browser uploads: chunks into a staging folder ----------

/// Where browser uploads wait (next to the app's data, on disk: /tmp is often in memory). Private to this user.
fn staging_root() -> PathBuf {
    crate::store::data_dir().join("web-uploads")
}

fn valid_batch(b: &str) -> bool {
    (8..=64).contains(&b.len()) && b.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// The staging folder of one upload (a batch: the files and folders of one drop or pick).
fn batch_dir(batch: &str) -> R<PathBuf> {
    if !valid_batch(batch) {
        return Err(fail(StatusCode::BAD_REQUEST, "Bad upload id."));
    }
    Ok(staging_root().join(batch))
}

/// A relative path from the browser ("folder/sub/file.txt"), each part a valid file name.
fn rel_path(rel: &str) -> R<PathBuf> {
    let parts: Vec<&str> = rel.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.len() > 64 || rel.len() > 4096 {
        return Err(fail(StatusCode::BAD_REQUEST, "Bad file name."));
    }
    let mut out = PathBuf::new();
    for p in parts {
        out.push(local::valid_name(p).map_err(Fail::from)?);
    }
    Ok(out)
}

fn make_private_dir(dir: &std::path::Path) -> Result<(), String> {
    use crate::os::posix::fs::{DirBuilderExt, PermissionsExt};
    let root = staging_root();
    crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    let _ = crate::os::fs::set_permissions(&root, crate::os::fs::Permissions::from_mode(0o700));
    crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(|e| format!("{}: {e}", dir.display()))
}

/// Uploads left behind (a closed page, a failed transfer nobody retried) go after a day.
fn sweep_staging() {
    let busy: Vec<String> = transfers::list().into_iter().filter(|j| j.state.active()).map(|j| j.local).collect();
    let Ok(rd) = crate::os::fs::read_dir(staging_root()) else { return };
    for e in rd.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(24 * 3600));
        let p = e.path();
        let prefix = format!("{}/", p.display());
        if old && !busy.iter().any(|l| l.starts_with(&prefix)) {
            let _ = crate::os::fs::remove_dir_all(&p);
        }
    }
}

/// PUT /api/uploads/BATCH?rel=folder/file.txt&offset=N: appends one chunk. The offset must be where the file ends
/// now (409 with the size otherwise, so a page can go on from there).
async fn upload_chunk(Path(batch): Path<String>, Query(q): Query<HashMap<String, String>>, data: Bytes) -> R {
    let dir = batch_dir(&batch)?;
    let rel = rel_path(q.get("rel").map(String::as_str).unwrap_or(""))?;
    let offset: u64 = q.get("offset").and_then(|o| o.parse().ok()).unwrap_or(0);
    let r = blocking(move || -> Result<u64, (StatusCode, String, Option<u64>)> {
        let bad = |e: String| (StatusCode::BAD_REQUEST, e, None);
        let fresh = !dir.nx_exists();
        let file = dir.join(&rel);
        make_private_dir(file.parent().unwrap_or(&dir)).map_err(bad)?;
        if fresh {
            sweep_staging();
        }
        let size = crate::os::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
        if size != offset {
            return Err((StatusCode::CONFLICT, format!("The upload is at {size} bytes, not {offset}."), Some(size)));
        }
        use std::io::Write;
        let mut f = crate::os::fs::OpenOptions::new().create(true).append(true).open(&file).map_err(|e| bad(format!("{}: {e}", file.display())))?;
        f.write_all(&data).map_err(|e| bad(format!("Cannot write the upload: {e}")))?;
        Ok(size + data.len() as u64)
    })
    .await?;
    match r {
        Ok(size) => ok(json!({ "size": size })),
        Err((s, m, Some(size))) => Err(fail_with(s, m, json!({ "size": size }))),
        Err((s, m, None)) => Err(fail(s, m)),
    }
}

async fn upload_cancel(Path(batch): Path<String>) -> R {
    let dir = batch_dir(&batch)?;
    let _ = blocking(move || crate::os::fs::remove_dir_all(&dir)).await?;
    no_content()
}

/// The top items of a batch (what the user dropped or picked: files and whole folders).
fn batch_items(dir: &std::path::Path) -> R<Vec<(String, PathBuf)>> {
    let rd = crate::os::fs::read_dir(dir).map_err(|_| fail(StatusCode::NOT_FOUND, "Nothing was uploaded (or it was cleaned up): send it again."))?;
    let mut out: Vec<(String, PathBuf)> = rd.flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).collect();
    out.sort();
    if out.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "Nothing was uploaded."));
    }
    Ok(out)
}

/// Removes a batch's staging folder once its transfers are over (done or cancelled, or cleared from the list).
fn clean_when_done(dir: PathBuf) {
    std::thread::spawn(move || {
        let prefix = format!("{}/", dir.display());
        let started = std::time::Instant::now();
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let jobs: Vec<Job> = transfers::list().into_iter().filter(|j| j.local.starts_with(&prefix)).collect();
            if jobs.iter().all(|j| matches!(j.state, JobState::Done | JobState::Cancelled)) {
                let _ = crate::os::fs::remove_dir_all(&dir);
                return;
            }
            // a failed one may be retried; the sweep takes it after a day
            if started.elapsed() > Duration::from_secs(24 * 3600) {
                return;
            }
        }
    });
}

/// POST /api/files/ID/upload-commit {batch, dir}: what was sent goes to the server folder through the transfer queue
/// (with progress, and a folder as one stream).
async fn files_upload_commit(Path(id): Path<String>, Json(body): Json<Value>) -> R {
    let dir = batch_dir(str_of(&body, "batch"))?;
    let target = remote_arg(&body, "dir")?;
    let srv = find_server(id).await?;
    let items: Vec<(String, String)> = batch_items(&dir)?.into_iter().map(|(name, p)| (p.to_string_lossy().into_owned(), fs::join_remote(&target, &name))).collect();
    let jobs = queue(&srv, Direction::Upload, &items, false)?;
    clean_when_done(dir);
    created(jobs)
}

/// The old one-request upload (PUT /api/files/ID/upload?dir=&name=, the file as the body): queued like a chunked one.
async fn files_upload_single(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>, data: Bytes) -> R {
    need_session(&id)?;
    let target = fs::remote_path(q.get("dir").map(String::as_str).unwrap_or(""))?;
    let name = local::valid_name(q.get("name").map(String::as_str).unwrap_or(""))?;
    let dir = staging_root().join(crate::agents::uuid());
    let (d2, n2) = (dir.clone(), name.clone());
    blocking(move || -> Result<(), String> {
        make_private_dir(&d2)?;
        crate::os::fs::write(d2.join(&n2), &data).map_err(|e| format!("Upload failed: {e}"))
    })
    .await??;
    let srv = find_server(id).await?;
    let local_file = dir.join(&name).to_string_lossy().into_owned();
    let jobs = queue(&srv, Direction::Upload, &[(local_file, fs::join_remote(&target, &name))], false)?;
    clean_when_done(dir);
    created(jobs.get(0).cloned().unwrap_or(Value::Null))
}

/// POST /api/local/upload-commit {batch, dir, root, overwrite}: what was sent goes into a folder of this machine.
async fn local_upload_commit(Json(body): Json<Value>) -> R {
    let dir = batch_dir(str_of(&body, "batch"))?;
    let target = local::local_path(str_of(&body, "dir"))?;
    let (root, overwrite) = (flag(&body, "root"), flag(&body, "overwrite"));
    let items = batch_items(&dir)?;
    let n = blocking(move || -> Result<usize, Fail> {
        let clash: Vec<String> = items.iter().filter(|(n, _)| target.join(n).symlink_metadata().is_ok()).map(|(n, _)| n.clone()).collect();
        if !clash.is_empty() && !overwrite {
            return Err(fail_with(StatusCode::CONFLICT, format!("Already in {}: {}", target.display(), clash.join(", ")), json!({ "exists": clash })));
        }
        for (name, from) in &items {
            let to = target.join(name);
            if root {
                local::root_move_in(from, &to.to_string_lossy())?;
            } else {
                move_merge(from, &to).map_err(Fail::from)?;
            }
        }
        let _ = crate::os::fs::remove_dir_all(&dir);
        Ok(items.len())
    })
    .await??;
    created(json!({ "count": n }))
}

/// Moves a file or folder into place; a folder that is there already gets the new files (same names replaced).
fn move_merge(from: &std::path::Path, to: &std::path::Path) -> Result<(), String> {
    let name = || to.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match (from.nx_is_dir(), to.symlink_metadata().ok()) {
        (_, None) => crate::os::fs::rename(from, to).map_err(|e| format!("{}: {}", name(), local::io_reason(&e))),
        (true, Some(m)) if m.nx_is_dir() => {
            for e in crate::os::fs::read_dir(from).map_err(|e| e.to_string())?.flatten() {
                move_merge(&e.path(), &to.join(e.file_name()))?;
            }
            Ok(())
        }
        (false, Some(m)) if !m.nx_is_dir() => crate::os::fs::rename(from, to).map_err(|e| format!("{}: {}", name(), local::io_reason(&e))),
        _ => Err(format!("{} is there already as a {}.", name(), if from.nx_is_dir() { "file" } else { "folder" })),
    }
}

// ---------- downloads to the browser ----------

/// `attachment` with the name as plain ASCII and as UTF-8 (RFC 6266).
fn disposition(name: &str) -> String {
    let ascii: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || " ._-()[]+,".contains(c) { c } else { '_' }).collect();
    let mut enc = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"._-".contains(&b) {
            enc.push(b as char);
        } else {
            enc.push_str(&format!("%{b:02X}"));
        }
    }
    format!("attachment; filename=\"{ascii}\"; filename*=UTF-8''{enc}")
}

/// A reader that tells the browser when the end came from an error: the last read fails instead of ending, so the
/// download shows as failed (a half archive must not look complete).
struct Guarded {
    inner: tokio::io::DuplexStream,
    failed: Arc<AtomicBool>,
}

impl tokio::io::AsyncRead for Guarded {
    fn poll_read(mut self: std::pin::Pin<&mut Self>, cx: &mut std::task::Context<'_>, buf: &mut tokio::io::ReadBuf<'_>) -> std::task::Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let r = std::pin::Pin::new(&mut self.inner).poll_read(cx, buf);
        if let std::task::Poll::Ready(Ok(())) = r {
            if buf.filled().len() == before && self.failed.load(Ordering::SeqCst) {
                return std::task::Poll::Ready(Err(std::io::Error::other("the download failed on the server")));
            }
        }
        r
    }
}

/// A body fed by blocking work: `produce` reads from its source and returns Ok(()) when it ended well. `after` runs
/// when it is over (cleanup of a temporary copy).
fn streamed(produce: impl FnOnce(&mut dyn FnMut(&[u8]) -> bool) -> Result<(), String> + Send + 'static, after: impl FnOnce() + Send + 'static) -> Body {
    let (rd, mut wr) = tokio::io::duplex(256 * 1024);
    let failed = Arc::new(AtomicBool::new(false));
    let f2 = failed.clone();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        use tokio::io::AsyncWriteExt;
        let r = {
            let mut send = |chunk: &[u8]| handle.block_on(wr.write_all(chunk)).is_ok();
            produce(&mut send)
        };
        if let Err(e) = r {
            eprintln!("neximus: download: {e}");
            f2.store(true, Ordering::SeqCst);
        }
        let _ = handle.block_on(wr.shutdown());
        drop(wr);
        after();
    });
    let reader = Guarded { inner: rd, failed };
    Body::from_stream(tokio_util::codec::FramedRead::new(reader, tokio_util::codec::BytesCodec::new()))
}

/// Copies a reader into the body (false when the browser went away).
fn pump_reader(r: &mut dyn Read, send: &mut dyn FnMut(&[u8]) -> bool) -> Result<bool, String> {
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) => return Ok(true),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e.to_string()),
        };
        if !send(&buf[..n]) {
            return Ok(false);
        }
    }
}

fn download_response(name: &str, size: Option<u64>, gz: bool, body: Body) -> Response {
    let mut r = Response::builder()
        .header(header::CONTENT_TYPE, if gz { "application/gzip" } else { "application/octet-stream" })
        .header(header::CONTENT_DISPOSITION, disposition(name))
        .header(header::CACHE_CONTROL, "no-store");
    if let Some(n) = size {
        r = r.header(header::CONTENT_LENGTH, n);
    }
    r.body(body).unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

/// `tar` of one folder, gzipped, to stdout (run on the server through SSH, by sh whatever the login shell is).
fn tar_command(parent: &str, name: &str) -> String {
    xfer::sh(&format!("tar -czf - -C {} {}", xfer::shq(parent), xfer::shq(&format!("./{name}"))))
}

/// GET /api/files/ID/download?path=P: a file as it is, a folder as NAME.tar.gz (SSH servers). `check=1` answers
/// with what would come (JSON) or the error, so the page can show it instead of a broken download.
async fn files_download(Path(id): Path<String>, Query(q): Query<HashMap<String, String>>) -> R {
    let p = fs::remote_path(q.get("path").map(String::as_str).unwrap_or(""))?;
    if p == "/" {
        return Err(fail(StatusCode::BAD_REQUEST, "The root folder cannot be downloaded."));
    }
    let s = need_session(&id)?;
    let p2 = p.clone();
    let (dir, size) = with_session(id.clone(), move |f| f.stat(&p2).ok_or_else(|| format!("{} does not exist.", fs::remote_name(&p2)))).await?;
    let name = fs::remote_name(&p).to_string();
    if dir && s.ssh().is_none() {
        return Err(fail(StatusCode::BAD_REQUEST, "A folder on an FTP server cannot be downloaded as one file: transfer it to this server first (Download), then download it from the left panel."));
    }
    let file_name = if dir { format!("{name}.tar.gz") } else { name.clone() };
    if q.get("check").is_some_and(|c| c == "1") {
        return ok(json!({ "name": file_name, "dir": dir, "size": if dir { None } else { size } }));
    }
    s.touch();
    let body = if dir {
        // a connection of its own: a long stream must not hold up browsing
        let parent = fs::remote_parent(&p).unwrap_or_else(|| "/".into());
        let cmd = tar_command(&parent, &name);
        streamed(
            move |send| {
                let conn = s.connect_more()?;
                let mut ch = conn.session.channel_session().map_err(|e| e.message().to_string())?;
                ch.exec(&cmd).map_err(|e| e.message().to_string())?;
                if !pump_reader(&mut ch, send)? {
                    return Ok(());
                }
                let _ = ch.wait_close();
                match ch.exit_status() {
                    Ok(0) => Ok(()),
                    Ok(c) => Err(format!("tar on the server failed ({c})")),
                    Err(e) => Err(e.message().to_string()),
                }
            },
            || {},
        )
    } else if let Some(conn) = s.ssh() {
        let p3 = p.clone();
        streamed(
            move |send| {
                let sftp = conn.sftp()?;
                let mut file = sftp.open(std::path::Path::new(&p3)).map_err(|e| e.message().to_string())?;
                pump_reader(&mut file, send).map(|_| ())
            },
            || {},
        )
    } else {
        // FTP: fetched into a temporary file first (an FTP login of its own), then sent
        let tmp = staging_root().join(format!("dl-{}", crate::agents::uuid()));
        let (t1, t2, p3) = (tmp.clone(), tmp, p.clone());
        streamed(
            move |send| {
                make_private_dir(&t1)?;
                let local_file = t1.join("file");
                let mut f = s.open()?;
                f.download(&p3, &local_file, &mut |_| true)?;
                let mut file = crate::os::fs::File::open(&local_file).map_err(|e| e.to_string())?;
                pump_reader(&mut file, send).map(|_| ())
            },
            move || {
                let _ = crate::os::fs::remove_dir_all(&t2);
            },
        )
    };
    Ok(download_response(&file_name, if dir { None } else { size }, dir, body))
}

/// GET /api/local/download?path=P[&root=1]: a file of this machine as it is, a folder as NAME.tar.gz. As root, a
/// copy this user can read is made first (and removed after).
async fn local_download(Query(q): Query<HashMap<String, String>>) -> R {
    let p = local::local_path(q.get("path").map(String::as_str).unwrap_or(""))?;
    let root = q.get("root").is_some_and(|r| r == "1");
    if p.parent().is_none() {
        return Err(fail(StatusCode::BAD_REQUEST, "The root folder cannot be downloaded."));
    }
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let ps = p.to_string_lossy().into_owned();
    // what it is: as root through sudo's stat, otherwise directly
    let (dir, size) = if root {
        let ps2 = ps.clone();
        let out = blocking(move || crate::sudo::run("stat", &["-L", "-c", "%s %F", "--", &ps2], None, None)).await?.map_err(|e| Fail::from(RootError::from(e)))?;
        if out.code != 0 {
            return Err(fail(StatusCode::NOT_FOUND, format!("{name} does not exist (or cannot be read).")));
        }
        (out.stdout.contains("directory"), out.stdout.split_whitespace().next().and_then(|s| s.parse::<u64>().ok()))
    } else {
        let m = crate::os::fs::metadata(&p).map_err(|e| fail(StatusCode::NOT_FOUND, format!("{name}: {}", local::io_reason(&e))))?;
        (m.nx_is_dir(), Some(m.len()))
    };
    let file_name = if dir { format!("{name}.tar.gz") } else { name.clone() };
    if q.get("check").is_some_and(|c| c == "1") {
        return ok(json!({ "name": file_name, "dir": dir, "size": if dir { None } else { size } }));
    }
    let tmp = staging_root().join(format!("dl-{}", crate::agents::uuid()));
    let source = if root {
        let (t1, ps2) = (tmp.clone(), ps.clone());
        blocking(move || -> Result<PathBuf, Fail> {
            make_private_dir(&t1).map_err(Fail::from)?;
            Ok(local::root_copy_out(&ps2, &t1)?)
        })
        .await??
    } else {
        p.clone()
    };
    let cleanup = move || {
        let _ = crate::os::fs::remove_dir_all(&tmp);
    };
    let body = if dir {
        let parent = source.parent().map(|x| x.to_path_buf()).unwrap_or_else(|| PathBuf::from("/"));
        let nm = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        streamed(
            move |send| {
                let mut child = crate::os::process::Command::new("tar")
                    .args(["-czf", "-", "-C"])
                    .arg(&parent)
                    .arg(format!("./{nm}"))
                    .stdin(crate::os::process::Stdio::null())
                    .stdout(crate::os::process::Stdio::piped())
                    .stderr(crate::os::process::Stdio::null())
                    .spawn()
                    .map_err(|e| format!("tar: {e}"))?;
                let mut out = child.stdout.take().ok_or("tar: no output")?;
                if !pump_reader(&mut out, send)? {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(());
                }
                match child.wait() {
                    // 1: some files changed while they were read (GNU tar): the archive is still whole
                    Ok(s) if s.code().is_some_and(|c| c <= 1) => Ok(()),
                    Ok(s) => Err(format!("tar failed ({s})")),
                    Err(e) => Err(e.to_string()),
                }
            },
            cleanup,
        )
    } else {
        streamed(
            move |send| {
                let mut file = crate::os::fs::File::open(&source).map_err(|e| local::io_reason(&e))?;
                pump_reader(&mut file, send).map(|_| ())
            },
            cleanup,
        )
    };
    Ok(download_response(&file_name, if dir { None } else { size }, dir, body))
}

// ---------- Files: this machine ----------

fn list_json(path: String, parent: Option<String>, entries: Vec<fs::Entry>) -> Value {
    json!({ "path": path, "parent": parent, "entries": entries.iter().map(entry_json).collect::<Vec<_>>() })
}

async fn local_list(Query(q): Query<HashMap<String, String>>) -> R {
    let dir = q.get("path").cloned().unwrap_or_default();
    let (path, parent, entries) = if q.get("root").is_some_and(|r| r == "1") {
        blocking(move || local::root_list(&dir)).await??
    } else {
        blocking(move || local::list(&dir)).await??
    };
    no_store(list_json(path, parent, entries))
}

async fn local_home() -> R {
    ok(json!({ "path": crate::store::home().to_string_lossy() }))
}

/// A change on this machine: as root through sudo, or as this user.
async fn local_change(root: bool, as_user: impl FnOnce() -> Result<(), String> + Send + 'static, as_root: impl FnOnce() -> Result<(), RootError> + Send + 'static) -> R {
    if root {
        blocking(as_root).await??;
    } else {
        blocking(as_user).await??;
    }
    no_content()
}

fn base_name(p: &str) -> R<String> {
    Ok(local::local_path(p)?.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
}

async fn local_mkdir(Json(body): Json<Value>) -> R {
    let p = str_of(&body, "path").to_string();
    local::valid_name(&base_name(&p)?)?;
    let p2 = p.clone();
    local_change(flag(&body, "root"), move || local::mkdir(&p), move || local::root_mkdir(&p2)).await
}

async fn local_rename(Json(body): Json<Value>) -> R {
    let (from, to) = (str_of(&body, "from").to_string(), str_of(&body, "to").to_string());
    let (a, b) = (local::local_path(&from)?, local::local_path(&to)?);
    if a.parent().is_none() || b.parent().is_none() {
        return Err(fail(StatusCode::BAD_REQUEST, "The root folder cannot be renamed."));
    }
    if b.starts_with(&a) && a != b {
        return Err(fail(StatusCode::BAD_REQUEST, "A folder cannot go inside itself."));
    }
    local::valid_name(&base_name(&to)?)?;
    let (f2, t2) = (from.clone(), to.clone());
    local_change(flag(&body, "root"), move || local::rename(&from, &to), move || local::root_rename(&f2, &t2)).await
}

async fn local_chmod(Json(body): Json<Value>) -> R {
    let p = str_of(&body, "path").to_string();
    let mode = mode_of(&body)?;
    let p2 = p.clone();
    local_change(flag(&body, "root"), move || local::chmod(&p, mode), move || local::root_chmod(&p2, mode)).await
}

/// This user's files go to the Trash; as root they are deleted for good.
async fn local_delete(Json(body): Json<Value>) -> R {
    let paths: Vec<String> = body.get("paths").and_then(Value::as_array).map(|a| a.iter().filter_map(|p| p.as_str().map(String::from)).collect()).unwrap_or_default();
    let p2 = paths.clone();
    local_change(flag(&body, "root"), move || local::trash(&paths), move || local::root_delete(&p2)).await
}

async fn local_read_text(Json(body): Json<Value>) -> R {
    let p = local::local_path(str_of(&body, "path"))?.to_string_lossy().into_owned();
    if flag(&body, "root") {
        let p2 = p.clone();
        let (text, info) = blocking(move || local::root_read_text(&p2)).await??;
        if text.contains('\0') || text.contains('\u{fffd}') {
            return Err(fail(StatusCode::BAD_REQUEST, format!("{} looks like a binary file or is not UTF-8 text. Download it instead.", fs::remote_name(&p))));
        }
        // "uid:gid · 644"
        let (owner, mode) = info.split_once(" · ").map(|(o, m)| (o.to_string(), u32::from_str_radix(m.trim(), 8).ok())).unwrap_or((info.clone(), None));
        return no_store(json!({ "path": p, "content": text, "size": text.len(), "mode": mode, "owner": owner }));
    }
    let p2 = p.clone();
    let (text, mode) = blocking(move || local::read_text(&p2)).await??;
    no_store(json!({ "path": p, "content": text, "size": text.len(), "mode": mode }))
}

async fn local_write_text(Query(q): Query<HashMap<String, String>>, data: Bytes) -> R {
    let p = local::local_path(q.get("path").map(String::as_str).unwrap_or(""))?.to_string_lossy().into_owned();
    if data.len() as u64 > fs::TEXT_LIMIT {
        return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "The text is too big to save here (limit 5 MB)."));
    }
    if q.get("root").is_some_and(|r| r == "1") {
        let text = String::from_utf8(data.to_vec()).map_err(|_| fail(StatusCode::BAD_REQUEST, "Only UTF-8 text can be saved as root."))?;
        blocking(move || local::root_write_text(&p, &text)).await??;
    } else {
        blocking(move || local::write_text(&p, &data)).await??;
    }
    no_content()
}

/// The sudo password of the user Neximus runs as: checked with `sudo -v`, then kept in memory only.
async fn local_sudo(Json(body): Json<Value>) -> R {
    if !crate::sudo::is_root() {
        if !crate::sudo::has_sudo() {
            return Err(fail(StatusCode::BAD_REQUEST, "This machine has no sudo."));
        }
        let pw = str_of(&body, "password").to_string();
        if pw.is_empty() {
            return Err(fail(StatusCode::BAD_REQUEST, "Type the password."));
        }
        blocking(move || crate::sudo::set_password(&pw)).await??;
    }
    ok(local_status())
}

async fn local_sudo_forget() -> R {
    crate::sudo::forget();
    ok(local_status())
}

// ---------- SSH keys ----------

fn key_json(k: &keys::KeyInfo) -> Value {
    json!({
        "name": k.name, "path": k.path, "hasPrivate": k.has_private, "hasPublic": k.has_public, "encrypted": k.encrypted,
        "type": k.public_key.as_deref().and_then(|l| l.split_whitespace().next()),
        "label": k.label, "bits": k.bits, "comment": k.comment, "fingerprint": k.fingerprint, "publicKey": k.public_key,
        "loosePermissions": k.loose_permissions, "mode": k.mode, "modified": k.modified, "usedBy": k.used_by, "inConfig": k.in_config,
    })
}

async fn all_keys() -> R<Vec<keys::KeyInfo>> {
    let servers = on_ui(remote::servers).await?;
    Ok(blocking(move || keys::list(&servers)).await??)
}

async fn keys_list() -> R {
    let list = all_keys().await?;
    no_store(json!({ "dir": server::ssh_dir().to_string_lossy(), "keys": list.iter().map(key_json).collect::<Vec<_>>() }))
}

async fn find_key(name: &str) -> R<keys::KeyInfo> {
    all_keys().await?.into_iter().find(|k| k.name == name).ok_or_else(|| fail(StatusCode::NOT_FOUND, format!("{name} is not in the SSH folder.")))
}

async fn keys_generate(Json(body): Json<Value>) -> R {
    let name = str_of(&body, "name").trim().to_string();
    let kind = match str_of(&body, "type") {
        "" => "ed25519".to_string(),
        t => t.to_string(),
    };
    let bits: Option<u32> = match body.get("bits") {
        Some(Value::Number(n)) => n.as_u64().map(|b| b as u32),
        Some(Value::String(t)) => t.trim().parse().ok(),
        _ => None,
    };
    let (comment, pass) = (str_of(&body, "comment").to_string(), str_of(&body, "passphrase").to_string());
    let n2 = name.clone();
    blocking(move || keys::generate(&n2, &kind, bits, &comment, &pass)).await??;
    created(key_json(&find_key(&name).await?))
}

/// A key from the browser (a file the user picked or dropped): its text, and the .pub that came with it.
async fn keys_import(Json(body): Json<Value>) -> R {
    let name = str_of(&body, "name").trim().to_string();
    let (text, public) = (str_of(&body, "text").to_string(), str_of(&body, "publicText").to_string());
    if text.len() > 64 * 1024 || public.len() > 64 * 1024 {
        return Err(fail(StatusCode::BAD_REQUEST, "That is too big for an SSH key."));
    }
    let n2 = name.clone();
    blocking(move || -> Result<(), String> {
        keys::valid_key_name(&n2)?;
        // keys::import reads a file (and the .pub next to it): a private temporary folder holds them for a moment
        let dir = staging_root().join(format!("key-{}", crate::agents::uuid()));
        make_private_dir(&dir)?;
        let file = dir.join("key");
        let r = (|| {
            use crate::os::posix::fs::OpenOptionsExt;
            let write = |p: &std::path::Path, t: &str| -> Result<(), String> {
                let mut f = crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(p).map_err(|e| e.to_string())?;
                std::io::Write::write_all(&mut f, t.as_bytes()).map_err(|e| e.to_string())
            };
            write(&file, &text)?;
            if !public.trim().is_empty() {
                write(&dir.join("key.pub"), &public)?;
            }
            keys::import(&file, &n2).map_err(|e| e.replace(&file.display().to_string(), "The file"))
        })();
        let _ = crate::os::fs::remove_dir_all(&dir);
        r
    })
    .await??;
    created(key_json(&find_key(&name).await?))
}

async fn keys_public(Path(name): Path<String>) -> R {
    let line = blocking(move || keys::public_key(&name)).await??;
    ok(json!({ "publicKey": line }))
}

/// The private key only when the page says the user confirmed it.
async fn keys_private(Path(name): Path<String>, body: Bytes) -> R {
    if loose(&body).get("confirm") != Some(&Value::Bool(true)) {
        return Err(fail(StatusCode::BAD_REQUEST, "Showing a private key has to be confirmed."));
    }
    let text = blocking(move || keys::private_key(&name)).await??;
    no_store(json!({ "privateKey": text }))
}

async fn keys_comment(Path(name): Path<String>, Json(body): Json<Value>) -> R {
    let c = str_of(&body, "comment").to_string();
    blocking(move || keys::set_comment(&name, &c)).await??;
    ok(json!({ "ok": true }))
}

async fn keys_passphrase(Path(name): Path<String>, Json(body): Json<Value>) -> R {
    let (old, new) = (str_of(&body, "oldPassphrase").to_string(), str_of(&body, "newPassphrase").to_string());
    blocking(move || keys::change_passphrase(&name, &old, &new)).await??;
    ok(json!({ "ok": true }))
}

async fn keys_make_public(Path(name): Path<String>, body: Bytes) -> R {
    let pass = str_of(&loose(&body), "passphrase").to_string();
    blocking(move || keys::make_public(&name, &pass)).await??;
    ok(json!({ "ok": true }))
}

async fn keys_fix_permissions(Path(name): Path<String>) -> R {
    blocking(move || keys::fix_permissions(&name)).await??;
    ok(json!({ "ok": true }))
}

/// Both files go to the desktop's Trash.
async fn keys_delete(Path(name): Path<String>) -> R {
    blocking(move || keys::remove(&name)).await??;
    no_content()
}

/// Another name for a key pair; the saved servers that log in with it follow (as in the desktop app).
async fn keys_rename(Path(old): Path<String>, Json(body): Json<Value>) -> R {
    let new = str_of(&body, "name").trim().to_string();
    if new == old {
        return ok(json!({ "name": new, "serversUpdated": 0, "inConfig": [] }));
    }
    let in_config = find_key(&old).await?.in_config;
    let (o2, n2) = (old.clone(), new.clone());
    blocking(move || keys::rename(&o2, &n2)).await??;
    let n3 = new.clone();
    let moved = on_ui(move || {
        let file = server::ssh_dir().join(&n3).to_string_lossy().into_owned();
        let mut moved = 0;
        for mut srv in remote::servers() {
            if keys::is_key_file(server::s(&srv, "identityFile"), &old) {
                srv["identityFile"] = json!(file);
                let id = server::id(&srv);
                crate::app::with(|a| a.store.put("servers", &id, &srv));
                moved += 1;
            }
        }
        moved
    })
    .await?;
    ok(json!({ "name": new, "serversUpdated": moved, "inConfig": in_config }))
}

/// Adds the public key to ~/.ssh/authorized_keys on a saved server (like ssh-copy-id); useForServer also makes it
/// the server's key file.
async fn keys_install(Path(name): Path<String>, Json(body): Json<Value>) -> R {
    let server_id = str_of(&body, "serverId").to_string();
    let srv = find_server(server_id.clone()).await?;
    if !server::is_ssh(&srv) {
        return Err(fail(StatusCode::BAD_REQUEST, format!("{} is an FTP server: keys are for SSH servers.", server::name(&srv))));
    }
    let (password, trust) = (str_of(&body, "password").to_string(), body.get("trustHostKey").and_then(Value::as_str).map(String::from));
    let n2 = name.clone();
    let s2 = srv.clone();
    let r = blocking(move || -> Result<(bool, Option<String>), ConnectError> {
        let line = keys::public_key(&n2).map_err(ConnectError::Failed)?;
        let mut login = Login::saved(&s2, trust).map_err(ConnectError::Failed)?;
        if !password.is_empty() {
            login.password = password;
        }
        let conn = ssh::connect(&s2, &login)?;
        let script = keys::install_script(&line).map_err(ConnectError::Failed)?;
        let out = conn.exec(&script, Duration::from_secs(20)).map_err(ConnectError::Failed)?;
        if out.code != 0 || !(out.stdout.contains("NEXIMUS-ADDED") || out.stdout.contains("NEXIMUS-ALREADY")) {
            let why = if out.stderr.trim().is_empty() { out.stdout.trim() } else { out.stderr.trim() };
            let last = why.lines().last().map(String::from).unwrap_or_else(|| format!("exit {}", out.code));
            return Err(ConnectError::Failed(format!("The server refused: {last}. (A Unix shell is needed on the server.)")));
        }
        Ok((out.stdout.contains("NEXIMUS-ADDED"), conn.trusted.clone()))
    })
    .await?;
    let (added, trusted) = match r {
        Ok(x) => x,
        Err(e) => return Err(connect_fail(&server_id, e).await),
    };
    remember_trusted(&server_id, trusted).await;
    if flag(&body, "useForServer") {
        if let Ok(k) = find_key(&name).await {
            let sid = server_id.clone();
            on_ui(move || {
                if let Some(mut cur) = remote::find_server(&sid) {
                    cur["identityFile"] = json!(k.path);
                    crate::app::with(|a| a.store.put("servers", &sid, &cur));
                }
            })
            .await?;
        }
    }
    ok(json!({ "added": added, "server": server::name(&srv) }))
}

/// Can this key alone log in to the server? Nothing else (password, agent, other keys) is tried.
async fn keys_test(Path(name): Path<String>, Json(body): Json<Value>) -> R {
    let server_id = str_of(&body, "serverId").to_string();
    let srv = find_server(server_id.clone()).await?;
    let k = find_key(&name).await?;
    if !k.has_private {
        return Err(fail(StatusCode::NOT_FOUND, format!("{name} has no private key here.")));
    }
    let pass = str_of(&body, "passphrase").to_string();
    if k.encrypted == Some(true) && pass.is_empty() {
        return Err(fail_with(StatusCode::BAD_REQUEST, format!("{} is protected by a passphrase.", k.name), json!({ "needsPassphrase": true })));
    }
    let trust = body.get("trustHostKey").and_then(Value::as_str).map(String::from);
    let s2 = srv.clone();
    let path = k.path.clone();
    let r = blocking(move || -> Result<(String, Option<String>), ConnectError> {
        let login = Login { password: String::new(), trust, key_only: Some((PathBuf::from(path), (!pass.is_empty()).then_some(pass))) };
        let conn = ssh::connect(&s2, &login)?;
        let user = conn.exec("whoami 2>/dev/null || echo \"%USERNAME%\"", Duration::from_secs(10)).map(|o| o.stdout.trim().to_string()).unwrap_or_default();
        Ok((user, conn.trusted.clone()))
    })
    .await?;
    let sname = server::name(&srv);
    match r {
        Ok((user, trusted)) => {
            remember_trusted(&server_id, trusted).await;
            ok(json!({ "ok": true, "user": user, "server": sname }))
        }
        Err(ConnectError::Auth { trusted, .. }) => {
            remember_trusted(&server_id, trusted).await;
            ok(json!({ "ok": false, "error": format!("{sname} does not accept {name} (yet). Use \"Install on server\" first.") }))
        }
        Err(e) => Err(connect_fail(&server_id, e).await),
    }
}

// ---------- authorized_keys, known_hosts, config ----------

fn version_arg(v: &Value) -> Option<String> {
    v.get("version").and_then(Value::as_str).map(String::from)
}

/// A line index from the path ("That line is no longer there" for anything else).
fn index_of(i: &str) -> R<usize> {
    i.parse().map_err(|_| fail(StatusCode::NOT_FOUND, "That line is no longer there. Reload."))
}

/// A file changed by someone else since the page read it: 409, as the old server said.
fn file_fail(e: String) -> Fail {
    if e.contains("changed") || e.contains("no longer there") {
        fail(StatusCode::CONFLICT, e)
    } else {
        fail(StatusCode::BAD_REQUEST, e)
    }
}

fn authorized_json() -> Result<Value, String> {
    let a = keys::authorized()?;
    let entries: Vec<Value> = a
        .entries
        .iter()
        .map(|e| {
            if e.invalid {
                json!({ "index": e.index, "raw": e.raw, "invalid": true })
            } else {
                json!({
                    "index": e.index, "enabled": e.enabled, "invalid": false, "raw": e.raw,
                    "options": e.key.options, "type": e.key.key_type, "data": e.key.data, "comment": e.key.comment,
                    "fingerprint": e.key.fingerprint, "bits": e.key.bits, "label": keys::label(&e.key.key_type),
                })
            }
        })
        .collect();
    Ok(json!({ "file": a.file, "version": a.version, "entries": entries }))
}

async fn authorized_list() -> R {
    no_store(blocking(authorized_json).await??)
}

async fn authorized_add(Json(body): Json<Value>) -> R {
    let line = str_of(&body, "line").to_string();
    let version = version_arg(&body);
    let v = blocking(move || keys::add_authorized(&line, version.as_deref()).and_then(|_| authorized_json())).await?.map_err(file_fail)?;
    created(v)
}

async fn authorized_toggle(Path(index): Path<String>, Json(body): Json<Value>) -> R {
    let i = index_of(&index)?;
    let (enabled, version) = (flag(&body, "enabled"), version_arg(&body));
    ok(blocking(move || keys::set_authorized_enabled(i, enabled, version.as_deref()).and_then(|_| authorized_json())).await?.map_err(file_fail)?)
}

async fn authorized_remove(Path(index): Path<String>, Query(q): Query<HashMap<String, String>>) -> R {
    let i = index_of(&index)?;
    let version = q.get("version").cloned();
    ok(blocking(move || keys::remove_authorized(i, version.as_deref()).and_then(|_| authorized_json())).await?.map_err(file_fail)?)
}

fn known_json(query: &str) -> Result<Value, String> {
    let k = keys::known_hosts(query)?;
    let entries: Vec<Value> = k
        .entries
        .iter()
        .map(|e| {
            json!({
                "index": e.index, "marker": e.marker, "hashed": e.hashed, "hosts": e.hosts, "type": e.key_type, "label": e.label,
                "fingerprint": e.fingerprint, "comment": e.comment, "match": e.matched,
            })
        })
        .collect();
    Ok(json!({ "file": k.file, "version": k.version, "entries": entries }))
}

async fn known_list(Query(q): Query<HashMap<String, String>>) -> R {
    let query = q.get("q").cloned().unwrap_or_default();
    no_store(blocking(move || known_json(&query)).await??)
}

async fn known_remove(Path(index): Path<String>, Query(q): Query<HashMap<String, String>>) -> R {
    let i = index_of(&index)?;
    let version = q.get("version").cloned();
    ok(blocking(move || keys::remove_known(i, version.as_deref()).and_then(|_| known_json(""))).await?.map_err(file_fail)?)
}

/// Every entry of a host, hashed ones too (like ssh-keygen -R).
async fn known_forget(Json(body): Json<Value>) -> R {
    let host = str_of(&body, "host").trim().to_string();
    if host.is_empty() {
        return Err(fail(StatusCode::BAD_REQUEST, "Type a host."));
    }
    let version = version_arg(&body);
    let (removed, mut v) = blocking(move || -> Result<(usize, Value), String> { Ok((keys::forget_host(&host, version.as_deref())?, known_json("")?)) }).await?.map_err(file_fail)?;
    v["removed"] = json!(removed);
    ok(v)
}

fn config_json() -> Result<Value, String> {
    let c = keys::config()?;
    let blocks: Vec<Value> = c
        .blocks
        .iter()
        .map(|b| {
            let fields: serde_json::Map<String, Value> = b.fields.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
            json!({ "index": b.index, "kind": b.kind, "patterns": b.patterns, "start": b.start, "end": b.end, "fields": fields, "other": b.other, "lines": b.lines })
        })
        .collect();
    Ok(json!({ "file": c.file, "version": c.version, "text": c.text, "blocks": blocks }))
}

async fn config_get() -> R {
    no_store(blocking(config_json).await??)
}

/// A Host block from the page's form: { patterns, fields: { HostName, User, Port, IdentityFile, ProxyJump }, other }.
async fn save_host(index: Option<usize>, body: Value) -> R<Value> {
    let block = body.get("block").cloned().unwrap_or(Value::Null);
    let patterns = str_of(&block, "patterns").to_string();
    let fields: Vec<(String, String)> = keys::FORM_KEYS.iter().map(|(_, k)| (k.to_string(), block.get("fields").map(|f| str_of(f, k).to_string()).unwrap_or_default())).collect();
    let other = match block.get("other") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join("\n"),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let version = version_arg(&body);
    blocking(move || keys::save_host(index, &patterns, &fields, &other, version.as_deref()).and_then(|_| config_json())).await?.map_err(file_fail)
}

async fn config_add_host(Json(body): Json<Value>) -> R {
    created(save_host(None, body).await?)
}

async fn config_save_host(Path(index): Path<String>, Json(body): Json<Value>) -> R {
    let i = index_of(&index)?;
    ok(save_host(Some(i), body).await?)
}

async fn config_remove_host(Path(index): Path<String>, Query(q): Query<HashMap<String, String>>) -> R {
    let i = index_of(&index)?;
    let version = q.get("version").cloned();
    ok(blocking(move || keys::remove_host(i, version.as_deref()).and_then(|_| config_json())).await?.map_err(file_fail)?)
}

async fn config_save_text(Json(body): Json<Value>) -> R {
    let text = str_of(&body, "text").to_string();
    if text.len() > 600 * 1024 {
        return Err(fail(StatusCode::PAYLOAD_TOO_LARGE, "That is too big for ~/.ssh/config."));
    }
    let version = version_arg(&body);
    ok(blocking(move || keys::save_config_text(&text, version.as_deref()).and_then(|_| config_json())).await?.map_err(file_fail)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_from_the_browser_stay_inside() {
        assert!(rel_path("a/b/c.txt").is_ok());
        assert!(rel_path("../etc/passwd").is_err());
        assert!(rel_path("a/../../b").is_err());
        assert!(rel_path("").is_err());
        assert!(rel_path("a/\0b").is_err());
        assert_eq!(rel_path("/a//b/").ok(), Some(PathBuf::from("a/b")));
        assert!(valid_batch("0123abcd-ef") && !valid_batch("../x/abcdefg") && !valid_batch("short"));
        assert!(!listable("..") && !listable("a/b") && listable("a b:c"));
    }

    #[test]
    fn download_names() {
        assert_eq!(disposition("a b.txt"), "attachment; filename=\"a b.txt\"; filename*=UTF-8''a%20b.txt");
        assert!(disposition("é\"x").starts_with("attachment; filename=\"__x\""));
        assert_eq!(tar_command("/var/www", "my site"), xfer::sh("tar -czf - -C '/var/www' './my site'"));
    }
}
