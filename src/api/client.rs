//! The HTTP/1.1 engine of the API menu: like src/tools/http.rs (whose URL parser and response parser it reuses) but
//! with byte bodies, a timeout, TLS verification as a choice, the time of each phase (DNS, connect, TLS, first byte,
//! download), gzip / deflate answers, a cookie jar, and errors sorted by kind (for the load test).
use super::cookies::Jar;
use crate::views::tools::tools_core::http;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

pub const MAX_BODY: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, Default)]
pub struct HttpReq {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout_ms: u64,
    pub follow: bool,
    pub verify: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Timing {
    pub dns: f64,
    pub connect: f64,
    pub tls: f64,
    /// from the request written to the first byte of the answer
    pub first_byte: f64,
    pub download: f64,
    pub total: f64,
}

#[derive(Clone, Debug, Default)]
pub struct HttpResp {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    /// decoded (gunzipped) body
    pub body: Vec<u8>,
    /// bytes on the wire (head + body)
    pub wire_size: usize,
    pub timing: Timing,
    pub url: String,
    pub redirects: Vec<String>,
    /// the request as it was sent last (after redirects), for the console
    pub sent_headers: Vec<(String, String)>,
}

impl HttpResp {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct SendError {
    /// dns, connect, tls, timeout, write, read, protocol, url
    pub kind: &'static str,
    pub msg: String,
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.msg)
    }
}

fn err(kind: &'static str, msg: impl Into<String>) -> SendError {
    SendError { kind, msg: msg.into() }
}

pub trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn io_kind(e: &std::io::Error) -> &'static str {
    match e.kind() {
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock => "timeout",
        _ => "read",
    }
}

/// Opens a connection (TCP, then TLS for https), timing each step.
pub fn connect(url: &http::Url, verify: bool, timeout: Duration, t: &mut Timing) -> Result<Box<dyn Stream>, SendError> {
    connect_socket(url, verify, timeout, t).map(|x| x.0)
}

/// The same, with a handle on the socket under the stream (to change its timeouts later).
pub fn connect_socket(url: &http::Url, verify: bool, timeout: Duration, t: &mut Timing) -> Result<(Box<dyn Stream>, TcpStream), SendError> {
    let start = Instant::now();
    let addrs: Vec<SocketAddr> = (url.host.as_str(), url.port).to_socket_addrs().map_err(|e| err("dns", format!("{}: {e}", url.host)))?.collect();
    t.dns = ms(start.elapsed());
    let c0 = Instant::now();
    let mut last = err("dns", format!("{}: no address", url.host));
    let mut tcp = None;
    for a in addrs {
        match crate::os::net::connect_timeout(&a, timeout.min(Duration::from_secs(15))) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => {
                last = err(if e.kind() == std::io::ErrorKind::TimedOut { "timeout" } else { "connect" }, format!("{}:{}: {e}", url.host, url.port));
            }
        }
    }
    let tcp = tcp.ok_or(last)?;
    t.connect = ms(c0.elapsed());
    let _ = tcp.set_read_timeout(Some(timeout));
    let _ = tcp.set_write_timeout(Some(timeout));
    let _ = tcp.set_nodelay(true);
    let handle = tcp.try_clone().map_err(|e| err("connect", e.to_string()))?;
    if !url.https {
        return Ok((Box::new(tcp), handle));
    }
    let t0 = Instant::now();
    let connector = native_tls::TlsConnector::builder()
        .danger_accept_invalid_certs(!verify)
        .danger_accept_invalid_hostnames(!verify)
        .build()
        .map_err(|e| err("tls", format!("TLS: {e}")))?;
    let tls = connector.connect(&url.host, tcp).map_err(|e| err("tls", format!("TLS: {e}")))?;
    t.tls = ms(t0.elapsed());
    Ok((Box::new(tls), handle))
}

pub fn host_header(url: &http::Url) -> String {
    if (url.https && url.port == 443) || (!url.https && url.port == 80) {
        url.host.clone()
    } else if url.host.contains(':') {
        format!("[{}]:{}", url.host, url.port)
    } else {
        format!("{}:{}", url.host, url.port)
    }
}

