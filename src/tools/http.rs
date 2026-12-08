//! A small blocking HTTP/1.1 client: plain TCP for http://, native-tls for https://. Content-Length, chunked and
//! read-to-close bodies; redirects followed on request. Also `{{NAME}}` variables, a JSON re-indenter that keeps
//! the order and the exact numbers of the document, and "copy as curl".
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const MAX_BODY: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: String,
    pub follow: bool,
    pub insecure: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub elapsed_ms: u128,
    /// the URL that answered (after redirects)
    pub url: String,
    pub redirects: Vec<String>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, PartialEq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    /// path and query, at least "/"
    pub target: String,
}

pub fn parse_url(url: &str) -> Result<Url, String> {
    let url = url.trim();
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else if url.contains("://") {
        return Err("Only http:// and https:// addresses are supported.".into());
    } else {
        (false, url)
    };
    let rest = rest.split('#').next().unwrap_or("");
    let (authority, target) = match rest.find(['/', '?']) {
        Some(i) if rest[i..].starts_with('?') => (&rest[..i], format!("/{}", &rest[i..])),
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default = if https { 443 } else { 80 };
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, after) = v6.split_once(']').ok_or("Bad IPv6 address.")?;
        let port = after.strip_prefix(':').map(|p| p.parse::<u16>().map_err(|_| "Bad port.".to_string())).transpose()?.unwrap_or(default);
        (h.to_string(), port)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse::<u16>().map_err(|_| format!("Bad port: {p}"))?),
            None => (authority.to_string(), default),
        }
    };
    if host.is_empty() {
        return Err("The address has no host.".into());
    }
    Ok(Url { https, host, port, target: target.replace(' ', "%20") })
}

/// `{{NAME}}` replaced from `vars`; the names that had no value.
pub fn substitute(text: &str, vars: &[(String, String)]) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut missing = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        match after.find("}}") {
            Some(end) => {
                let name = after[..end].trim();
                // the project's variables, then a Vault reference ({{vault:name.field}})
                match vars.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.clone()).or_else(|| crate::vault::lookup_ref(name)) {
                    Some(v) => out.push_str(&v),
                    None => {
                        if !missing.iter().any(|m| m == name) {
                            missing.push(name.to_string());
                        }
                        out.push_str(&rest[start..start + 2 + end + 2]);
                    }
                }
                rest = &after[end + 2..];
            }
            None => {
                out.push_str(&rest[start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    (out, missing)
}

/// "Name: value" lines into pairs (blank lines and lines starting with # are skipped).
pub fn parse_headers(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
        .filter(|(k, _)| !k.is_empty())
        .collect()
}

trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

fn connect(url: &Url, insecure: bool) -> Result<Box<dyn Stream>, String> {
    let addrs: Vec<_> = (url.host.as_str(), url.port).to_socket_addrs().map_err(|e| format!("{}: {e}", url.host))?.collect();
    let mut last = format!("{}: no address", url.host);
    let mut tcp = None;
    for a in addrs {
        match TcpStream::connect_timeout(&a, Duration::from_secs(10)) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => last = format!("{}:{}: {e}", url.host, url.port),
        }
    }
    let tcp = tcp.ok_or(last)?;
    let _ = tcp.set_read_timeout(Some(Duration::from_secs(60)));
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(30)));
    let _ = tcp.set_nodelay(true);
    if !url.https {
        return Ok(Box::new(tcp));
    }
    let connector = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(insecure)
        .danger_accept_invalid_hostnames(insecure)
        .build()
        .map_err(|e| format!("TLS: {e}"))?;
    let tls = connector.connect(&url.host, tcp).map_err(|e| format!("TLS: {e}"))?;
    Ok(Box::new(tls))
}

