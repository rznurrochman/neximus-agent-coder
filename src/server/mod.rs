//! The web version: `neximus --serve [--port N] [--bind ADDR]`. The whole app runs without a window (Raven's null
//! backend: its timers, the terminal daemon, the watchers of accounts and Publish keep working as in the desktop
//! app), and this module serves the web UI (web/, from the Electron app's pages) and its API over HTTP and WebSocket
//! on a thread of its own. The handlers do their work on the app's thread through `on_ui`.
//!
//! Meant to sit behind a Cloudflare Tunnel: it listens on 127.0.0.1 by default, every page and call but the login
//! needs a session (one admin password, `neximus --set-password`), and writes must come from the same origin.
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod api;
pub mod auth;
pub mod devices;
pub mod notify;
mod files;
pub mod ws;
// one module per part of the API (see each one's first lines)
pub mod api_workspace;
pub mod api_remote;
pub mod api_system;
pub mod api_publish;
pub mod api_sql;
pub mod pages_access;
pub mod pages_infra;
pub mod pages_dev;
pub mod api_sync;
pub mod api_vault;
pub mod api_offline_ssh;
pub mod api_offline;
pub mod desktop;
pub mod desktop_tunnel;
pub mod os_api;

use axum::body::Body;
use axum::extract::{ConnectInfo, Request};
use axum::http::{header, HeaderMap, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::json;
use std::net::SocketAddr;

/// The version of the API the web UI (and the phone app that bundles it) is written for: raised when they stop
/// matching, so the app can tell which side to update.
pub const API_VERSION: u32 = 1;

/// How this server runs, on every request (a layer outside the guard): `phones_only` for the desktop's server
/// (src/server/desktop.rs), which takes device tokens only.
#[derive(Clone, Copy, Debug, Default)]
pub struct Mode {
    pub phones_only: bool,
}

/// Who made a request that passed the guard with a session: `device` when it came from a paired phone (its bearer
/// token), None for a browser's cookie.
#[derive(Clone, Debug, Default)]
pub struct Caller {
    pub device: Option<String>,
}

/// Runs `f` on the app's thread (where its state lives) and waits for the answer.
pub async fn on_ui<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, ApiError> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    crate::rt::post(move || {
        let _ = tx.send(f());
    });
    rx.await.map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "The app did not answer (an error on its side).".into()))
}

/// An error as the pages expect it: `{ "error": "..." }` with a status.
#[derive(Debug)]
pub struct ApiError(pub StatusCode, pub String);

impl ApiError {
    pub fn bad(msg: impl Into<String>) -> ApiError {
        ApiError(StatusCode::BAD_REQUEST, msg.into())
    }
    pub fn not_found(msg: impl Into<String>) -> ApiError {
        ApiError(StatusCode::NOT_FOUND, msg.into())
    }
}

