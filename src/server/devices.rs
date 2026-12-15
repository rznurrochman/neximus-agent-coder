//! Paired phones (the Android app): each one is a device with a token of its own (`nxd_` + 43 base64url chars),
//! sent as `Authorization: Bearer` instead of the session cookie, so one phone can be revoked without logging out
//! the others. Only the token's sha256 is kept, in <data>/web-devices.json (mode 600).
//!
//! A phone pairs with a code from a page that is logged in (a QR of `neximus://pair?u=ORIGIN&c=CODE`, single use,
//! 10 minutes), or with the admin password; both count against the limits of the login. The server package
//! carries the newest APK (share/neximus/android), offered to logged-in pages and by a short-lived link that the
//! phone's browser can open without a session.
//!
//!   POST   /api/devices/pair-code      {origin}          → {code, expires, uri, svg}
//!   POST   /api/devices/pair           {code, name}      → {token, device: {id, name}, server: {version, apiVersion}}
//!   POST   /api/devices/login          {password, name}  → the same
//!   GET    /api/devices                                  → [{id, name, created, lastSeen, lastIp, current}]
//!   PUT    /api/devices/{id}           {name}            rename
//!   DELETE /api/devices/{id}                             revoke (its /ws/notify is closed)
//!   POST   /api/devices/download-link                    → {url}
//!   GET    /download/neximus-android.apk[?t=LINK]
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{auth, client_addr, ApiError, ApiResult, Caller, API_VERSION};
use crate::store::data_dir;
use crate::views::settings::local::crypto;
use axum::body::Body;
use axum::extract::{ConnectInfo, Path, Query};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use base64::Engine;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

pub const TOKEN_PREFIX: &str = "nxd_";
pub const APK_PATH: &str = "/download/neximus-android.apk";
const CODE_TTL: Duration = Duration::from_secs(10 * 60);
const LINK_TTL: Duration = Duration::from_secs(10 * 60);
/// A download link is short-lived but not strictly single use: a phone's browser may hand the download to its
/// download manager, which asks again.
const LINK_USES: u32 = 3;
/// lastSeen is written at most this often per device
const SEEN_EVERY_MS: i64 = 60_000;

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

pub(crate) fn token_hash(token: &str) -> String {
    crypto::hex(&crypto::sha256(token.as_bytes()))
}

fn b64url(n: usize) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(crypto::random(n))
}

// ---------- the devices ----------

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Device {
    pub id: String,
    pub name: String,
    token_hash: String,
    pub created: i64,
    #[serde(default)]
    pub last_seen: i64,
    #[serde(default)]
    pub last_ip: String,
}

#[derive(Default)]
struct Devices {
    list: Vec<Device>,
}

impl Devices {
    /// A new device: (its token, the device). Only the token's hash is kept.
    fn add(&mut self, name: &str, ip: &str, now: i64) -> (String, Device) {
        let token = format!("{TOKEN_PREFIX}{}", b64url(32));
        let d = Device { id: crypto::hex(&crypto::random(8)), name: clean_name(name), token_hash: token_hash(&token), created: now, last_seen: now, last_ip: ip.to_string() };
        self.list.push(d.clone());
        (token, d)
    }

    /// The device of a token: Some((id, whether lastSeen moved and the file should be written)).
    fn find(&mut self, token: &str, ip: &str, now: i64) -> Option<(String, bool)> {
        if !token.starts_with(TOKEN_PREFIX) || token.len() != TOKEN_PREFIX.len() + 43 {
            return None;
        }
        let h = token_hash(token);
        let d = self.list.iter_mut().find(|d| d.token_hash == h)?;
        let stale = now - d.last_seen >= SEEN_EVERY_MS;
        if stale {
            d.last_seen = now;
            d.last_ip = ip.to_string();
        }
        Some((d.id.clone(), stale))
    }

    /// The device whose token hashes to `old_hash` gets a new token (its id, name and pairing date stay): the same
    /// phone paired again through another address (a new Cloudflare Tunnel hostname, another Wi-Fi address).
    fn renew(&mut self, old_hash: &str, ip: &str, now: i64) -> Option<(String, Device)> {
        if old_hash.len() != 64 {
            return None;
        }
        let d = self.list.iter_mut().find(|d| d.token_hash == old_hash)?;
        let token = format!("{TOKEN_PREFIX}{}", b64url(32));
        d.token_hash = token_hash(&token);
        d.last_seen = now;
        d.last_ip = ip.to_string();
        Some((token, d.clone()))
    }

