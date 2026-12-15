//! The Android (AVD) tab of the Virtual machines page: the AVD Manager of the machine running the server (the
//! backend is src/vms/avd/, mounted as `vmcore::avd`). AVDs are listed, made and changed, system images downloaded
//! and removed as jobs, emulators started (headless by default: a server has no display) and stopped, and a running
//! device is used from the page: its screen as screenshots with taps and keys sent back, logcat over a WebSocket,
//! APKs uploaded and installed, `adb shell` as a web terminal, emulator snapshots.
//!
//! Every backend call blocks (adb, sdkmanager, files), so it runs in `spawn_blocking`. Inputs are checked here (names,
//! serials, packages) and again in the backend, which passes them to commands as arguments only. Nothing here needs
//! root.
use super::{blocking, str_of};
use crate::server::{ApiError, ApiResult};
use crate::term::{Launch, Session};
use crate::views::vms::vmcore::avd::{self, adb, avds, emu, images, jobs, json as aj, SdkInfo};
use axum::body::Body;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

/// The largest APK the page may upload.
const APK_MAX: u64 = 512 << 20;

pub fn routes() -> Router {
    Router::new()
        .route("/api/avd", get(overview))
        .route("/api/avd/devices", get(devices))
        .route("/api/avd/images/available", get(images_available))
        .route("/api/avd/images/using", get(images_using))
        .route("/api/avd/images/install", post(image_install))
        .route("/api/avd/images/uninstall", post(image_uninstall))
        .route("/api/avd/jobs", get(jobs_list))
        .route("/api/avd/jobs/{id}/cancel", post(job_cancel))
        .route("/api/avd/jobs/{id}", axum::routing::delete(job_close))
        .route("/api/avd/create", post(create))
        .route("/api/avd/edit", post(edit))
        .route("/api/avd/rename", post(rename))
        .route("/api/avd/duplicate", post(duplicate))
        .route("/api/avd/delete", post(delete))
        .route("/api/avd/wipe", post(wipe))
        .route("/api/avd/start", post(start))
        .route("/api/avd/stop", post(stop))
        .route("/api/avd/log", get(log))
        .route("/api/avd/apk", post(apk))
        .route("/api/avd/screen", get(screen))
        .route("/api/avd/input", post(input))
        .route("/api/avd/logcat/clear", post(logcat_clear))
        .route("/api/avd/snapshots", get(snapshots).post(snapshot_act).delete(snapshot_delete))
        .route("/api/avd/shell", post(shell_open).delete(shell_close))
        .route("/ws/avd/logcat", get(logcat_ws))
        .route("/ws/avd/shell", get(shell_ws))
}

// ---------- state ----------

/// The end of a piece of work done after its request answered (a stop), shown once by the page.
#[derive(Clone)]
struct Notice {
    at: i64,
    ok: bool,
    message: String,
}

#[derive(Default)]
struct St {
    /// serials being stopped (a stop waits up to ~35 s for the emulator)
    stopping: HashSet<String>,
    notices: Vec<Notice>,
    /// adb shell terminals by serial
    shells: HashMap<String, Arc<Session>>,
}

static ST: LazyLock<Mutex<St>> = LazyLock::new(|| Mutex::new(St::default()));

/// One overview at a time (each runs adb for every emulator); a page polling right after another gets the same one.
static OVERVIEW: LazyLock<tokio::sync::Mutex<Option<(Instant, Value)>>> = LazyLock::new(|| tokio::sync::Mutex::new(None));

fn notice(ok: bool, message: String) {
    let mut s = ST.lock();
    s.notices.push(Notice { at: super::now_ms(), ok, message });
    let n = s.notices.len();
    if n > 20 {
        s.notices.drain(..n - 20);
    }
}

/// Fresh SDK detection: cheap (file checks), so every call sees what a Dependencies run installed meanwhile.
async fn sdk() -> ApiResult<SdkInfo> {
    blocking(avd::detect).await
}

async fn run<T: Send + 'static>(f: impl FnOnce(&SdkInfo) -> avd::R<T> + Send + 'static) -> ApiResult<T> {
    blocking(move || f(&avd::detect())).await?.map_err(ApiError::bad)
}