/// The bytes of a request: its head (Host, User-Agent, Accept, Accept-Encoding added when missing) and body.
pub fn request_bytes(method: &str, url: &http::Url, headers: &[(String, String)], body: &[u8], keep_alive: bool) -> (Vec<u8>, Vec<(String, String)>) {
    let has = |name: &str| headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name));
    let mut sent: Vec<(String, String)> = vec![];
    if !has("host") {
        sent.push(("Host".into(), host_header(url)));
    }
    if !has("user-agent") {
        sent.push(("User-Agent".into(), "Neximus/1".into()));
    }
    if !has("accept") {
        sent.push(("Accept".into(), "*/*".into()));
    }
    if !has("accept-encoding") {
        sent.push(("Accept-Encoding".into(), "gzip, deflate".into()));
    }
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("connection") || k.eq_ignore_ascii_case("content-length") {
            continue;
        }
        sent.push((k.clone(), v.clone()));
    }
    sent.push(("Connection".into(), if keep_alive { "keep-alive" } else { "close" }.into()));
    let m = method.to_uppercase();
    if !body.is_empty() || matches!(m.as_str(), "POST" | "PUT" | "PATCH") {
        sent.push(("Content-Length".into(), body.len().to_string()));
    }
    let mut head = format!("{m} {} HTTP/1.1\r\n", url.target);
    for (k, v) in &sent {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    (bytes, sent)
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// Whether a chunked body is complete.
pub fn chunked_done(data: &[u8]) -> bool {
    let mut d = data;
    loop {
        let Some(eol) = find(d, b"\r\n") else { return false };
        let Ok(size) = usize::from_str_radix(String::from_utf8_lossy(&d[..eol]).split(';').next().unwrap_or("").trim(), 16) else { return false };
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

/// Whether `raw` holds a whole answer (head and body), for a stream that stays open.
pub fn answer_complete(raw: &[u8], head_request: bool) -> bool {
    let Some(end) = find(raw, b"\r\n\r\n") else { return false };
    let head = String::from_utf8_lossy(&raw[..end]).to_ascii_lowercase();
    let body = &raw[end + 4..];
    let status: u16 = head.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
    if head_request || status == 204 || status == 304 || (100..200).contains(&status) {
        return true;
    }
    if head.lines().any(|l| l.starts_with("transfer-encoding:") && l.contains("chunked")) {
        return chunked_done(body);
    }
    match head.lines().find_map(|l| l.strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok())) {
        Some(len) => body.len() >= len,
        None => false,
    }
}

/// Inflates a gzip / deflate / zlib body; the body as it is when it is not compressed or damaged.
pub fn decode_body(encoding: Option<&str>, body: Vec<u8>) -> Vec<u8> {
    let enc = encoding.unwrap_or("").to_ascii_lowercase();
    let mut out = Vec::new();
    let ok = if enc.contains("gzip") {
        flate2::read::MultiGzDecoder::new(&body[..]).read_to_end(&mut out).is_ok()
    } else if enc.contains("deflate") {
        flate2::read::ZlibDecoder::new(&body[..]).read_to_end(&mut out).is_ok() || {
            out.clear();
            flate2::read::DeflateDecoder::new(&body[..]).read_to_end(&mut out).is_ok()
        }
    } else {
        false
    };
    if ok {
        out
    } else {
        body
    }
}

/// One exchange on a fresh connection.
fn once(req: &HttpReq, url: &http::Url, headers: &[(String, String)], body: &[u8], t: &mut Timing) -> Result<(HttpResp, usize), SendError> {
    let timeout = Duration::from_millis(if req.timeout_ms == 0 { 30_000 } else { req.timeout_ms });
    let deadline = Instant::now() + timeout;
    let mut s = connect(url, req.verify, timeout, t)?;
    let (bytes, sent) = request_bytes(&req.method, url, headers, body, false);
    s.write_all(&bytes).map_err(|e| err("write", format!("Sending: {e}")))?;
    s.flush().map_err(|e| err("write", e.to_string()))?;
    let w0 = Instant::now();
    let head_request = req.method.eq_ignore_ascii_case("HEAD");
    let mut raw = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut first: Option<Instant> = None;
    loop {
        if answer_complete(&raw, head_request) {
            break;
        }
        if Instant::now() > deadline {
            return Err(err("timeout", format!("No complete answer within {} ms.", timeout.as_millis())));
        }
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if first.is_none() {
                    first = Some(Instant::now());
                }
                raw.extend_from_slice(&buf[..n]);
                if raw.len() > MAX_BODY {
                    return Err(err("read", "The answer is larger than 64 MB."));
                }
            }
            Err(e) if !raw.is_empty() && matches!(e.kind(), std::io::ErrorKind::UnexpectedEof | std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted) => break,
            Err(e) if raw.is_empty() => return Err(err(io_kind(&e), format!("Reading: {e}"))),
            Err(e) => return Err(err(io_kind(&e), format!("Reading: {e}"))),
        }
    }
    let f = first.unwrap_or_else(Instant::now);
    t.first_byte = ms(f.duration_since(w0));
    t.download = ms(f.elapsed());
    let wire = raw.len();
    let parsed = http::parse_response(&raw, head_request).map_err(|e| err("protocol", e))?;
    let enc = parsed.header("content-encoding").map(String::from);
    let mut resp = HttpResp { status: parsed.status, reason: parsed.reason.clone(), headers: parsed.headers.clone(), body: decode_body(enc.as_deref(), parsed.body), wire_size: wire, sent_headers: sent, ..Default::default() };
    resp.url = req.url.clone();
    Ok((resp, wire))
}