    fn rename(&mut self, id: &str, name: &str) -> bool {
        self.list.iter_mut().find(|d| d.id == id).map(|d| d.name = clean_name(name)).is_some()
    }

    fn remove(&mut self, id: &str) -> bool {
        let n = self.list.len();
        self.list.retain(|d| d.id != id);
        self.list.len() != n
    }
}

fn devices_file() -> PathBuf {
    data_dir().join("web-devices.json")
}

fn devices() -> &'static Mutex<Devices> {
    static D: OnceLock<Mutex<Devices>> = OnceLock::new();
    D.get_or_init(|| {
        let list: Vec<Device> = crate::os::fs::read_to_string(devices_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
        Mutex::new(Devices { list })
    })
}

fn save(d: &Devices) -> Result<(), String> {
    auth::write_private(&devices_file(), &serde_json::to_string_pretty(&d.list).unwrap_or_default())
}

/// A name as a phone sends it (its model): one line, not too long.
fn clean_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control()).take(64).collect::<String>().trim().to_string();
    if n.is_empty() {
        "Android device".into()
    } else {
        n
    }
}

/// The id of the device a bearer token belongs to (None: unknown or revoked). Called by the guard on each request.
pub fn verify(token: &str, ip: &str) -> Option<String> {
    let mut d = devices().lock();
    let (id, stale) = d.find(token, ip, now_ms())?;
    if stale {
        let _ = save(&d);
    }
    Some(id)
}

pub fn exists(id: &str) -> bool {
    devices().lock().list.iter().any(|d| d.id == id)
}

/// The name of a device (for the desktop's notifications).
pub fn name_of(id: &str) -> Option<String> {
    devices().lock().list.iter().find(|d| d.id == id).map(|d| d.name.clone())
}

/// The paired devices, oldest first (the desktop's Settings > Phone).
pub fn all() -> Vec<Device> {
    let mut l = devices().lock().list.clone();
    l.sort_by_key(|x| x.created);
    l
}

/// Renames a device: false when there is no such device.
pub fn rename_device(id: &str, name: &str) -> Result<bool, String> {
    let mut d = devices().lock();
    if !d.rename(id, name) {
        return Ok(false);
    }
    save(&d).map(|_| true)
}

/// Revokes a device (its token stops working, its notification socket closes): false when there is no such device.
pub fn revoke_device(id: &str) -> bool {
    revoke(id)
}

fn revoke_tx() -> &'static broadcast::Sender<String> {
    static T: OnceLock<broadcast::Sender<String>> = OnceLock::new();
    T.get_or_init(|| broadcast::channel(64).0)
}

/// The ids of devices as they are revoked (the notification sockets close themselves on their own).
pub fn revocations() -> broadcast::Receiver<String> {
    revoke_tx().subscribe()
}

fn create(name: &str, ip: &str) -> Result<(String, Device), String> {
    let mut d = devices().lock();
    let made = d.add(name, ip, now_ms());
    save(&d)?;
    Ok(made)
}

/// The same phone again (`replaces`: the sha256 of its old token): a new token for its device, the old one stops
/// working (its sockets close). None when no device has that token.
fn renew(old_hash: &str, ip: &str) -> Result<Option<(String, Device)>, String> {
    let mut d = devices().lock();
    let Some(made) = d.renew(&old_hash.to_ascii_lowercase(), ip, now_ms()) else {
        return Ok(None);
    };
    save(&d)?;
    drop(d);
    let _ = revoke_tx().send(made.1.id.clone());
    Ok(Some(made))
}

fn revoke(id: &str) -> bool {
    let mut d = devices().lock();
    if !d.remove(id) {
        return false;
    }
    let _ = save(&d);
    drop(d);
    let _ = revoke_tx().send(id.to_string());
    true
}

// ---------- one-time codes: pairing codes and download links ----------

/// Codes kept in memory only (a restart ends them): sha256 of the code -> (expiry, uses left).
#[derive(Default)]
struct OneTime(HashMap<String, (Instant, u32)>);

