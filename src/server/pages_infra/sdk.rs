//! The Android SDK Manager of Help › Dependencies over HTTP (the phone app's Dependencies tab; the backend is
//! src/vms/avd/pkgs.rs). Packages are listed (installed and offered, with updates, sizes and licences), a ticked set
//! is planned (dependencies, download size, licences to accept, warnings) and applied as one job; jobs are those of
//! /api/avd/jobs (kind `sdk-*`). Every backend call blocks, so it runs in `spawn_blocking`.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::blocking;
use std::path::Path;
use crate::server::{ApiError, ApiResult};
use crate::views::vms::vmcore::avd::{self, avds, json as aj, pkgs};
use axum::extract::Query;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

pub fn routes() -> Router {
    Router::new()
        .route("/api/deps/android", get(listing))
        .route("/api/deps/android/plan", post(plan))
        .route("/api/deps/android/apply", post(apply))
        .route("/api/deps/android/update", post(update))
        .route("/api/deps/android/licences", post(licences))
        .route("/api/deps/android/settings", get(settings_get).post(settings_set))
}

fn strings(b: &Value, key: &str) -> ApiResult<Vec<String>> {
    let v: Vec<String> = b.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    if let Some(bad) = v.iter().find(|p| !pkgs::valid_path(p)) {
        return Err(ApiError::bad(format!("Not a valid SDK package: \"{bad}\".")));
    }
    if v.len() > 200 {
        return Err(ApiError::bad("Too many packages at once."));
    }
    Ok(v)
}

/// Every package; `?refresh=1` asks sdkmanager again (a few MB, slow).
async fn listing(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let refresh = qs.get("refresh").is_some_and(|v| v == "1");
    let l = blocking(move || pkgs::list(&avd::detect(), refresh)).await?;
    let mut v = serde_json::to_value(&l).unwrap_or_default();
    v["channels"] = json!(pkgs::CHANNELS);
    v["jobs"] = aj::to_json(&pkgs::jobs());
    Ok(Json(v))
}

/// What applying {install, remove} would do.
async fn plan(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let (install, remove) = (strings(&b, "install")?, strings(&b, "remove")?);
    let p = blocking(move || {
        let sdk = avd::detect();
        let l = pkgs::list(&sdk, false);
        pkgs::plan(&l, &install, &remove, &|p| avds::using_image(&sdk, p))
    })
    .await?
    .map_err(ApiError::bad)?;
    Ok(Json(serde_json::to_value(p).unwrap_or_default()))
}

/// Starts {install, remove, acceptLicences} as a job: {id}.
async fn apply(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let (install, remove) = (strings(&b, "install")?, strings(&b, "remove")?);
    let accept = b.get("acceptLicences").and_then(Value::as_bool).unwrap_or(false);
    let id = blocking(move || pkgs::apply(&avd::detect(), install, remove, accept)).await?.map_err(ApiError::bad)?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

/// Updates every installed package ({acceptLicences}).
async fn update(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let accept = b.get("acceptLicences").and_then(Value::as_bool).unwrap_or(false);
    let id = blocking(move || pkgs::update_all(&avd::detect(), accept)).await?.map_err(ApiError::bad)?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

/// Accepts every licence not accepted yet.
async fn licences() -> ApiResult<Json<Value>> {
    let id = blocking(|| pkgs::accept_licences(&avd::detect())).await?.map_err(ApiError::bad)?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

async fn settings_get() -> ApiResult<Json<Value>> {
    let (s, root) = blocking(|| (pkgs::settings(), avd::detect().root.to_string_lossy().into_owned())).await?;
    Ok(Json(json!({ "settings": s, "channels": pkgs::CHANNELS, "sdkRoot": root })))
}

/// Saves {sdkPath, channel, proxy, proxyHost, proxyPort, noHttps}.
async fn settings_set(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let s: pkgs::Settings = serde_json::from_value(b).map_err(|e| ApiError::bad(format!("Bad settings: {e}")))?;
    let p = s.sdk_path.trim();
    // a folder that does not exist yet is allowed (sdkmanager makes it); its parent must exist
    if !p.is_empty() && !Path::new(p).nx_is_dir() && !Path::new(p).parent().is_some_and(|d| d.nx_is_dir()) {
        return Err(ApiError::bad("The folder of the SDK location does not exist."));
    }
    blocking(move || pkgs::save_settings(&s)).await?.map_err(ApiError::bad)?;
    Ok(Json(json!({ "ok": true })))
}