/// The next overview is computed again (after a change).
async fn changed() {
    *OVERVIEW.lock().await = None;
}

fn ok() -> Json<Value> {
    Json(json!({ "ok": true }))
}

fn need_name(v: &str, what: &str) -> ApiResult<String> {
    if avd::valid_avd_name(v) {
        Ok(v.to_string())
    } else {
        Err(ApiError::bad(format!("{what}: letters, digits, dot, dash and underscore, at most 64 (not \"{v}\").")))
    }
}

fn need_serial(v: &str) -> ApiResult<String> {
    if avd::valid_serial(v) {
        Ok(v.to_string())
    } else {
        Err(ApiError::bad(format!("Not a valid device serial: \"{v}\".")))
    }
}

fn need_pkg(v: &str) -> ApiResult<String> {
    if avd::valid_pkg(v) {
        Ok(v.to_string())
    } else {
        Err(ApiError::bad(format!("Not a valid system image package: \"{v}\".")))
    }
}

fn q<'a>(m: &'a HashMap<String, String>, k: &str) -> &'a str {
    m.get(k).map(String::as_str).unwrap_or("")
}

/// A JSON body field parsed into a backend type (missing fields take their defaults).
fn field<T: serde::de::DeserializeOwned + Default>(b: &Value, key: &str) -> ApiResult<T> {
    match b.get(key) {
        None | Some(Value::Null) => Ok(T::default()),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| ApiError::bad(format!("{key}: {e}"))),
    }
}

// ---------- overview, devices, images, jobs ----------

/// `{sdk, avds, running, images, jobs, licence_note, categories, gpu_modes}` (json::overview) + `stopping`,
/// `notices`, `shells` (the serials with an open adb shell).
async fn overview(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let mut cache = OVERVIEW.lock().await;
    let fresh = qs.contains_key("fresh");
    let v = match cache.as_ref() {
        Some((at, v)) if !fresh && at.elapsed() < Duration::from_millis(1200) => v.clone(),
        _ => {
            let v = blocking(|| aj::overview(&avd::detect())).await?;
            *cache = Some((Instant::now(), v.clone()));
            v
        }
    };
    drop(cache);
    let mut v = v;
    let s = ST.lock();
    let mut stopping: Vec<&String> = s.stopping.iter().collect();
    stopping.sort();
    v["stopping"] = json!(stopping);
    v["notices"] = s.notices.iter().map(|n| json!({ "at": n.at, "ok": n.ok, "message": n.message })).collect();
    v["shells"] = json!(s.shells.iter().filter(|(_, x)| x.is_live()).map(|(k, _)| k.clone()).collect::<Vec<_>>());
    // jobs change faster than the cache: always the current ones
    v["jobs"] = aj::to_json(&jobs::list());
    Ok(Json(v))
}

async fn devices(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let refresh = qs.contains_key("refresh");
    let list = run(move |s| {
        if refresh {
            avds::devices_refresh();
        }
        avds::devices(s)
    })
    .await?;
    let cats: Vec<Value> = avds::CATEGORIES.iter().map(|(id, label)| json!({ "id": id, "label": label })).collect();
    Ok(Json(json!({ "devices": aj::to_json(&list), "categories": cats })))
}

/// The images sdkmanager offers (cached 24 h; `refresh=1` asks again) with the licence note and text.
async fn images_available(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let refresh = q(&qs, "refresh") == "1";
    let (list, licence, accepted, host_abi) = run(move |s| {
        let list = images::available(s, refresh)?;
        Ok((list, images::licence_text(s, "android-sdk-license"), images::accepted_licences(s), s.host_abi.clone()))
    })
    .await?;
    Ok(Json(json!({ "images": aj::to_json(&list), "note": images::LICENCE_NOTE, "licence": licence, "accepted": accepted, "host_abi": host_abi })))
}

/// The AVDs that use an image (to warn before it is removed).
async fn images_using(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let pkg = need_pkg(q(&qs, "pkg"))?;
    let names = blocking(move || avds::using_image(&avd::detect(), &pkg)).await?;
    Ok(Json(json!({ "avds": names })))
}

