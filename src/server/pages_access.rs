//! WP6a new pages: Remote Access, VPS setup, SSH help, Tools (ports, tasks, HTTP, .env).
//!
//! These menus exist only in the native app (the Electron app had none), so their calls are new; each is done by
//! the desktop app's Rust code (src/access, src/vps, src/sshhelp, src/tools). The glue the desktop views keep in
//! their widgets (the wizard of a PC, the steps of a VPS run, the runs of a task...) lives here, one file per page:
//!
//! - `access`: /api/access/... and /ws/access/vnc (a VNC connection as a WebSocket for noVNC)
//! - `vps`: /api/vps/... and /ws/vps/term (the terminal of a live run)
//! - `sshhelp`: /api/sshhelp/...
//! - `tools`: /api/tools/... and /ws/tools/term (the terminal of a task)
//!
//! Handlers that touch the app's state run it on the app's thread with `super::on_ui`; blocking work (SSH, files,
//! processes, the Cloudflare API) runs in `tokio::task::spawn_blocking` or on a thread of its own for long jobs,
//! which the pages poll.
mod access;
mod sshhelp;
mod tools;
mod vps;

use super::{ApiError, ApiResult};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};

pub fn routes() -> Router {
    Router::new().merge(access::routes()).merge(vps::routes()).merge(sshhelp::routes()).merge(tools::routes())
}

// ---------- small helpers shared by the four pages ----------

type R = ApiResult<Response>;

fn ok(v: Value) -> R {
    Ok(Json(v).into_response())
}

/// An answer that holds a secret: never cached.
fn no_store(v: Value) -> R {
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response())
}

/// An error with more fields than `error` (a host key to confirm, the problems of a command...).
fn fail_with(status: StatusCode, msg: impl Into<String>, extra: Value) -> R {
    let mut v = json!({ "error": msg.into() });
    if let (Value::Object(o), Value::Object(e)) = (&mut v, extra) {
        o.extend(e);
    }
    Ok((status, Json(v)).into_response())
}

/// Runs blocking work (SSH, disks, processes) on tokio's blocking threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> ApiResult<T> {
    tokio::task::spawn_blocking(f).await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The work stopped with an error.".into()))
}

/// A file for the browser to save (the web replacement of the desktop app's "Save…" dialogs).
fn download(name: &str, content_type: &str, data: Vec<u8>) -> R {
    let safe: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || "._-".contains(c) { c } else { '_' }).collect();
    Ok((
        [
            (header::CONTENT_TYPE, content_type.to_string()),
            (header::CONTENT_DISPOSITION, format!("attachment; filename=\"{safe}\"")),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        data,
    )
        .into_response())
}

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// Runs `f` on the app's thread from a plain thread (a long job's worker) and waits for it.
fn ui_sync<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    crate::rt::post(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(30)).ok()
}

/// A host key to confirm, as the pages of WP2 get it (409 + hostKey; the page asks, then sends trustHostKey).
fn host_key_fail(k: &crate::remote::ssh::HostKey) -> R {
    let msg = if k.changed { format!("The host key of {} has changed.", k.host) } else { format!("{} is not known yet: check its host key.", k.host) };
    fail_with(StatusCode::CONFLICT, msg, json!({ "hostKey": { "fingerprint": k.fingerprint, "type": k.key_type, "host": k.host, "port": k.port, "changed": k.changed } }))
}