impl From<String> for ApiError {
    fn from(s: String) -> ApiError {
        ApiError::bad(s)
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Where the web UI's files are: next to the installed binary (../share/neximus/web), or web/ of the source tree.
pub fn web_dir() -> std::path::PathBuf {
    if let Some(d) = std::env::var_os("NEXIMUS_WEB") {
        return d.into();
    }
    let exe = std::env::current_exe().unwrap_or_default();
    let candidates = [exe.parent().map(|d| d.join("../share/neximus/web")), Some(std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("web"))];
    for dir in candidates.into_iter().flatten() {
        if dir.join("index.html").nx_exists() {
            return dir.canonicalize().unwrap_or(dir);
        }
    }
    std::path::PathBuf::from("web")
}

/// The address a request came from: the visitor's, as Cloudflare tells it, else the peer's.
pub(crate) fn client_addr(headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    let from_proxy = peer.is_some_and(|p| p.ip().is_loopback());
    let header_ip = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(|s| s.split(',').next().unwrap_or("").trim().to_string()).filter(|s| !s.is_empty());
    if from_proxy {
        if let Some(ip) = header_ip("cf-connecting-ip").or_else(|| header_ip("x-forwarded-for")) {
            return ip;
        }
    }
    peer.map(|p| p.ip().to_string()).unwrap_or_default()
}

/// Whether the page was loaded over HTTPS (the tunnel says so; a direct connection here is plain HTTP).
fn is_https(headers: &HeaderMap) -> bool {
    headers.get("x-forwarded-proto").and_then(|v| v.to_str().ok()) == Some("https") || headers.contains_key("cf-visitor")
}

fn session_of(headers: &HeaderMap) -> Option<String> {
    let cookies = headers.get(header::COOKIE)?.to_str().ok()?;
    auth::cookie_value(cookies, auth::COOKIE).map(String::from).filter(|t| auth::valid(t))
}

/// For checks of the pages in a development build only (screenshots with a browser that cannot log in): every
/// request counts as logged in when NEXIMUS_WEB_NO_LOGIN is set and the server listens on this machine only. A
/// release build has no such door.
fn dev_no_login() -> bool {
    #[cfg(debug_assertions)]
    {
        static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *ON.get_or_init(|| std::env::var_os("NEXIMUS_WEB_NO_LOGIN").is_some() && LOOPBACK_ONLY.load(std::sync::atomic::Ordering::Relaxed))
    }
    #[cfg(not(debug_assertions))]
    {
        false
    }
}

/// The server listens on a loopback address only (set by `start`).
static LOOPBACK_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// What anyone may load: the login page and what it needs, and the pairing of a phone (by code or password).
fn is_public(path: &str) -> bool {
    matches!(path, "/login" | "/api/login" | "/favicon.svg" | "/favicon.ico" | "/logo.svg" | "/icon.svg" | "/css/theme.css")
        || is_pairing(path)
        || path.starts_with("/fonts/")
        || is_download_link(path)
}

/// A temporary download link made in the app (api_workspace/files/transfer.rs): its page and its file. The link's
/// token is checked there; anything else under /dl/ is a "not available" page.
fn is_download_link(path: &str) -> bool {
    path.starts_with("/dl/")
}

fn is_pairing(path: &str) -> bool {
    matches!(path, "/api/devices/pair" | "/api/devices/login")
}

/// The origins of the phone app's own connect page (Tauri's WebView): it may call the pairing calls across sites.
/// A web page cannot claim these, so the password stays out of reach of other sites' scripts.
const APP_ORIGINS: [&str; 3] = ["http://tauri.localhost", "https://tauri.localhost", "tauri://localhost"];

/// The device token of an `Authorization: Bearer nxd_...` header.
fn bearer_of(headers: &HeaderMap) -> Option<&str> {
    let v = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = v.trim().split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && token.starts_with(devices::TOKEN_PREFIX)).then_some(token)
}

/// The `t` of a query string.
fn query_t(query: Option<&str>) -> Option<&str> {
    query?.split('&').find_map(|kv| kv.strip_prefix("t="))
}

/// Every request: a session (but for the login), and writes from this site only. A paired phone's bearer token
/// counts as a session; it carries no ambient credential, so the origin check (against CSRF) is not for it.
async fn guard(mut req: Request, next: Next) -> Response {
    let path = req.uri().path().to_string();
    let headers = req.headers().clone();
    let peer = req.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
    let phones_only = req.extensions().get::<Mode>().is_some_and(|m| m.phones_only);
    let device = bearer_of(&headers).and_then(|t| devices::verify(t, &client_addr(&headers, peer)));
    if phones_only {
        // the desktop's server: paired phones only (no password, no browser session)
        if matches!(path.as_str(), "/api/login" | "/api/devices/login" | "/login") {
            return (StatusCode::FORBIDDEN, Json(json!({ "error": "This PC pairs phones with the QR code of Neximus's Settings > Phone (no password login)." }))).into_response();
        }
        if let Some(id) = &device {
            desktop::on_request(id, &client_addr(&headers, peer), &path);
        }
    }
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()).map(String::from);
    let app_origin = is_pairing(&path) && origin.as_deref().is_some_and(|o| APP_ORIGINS.contains(&o));
    if app_origin && req.method() == Method::OPTIONS {
        // (the preflight of the connect page's JSON call)
        return Response::builder()
            .status(StatusCode::NO_CONTENT)
            .header("access-control-allow-origin", origin.unwrap_or_default())
            .header("access-control-allow-methods", "POST")
            .header("access-control-allow-headers", "content-type")
            .header("access-control-max-age", "600")
            .header(header::VARY, "origin")
            .body(Body::empty())
            .unwrap();
    }
    // a write (or a WebSocket) from another site, carrying the session cookie of this one, is refused
    let writes = !matches!(*req.method(), Method::GET | Method::HEAD) || headers.contains_key(header::UPGRADE);
    if writes && device.is_none() && !app_origin {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
        if let Some(origin) = origin.as_deref() {
            let origin_host = origin.split("://").nth(1).unwrap_or("");
            if origin_host != host {
                return (StatusCode::FORBIDDEN, Json(json!({ "error": "Forbidden origin" }))).into_response();
            }
        }
    }
    let authed = device.is_some() || (!phones_only && (session_of(&headers).is_some() || dev_no_login()));
    if authed {
        req.extensions_mut().insert(Caller { device });
    }
    // the APK by a download link, for a phone's browser that has no session
    let link = !authed && path == devices::APK_PATH && query_t(req.uri().query()).is_some_and(devices::link_valid);
    let public = if phones_only { path == "/api/devices/pair" || is_download_link(&path) || matches!(path.as_str(), "/favicon.svg" | "/favicon.ico" | "/logo.svg" | "/icon.svg") } else { is_public(&path) };
    if public || authed || link {
        let mut resp = next.run(req).await;
        let h = resp.headers_mut();
        h.insert("x-content-type-options", "nosniff".parse().unwrap());
        h.insert("x-frame-options", "DENY".parse().unwrap());
        h.insert("referrer-policy", "same-origin".parse().unwrap());
        if app_origin {
            if let Ok(o) = origin.unwrap_or_default().parse() {
                h.insert("access-control-allow-origin", o);
                h.insert(header::VARY, "origin".parse().unwrap());
            }
        }
        return resp;
    }
    if path.starts_with("/api/") || path.starts_with("/ws/") {
        return (StatusCode::UNAUTHORIZED, Json(json!({ "error": "Log in first." }))).into_response();
    }
    if phones_only {
        let page = "Neximus on this PC serves paired phones only: open the Neximus Android app and scan the QR code of Settings > Phone.";
        return (StatusCode::UNAUTHORIZED, [(header::CONTENT_TYPE, "text/plain; charset=utf-8")], page).into_response();
    }
    Response::builder().status(StatusCode::SEE_OTHER).header(header::LOCATION, "/login").body(Body::empty()).unwrap()
}

