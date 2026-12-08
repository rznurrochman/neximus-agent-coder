//! The webhook catcher and mock server: an HTTP listener on a chosen port (a thread per connection). Every request
//! is recorded; the first enabled route whose method and path pattern match answers it (status, headers, body,
//! delay), else a small JSON receipt. Patterns: `/users/:id` (one segment, usable as `{{id}}` in the answer),
//! `*` (one segment), `/files/**` (the rest of the path).
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Route {
    pub id: String,
    pub enabled: bool,
    pub name: String,
    /// "*" for any
    pub method: String,
    pub path: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub delay_ms: u64,
}

impl Route {
    pub fn from_json(v: &Value) -> Route {
        Route {
            id: v["id"].as_str().unwrap_or("").into(),
            enabled: v["enabled"].as_bool().unwrap_or(true),
            name: v["name"].as_str().unwrap_or("").into(),
            method: v["method"].as_str().unwrap_or("*").into(),
            path: v["path"].as_str().unwrap_or("/").into(),
            status: v["status"].as_u64().unwrap_or(200) as u16,
            headers: v["headers"].as_array().into_iter().flatten().filter_map(|h| Some((h["key"].as_str()?.to_string(), h["value"].as_str().unwrap_or("").to_string()))).collect(),
            body: v["body"].as_str().unwrap_or("").into(),
            delay_ms: v["delayMs"].as_u64().unwrap_or(0),
        }
    }
    pub fn to_json(&self) -> Value {
        json!({"id": self.id, "enabled": self.enabled, "name": self.name, "method": self.method, "path": self.path, "status": self.status,
               "headers": self.headers.iter().map(|(k, v)| json!({"key": k, "value": v})).collect::<Vec<_>>(), "body": self.body, "delayMs": self.delay_ms})
    }
    /// A route made from a saved example (Postman "response": originalRequest, code, header, body).
    pub fn from_example(ex: &Value, fallback_method: &str, fallback_url: &str) -> Route {
        let orig = &ex["originalRequest"];
        let url = if orig["url"].is_null() { fallback_url.to_string() } else { super::model::url_text(&orig["url"]) };
        let path = path_of(&url);
        Route {
            id: crate::agents::uuid(),
            enabled: true,
            name: ex["name"].as_str().unwrap_or("Example").into(),
            method: orig["method"].as_str().unwrap_or(fallback_method).to_uppercase(),
            path,
            status: ex["code"].as_u64().unwrap_or(200) as u16,
            headers: ex["header"].as_array().into_iter().flatten().filter_map(|h| Some((h["key"].as_str()?.to_string(), h["value"].as_str().unwrap_or("").to_string()))).filter(|(k, _)| !k.eq_ignore_ascii_case("content-length") && !k.eq_ignore_ascii_case("transfer-encoding") && !k.eq_ignore_ascii_case("content-encoding") && !k.eq_ignore_ascii_case("connection")).collect(),
            body: ex["body"].as_str().unwrap_or("").into(),
            delay_ms: 0,
        }
    }
}

/// The path of a URL, with `{{var}}` hosts dropped and `{{name}}` segments turned into `:name`.
pub fn path_of(url: &str) -> String {
    let no_query = url.split(['?', '#']).next().unwrap_or("");
    let after = match no_query.split_once("://") {
        Some((_, r)) => r,
        None => no_query,
    };
    // the first segment is the host, unless the URL starts with a slash
    let path = if after.starts_with('/') { after.to_string() } else { after.find('/').map(|i| after[i..].to_string()).unwrap_or_else(|| "/".into()) };
    let re = regex::Regex::new(r"\{\{\s*([\w.-]+)\s*\}\}").unwrap();
    let p = re.replace_all(&path, ":$1").into_owned();
    if p.is_empty() {
        "/".into()
    } else {
        p
    }
}

/// Whether a path matches a pattern; the `:name` captures.
pub fn matches(pattern: &str, path: &str) -> Option<Vec<(String, String)>> {
    let p: Vec<&str> = pattern.trim_end_matches('/').split('/').collect();
    let a: Vec<&str> = path.split('?').next().unwrap_or("").trim_end_matches('/').split('/').collect();
    let mut caps = vec![];
    for (i, seg) in p.iter().enumerate() {
        if *seg == "**" {
            caps.push(("rest".to_string(), a.get(i..).map(|r| r.join("/")).unwrap_or_default()));
            return Some(caps);
        }
        let actual = a.get(i)?;
        if let Some(name) = seg.strip_prefix(':') {
            if actual.is_empty() {
                return None;
            }
            caps.push((name.to_string(), super::client::pct_decode(actual)));
        } else if *seg != "*" && seg != actual {
            return None;
        }
    }
    (p.len() == a.len()).then_some(caps)
}

