//! The projects folders of the server (Settings of the web version): every agent's folder lives in one of them, by
//! name, so the desktop's Workspace files and Sync find the same project on both sides. Changing a folder's path
//! moves its projects there and the agents along (stopped first).
//!
//!   GET  /api/projects-folders        the folders: [{name, path, exists, agents}]
//!   POST /api/projects-folders/plan   {folders: {name: path}} -> what the change does (moves, agents, new folders)
//!   POST /api/projects-folders        {folders} -> does it: {moved, agents, stopped, error?, folders}
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{on_ui, ApiError, ApiResult};
use crate::app;
use crate::sync::config::Config;
use crate::sync::projects;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

pub fn routes() -> Router {
    Router::new().route("/api/projects-folders", get(list).post(change)).route("/api/projects-folders/plan", post(plan))
}

async fn list() -> ApiResult<Json<Value>> {
    let agents = on_ui(|| app::with(|a| a.store.items("agents"))).await?;
    let cfg = Config::load();
    let folders: Vec<Value> = cfg
        .projects()
        .into_iter()
        .map(|(name, path)| {
            let n = agents.iter().filter(|a| cfg.in_projects(a["folder"].as_str().unwrap_or("")).is_some_and(|(x, _)| x == name)).count();
            json!({ "name": name, "exists": std::path::Path::new(&path).nx_is_dir(), "path": path, "agents": n })
        })
        .collect();
    Ok(Json(json!({ "folders": folders })))
}

#[derive(serde::Deserialize)]
struct Body {
    folders: BTreeMap<String, String>,
}

/// The change, with the agents that run now marked (they are stopped before the move).
async fn planned(wanted: BTreeMap<String, String>) -> ApiResult<projects::Change> {
    let (agents, live) = on_ui(|| app::with(|a| {
        let agents = a.store.items("agents");
        let live: Vec<String> = agents.iter().filter_map(|g| g["id"].as_str()).filter(|id| a.manager.is_live(id)).map(String::from).collect();
        (agents, live)
    }))
    .await?;
    let mut change = tokio::task::spawn_blocking(move || projects::plan(&Config::load(), &wanted, &agents)).await.map_err(|e| ApiError::bad(e.to_string()))??;
    for a in &mut change.agents {
        a.running = live.contains(&a.id);
    }
    Ok(change)
}

async fn plan(Json(body): Json<Body>) -> ApiResult<Json<Value>> {
    Ok(Json(json!(planned(body.folders).await?)))
}

async fn change(Json(body): Json<Body>) -> ApiResult<Json<Value>> {
    let change = planned(body.folders).await?;
    // the agents in a moving folder are stopped first: a process working in a folder that moves would go on in a
    // folder that is gone
    let running: Vec<(String, String)> = change.agents.iter().filter(|a| a.running).map(|a| (a.id.clone(), a.name.clone())).collect();
    if !running.is_empty() {
        let ids: Vec<String> = running.iter().map(|r| r.0.clone()).collect();
        let stop_ids = ids.clone();
        on_ui(move || app::with(|a| stop_ids.iter().for_each(|id| a.manager.stop(id)))).await?;
        let mut left = ids.clone();
        for _ in 0..40 {
            let check = ids.clone();
            left = on_ui(move || app::with(|a| check.into_iter().filter(|id| a.manager.is_live(id)).collect::<Vec<_>>())).await?;
            if left.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        if !left.is_empty() {
            let names: Vec<&str> = running.iter().filter(|r| left.contains(&r.0)).map(|r| r.1.as_str()).collect();
            return Err(ApiError::bad(format!("These agents did not stop: {}. Stop them, then try again (nothing was moved).", names.join(", "))));
        }
    }
    let c = change.clone();
    let done = tokio::task::spawn_blocking(move || projects::apply(&c)).await.map_err(|e| ApiError::bad(e.to_string()))?;
    on_ui(|| app::with(|a| a.reload_agents())).await?;
    let stopped: Vec<String> = running.into_iter().map(|r| r.1).collect();
    Ok(Json(json!({ "moved": done.moved, "agents": done.agents, "stopped": stopped, "error": done.error, "folders": Config::load().projects() })))
}