impl OneTime {
    fn issue(&mut self, code: &str, ttl: Duration, uses: u32, now: Instant) {
        self.0.retain(|_, (exp, _)| *exp > now);
        self.0.insert(token_hash(code), (now + ttl, uses));
    }

    fn peek(&self, code: &str, now: Instant) -> bool {
        self.0.get(&token_hash(code)).is_some_and(|(exp, n)| *exp > now && *n > 0)
    }

    /// Uses a code once: false for an unknown, used up or expired one.
    fn take(&mut self, code: &str, now: Instant) -> bool {
        let key = token_hash(code);
        let Some((exp, n)) = self.0.get_mut(&key) else { return false };
        let ok = *exp > now && *n > 0;
        *n = n.saturating_sub(1);
        if !ok || *n == 0 {
            self.0.remove(&key);
        }
        ok
    }
}

fn pair_codes() -> &'static Mutex<OneTime> {
    static C: OnceLock<Mutex<OneTime>> = OnceLock::new();
    C.get_or_init(Default::default)
}

fn links() -> &'static Mutex<OneTime> {
    static L: OnceLock<Mutex<OneTime>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Whether `t` is a download link still good (the guard lets it through; the download uses it).
pub fn link_valid(t: &str) -> bool {
    links().lock().peek(t, Instant::now())
}

// ---------- pairing ----------

/// `http(s)://host[:port]` as the phone should use it, normalised; None for anything else (a path, a user...).
fn valid_origin(s: &str) -> Option<String> {
    let s = s.trim().strip_suffix('/').unwrap_or(s.trim());
    let (scheme, rest) = s.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let (host, port) = if rest.starts_with('[') {
        let end = rest.find(']')?;
        let inner = &rest[1..end];
        if inner.is_empty() || !inner.chars().all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.') {
            return None;
        }
        (&rest[..=end], &rest[end + 1..])
    } else {
        let cut = rest.find(':').unwrap_or(rest.len());
        let host = &rest[..cut];
        if host.is_empty() || host.len() > 253 || host.starts_with(['.', '-']) || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
            return None;
        }
        (host, &rest[cut..])
    };
    if !port.is_empty() {
        let n = port.strip_prefix(':')?;
        if n.is_empty() || n.len() > 5 || !n.chars().all(|c| c.is_ascii_digit()) || !(1..=65535).contains(&n.parse::<u32>().ok()?) {
            return None;
        }
    }
    Some(format!("{scheme}://{}{port}", host.to_ascii_lowercase()))
}

/// Percent-encodes all but the unreserved characters (for a query value).
fn urlenc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What a paired phone gets back: its token (shown this once) and what it needs to know of the server.
fn paired(token: &str, d: &Device, renewed: bool) -> Value {
    json!({
        "token": token,
        "renewed": renewed,
        "device": { "id": d.id, "name": d.name },
        "server": { "version": env!("CARGO_PKG_VERSION"), "apiVersion": API_VERSION },
    })
}

pub fn routes() -> Router {
    Router::new()
        .route("/api/devices", get(list))
        .route("/api/devices/pair-code", post(pair_code))
        .route("/api/devices/pair", post(pair))
        .route("/api/devices/login", post(login))
        .route("/api/devices/download-link", post(download_link))
        .route("/api/devices/tunnel", get(tunnel_state).post(tunnel_set))
        .route("/api/devices/{id}", put(rename).delete(remove))
        .route(APK_PATH, get(download))
}

fn no_store(v: Value) -> Response {
    ([(header::CACHE_CONTROL, "no-store")], Json(v)).into_response()
}

/// A new one-time pairing code for `origin` (the address the phone should use): (code, the `neximus://pair` link,
/// its expiry in ms since 1970). Also for the desktop's Settings > Phone (src/views/phone.rs).
pub fn new_pair_code(origin: &str) -> Result<(String, String, i64), String> {
    let origin = valid_origin(origin).ok_or_else(|| "The address must be like https://host or http://host:port.".to_string())?;
    let code = b64url(16);
    pair_codes().lock().issue(&code, CODE_TTL, 1, Instant::now());
    let uri = format!("neximus://pair?u={}&c={code}", urlenc(&origin));
    Ok((code, uri, now_ms() + CODE_TTL.as_millis() as i64))
}