async fn login_page() -> Response {
    let page = include_str!("login.html");
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8"), (header::CACHE_CONTROL, "no-store")], page).into_response()
}

#[derive(serde::Deserialize)]
struct LoginBody {
    password: String,
}

async fn login(ConnectInfo(peer): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(body): Json<LoginBody>) -> Response {
    let addr = client_addr(&headers, Some(peer));
    let https = is_https(&headers);
    let r = tokio::task::spawn_blocking(move || auth::login(&addr, &body.password)).await.unwrap_or_else(|_| Err("Login failed.".into()));
    match r {
        Ok(token) => ([(header::SET_COOKIE, auth::session_cookie(&token, https))], Json(json!({ "ok": true }))).into_response(),
        Err(e) => (StatusCode::UNAUTHORIZED, Json(json!({ "error": e }))).into_response(),
    }
}

async fn logout(headers: HeaderMap) -> Response {
    if let Some(t) = session_of(&headers) {
        auth::logout(&t);
    }
    ([(header::SET_COOKIE, auth::clear_cookie())], Json(json!({ "ok": true }))).into_response()
}

fn router(mode: Mode) -> Router {
    Router::new()
        .route("/login", get(login_page))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .merge(api::routes())
        .merge(ws::routes())
        .merge(api_workspace::routes())
        .merge(api_remote::routes())
        .merge(api_system::routes())
        .merge(api_publish::routes())
        .merge(api_sql::routes())
        .merge(pages_access::routes())
        .merge(pages_infra::routes())
        .merge(pages_dev::routes())
        .merge(api_sync::routes())
        .merge(api_vault::routes())
        .merge(api_offline_ssh::routes())
        .merge(api_offline::routes())
        .merge(devices::routes())
        .merge(os_api::routes())
        .merge(notify::routes())
        .fallback(files::serve)
        .layer(middleware::from_fn(guard))
        .layer(axum::Extension(mode))
}

/// Starts the server on a thread of its own. Err when the port cannot be used.
pub fn start(bind: &str, port: u16) -> Result<(), String> {
    let addr: SocketAddr = format!("{bind}:{port}").parse().map_err(|e| format!("{bind}:{port}: {e}"))?;
    let listener = std::net::TcpListener::bind(addr).map_err(|e| format!("Cannot listen on {addr}: {e}"))?;
    LOOPBACK_ONLY.store(addr.ip().is_loopback(), std::sync::atomic::Ordering::Relaxed);
    if !auth::has_password() {
        eprintln!("neximus: no password is set yet: run `neximus --set-password` (the login refuses everyone until then)");
    }
    spawn(listener, addr, false, None)?;
    Ok(())
}