async fn image_install(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let pkg = need_pkg(str_of(&b, "pkg"))?;
    let id = run(move |s| jobs::install_image(s, &pkg)).await?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

async fn image_uninstall(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let pkg = need_pkg(str_of(&b, "pkg"))?;
    let id = run(move |s| jobs::uninstall_image(s, &pkg)).await?;
    Ok(Json(json!({ "ok": true, "id": id })))
}

async fn jobs_list() -> Json<Value> {
    Json(json!({ "jobs": aj::to_json(&jobs::list()) }))
}

async fn job_cancel(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if jobs::cancel(&id) {
        Ok(ok())
    } else {
        Err(ApiError::not_found("No such running job."))
    }
}

async fn job_close(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    jobs::close(&id);
    Ok(ok())
}

// ---------- AVDs ----------

async fn create(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let spec: avds::AvdSpec = serde_json::from_value(b).map_err(|e| ApiError::bad(format!("Bad form: {e}")))?;
    need_name(&spec.name, "Name")?;
    need_pkg(&spec.image_pkg)?;
    if spec.device_id.trim().is_empty() || spec.device_id.len() > 128 || spec.device_id.chars().any(char::is_control) {
        return Err(ApiError::bad("Choose a device profile."));
    }
    if spec.display_name.len() > 128 || spec.display_name.chars().any(char::is_control) {
        return Err(ApiError::bad("The display name is too long or holds control characters."));
    }
    let a = run(move |s| avds::create(s, &spec)).await?;
    changed().await;
    Ok(Json(json!({ "ok": true, "avd": aj::to_json(&a) })))
}

async fn edit(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let name = need_name(str_of(&b, "name"), "Name")?;
    let hw: avds::AvdHw = field(&b, "hw")?;
    let a = run(move |s| avds::edit(s, &name, &hw)).await?;
    changed().await;
    Ok(Json(json!({ "ok": true, "avd": aj::to_json(&a) })))
}

async fn rename(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let name = need_name(str_of(&b, "name"), "Name")?;
    let new = need_name(str_of(&b, "new"), "New name")?;
    let a = run(move |s| avds::rename(s, &name, &new)).await?;
    changed().await;
    Ok(Json(json!({ "ok": true, "avd": aj::to_json(&a) })))
}

async fn duplicate(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let name = need_name(str_of(&b, "name"), "Name")?;
    let new = need_name(str_of(&b, "new"), "New name")?;
    let a = run(move |s| avds::duplicate(s, &name, &new)).await?;
    changed().await;
    Ok(Json(json!({ "ok": true, "avd": aj::to_json(&a) })))
}

async fn delete(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let name = need_name(str_of(&b, "name"), "Name")?;
    run(move |s| avds::delete(s, &name)).await?;
    changed().await;
    Ok(ok())
}

async fn wipe(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let name = need_name(str_of(&b, "name"), "Name")?;
    run(move |s| avds::wipe(s, &name)).await?;
    changed().await;
    Ok(ok())
}

// ---------- emulator ----------

/// `{name, opts: StartOpts}`: returns once the emulator process runs; the overview follows its boot.
async fn start(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let name = need_name(str_of(&b, "name"), "Name")?;
    let opts: emu::StartOpts = field(&b, "opts")?;
    if opts.port.is_some_and(|p| !(5554..=5682).contains(&p) || p % 2 != 0) {
        return Err(ApiError::bad("Port: an even number from 5554 to 5682."));
    }
    let r = run(move |s| emu::start(s, &name, &opts)).await?;
    changed().await;
    Ok(Json(json!({ "ok": true, "running": aj::to_json(&r) })))
}

/// `{serial}`: the stop runs on (adb emu kill, then the PID after a timeout); the page sees `stopping` and a notice.
async fn stop(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let serial = need_serial(str_of(&b, "serial"))?;
    if !ST.lock().stopping.insert(serial.clone()) {
        return Ok(Json(json!({ "ok": true, "already": true })));
    }
    let s = serial.clone();
    std::thread::spawn(move || {
        let r = emu::stop(&avd::detect(), &s);
        ST.lock().stopping.remove(&s);
        if let Some(sh) = ST.lock().shells.remove(&s) {
            sh.stop();
        }
        match r {
            Ok(()) => notice(true, format!("{s} stopped.")),
            Err(e) => notice(false, e),
        }
    });
    changed().await;
    Ok(ok())
}

/// The end of an AVD's emulator log (why a start failed).
async fn log(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let name = need_name(q(&qs, "name"), "Name")?;
    let n = q(&qs, "n").parse::<usize>().unwrap_or(60).clamp(1, 2000);
    let text = blocking(move || emu::log_tail(&avd::detect(), &name, n)).await?;
    Ok(Json(json!({ "log": text })))
}

// ---------- device tools ----------

/// The folder for uploads: under the cache folder (on disk, not a RAM tmpfs: up to 512 MB), only our user can enter.
fn upload_dir(s: &SdkInfo) -> Result<std::path::PathBuf, String> {
    use crate::os::posix::fs::{DirBuilderExt, PermissionsExt};
    let base = s.cache_dir.join("uploads");
    crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(&base).map_err(|e| format!("{}: {e}", base.display()))?;
    crate::os::fs::set_permissions(&base, crate::os::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    // leftovers of uploads that never became a job (a server stopped meanwhile): emptied after a day
    if let Ok(rd) = crate::os::fs::read_dir(&base) {
        for e in rd.flatten() {
            let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|d| d > Duration::from_secs(86_400));
            if old || crate::os::fs::read_dir(e.path()).is_ok_and(|mut d| d.next().is_none()) {
                let _ = crate::os::fs::remove_dir_all(e.path());
            }
        }
    }
    let dir = base.join(crate::agents::uuid());
    crate::os::fs::DirBuilder::new().mode(0o700).create(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(dir)
}

/// A file name for the uploaded APK: its base name without odd characters, ending in .apk (adb wants that).
fn apk_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let mut n: String = base.chars().filter(|c| c.is_ascii_alphanumeric() || "._-+ ".contains(*c)).take(100).collect::<String>().trim().trim_start_matches('.').to_string();
    if n.is_empty() {
        n = "upload".into();
    }
    if !n.to_ascii_lowercase().ends_with(".apk") {
        n.push_str(".apk");
    }
    n
}

/// `POST /api/avd/apk?serial=&name=` with the APK as the raw body (at most 512 MB): saved to a 0700 folder, then
/// installed as a job that deletes the file when it ends.
async fn apk(Query(qs): Query<HashMap<String, String>>, headers: HeaderMap, body: Body) -> ApiResult<Json<Value>> {
    let serial = need_serial(q(&qs, "serial"))?;
    let name = apk_name(q(&qs, "name"));
    let len = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if len.is_some_and(|n| n > APK_MAX) {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "The APK is larger than 512 MB.".into()));
    }
    let s = sdk().await?;
    if s.adb.is_none() {
        return Err(ApiError::bad("adb (platform-tools) is not installed."));
    }
    let s2 = s.clone();
    let dir = blocking(move || upload_dir(&s2)).await?.map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("Upload failed: {e}")))?;
    let file = dir.join(&name);
    let fail = |dir: &std::path::Path, code: StatusCode, msg: String| {
        let _ = crate::os::fs::remove_dir_all(dir);
        ApiError(code, msg)
    };
    let mut out = match tokio::fs::File::create(&file).await {
        Ok(f) => f,
        Err(e) => return Err(fail(&dir, StatusCode::INTERNAL_SERVER_ERROR, format!("Upload failed: {e}"))),
    };
    use tokio::io::AsyncWriteExt;
    let mut stream = body.into_data_stream();
    let mut size: u64 = 0;
    loop {
        match std::future::poll_fn(|cx| futures_core::Stream::poll_next(Pin::new(&mut stream), cx)).await {
            None => break,
            Some(Ok(chunk)) => {
                size += chunk.len() as u64;
                if size > APK_MAX {
                    return Err(fail(&dir, StatusCode::PAYLOAD_TOO_LARGE, "The APK is larger than 512 MB.".into()));
                }
                if let Err(e) = out.write_all(&chunk).await {
                    return Err(fail(&dir, StatusCode::INTERNAL_SERVER_ERROR, format!("Upload failed: {e}")));
                }
            }
            Some(Err(e)) => return Err(fail(&dir, StatusCode::BAD_REQUEST, format!("Upload failed: {e}"))),
        }
    }
    if let Err(e) = out.flush().await {
        return Err(fail(&dir, StatusCode::INTERNAL_SERVER_ERROR, format!("Upload failed: {e}")));
    }
    drop(out);
    if size < 4 {
        return Err(fail(&dir, StatusCode::BAD_REQUEST, "The file is empty.".into()));
    }
    // an APK is a zip
    let mut magic = [0u8; 2];
    let is_zip = crate::os::fs::File::open(&file).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut magic)).is_ok() && &magic == b"PK";
    if !is_zip {
        return Err(fail(&dir, StatusCode::BAD_REQUEST, "This is not an APK (not a zip file).".into()));
    }
    let (f2, d2) = (file.clone(), dir.clone());
    match blocking(move || jobs::install_apk(&s, &serial, &f2, true)).await? {
        Ok(id) => {
            // the job deletes the file; its empty folder goes at the next upload
            Ok(Json(json!({ "ok": true, "id": id, "name": name, "size": size })))
        }
        Err(e) => Err(fail(&d2, StatusCode::BAD_REQUEST, e)),
    }
}