pub fn request_bytes(req: &Request, url: &Url) -> Vec<u8> {
    let host = if (url.https && url.port == 443) || (!url.https && url.port == 80) {
        url.host.clone()
    } else if url.host.contains(':') {
        format!("[{}]:{}", url.host, url.port)
    } else {
        format!("{}:{}", url.host, url.port)
    };
    let has = |name: &str| req.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
    let mut head = format!("{} {} HTTP/1.1\r\n", req.method.to_uppercase(), url.target);
    if !has("host") {
        head.push_str(&format!("Host: {host}\r\n"));
    }
    if !has("user-agent") {
        head.push_str("User-Agent: Neximus\r\n");
    }
    if !has("accept") {
        head.push_str("Accept: */*\r\n");
    }
    for (k, v) in &req.headers {
        if k.eq_ignore_ascii_case("connection") || k.eq_ignore_ascii_case("content-length") || k.eq_ignore_ascii_case("accept-encoding") {
            continue;
        }
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("Connection: close\r\n");
    let method = req.method.to_uppercase();
    if !req.body.is_empty() || matches!(method.as_str(), "POST" | "PUT" | "PATCH") {
        head.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(req.body.as_bytes());
    bytes
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Splits a raw response into status, headers and body (decoding chunked bodies).
pub fn parse_response(raw: &[u8], head_request: bool) -> Result<Response, String> {
    let end = find(raw, b"\r\n\r\n").ok_or("The server closed the connection before answering.")?;
    let head = String::from_utf8_lossy(&raw[..end]);
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.splitn(3, ' ');
    let proto = parts.next().unwrap_or("");
    if !proto.starts_with("HTTP/") {
        return Err(format!("Not an HTTP answer: {}", status_line.chars().take(80).collect::<String>()));
    }
    let status: u16 = parts.next().and_then(|s| s.parse().ok()).ok_or("Bad status line.")?;
    let reason = parts.next().unwrap_or("").to_string();
    let headers: Vec<(String, String)> = lines.filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))).collect();
    let mut resp = Response { status, reason, headers, ..Default::default() };
    let rest = &raw[end + 4..];
    if head_request || status == 204 || status == 304 || (100..200).contains(&status) {
        return Ok(resp);
    }
    let chunked = resp.header("transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
    resp.body = if chunked {
        dechunk(rest)
    } else if let Some(len) = resp.header("content-length").and_then(|v| v.parse::<usize>().ok()) {
        rest[..len.min(rest.len())].to_vec()
    } else {
        rest.to_vec()
    };
    Ok(resp)
}

pub fn dechunk(mut data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    while let Some(eol) = find(data, b"\r\n") {
        let size_text = String::from_utf8_lossy(&data[..eol]);
        let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        data = &data[eol + 2..];
        if size == 0 {
            break;
        }
        let take = size.min(data.len());
        out.extend_from_slice(&data[..take]);
        data = &data[take..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    out
}

/// Whether a chunked body is complete (its last chunk has arrived).
fn chunked_done(data: &[u8]) -> bool {
    let mut d = data;
    loop {
        let Some(eol) = find(d, b"\r\n") else { return false };
        let size = usize::from_str_radix(String::from_utf8_lossy(&d[..eol]).split(';').next().unwrap_or("").trim(), 16).unwrap_or(usize::MAX);
        if size == usize::MAX {
            return false;
        }
        d = &d[eol + 2..];
        if size == 0 {
            return find(d, b"\r\n").is_some();
        }
        if d.len() < size + 2 {
            return false;
        }
        d = &d[size + 2..];
    }
}

fn once(req: &Request, url: &Url) -> Result<Response, String> {
    let mut s = connect(url, req.insecure)?;
    s.write_all(&request_bytes(req, url)).map_err(|e| format!("Sending: {e}"))?;
    s.flush().map_err(|e| e.to_string())?;
    let head_request = req.method.eq_ignore_ascii_case("HEAD");
    let mut raw = Vec::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        // stop as soon as the whole answer is here (servers may keep the connection open despite Connection: close)
        if let Some(end) = find(&raw, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
            let body = &raw[end + 4..];
            let status: u16 = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            if head_request || status == 204 || status == 304 {
                break;
            }
            let len = head.lines().find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()));
            if head.lines().any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked")) {
                if chunked_done(body) {
                    break;
                }
            } else if let Some(len) = len {
                if body.len() >= len {
                    break;
                }
            }
        }
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > MAX_BODY {
                    return Err("The answer is larger than 32 MB.".into());
                }
            }
            // a TLS server that closes without close_notify: what came is the answer
            Err(e) if !raw.is_empty() && matches!(e.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted) => break,
            Err(e) if raw.is_empty() => return Err(format!("Reading: {e}")),
            Err(_) => break,
        }
    }
    parse_response(&raw, head_request)
}