/// Sends a request (blocking: call it from a thread), following redirects when asked and keeping cookies in `jar`.
pub fn send(req: &HttpReq, mut jar: Option<&mut Jar>) -> Result<HttpResp, SendError> {
    let start = Instant::now();
    let mut current = req.clone();
    let mut redirects = vec![];
    let mut timing = Timing::default();
    loop {
        let url = http::parse_url(&current.url).map_err(|e| err("url", e))?;
        let mut headers = current.headers.clone();
        if let Some(j) = jar.as_deref_mut() {
            if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("cookie")) {
                if let Some(c) = j.header_for(&url.host, &url.target, url.https) {
                    headers.push(("Cookie".into(), c));
                }
            }
        }
        let mut t = Timing::default();
        let (mut resp, _) = once(&current, &url, &headers, &current.body, &mut t)?;
        if let Some(j) = jar.as_deref_mut() {
            for (k, v) in &resp.headers {
                if k.eq_ignore_ascii_case("set-cookie") {
                    j.store(v, &url.host, &url.target);
                }
            }
        }
        // the phases add up over the redirects
        timing.dns += t.dns;
        timing.connect += t.connect;
        timing.tls += t.tls;
        timing.first_byte += t.first_byte;
        timing.download += t.download;
        let location = resp.header("location").map(String::from);
        if current.follow && matches!(resp.status, 301 | 302 | 303 | 307 | 308) && redirects.len() < 10 {
            if let Some(loc) = location {
                let next = resolve(&url, &loc);
                redirects.push(format!("{} → {}", resp.status, next));
                if resp.status == 303 || ((resp.status == 301 || resp.status == 302) && current.method.eq_ignore_ascii_case("POST")) {
                    current.method = "GET".into();
                    current.body.clear();
                    current.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
                }
                // another site (host, port or scheme): the login of this one is not handed to it
                if let Ok(to) = http::parse_url(&next) {
                    if !to.host.eq_ignore_ascii_case(&url.host) || to.port != url.port || to.https != url.https {
                        current.headers.retain(|(k, _)| !["authorization", "proxy-authorization", "cookie"].iter().any(|h| k.eq_ignore_ascii_case(h)));
                    }
                }
                current.url = next;
                continue;
            }
        }
        timing.total = ms(start.elapsed());
        resp.timing = timing;
        resp.url = current.url.clone();
        resp.redirects = redirects;
        return Ok(resp);
    }
}

pub fn resolve(base: &http::Url, loc: &str) -> String {
    if loc.starts_with("http://") || loc.starts_with("https://") {
        return loc.to_string();
    }
    let scheme = if base.https { "https" } else { "http" };
    if let Some(rest) = loc.strip_prefix("//") {
        return format!("{scheme}://{rest}");
    }
    let host = if base.host.contains(':') { format!("[{}]", base.host) } else { base.host.clone() };
    let origin = format!("{scheme}://{host}:{}", base.port);
    if loc.starts_with('/') {
        return format!("{origin}{loc}");
    }
    let dir = base.target.split('?').next().unwrap_or("/").rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    format!("{origin}{dir}/{loc}")
}

// ---------- bodies ----------