async fn pair_code(Json(body): Json<Value>) -> ApiResult<Response> {
    let (code, uri, expires) = new_pair_code(body["origin"].as_str().unwrap_or("")).map_err(ApiError::bad)?;
    let svg = crate::views::access::core::qr::svg(&uri, 2)?;
    Ok(no_store(json!({ "code": code, "expires": expires, "uri": uri, "svg": svg })))
}

/// The answer of a pairing call that failed: 401 with its message.
fn refused(e: String) -> Response {
    (StatusCode::UNAUTHORIZED, Json(json!({ "error": e }))).into_response()
}

async fn pair(ConnectInfo(peer): ConnectInfo<SocketAddr>, mode: Option<Extension<super::Mode>>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let desktop = mode.is_some_and(|m| m.0.phones_only);
    let addr = client_addr(&headers, Some(peer));
    let code = body["code"].as_str().unwrap_or("").to_string();
    let name = body["name"].as_str().unwrap_or("").to_string();
    // (a phone paired already sends the sha256 of its token: it keeps its device, with a new token)
    let replaces = body["replaces"].as_str().unwrap_or("").to_string();
    let r = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        auth::rate_check(&addr)?;
        if !pair_codes().lock().take(&code, Instant::now()) {
            auth::record_fail(&addr);
            return Err("This pairing code is unknown, used or expired. Make a new one in Settings.".into());
        }
        let renewed = if replaces.is_empty() { None } else { renew(&replaces, &addr)? };
        let again = renewed.is_some();
        let (token, d) = match renewed {
            Some(made) => made,
            None => create(&name, &addr)?,
        };
        if desktop {
            super::desktop::on_paired(&d.name, &addr, again);
        }
        Ok(paired(&token, &d, again))
    })
    .await
    .unwrap_or_else(|_| Err("Pairing failed.".into()));
    r.map(no_store).unwrap_or_else(refused)
}

async fn login(ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(body): Json<Value>) -> Response {
    let addr = client_addr(&headers, Some(peer));
    let password = body["password"].as_str().unwrap_or("").to_string();
    let name = body["name"].as_str().unwrap_or("").to_string();
    let r = tokio::task::spawn_blocking(move || -> Result<Value, String> {
        auth::check_login(&addr, &password)?;
        let (token, d) = create(&name, &addr)?;
        Ok(paired(&token, &d, false))
    })
    .await
    .unwrap_or_else(|_| Err("Login failed.".into()));
    r.map(no_store).unwrap_or_else(refused)
}

/// The desktop's tunnel for paired phones (Settings > Phone): its state, and switching it from the phone.
async fn tunnel_state() -> ApiResult<Json<Value>> {
    Ok(Json(super::on_ui(crate::views::phone::remote_state).await?))
}

async fn tunnel_set(Json(b): Json<Value>) -> ApiResult<Json<Value>> {
    let on = b["on"].as_bool();
    let kind = b["kind"].as_str().map(String::from);
    super::on_ui(move || crate::views::phone::remote_set(on, kind.as_deref())).await?.map(Json).map_err(ApiError::bad)
}

async fn list(caller: Option<Extension<Caller>>) -> Response {
    let me = caller.and_then(|c| c.0.device);
    let d = devices().lock();
    let mut l: Vec<&Device> = d.list.iter().collect();
    l.sort_by_key(|x| x.created);
    no_store(Value::Array(
        l.iter()
            .map(|x| json!({ "id": x.id, "name": x.name, "created": x.created, "lastSeen": x.last_seen, "lastIp": x.last_ip, "current": me.as_deref() == Some(x.id.as_str()) }))
            .collect(),
    ))
}

async fn rename(Path(id): Path<String>, Json(body): Json<Value>) -> ApiResult<Json<Value>> {
    let name = body["name"].as_str().ok_or_else(|| ApiError::bad("name: the new name."))?;
    let mut d = devices().lock();
    if !d.rename(&id, name) {
        return Err(ApiError::not_found("No such device."));
    }
    save(&d)?;
    Ok(Json(json!({ "ok": true })))
}

async fn remove(Path(id): Path<String>) -> ApiResult<Json<Value>> {
    if !revoke(&id) {
        return Err(ApiError::not_found("No such device."));
    }
    Ok(Json(json!({ "ok": true })))
}

// ---------- the APK ----------