/// Sends the request (blocking: call it from a thread).
pub fn send(req: &Request) -> Result<Response, String> {
    let start = Instant::now();
    let mut current = req.clone();
    let mut redirects = Vec::new();
    loop {
        let url = parse_url(&current.url)?;
        let mut resp = once(&current, &url)?;
        let location = resp.header("location").map(String::from);
        if current.follow && matches!(resp.status, 301 | 302 | 303 | 307 | 308) && redirects.len() < 10 {
            if let Some(loc) = location {
                let next = resolve(&url, &loc);
                redirects.push(format!("{} → {}", resp.status, next));
                if resp.status == 303 || ((resp.status == 301 || resp.status == 302) && current.method.eq_ignore_ascii_case("POST")) {
                    current.method = "GET".into();
                    current.body.clear();
                }
                // another site (host, port or scheme): the login of this one is not handed to it
                if let Ok(to) = parse_url(&next) {
                    if !to.host.eq_ignore_ascii_case(&url.host) || to.port != url.port || to.https != url.https {
                        current.headers.retain(|(k, _)| !["authorization", "proxy-authorization", "cookie"].iter().any(|h| k.eq_ignore_ascii_case(h)));
                    }
                }
                current.url = next;
                continue;
            }
        }
        resp.elapsed_ms = start.elapsed().as_millis();
        resp.url = current.url.clone();
        resp.redirects = redirects;
        return Ok(resp);
    }
}

fn resolve(base: &Url, loc: &str) -> String {
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    let scheme = if base.https { "https" } else { "http" };
    let host = if base.host.contains(':') { format!("[{}]", base.host) } else { base.host.clone() };
    let origin = format!("{scheme}://{host}:{}", base.port);
    if let Some(rest) = loc.strip_prefix("//") {
        return format!("{scheme}://{rest}");
    }
    if loc.starts_with('/') {
        return format!("{origin}{loc}");
    }
    let dir = base.target.split('?').next().unwrap_or("/").rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    format!("{origin}{dir}/{loc}")
}

/// JSON re-indented with two spaces, keys and numbers as written. None when `text` is not JSON.
pub fn pretty_json(text: &str) -> Option<String> {
    serde_json::from_str::<serde::de::IgnoredAny>(text).ok()?;
    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut depth = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let nl = |out: &mut String, depth: usize| {
        out.push('\n');
        for _ in 0..depth {
            out.push_str("  ");
        }
    };
    while i < chars.len() {
        let c = chars[i];
        if in_str {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            '"' => {
                in_str = true;
                out.push(c);
            }
            '{' | '[' => {
                // an empty object or array stays on one line
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                let close = if c == '{' { '}' } else { ']' };
                if j < chars.len() && chars[j] == close {
                    out.push(c);
                    out.push(close);
                    i = j + 1;
                    continue;
                }
                out.push(c);
                depth += 1;
                nl(&mut out, depth);
            }
            '}' | ']' => {
                depth = depth.saturating_sub(1);
                nl(&mut out, depth);
                out.push(c);
            }
            ',' => {
                out.push(c);
                nl(&mut out, depth);
            }
            ':' => out.push_str(": "),
            c if c.is_whitespace() => {}
            _ => out.push(c),
        }
        i += 1;
    }
    Some(out)
}

fn sq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

pub fn curl(req: &Request) -> String {
    let mut parts = vec!["curl".to_string()];
    let method = req.method.to_uppercase();
    if method == "HEAD" {
        parts.push("-I".into());
    } else if method != "GET" || !req.body.is_empty() {
        parts.push(format!("-X {method}"));
    }
    if req.follow {
        parts.push("-L".into());
    }
    if req.insecure {
        parts.push("-k".into());
    }
    parts.push(sq(req.url.trim()));
    for (k, v) in &req.headers {
        parts.push(format!("-H {}", sq(&format!("{k}: {v}"))));
    }
    if !req.body.is_empty() {
        parts.push(format!("--data-raw {}", sq(&req.body)));
    }
    parts.join(" \\\n  ")
}