/// application/x-www-form-urlencoded escaping.
pub fn form_escape(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'*' => out.push(b as char),
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Percent-encoding for a URL component (RFC 3986 unreserved kept).
pub fn pct(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn urlencoded(pairs: &[(String, String)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", form_escape(k), form_escape(v))).collect::<Vec<_>>().join("&")
}

/// A part of a multipart/form-data body.
#[derive(Clone, Debug)]
pub enum Part {
    Text(String),
    /// file name, content type, bytes
    File(String, String, Vec<u8>),
}

pub fn mime_for(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "json" => "application/json",
        "xml" => "application/xml",
        "txt" | "log" | "md" => "text/plain",
        "csv" => "text/csv",
        "html" | "htm" => "text/html",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "gz" => "application/gzip",
        "js" => "application/javascript",
        _ => "application/octet-stream",
    }
}

pub fn boundary() -> String {
    format!("----NeximusBoundary{:016x}", super::vars::random_u64())
}

/// A multipart/form-data body with this boundary.
pub fn multipart(parts: &[(String, Part)], boundary: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let q = |s: &str| s.replace('"', "%22").replace('\r', "%0D").replace('\n', "%0A");
    for (name, part) in parts {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match part {
            Part::Text(v) => {
                out.extend_from_slice(format!("Content-Disposition: form-data; name=\"{}\"\r\n\r\n", q(name)).as_bytes());
                out.extend_from_slice(v.as_bytes());
            }
            Part::File(file, ctype, bytes) => {
                out.extend_from_slice(format!("Content-Disposition: form-data; name=\"{}\"; filename=\"{}\"\r\nContent-Type: {ctype}\r\n\r\n", q(name), q(file)).as_bytes());
                out.extend_from_slice(bytes);
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    out
}

/// A body as text for the screen: UTF-8, else a note on its size.
pub fn printable(body: &[u8]) -> Option<String> {
    let t = std::str::from_utf8(body).ok()?;
    let bad = t.chars().filter(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')).count();
    (bad * 50 <= t.len().max(1)).then(|| t.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multipart_encoding() {
        let parts = vec![("name".to_string(), Part::Text("Ann \"A\"".into())), ("doc".to_string(), Part::File("a.json".into(), mime_for("a.json").into(), b"{}".to_vec()))];
        let body = String::from_utf8(multipart(&parts, "XyZ")).unwrap();
        assert_eq!(
            body,
            "--XyZ\r\nContent-Disposition: form-data; name=\"name\"\r\n\r\nAnn \"A\"\r\n--XyZ\r\nContent-Disposition: form-data; name=\"doc\"; filename=\"a.json\"\r\nContent-Type: application/json\r\n\r\n{}\r\n--XyZ--\r\n"
        );
        assert_eq!(urlencoded(&[("a b".into(), "x&y=ü".into())]), "a+b=x%26y%3D%C3%BC");
        assert_eq!(pct_decode("a%20b+c%zz"), "a b c%zz");
    }

    #[test]
    fn gzip_and_completion() {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(b"hello hello hello").unwrap();
        let gz = enc.finish().unwrap();
        assert_eq!(decode_body(Some("gzip"), gz), b"hello hello hello");
        assert_eq!(decode_body(None, b"plain".to_vec()), b"plain");
        assert!(answer_complete(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok", false));
        assert!(!answer_complete(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nok", false));
        assert!(answer_complete(b"HTTP/1.1 204 No Content\r\n\r\n", false));
    }

    #[test]
    fn local_server_with_cookies_and_gzip() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for (i, s) in l.incoming().take(2).enumerate() {
                let mut s = s.unwrap();
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                if i == 0 {
                    let _ = s.write_all(b"HTTP/1.1 302 Found\r\nLocation: /next\r\nSet-Cookie: sid=42; Path=/\r\nContent-Length: 0\r\n\r\n");
                } else {
                    assert!(req.contains("Cookie: sid=42"), "{req}");
                    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
                    enc.write_all(b"{\"ok\":true}").unwrap();
                    let gz = enc.finish().unwrap();
                    let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n", gz.len()).as_bytes());
                    let _ = s.write_all(&gz);
                }
            }
        });
        let mut jar = Jar::default();
        let r = send(&HttpReq { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), follow: true, verify: true, timeout_ms: 5000, ..Default::default() }, Some(&mut jar)).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.text(), "{\"ok\":true}");
        assert_eq!(r.redirects.len(), 1);
        assert!(r.timing.total >= r.timing.first_byte);
        assert_eq!(jar.cookies.len(), 1);
    }

    #[test]
    fn refused_is_a_connect_error() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        drop(l);
        let e = send(&HttpReq { method: "GET".into(), url: format!("http://127.0.0.1:{port}/"), timeout_ms: 2000, ..Default::default() }, None).unwrap_err();
        assert_eq!(e.kind, "connect");
    }
}