/// Serves on a thread of its own until `stop` fires (never when None): the web version, or the desktop's server for
/// phones (`phones_only`, src/server/desktop.rs). When it stops, its connections close with its runtime.
pub(crate) fn spawn(listener: std::net::TcpListener, addr: SocketAddr, phones_only: bool, stop: Option<tokio::sync::oneshot::Receiver<()>>) -> Result<std::thread::JoinHandle<()>, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    notify::enable();
    std::thread::Builder::new()
        .name(if phones_only { "phone-server" } else { "web-server" }.into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(if phones_only { 2 } else { 4 }).enable_all().build().expect("tokio");
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).expect("listener");
                let app = router(Mode { phones_only }).into_make_service_with_connect_info::<SocketAddr>();
                let serve = std::future::IntoFuture::into_future(axum::serve(listener, app));
                if phones_only {
                    println!("neximus: serving paired phones on http://{addr}");
                } else {
                    println!("neximus: serving the web version on http://{addr}");
                }
                let done = match stop {
                    Some(rx) => tokio::select! {
                        r = serve => Some(r),
                        _ = rx => None,
                    },
                    None => Some(serve.await),
                };
                if let Some(Err(e)) = done {
                    eprintln!("neximus: the web server stopped: {e}");
                }
            });
            rt.shutdown_background();
        })
        .map_err(|e| e.to_string())
}

