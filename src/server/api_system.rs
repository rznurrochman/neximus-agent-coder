//! WP3 System: Linux services, cron, firewall, the monitor, Sites, Proxy, Docker and Podman; the Dependencies page.
//!
//! The same calls (paths, bodies, answers) the web UI's pages make (web/js), done by the desktop app's Rust code.
//! Handlers that touch the app's state run it on the app's thread with `super::on_ui`; blocking work (SSH, files,
//! databases) runs in `tokio::task::spawn_blocking`. One file per menu group under src/server/api_system/.
mod containers;
mod deps;
mod firewall;
mod linux;
mod monitor;
mod netops;
mod tasks;

use super::{on_ui, ApiError};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde_json::{json, Value};

/// The live lists of these menus for `/ws/events` (call them on the app's thread): `linux` (the hosts of Services,
/// Cron Jobs, Firewall, Proxy and Sites), `monitor`, and `docker` / `podman`.
pub use containers::state as container_state;
pub use deps::current_run as deps_run;
pub use linux::state as linux_state;
pub use monitor::state as monitor_state;

pub fn routes() -> Router {
    Router::new().merge(linux::routes()).merge(firewall::routes()).merge(monitor::routes()).merge(netops::routes()).merge(containers::routes()).merge(deps::routes()).merge(tasks::routes())
}

// ---------- answers ----------

/// An error as the pages of these menus expect it: `{ "error": "..." }` with a status, plus what they look for
/// besides (`needsSudo` to ask for the sudo password, `hostKey` to confirm a new SSH host key, `output`).
#[derive(Debug)]
pub struct Fail {
    pub status: StatusCode,
    pub body: Value,
}

impl Fail {
    pub fn new(status: StatusCode, msg: impl Into<String>) -> Fail {
        Fail { status, body: json!({ "error": msg.into() }) }
    }
    pub fn bad(msg: impl Into<String>) -> Fail {
        Fail::new(StatusCode::BAD_REQUEST, msg)
    }
    pub fn not_found(msg: impl Into<String>) -> Fail {
        Fail::new(StatusCode::NOT_FOUND, msg)
    }
    pub fn conflict(msg: impl Into<String>) -> Fail {
        Fail::new(StatusCode::CONFLICT, msg)
    }
    /// Root is needed and sudo wants the password: the page asks for it and sends the request again.
    pub fn sudo(msg: impl Into<String>) -> Fail {
        Fail::new(StatusCode::FORBIDDEN, msg).with("needsSudo", json!(true))
    }
    pub fn with(mut self, key: &str, value: Value) -> Fail {
        self.body[key] = value;
        self
    }
    /// A plain message of the backend: "not connected" is a conflict (409), as the old server answered.
    pub fn msg(m: impl Into<String>) -> Fail {
        let m = m.into();
        if m.starts_with("Not connected") {
            Fail::conflict(m)
        } else {
            Fail::bad(m)
        }
    }
    pub fn message(&self) -> String {
        self.body["error"].as_str().unwrap_or("").to_string()
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

impl From<ApiError> for Fail {
    fn from(e: ApiError) -> Fail {
        Fail::new(e.0, e.1)
    }
}

impl From<String> for Fail {
    fn from(m: String) -> Fail {
        Fail::msg(m)
    }
}

impl From<&str> for Fail {
    fn from(m: &str) -> Fail {
        Fail::msg(m)
    }
}

/// The answer to an unknown SSH host key: 409 with the key, which the page shows to be trusted.
pub fn host_key_fail(fingerprint: &str, kind: &str, host: &str, port: u16, changed: bool) -> Fail {
    Fail::conflict(if changed { "The server host key has CHANGED." } else { "Unknown host key." })
        .with("hostKey", json!({ "fingerprint": fingerprint, "type": kind, "host": host, "port": port, "changed": changed }))
}

impl From<crate::views::services::linux::host::Error> for Fail {
    fn from(e: crate::views::services::linux::host::Error) -> Fail {
        use crate::views::services::linux::host::Error;
        match e {
            Error::NeedsSudo(m) => Fail::sudo(m),
            Error::HostKey(k) => host_key_fail(&k.fingerprint, &k.kind, &k.host, k.port, k.changed),
            Error::Msg(m) => Fail::msg(m),
        }
    }
}

impl From<crate::views::firewall::netops::Fail> for Fail {
    fn from(e: crate::views::firewall::netops::Fail) -> Fail {
        use crate::views::firewall::netops::Fail as F;
        match e {
            F::Sudo(m) => Fail::sudo(m),
            F::HostKey(k) => host_key_fail(&k.fingerprint, &k.key_type, &k.host, k.port, k.changed),
            F::Msg(m) => Fail::msg(m),
            F::Output(m, out) => Fail::msg(m).with("output", json!(out)),
        }
    }
}

impl From<crate::views::docker::containers::http::ApiError> for Fail {
    fn from(e: crate::views::docker::containers::http::ApiError) -> Fail {
        Fail::new(StatusCode::from_u16(e.status).unwrap_or(StatusCode::BAD_REQUEST), e.message)
    }
}

pub type Res<T = Json<Value>> = Result<T, Fail>;

/// Blocking work (SSH, processes, files) off the server's async threads.
pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, Fail> + Send + 'static) -> Result<T, Fail> {
    tokio::task::spawn_blocking(f).await.map_err(|_| Fail::new(StatusCode::INTERNAL_SERVER_ERROR, "The work stopped (an error on the server)."))?
}

/// Work on the app's thread (its saved data, the views' state).
pub async fn ui<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Fail> {
    on_ui(f).await.map_err(Fail::from)
}

/// The JSON body of a request, `{}` when it has none.
pub fn body_of(b: Option<Json<Value>>) -> Value {
    b.map(|j| j.0).filter(|v| v.is_object()).unwrap_or_else(|| json!({}))
}

/// A JSON answer that no cache keeps (state that changes on the server).
pub fn no_store(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

pub fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

pub fn created(v: Value) -> Response {
    (StatusCode::CREATED, Json(v)).into_response()
}

/// A moment (ms since 1970, UTC) as JavaScript's toISOString writes it: the pages parse these with Date.parse.
pub fn iso(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rest = ms.rem_euclid(86_400_000);
    let (y, m, d) = crate::views::services::linux::civil(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rest / 3_600_000, rest / 60_000 % 60, rest / 1000 % 60, rest % 1000)
}

#[cfg(test)]
mod tests {
    #[test]
    fn iso_dates() {
        assert_eq!(super::iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(super::iso(20_772 * 86_400_000 + 3_723_004), "2026-11-15T01:02:03.004Z");
    }
}