/// A screenshot of the device (PNG, never cached).
async fn screen(Query(qs): Query<HashMap<String, String>>) -> Response {
    let serial = match need_serial(q(&qs, "serial")) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    match run(move |s| adb::screenshot(s, &serial)).await {
        Ok(png) => ([(header::CONTENT_TYPE, "image/png"), (header::CACHE_CONTROL, "no-store")], png).into_response(),
        Err(ApiError(_, m)) => ApiError(StatusCode::BAD_GATEWAY, m).into_response(),
    }
}

fn coord(v: &Value, key: &str) -> ApiResult<u32> {
    v.get(key).and_then(Value::as_u64).filter(|n| *n <= 20_000).map(|n| n as u32).ok_or_else(|| ApiError::bad(format!("{key}: a pixel position of the screen.")))
}

/// `{serial, tap: {x, y}}` | `{serial, swipe: {x1, y1, x2, y2, ms}}` | `{serial, key: "KEY_BACK"}` | `{serial, text}`;
/// positions are the screenshot's pixels.
async fn input(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let serial = need_serial(str_of(&b, "serial"))?;
    if let Some(t) = b.get("tap") {
        let (x, y) = (coord(t, "x")?, coord(t, "y")?);
        run(move |s| adb::tap(s, &serial, x, y)).await?;
    } else if let Some(t) = b.get("swipe") {
        let (x1, y1, x2, y2) = (coord(t, "x1")?, coord(t, "y1")?, coord(t, "x2")?, coord(t, "y2")?);
        let ms = t.get("ms").and_then(Value::as_u64).unwrap_or(300).clamp(50, 5000) as u32;
        run(move |s| adb::swipe(s, &serial, (x1, y1), (x2, y2), ms)).await?;
    } else if let Some(k) = b.get("key").and_then(Value::as_str) {
        let code = key_code(k).ok_or_else(|| ApiError::bad(format!("Unknown key: \"{k}\".")))?;
        run(move |s| adb::key(s, &serial, &code)).await?;
    } else if let Some(t) = b.get("text").and_then(Value::as_str) {
        let t = t.to_string();
        if t.is_empty() || t.chars().count() > 1000 {
            return Err(ApiError::bad("Type 1 to 1000 characters."));
        }
        run(move |s| adb::text(s, &serial, &t)).await?;
    } else {
        return Err(ApiError::bad("Send tap, swipe, key or text."));
    }
    Ok(ok())
}