#[derive(Clone, Debug, Default)]
pub struct Captured {
    pub n: u64,
    pub time_ms: i64,
    pub remote: String,
    pub method: String,
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// which route answered ("" for the default receipt)
    pub route: String,
    pub status: u16,
}

impl Captured {
    pub fn path(&self) -> &str {
        self.target.split('?').next().unwrap_or("/")
    }
    pub fn to_json(&self) -> Value {
        json!({"n": self.n, "time": self.time_ms, "remote": self.remote, "method": self.method, "target": self.target,
               "headers": self.headers.iter().map(|(k, v)| json!({"key": k, "value": v})).collect::<Vec<_>>(),
               "body": String::from_utf8_lossy(&self.body), "route": self.route, "status": self.status})
    }
}

pub struct Server {
    pub port: u16,
    stop: Arc<AtomicBool>,
    pub routes: Arc<Mutex<Vec<Route>>>,
}

impl Server {
    pub fn stop(&self) {
        if !self.stop.swap(true, Ordering::Relaxed) {
            // wakes the accept up
            let _ = TcpStream::connect_timeout(&std::net::SocketAddr::from(([127, 0, 0, 1], self.port)), Duration::from_millis(300));
        }
    }
    pub fn set_routes(&self, routes: Vec<Route>) {
        *self.routes.lock().unwrap() = routes;
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Reads one request (head, then Content-Length or chunked body).
pub fn read_request(s: &mut TcpStream) -> Result<(String, String, Vec<(String, String)>, Vec<u8>), String> {
    let mut raw = vec![];
    let mut buf = [0u8; 16 * 1024];
    let end = loop {
        let n = s.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("closed".into());
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if raw.len() > 1024 * 1024 {
            return Err("head too large".into());
        }
    };
    let head = String::from_utf8_lossy(&raw[..end]).to_string();
    let mut lines = head.split("\r\n");
    let first = lines.next().unwrap_or("");
    let mut parts = first.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    let get = |n: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|(_, v)| v.clone());
    let mut body = raw[end + 4..].to_vec();
    if get("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        while !super::client::chunked_done(&body) {
            // the same limit as a body with a Content-Length: a client that never ends its chunks must not fill the memory
            if body.len() > 64 * 1024 * 1024 {
                return Err("body too large".into());
            }
            let n = s.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
        }
        body = crate::views::tools::tools_core::http::dechunk(&body);
    } else if let Some(len) = get("content-length").and_then(|v| v.parse::<usize>().ok()) {
        let len = len.min(64 * 1024 * 1024);
        while body.len() < len {
            let n = s.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n]);
        }
        body.truncate(len);
    }
    Ok((method, target, headers, body))
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No Content",
        301 => "Moved Permanently",
        302 => "Found",
        304 => "Not Modified",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        422 => "Unprocessable Entity",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// The answer to a request: the route that matches, with its `{{captures}}`, `{{$guid}}`... filled in.
pub fn answer(routes: &[Route], method: &str, target: &str, n: u64) -> (u16, Vec<(String, String)>, Vec<u8>, String) {
    for r in routes.iter().filter(|r| r.enabled) {
        if r.method != "*" && !r.method.eq_ignore_ascii_case(method) {
            continue;
        }
        if let Some(caps) = matches(&r.path, target) {
            let fill = |t: &str| super::vars::substitute(t, &|name| caps.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone()).or_else(|| super::vars::dynamic(name))).0;
            let headers = r.headers.iter().map(|(k, v)| (k.clone(), fill(v))).collect();
            return (r.status, headers, fill(&r.body).into_bytes(), if r.name.is_empty() { format!("{} {}", r.method, r.path) } else { r.name.clone() });
        }
    }
    let body = json!({"ok": true, "received": n, "method": method, "path": target.split('?').next().unwrap_or("/")}).to_string();
    (200, vec![("Content-Type".into(), "application/json".into())], body.into_bytes(), String::new())
}