/// `neximus --set-password`: reads the new admin password (twice) from the terminal, or once from a pipe.
pub fn set_password_cli() -> i32 {
    use std::io::{BufRead, IsTerminal};
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    let read = |prompt: &str| -> String {
        if tty {
            eprint!("{prompt}");
            // (no echo while it is typed)
            let _ = crate::os::process::Command::new("stty").arg("-echo").stdin(crate::os::process::Stdio::inherit()).status();
        }
        let mut line = String::new();
        let _ = stdin.lock().read_line(&mut line);
        if tty {
            let _ = crate::os::process::Command::new("stty").arg("echo").stdin(crate::os::process::Stdio::inherit()).status();
            eprintln!();
        }
        line.trim_end_matches(['\n', '\r']).to_string()
    };
    let first = read("New password for the web version: ");
    if tty && read("Again: ") != first {
        eprintln!("The two passwords differ: nothing was changed.");
        return 1;
    }
    match auth::set_password(&first) {
        Ok(()) => {
            eprintln!("Password set. Every browser that was logged in has to log in again.");
            0
        }
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_public_paths() {
        let mut h = HeaderMap::new();
        h.insert("cf-connecting-ip", "203.0.113.9".parse().unwrap());
        // through the tunnel (a local peer): the visitor's address; from elsewhere the header is not believed
        assert_eq!(client_addr(&h, Some("127.0.0.1:5000".parse().unwrap())), "203.0.113.9");
        assert_eq!(client_addr(&h, Some("198.51.100.7:5000".parse().unwrap())), "198.51.100.7");
        assert!(is_public("/login") && is_public("/fonts/x.woff2") && !is_public("/") && !is_public("/api/agents") && !is_public("/js/app.js"));
        assert!(is_public("/api/devices/pair") && is_public("/api/devices/login") && !is_public("/api/devices") && !is_public("/api/devices/pair-code"));
        let mut h = HeaderMap::new();
        h.insert(header::AUTHORIZATION, "Bearer nxd_abc".parse().unwrap());
        assert_eq!(bearer_of(&h), Some("nxd_abc"));
        h.insert(header::AUTHORIZATION, "Bearer 0123".parse().unwrap());
        assert_eq!(bearer_of(&h), None);
        assert_eq!(query_t(Some("x=1&t=abc")), Some("abc"));
    }

    /// Sends one raw HTTP/1.1 request; the status and the body.
    async fn send(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let mut req = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: 0\r\n");
        for (k, v) in headers {
            req += &format!("{k}: {v}\r\n");
        }
        req += "\r\n";
        s.write_all(req.as_bytes()).await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let status = out.split(' ').nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        (status, out.split("\r\n\r\n").nth(1).unwrap_or("").to_string())
    }

    #[test]
    fn bearer_tokens_pass_the_guard_without_the_origin_check() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-web-guard-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            async fn who(c: Option<axum::Extension<Caller>>) -> String {
                c.and_then(|c| c.0.device).unwrap_or_else(|| "-".into())
            }
            let app = Router::new()
                .route("/api/who", get(who).post(who))
                .route("/api/devices/pair", post(|| async { "paired" }))
                .route(devices::APK_PATH, get(|| async { "apk" }))
                .layer(middleware::from_fn(guard));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await });
            let token = tokio::task::spawn_blocking(|| devices::tests_create("Phone").0).await.unwrap();
            let bearer = format!("Bearer {token}");
            let bearer = bearer.as_str();
            let evil = ("Origin", "https://evil.example");
            // no session: refused; a session-less write from another site: refused for its origin first
            assert_eq!(send(addr, "GET", "/api/who", &[]).await.0, 401);
            assert_eq!(send(addr, "POST", "/api/who", &[evil]).await.0, 403);
            // the phone's token: logged in as that device, also for a write with a foreign (or no) origin
            let (st, body) = send(addr, "GET", "/api/who", &[("Authorization", bearer)]).await;
            assert_eq!(st, 200);
            assert!(!body.is_empty() && body != "-");
            assert_eq!(send(addr, "POST", "/api/who", &[("Authorization", bearer), evil]).await.0, 200);
            // a WebSocket upgrade counts as a write: the bearer passes the origin check too
            assert_ne!(send(addr, "GET", "/api/who", &[("Authorization", bearer), evil, ("Upgrade", "websocket")]).await.0, 403);
            // a wrong token is no session
            assert_eq!(send(addr, "GET", "/api/who", &[("Authorization", "Bearer nxd_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")]).await.0, 401);
            // the pairing calls are public, and the app's connect page may call them across origins
            assert_eq!(send(addr, "POST", "/api/devices/pair", &[]).await.0, 200);
            assert_eq!(send(addr, "POST", "/api/devices/pair", &[evil]).await.0, 403);
            let (st, _) = send(addr, "OPTIONS", "/api/devices/pair", &[("Origin", "http://tauri.localhost")]).await;
            assert_eq!(st, 204);
            assert_eq!(send(addr, "POST", "/api/devices/pair", &[("Origin", "http://tauri.localhost")]).await.0, 200);
            // revoked: the token stops working at once
            let id = body;
            assert!(tokio::task::spawn_blocking(move || devices::tests_revoke(&id)).await.unwrap());
            assert_eq!(send(addr, "GET", "/api/who", &[("Authorization", bearer)]).await.0, 401);
            // the APK path needs a session or a valid link
            assert_eq!(send(addr, "GET", "/download/neximus-android.apk?t=nope", &[]).await.0, 303);
        });
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_desktop_server_takes_device_tokens_only() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-web-phones-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            async fn who(c: Option<axum::Extension<Caller>>) -> String {
                c.and_then(|c| c.0.device).unwrap_or_else(|| "-".into())
            }
            let app = Router::new()
                .route("/api/who", get(who))
                .route("/api/login", post(|| async { "logged in" }))
                .route("/api/devices/login", post(|| async { "paired by password" }))
                .route("/api/devices/pair", post(|| async { "paired" }))
                .route("/", get(|| async { "the web UI" }))
                .layer(middleware::from_fn(guard))
                .layer(axum::Extension(Mode { phones_only: true }));
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tokio::spawn(async move { axum::serve(listener, app.into_make_service_with_connect_info::<SocketAddr>()).await });
            let (token, session) = tokio::task::spawn_blocking(|| (devices::tests_create("Phone").0, auth::tests_session())).await.unwrap();
            let bearer = format!("Bearer {token}");
            let cookie = format!("{}={session}", auth::COOKIE);
            // a paired phone: in
            let (st, body) = send(addr, "GET", "/api/who", &[("Authorization", bearer.as_str())]).await;
            assert_eq!(st, 200);
            assert_ne!(body, "-");
            // a browser session (valid on the web version) is not a login here, nor is a password
            assert_eq!(send(addr, "GET", "/api/who", &[("Cookie", cookie.as_str())]).await.0, 401);
            assert_eq!(send(addr, "POST", "/api/login", &[]).await.0, 403);
            assert_eq!(send(addr, "POST", "/api/devices/login", &[]).await.0, 403);
            assert_eq!(send(addr, "GET", "/login", &[]).await.0, 403);
            // pairing by code stays public; a page without a phone's token gets a plain answer, not the login page
            assert_eq!(send(addr, "POST", "/api/devices/pair", &[]).await.0, 200);
            let (st, body) = send(addr, "GET", "/", &[("Cookie", cookie.as_str())]).await;
            assert_eq!(st, 401);
            assert!(body.contains("paired phones only"));
            assert_eq!(send(addr, "GET", "/", &[("Authorization", bearer.as_str())]).await.0, 200);
        });
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