/// The page's key names (and Android's own `KEYCODE_*` names or numbers, which the backend checks).
fn key_code(k: &str) -> Option<String> {
    let k = k.trim();
    let named = match k {
        "KEY_BACK" => adb::KEY_BACK,
        "KEY_HOME" => adb::KEY_HOME,
        "KEY_RECENTS" => adb::KEY_RECENTS,
        "KEY_POWER" => adb::KEY_POWER,
        "KEY_ENTER" => adb::KEY_ENTER,
        "KEY_DEL" => "KEYCODE_DEL",
        "KEY_VOLUME_UP" => "KEYCODE_VOLUME_UP",
        "KEY_VOLUME_DOWN" => "KEYCODE_VOLUME_DOWN",
        "KEY_MENU" => "KEYCODE_MENU",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_string());
    }
    let ok = k.strip_prefix("KEYCODE_").is_some_and(|r| !r.is_empty() && r.len() <= 40 && r.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        || (!k.is_empty() && k.len() <= 3 && k.chars().all(|c| c.is_ascii_digit()));
    ok.then(|| k.to_string())
}

async fn logcat_clear(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let serial = need_serial(str_of(&b, "serial"))?;
    run(move |s| adb::logcat_clear(s, &serial)).await?;
    Ok(ok())
}