pub fn size(n: usize) -> String {
    if n < 1024 {
        format!("{n} B")
    } else if n < 1024 * 1024 {
        format!("{:.1} KB", n as f64 / 1024.0)
    } else {
        format!("{:.1} MB", n as f64 / 1024.0 / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(parse_url("http://localhost:3000/api?x=1").unwrap(), Url { https: false, host: "localhost".into(), port: 3000, target: "/api?x=1".into() });
        assert_eq!(parse_url("https://example.com").unwrap(), Url { https: true, host: "example.com".into(), port: 443, target: "/".into() });
        assert_eq!(parse_url("localhost:8000?q").unwrap().target, "/?q");
        assert_eq!(parse_url("http://[::1]:5173/x#frag").unwrap(), Url { https: false, host: "::1".into(), port: 5173, target: "/x".into() });
        assert!(parse_url("ftp://x").is_err());
    }

    #[test]
    fn variables() {
        let vars = vec![("HOST".to_string(), "localhost:3000".to_string()), ("TOKEN".to_string(), "t0k".to_string())];
        let (s, missing) = substitute("http://{{HOST}}/a?k={{ TOKEN }}&m={{NOPE}}", &vars);
        assert_eq!(s, "http://localhost:3000/a?k=t0k&m={{NOPE}}");
        assert_eq!(missing, ["NOPE"]);
    }

    #[test]
    fn responses() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n6\r\n:[1,2]\r\n1\r\n}\r\n0\r\n\r\n";
        assert!(chunked_done(&raw[find(raw, b"\r\n\r\n").unwrap() + 4..]));
        let r = parse_response(raw, false).unwrap();
        assert_eq!((r.status, r.reason.as_str()), (200, "OK"));
        assert_eq!(String::from_utf8(r.body).unwrap(), "{\"a\":[1,2]}");
        let r = parse_response(b"HTTP/1.0 404 Not Found\r\nContent-Length: 3\r\n\r\nabcdef", false).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (404, b"abc".as_slice()));
    }

    #[test]
    fn json_and_curl() {
        assert_eq!(pretty_json(r#"{"b":1.50,"a":[],"s":"x,{y}","o":{"k":[1,{"z":null}]}}"#).unwrap(), "{\n  \"b\": 1.50,\n  \"a\": [],\n  \"s\": \"x,{y}\",\n  \"o\": {\n    \"k\": [\n      1,\n      {\n        \"z\": null\n      }\n    ]\n  }\n}");
        assert!(pretty_json("<html>").is_none());
        let req = Request { method: "POST".into(), url: "http://x/a".into(), headers: vec![("Content-Type".into(), "application/json".into())], body: "{\"n\":\"it's\"}".into(), ..Default::default() };
        assert_eq!(curl(&req), "curl \\\n  -X POST \\\n  'http://x/a' \\\n  -H 'Content-Type: application/json' \\\n  --data-raw '{\"n\":\"it'\\''s\"}'");
        let bytes = String::from_utf8(request_bytes(&req, &parse_url(&req.url).unwrap())).unwrap();
        assert!(bytes.starts_with("POST /a HTTP/1.1\r\nHost: x\r\n"));
        assert!(bytes.ends_with("Content-Length: 12\r\n\r\n{\"n\":\"it's\"}"));
    }

    /// Needs the network: `cargo test https_example -- --ignored`.
    #[test]
    #[ignore]
    fn https_example() {
        let r = send(&Request { method: "GET".into(), url: "https://example.com/".into(), follow: true, ..Default::default() }).unwrap();
        assert_eq!(r.status, 200);
        assert!(String::from_utf8_lossy(&r.body).contains("Example Domain"));
    }

    #[test]
    fn talks_to_a_local_server() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (i, s) in l.incoming().take(2).enumerate() {
                let mut s = s.unwrap();
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf);
                let reply = if i == 0 { "HTTP/1.1 302 Found\r\nLocation: /next\r\nContent-Length: 0\r\n\r\n".to_string() } else { "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_string() };
                let _ = s.write_all(reply.as_bytes());
            }
        });
        let r = send(&Request { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), follow: true, ..Default::default() }).unwrap();
        assert_eq!((r.status, r.body.as_slice()), (200, b"ok".as_slice()));
        assert_eq!(r.redirects.len(), 1);
    }
}
