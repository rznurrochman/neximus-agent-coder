//! WP6b new pages: VMs (with noVNC) and their Android (AVD) tab, Kubernetes, Guard.
//!
//! These pages exist only in the native app (the Electron app had no such menus), so the API is new: the calls are
//! named after what the desktop views do (src/views/vms.rs, src/k8s/, src/guard/view.rs) and answer JSON, errors as
//! `{ "error": "..." }`. Handlers that touch the app's state run it on the app's thread with `super::on_ui`; blocking
//! work (SSH, QEMU, kubectl, files) runs in `tokio::task::spawn_blocking`; long jobs (a VM starting, a disk copied,
//! a template downloaded) start and the page polls their state.
mod avd;
mod sdk;
mod guard;
mod k8s;
mod vms;

use super::ApiError;
use axum::http::StatusCode;
use axum::Router;

pub fn routes() -> Router {
    Router::new().merge(vms::routes()).merge(avd::routes()).merge(sdk::routes()).merge(k8s::routes()).merge(guard::routes())
}

/// Runs blocking work on tokio's blocking threads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(f).await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The work stopped with an error.".into()))
}

fn str_of<'a>(v: &'a serde_json::Value, key: &str) -> &'a str {
    v.get(key).and_then(serde_json::Value::as_str).unwrap_or("")
}

fn now_ms() -> i64 {
    crate::term::session::now_ms()
}