async fn snapshots(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let serial = need_serial(q(&qs, "serial"))?;
    let list = run(move |s| adb::snapshot_list(s, &serial)).await?;
    Ok(Json(json!({ "snapshots": aj::to_json(&list) })))
}

/// `{serial, name, action: "save" | "load"}`.
async fn snapshot_act(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let serial = need_serial(str_of(&b, "serial"))?;
    let name = need_name(str_of(&b, "name"), "Snapshot name")?;
    match str_of(&b, "action") {
        "save" => run(move |s| adb::snapshot_save(s, &serial, &name)).await?,
        "load" => run(move |s| adb::snapshot_load(s, &serial, &name)).await?,
        _ => return Err(ApiError::bad("action: save or load")),
    }
    changed().await;
    Ok(ok())
}

async fn snapshot_delete(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let serial = need_serial(q(&qs, "serial"))?;
    let name = need_name(q(&qs, "name"), "Snapshot name")?;
    run(move |s| adb::snapshot_delete(s, &serial, &name)).await?;
    changed().await;
    Ok(ok())
}

// ---------- logcat over a WebSocket ----------

/// `/ws/avd/logcat?serial=&level=&tag=&q=&backlog=`: `{t:"lines", d:[LogLine]}` in batches, `{t:"error", d}` when
/// adb cannot start, `{t:"end"}` when logcat ended (the device went away). Closing the socket ends adb.
async fn logcat_ws(ws: WebSocketUpgrade, Query(qs): Query<HashMap<String, String>>) -> Response {
    let serial = match need_serial(q(&qs, "serial")) {
        Ok(s) => s,
        Err(e) => return e.into_response(),
    };
    let level = q(&qs, "level").to_ascii_uppercase();
    if !level.is_empty() && !["V", "D", "I", "W", "E", "F"].contains(&level.as_str()) {
        return ApiError::bad("level: one of V D I W E F").into_response();
    }
    let filter = adb::LogcatFilter {
        level,
        tag: q(&qs, "tag").chars().take(200).collect(),
        text: q(&qs, "q").chars().take(200).collect(),
        backlog: q(&qs, "backlog").parse::<u32>().unwrap_or(500).clamp(1, 20_000),
    };
    ws.on_upgrade(move |socket| logcat_stream(socket, serial, filter))
}

