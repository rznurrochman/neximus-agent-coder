//! Background tasks for the web version (web/js/tasks.js): the items, the history and the totals, and the actions.
//! Everything runs on the app's thread (the registries are the menus' own state); live updates of the indicator come
//! with /ws/events ("tasks"), the notification of a long job that ended with /ws/notify ("tasks").
//!
//! - `GET /api/tasks?seen=MS` — `{at, items, history, totals, indicator, notify}` (crate::tasks::state_json)
//! - `POST /api/tasks/{id}/cancel`, `POST /api/tasks/{id}/retry`, `GET /api/tasks/{id}/log` — `{text}`
//! - `POST /api/tasks/{id}/children/{pid}/stop` — one process of an agent's tree
//! - `POST /api/tasks/history/clear`, `PUT /api/tasks/notify` `{on}`
use super::{body_of, no_store, ui, Fail, Res};
use axum::extract::{Path, Query};
use axum::response::Response;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn routes() -> Router {
    Router::new()
        .route("/api/tasks", get(list))
        .route("/api/tasks/history/clear", post(clear))
        .route("/api/tasks/notify", put(set_notify))
        .route("/api/tasks/{id}/cancel", post(|Path(id): Path<String>| act(id, "cancel")))
        .route("/api/tasks/{id}/retry", post(|Path(id): Path<String>| act(id, "retry")))
        .route("/api/tasks/{id}/log", get(log))
        .route("/api/tasks/{id}/children/{pid}/stop", post(stop_child))
}

async fn list(Query(q): Query<HashMap<String, String>>) -> Res<Response> {
    let seen: i64 = q.get("seen").and_then(|s| s.parse().ok()).unwrap_or(0);
    let v = ui(move || {
        crate::tasks::watch();
        crate::tasks::state_json(seen)
    })
    .await?;
    Ok(no_store(v))
}

async fn act(id: String, what: &'static str) -> Res<Response> {
    let r = ui(move || if what == "cancel" { crate::tasks::cancel(&id) } else { crate::tasks::retry(&id) }).await?;
    r.map_err(Fail::bad)?;
    Ok(no_store(json!({ "ok": true })))
}

async fn log(Path(id): Path<String>) -> Res {
    let text = ui(move || crate::tasks::log(&id)).await?.map_err(Fail::not_found)?;
    Ok(Json(json!({ "text": text })))
}

async fn stop_child(Path((id, pid)): Path<(String, u32)>) -> Res {
    let agent = id.strip_prefix("agent:").map(String::from).ok_or_else(|| Fail::bad("Only an agent's processes can be stopped here."))?;
    ui(move || crate::tasks::sources::agents::stop_child(&agent, pid)).await?.map_err(Fail::bad)?;
    Ok(Json(json!({ "ok": true })))
}

async fn clear() -> Res {
    ui(crate::tasks::clear_finished).await?;
    Ok(Json(json!({ "ok": true })))
}

async fn set_notify(b: Option<Json<Value>>) -> Res {
    let on = body_of(b)["on"].as_bool().ok_or_else(|| Fail::bad("Send {\"on\": true|false}."))?;
    ui(move || crate::tasks::set_notify(on)).await?;
    Ok(Json(json!({ "ok": true, "on": on })))
}