/// Starts listening. `on` gets each request once it is answered (from the connection's thread).
pub fn start(bind: &str, port: u16, routes: Vec<Route>, on: impl Fn(Captured) + Send + Sync + 'static) -> Result<Server, String> {
    let l = TcpListener::bind((bind, port)).map_err(|e| format!("{bind}:{port}: {e}"))?;
    let port = l.local_addr().map(|a| a.port()).unwrap_or(port);
    let stop = Arc::new(AtomicBool::new(false));
    let routes = Arc::new(Mutex::new(routes));
    let counter = Arc::new(AtomicU64::new(0));
    let on = Arc::new(on);
    let (st, rt) = (stop.clone(), routes.clone());
    std::thread::spawn(move || {
        while !st.load(Ordering::Relaxed) {
            match l.accept() {
                Ok(_) if st.load(Ordering::Relaxed) => break,
                Ok((mut s, addr)) => {
                    let (rt, counter, on, st) = (rt.clone(), counter.clone(), on.clone(), st.clone());
                    std::thread::spawn(move || {
                        let _ = s.set_nodelay(true);
                        let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
                        // keep-alive: several requests on one connection
                        for _ in 0..1000 {
                            let Ok((method, target, headers, body)) = read_request(&mut s) else { return };
                            let n = counter.fetch_add(1, Ordering::Relaxed) + 1;
                            let routes = rt.lock().unwrap().clone();
                            let (status, mut rh, rbody, route) = answer(&routes, &method, &target, n);
                            let delay = routes.iter().find(|r| (if r.name.is_empty() { format!("{} {}", r.method, r.path) } else { r.name.clone() }) == route).map(|r| r.delay_ms).unwrap_or(0);
                            if delay > 0 && !st.load(Ordering::Relaxed) {
                                std::thread::sleep(Duration::from_millis(delay.min(120_000)));
                            }
                            let close = headers.iter().any(|(k, v)| k.eq_ignore_ascii_case("connection") && v.eq_ignore_ascii_case("close")) || st.load(Ordering::Relaxed);
                            rh.retain(|(k, _)| !k.eq_ignore_ascii_case("content-length") && !k.eq_ignore_ascii_case("connection"));
                            let mut head = format!("HTTP/1.1 {status} {}\r\n", reason(status));
                            for (k, v) in &rh {
                                head.push_str(&format!("{k}: {v}\r\n"));
                            }
                            head.push_str(&format!("Content-Length: {}\r\nConnection: {}\r\n\r\n", if method.eq_ignore_ascii_case("HEAD") { 0 } else { rbody.len() }, if close { "close" } else { "keep-alive" }));
                            let mut out = head.into_bytes();
                            if !method.eq_ignore_ascii_case("HEAD") {
                                out.extend_from_slice(&rbody);
                            }
                            let _ = s.write_all(&out);
                            on(Captured { n, time_ms: super::vars::now_ms(), remote: addr.to_string(), method, target, headers, body, route, status });
                            if close {
                                return;
                            }
                        }
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    });
    Ok(Server { port, stop, routes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        assert_eq!(matches("/users/:id", "/users/42?x=1"), Some(vec![("id".into(), "42".into())]));
        assert_eq!(matches("/users/:id", "/users"), None);
        assert_eq!(matches("/users/*", "/users/a"), Some(vec![]));
        assert_eq!(matches("/files/**", "/files/a/b.txt"), Some(vec![("rest".into(), "a/b.txt".into())]));
        assert_eq!(matches("/", "/"), Some(vec![]));
        assert_eq!(matches("/a", "/b"), None);
        assert_eq!(path_of("{{baseUrl}}/pets/{{petId}}?x=1"), "/pets/:petId");
        assert_eq!(path_of("https://h:8080/a/b"), "/a/b");
        let ex = json!({"name": "ok", "code": 201, "header": [{"key": "Content-Type", "value": "application/json"}], "body": "{\"id\": 1}", "originalRequest": {"method": "POST", "url": {"raw": "{{base}}/pets"}}});
        let r = Route::from_example(&ex, "GET", "");
        assert_eq!((r.method.as_str(), r.path.as_str(), r.status), ("POST", "/pets", 201));
    }

    #[test]
    fn serves_and_records() {
        let routes = vec![Route { id: "1".into(), enabled: true, name: "user".into(), method: "GET".into(), path: "/users/:id".into(), status: 200, headers: vec![("Content-Type".into(), "application/json".into())], body: "{\"id\": \"{{id}}\"}".into(), delay_ms: 0 }];
        let (tx, rx) = std::sync::mpsc::channel();
        let srv = start("127.0.0.1", 0, routes, move |c| {
            let _ = tx.send(c);
        })
        .unwrap();
        let base = format!("http://127.0.0.1:{}", srv.port);
        let get = super::super::client::HttpReq { method: "GET".into(), url: format!("{base}/users/7"), timeout_ms: 5000, ..Default::default() };
        let r = super::super::client::send(&get, None).unwrap();
        assert_eq!((r.status, r.text().as_str()), (200, "{\"id\": \"7\"}"));
        let post = super::super::client::HttpReq { method: "POST".into(), url: format!("{base}/hook?src=gh"), headers: vec![("X-Sig".into(), "abc".into())], body: b"{\"event\":\"push\"}".to_vec(), timeout_ms: 5000, ..Default::default() };
        let r = super::super::client::send(&post, None).unwrap();
        assert!(r.text().contains("\"received\":2"));
        let a = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let b = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let hook = if a.method == "POST" { a } else { b };
        assert_eq!(hook.path(), "/hook");
        assert_eq!(hook.body, b"{\"event\":\"push\"}");
        assert!(hook.headers.iter().any(|(k, v)| k == "X-Sig" && v == "abc"));
        srv.stop();
    }
}