async fn logcat_stream(mut socket: WebSocket, serial: String, filter: adb::LogcatFilter) {
    let stream = match blocking(move || adb::logcat(&avd::detect(), &serial, &filter)).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) | Err(ApiError(_, e)) => {
            let _ = socket.send(Message::Text(json!({ "t": "error", "d": e }).to_string().into())).await;
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
    };
    // a thread owns adb: it sends the lines in batches; it ends (and drops adb) when the socket side is gone
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Option<Vec<adb::LogLine>>>(64);
    std::thread::Builder::new()
        .name("avd-logcat".into())
        .spawn(move || {
            let mut stream = stream;
            loop {
                if tx.is_closed() {
                    break;
                }
                let mut batch = Vec::new();
                if let Some(l) = stream.recv_timeout(Duration::from_millis(250)) {
                    batch.push(l);
                    batch.extend(stream.drain(1000));
                }
                if !batch.is_empty() {
                    if tx.blocking_send(Some(batch)).is_err() {
                        break;
                    }
                } else if !stream.alive() {
                    let rest = stream.drain(5000);
                    if !rest.is_empty() {
                        let _ = tx.blocking_send(Some(rest));
                    }
                    let _ = tx.blocking_send(None);
                    break;
                }
            }
            stream.stop();
        })
        .ok();
    loop {
        tokio::select! {
            out = rx.recv() => match out {
                Some(Some(lines)) => {
                    if socket.send(Message::Text(json!({ "t": "lines", "d": lines }).to_string().into())).await.is_err() {
                        break;
                    }
                }
                Some(None) | None => {
                    let _ = socket.send(Message::Text(json!({ "t": "end" }).to_string().into())).await;
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                _ => {}
            },
        }
    }
    // dropping rx ends the thread, which stops adb
}

// ---------- adb shell as a web terminal ----------

/// `{serial}`: a terminal running `adb -s SERIAL shell` (one per device, kept while it runs); `{id}` for
/// `/ws/avd/shell?id=` (the same messages as `/ws/term`).
async fn shell_open(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let serial = need_serial(str_of(&b, "serial"))?;
    if let Some(s) = ST.lock().shells.get(&serial) {
        if s.is_live() {
            return Ok(Json(json!({ "ok": true, "id": serial })));
        }
    }
    let ser = serial.clone();
    let session = blocking(move || -> Result<Arc<Session>, String> {
        let sdk = avd::detect();
        let argv = adb::shell_command(&sdk, &ser)?;
        let launch = Launch {
            program: argv[0].clone(),
            args: argv[1..].to_vec(),
            cwd: sdk.home.to_string_lossy().into_owned(),
            env: avd::sdk::tool_env(&sdk),
            banner: format!("adb -s {ser} shell\r\n"),
        };
        Session::spawn(launch, 120, 32)
    })
    .await?
    .map_err(ApiError::bad)?;
    if let Some(old) = ST.lock().shells.insert(serial.clone(), session) {
        old.stop();
    }
    Ok(Json(json!({ "ok": true, "id": serial })))
}

async fn shell_close(Query(qs): Query<HashMap<String, String>>) -> ApiResult<Json<Value>> {
    let serial = need_serial(q(&qs, "serial"))?;
    if let Some(s) = ST.lock().shells.remove(&serial) {
        s.stop();
    }
    Ok(ok())
}

async fn shell_ws(ws: WebSocketUpgrade, Query(qs): Query<HashMap<String, String>>) -> Response {
    let session = ST.lock().shells.get(q(&qs, "id")).cloned();
    ws.on_upgrade(move |socket| crate::server::ws::terminal(socket, session))
}

#[cfg(test)]
mod tests {
    use super::{apk_name, key_code};

    #[test]
    fn key_codes() {
        assert_eq!(key_code("KEY_RECENTS").as_deref(), Some("KEYCODE_APP_SWITCH"));
        assert_eq!(key_code("KEYCODE_CAMERA").as_deref(), Some("KEYCODE_CAMERA"));
        assert_eq!(key_code("66").as_deref(), Some("66"));
        assert_eq!(key_code("rm -rf"), None);
        assert_eq!(key_code("KEYCODE_a;b"), None);
        assert_eq!(key_code("1234"), None);
    }

    #[test]
    fn apk_names() {
        assert_eq!(apk_name("app-debug.apk"), "app-debug.apk");
        assert_eq!(apk_name("../../etc/passwd"), "passwd.apk");
        assert_eq!(apk_name("C:\\x\\My App.APK"), "My App.APK");
        assert_eq!(apk_name(".hidden"), "hidden.apk");
        assert_eq!(apk_name("a;rm -rf $(x).apk"), "arm -rf x.apk");
        assert_eq!(apk_name(""), "upload.apk");
    }
}