/// Where the server package keeps the app: <exe>/../share/neximus/android (NEXIMUS_ANDROID for another folder).
fn android_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("NEXIMUS_ANDROID") {
        return d.into();
    }
    let exe = std::env::current_exe().unwrap_or_default();
    exe.parent().map(|d| d.join("../share/neximus/android")).unwrap_or_default()
}

/// The APK this server offers, for /api/meta: {version, versionCode, size, sha256}, or null when it has none.
pub fn android_info() -> Value {
    let dir = android_dir();
    let Ok(m) = crate::os::fs::metadata(dir.join("neximus.apk")) else { return Value::Null };
    if !m.nx_is_file() {
        return Value::Null;
    }
    let j: Value = crate::os::fs::read_to_string(dir.join("neximus.apk.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
    json!({ "version": j["version"], "versionCode": j["versionCode"], "size": m.len(), "sha256": j["sha256"] })
}

async fn download_link() -> ApiResult<Json<Value>> {
    if android_info().is_null() {
        return Err(ApiError::not_found("This server has no Android app to offer."));
    }
    let t = b64url(24);
    links().lock().issue(&t, LINK_TTL, LINK_USES, Instant::now());
    Ok(Json(json!({ "url": format!("{APK_PATH}?t={t}") })))
}

/// The APK, to a session or with a download link.
async fn download(caller: Option<Extension<Caller>>, Query(q): Query<HashMap<String, String>>) -> Response {
    if caller.is_none() && !q.get("t").is_some_and(|t| links().lock().take(t, Instant::now())) {
        return refused("This download link is not valid (any more).".into());
    }
    let file = android_dir().join("neximus.apk");
    let Ok(f) = tokio::fs::File::open(&file).await else {
        return ApiError::not_found("This server has no Android app to offer.").into_response();
    };
    let size = f.metadata().await.map(|m| m.len()).unwrap_or(0);
    let version = android_info()["version"].as_str().map(|v| format!("-{v}")).unwrap_or_default();
    Response::builder()
        .header(header::CONTENT_TYPE, "application/vnd.android.package-archive")
        .header(header::CONTENT_LENGTH, size)
        .header(header::CONTENT_DISPOSITION, format!("attachment; filename=\"neximus{version}.apk\""))
        .header(header::CACHE_CONTROL, "no-store")
        .body(Body::from_stream(tokio_util::io::ReaderStream::new(f)))
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

#[cfg(test)]
pub(super) fn tests_create(name: &str) -> (String, Device) {
    create(name, "127.0.0.1").unwrap()
}

#[cfg(test)]
pub(super) fn tests_revoke(id: &str) -> bool {
    revoke(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_phone_renews_its_device() {
        let mut d = Devices::default();
        let (old, dev) = d.add("Pixel 8", "1.2.3.4", 1_000);
        let (_, other) = d.add("Tablet", "1.2.3.5", 1_000);
        assert!(d.renew("not-a-hash", "9.9.9.9", 2_000).is_none());
        assert!(d.renew(&token_hash("nxd_unknown"), "9.9.9.9", 2_000).is_none());
        let (new, again) = d.renew(&token_hash(&old), "9.9.9.9", 2_000).unwrap();
        assert_eq!((again.id.as_str(), again.name.as_str(), again.created, again.last_ip.as_str()), (dev.id.as_str(), "Pixel 8", 1_000, "9.9.9.9"));
        assert_ne!(new, old);
        assert_eq!(d.list.len(), 2);
        // the old token stops working, the new one is the same device, the other phone is untouched
        assert_eq!(d.find(&old, "9.9.9.9", 3_000), None);
        assert_eq!(d.find(&new, "9.9.9.9", 3_000).map(|x| x.0), Some(dev.id.clone()));
        assert!(d.list.iter().any(|x| x.id == other.id));
    }

    #[test]
    fn tokens_are_hashed_and_found() {
        let mut d = Devices::default();
        let (token, dev) = d.add("  Pixel 8\n", "1.2.3.4", 1_000);
        assert!(token.starts_with(TOKEN_PREFIX) && token.len() == 47);
        assert!(token[4..].chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_eq!(dev.name, "Pixel 8");
        assert_ne!(dev.token_hash, token);
        assert!(!serde_json::to_string(&d.list).unwrap().contains(&token[4..]));
        assert_eq!(d.find(&token, "1.2.3.4", 2_000), Some((dev.id.clone(), false)));
        // lastSeen (and the address) move at most once a minute
        assert_eq!(d.find(&token, "5.6.7.8", 61_500), Some((dev.id.clone(), true)));
        assert_eq!((d.list[0].last_seen, d.list[0].last_ip.as_str()), (61_500, "5.6.7.8"));
        let mut wrong = token.clone();
        wrong.pop();
        wrong.push(if token.ends_with('A') { 'B' } else { 'A' });
        assert!(d.find(&wrong, "", 0).is_none() && d.find("nxd_short", "", 0).is_none() && d.find(&token[4..], "", 0).is_none());
        assert!(d.rename(&dev.id, "") && d.list[0].name == "Android device");
        assert!(d.remove(&dev.id) && !d.remove(&dev.id));
        assert!(d.find(&token, "", 0).is_none());
    }

    #[test]
    fn codes_are_single_use_and_expire() {
        let mut c = OneTime::default();
        let t0 = Instant::now();
        c.issue("abc", CODE_TTL, 1, t0);
        assert!(c.peek("abc", t0) && !c.peek("abd", t0));
        assert!(c.take("abc", t0 + Duration::from_secs(5)));
        assert!(!c.take("abc", t0 + Duration::from_secs(6)));
        c.issue("old", CODE_TTL, 1, t0);
        assert!(!c.take("old", t0 + CODE_TTL + Duration::from_secs(1)));
        // a download link: a few uses, then gone
        c.issue("link", LINK_TTL, LINK_USES, t0);
        for _ in 0..LINK_USES {
            assert!(c.take("link", t0));
        }
        assert!(!c.peek("link", t0) && !c.take("link", t0));
        // codes are 22 base64url characters
        let code = b64url(16);
        assert_eq!(code.len(), 22);
    }

    #[test]
    fn origins_and_the_qr() {
        assert_eq!(valid_origin("https://NX.example.com/").as_deref(), Some("https://nx.example.com"));
        assert_eq!(valid_origin("http://192.168.1.5:4777").as_deref(), Some("http://192.168.1.5:4777"));
        assert_eq!(valid_origin("http://[::1]:4777").as_deref(), Some("http://[::1]:4777"));
        for bad in ["", "nx.example.com", "ftp://x", "https://", "https://x/path", "https://u@x", "https://x:0", "https://x:99999", "https://x:", "javascript://x", "https://x?y"] {
            assert!(valid_origin(bad).is_none(), "{bad}");
        }
        assert_eq!(urlenc("https://a.b:1"), "https%3A%2F%2Fa.b%3A1");
        let svg = crate::views::access::core::qr::svg("neximus://pair?u=https%3A%2F%2Fa.b&c=AAAAAAAAAAAAAAAAAAAAAA", 2).unwrap();
        let size = crate::views::access::core::qr::encode("neximus://pair?u=https%3A%2F%2Fa.b&c=AAAAAAAAAAAAAAAAAAAAAA").unwrap().size;
        assert!(svg.starts_with("<svg") && svg.ends_with("</svg>"));
        assert!(svg.contains(&format!("viewBox=\"0 0 {s} {s}\"", s = size + 4)));
        assert!(svg.contains("fill=\"currentColor\"") && !svg.contains("<rect") && !svg.contains("#fff") && !svg.contains("white"));
        // the first dark module (the finder's corner) starts after the quiet zone
        assert!(svg.contains("d=\"M2 2h7"));
    }

    #[test]
    fn devices_file_and_revoke() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-web-devices-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let (token, dev) = create("Tablet", "10.0.0.2").unwrap();
        assert_eq!(verify(&token, "10.0.0.2").as_deref(), Some(dev.id.as_str()));
        use crate::os::posix::fs::PermissionsExt;
        assert_eq!(crate::os::fs::metadata(devices_file()).unwrap().permissions().mode() & 0o777, 0o600);
        let text = crate::os::fs::read_to_string(devices_file()).unwrap();
        assert!(text.contains("tokenHash") && text.contains("lastSeen") && !text.contains(&token[4..]));
        let mut rx = revocations();
        assert!(revoke(&dev.id));
        assert!(verify(&token, "10.0.0.2").is_none() && !exists(&dev.id));
        assert_eq!(rx.try_recv().unwrap(), dev.id);
        assert!(!revoke(&dev.id));
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
