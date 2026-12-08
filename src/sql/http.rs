//! A small HTTP/1.1 client for the engines spoken to over HTTP (ClickHouse, libSQL / Turso) and for anything else
//! of the SQL menu that needs one (S3 backups): a TcpStream, native-tls for https, one connection per request
//! (`Connection: close`), bodies read as they arrive (Content-Length, chunked, or up to the end of the connection).
//! Adapted from src/containers/http.rs.
//!
//!   let url = http::Url::parse("https://host:8443/")?;
//!   let tls = http::tls_for(&url, &cfg)?;              native-tls connector from the connection's ssl settings
//!   let req = Request::post(&url, "/?query_id=1").header("X-Key", "v").body(Body::text(sql));
//!   let mut res = http::send(&req, tls.as_ref(), &Opts::default())?;
//!   res.status, res.header("x-clickhouse-summary"), res.lines(|line| ...) or res.bytes(limit)
//!
//! A request blocked on the network is stopped from another thread with `Abort::abort` (it shuts the socket).
use super::client::Cfg;
use super::*;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Where a request goes: scheme, host, port and the base path ("" or "/x", without a trailing slash).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Url {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

impl Url {
    /// http(s)://host[:port][/path]; the port defaults to 80 / 443.
    pub fn parse(text: &str) -> Res<Url> {
        let t = text.trim();
        let (https, rest) = if let Some(r) = t.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = t.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(SqlError::bad(format!("\"{t}\" is not an http:// or https:// address.")));
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], rest[i..].trim_end_matches('/')),
            None => (rest, ""),
        };
        let authority = authority.rsplit('@').next().unwrap_or(authority);
        let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
            let (h, after) = v6.split_once(']').ok_or_else(|| SqlError::bad(format!("\"{t}\" is not a valid address.")))?;
            (h.to_string(), after.strip_prefix(':'))
        } else {
            match authority.rsplit_once(':') {
                Some((h, p)) => (h.to_string(), Some(p)),
                None => (authority.to_string(), None),
            }
        };
        if host.is_empty() {
            return Err(SqlError::bad(format!("\"{t}\" has no host.")));
        }
        let port = match port {
            Some(p) => p.parse::<u16>().map_err(|_| SqlError::bad(format!("\"{t}\" has a bad port.")))?,
            None if https => 443,
            None => 80,
        };
        Ok(Url { https, host, port, path: path.to_string() })
    }

    /// host or host:port as the Host header wants it
    pub fn authority(&self) -> String {
        let host = if self.host.contains(':') { format!("[{}]", self.host) } else { self.host.clone() };
        if (self.https && self.port == 443) || (!self.https && self.port == 80) {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    pub fn to_text(&self) -> String {
        format!("{}://{}{}", if self.https { "https" } else { "http" }, self.authority(), self.path)
    }
}

/// %-encoding of a query parameter value.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// "a=1&b=x%20y"
pub fn query_string(pairs: &[(&str, &str)]) -> String {
    pairs.iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}

pub enum Body {
    Empty,
    /// bytes and their content type
    Bytes(Vec<u8>, String),
    /// a stream of a known length (uploads) and its content type
    Sized(Box<dyn Read + Send>, u64, String),
}

impl Body {
    pub fn text(s: &str) -> Body {
        Body::Bytes(s.as_bytes().to_vec(), "text/plain; charset=utf-8".into())
    }
    pub fn json(v: &serde_json::Value) -> Body {
        Body::Bytes(v.to_string().into_bytes(), "application/json".into())
    }
}

pub struct Request {
    pub method: String,
    pub url: Url,
    /// the path and query after the base path of the URL ("/v2/pipeline", "/?query=..")
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

impl Request {
    pub fn new(method: &str, url: &Url, target: &str) -> Request {
        Request { method: method.into(), url: url.clone(), target: target.into(), headers: Vec::new(), body: Body::Empty }
    }
    pub fn get(url: &Url, target: &str) -> Request {
        Request::new("GET", url, target)
    }
    pub fn post(url: &Url, target: &str) -> Request {
        Request::new("POST", url, target)
    }
    pub fn header(mut self, name: &str, value: &str) -> Request {
        self.headers.push((name.into(), value.into()));
        self
    }
    pub fn body(mut self, body: Body) -> Request {
        self.body = body;
        self
    }
}

/// Timeouts of a request. read: how long a read may wait for data (None: as long as it takes, e.g. a long query;
/// stop it with Abort).
#[derive(Debug, Clone)]
pub struct Opts {
    pub connect: Duration,
    pub read: Option<Duration>,
}

impl Default for Opts {
    fn default() -> Opts {
        Opts { connect: Duration::from_secs(15), read: Some(Duration::from_secs(60)) }
    }
}

/// Stops the request that runs now, from another thread.
#[derive(Clone, Default)]
pub struct Abort(Arc<Mutex<Option<TcpStream>>>);

impl Abort {
    pub fn abort(&self) {
        if let Some(s) = self.0.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = s.shutdown(Shutdown::Both);
        }
    }
    /// Forgets the socket of a finished request.
    pub fn clear(&self) {
        self.set(None);
    }
    fn set(&self, s: Option<TcpStream>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }
}

enum Stream {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

/// The TLS connector of an https URL from the connection's settings (ssl "verify" checks the certificate, else any
/// is accepted); None for http.
pub fn tls_for(url: &Url, cfg: &Cfg) -> Res<Option<native_tls::TlsConnector>> {
    if !url.https {
        return Ok(None);
    }
    let mut c = cfg.clone();
    if c.ssl != "verify" {
        c.ssl = "require".into();
    }
    super::client::tls_connector(&c).map(Some)
}

fn io_err(e: io::Error, url: &Url) -> SqlError {
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => SqlError::new(504, format!("{} did not answer in time.", url.authority())),
        _ => SqlError::new(502, format!("Cannot reach {}: {e}", url.authority())),
    }
}

/// Sends a request and reads the head of the answer; the body is read from the Response.
pub fn send(req: &mut Request, tls: Option<&native_tls::TlsConnector>, opts: &Opts, abort: Option<&Abort>) -> Res<Response> {
    let url = req.url.clone();
    let addrs: Vec<_> = (url.host.as_str(), url.port).to_socket_addrs().map_err(|e| SqlError::new(502, format!("Cannot find {}: {e}", url.host)))?.collect();
    let mut last = None;
    let mut tcp = None;
    for a in addrs {
        match TcpStream::connect_timeout(&a, opts.connect) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => last = Some(e),
        }
    }
    let tcp = tcp.ok_or_else(|| io_err(last.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no address")), &url))?;
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(opts.read);
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(60)));
    if let Some(a) = abort {
        a.set(tcp.try_clone().ok());
    }
    let mut stream = match tls {
        Some(t) if url.https => {
            let s = t.connect(&url.host, tcp).map_err(|e| SqlError::new(502, format!("TLS with {} failed: {e}", url.authority())))?;
            Stream::Tls(Box::new(s))
        }
        _ if url.https => return Err(SqlError::new(500, "An https address needs TLS settings.")),
        _ => Stream::Plain(tcp),
    };
    let target = format!("{}{}", url.path, if req.target.is_empty() { "/" } else { &req.target });
    let mut head = format!("{} {target} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nUser-Agent: Neximus\r\nAccept-Encoding: identity\r\n", req.method, url.authority());
    for (k, v) in &req.headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    let body = std::mem::replace(&mut req.body, Body::Empty);
    match &body {
        Body::Empty if req.method == "GET" || req.method == "HEAD" => {}
        Body::Empty => head.push_str("Content-Length: 0\r\n"),
        Body::Bytes(b, ct) => head.push_str(&format!("Content-Type: {ct}\r\nContent-Length: {}\r\n", b.len())),
        Body::Sized(_, n, ct) => head.push_str(&format!("Content-Type: {ct}\r\nContent-Length: {n}\r\n")),
    }
    head.push_str("\r\n");
    let write = |stream: &mut Stream| -> io::Result<()> {
        stream.write_all(head.as_bytes())?;
        match body {
            Body::Empty => {}
            Body::Bytes(b, _) => stream.write_all(&b)?,
            Body::Sized(mut r, n, _) => {
                let copied = io::copy(&mut (&mut r).take(n), stream)?;
                if copied != n {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the upload ended early"));
                }
            }
        }
        stream.flush()
    };
    write(&mut stream).map_err(|e| io_err(e, &url))?;
    read_response(Box::new(stream)).map_err(|e| io_err(e, &url))
}

/// The head of an answer and a reader of its body.
pub fn read_response(stream: Box<dyn Read + Send>) -> io::Result<Response> {
    let mut reader = BufReader::with_capacity(64 * 1024, stream);
    loop {
        let (status, headers) = read_head(&mut reader)?;
        // 100 Continue and other informational answers come before the real one
        if (100..200).contains(&status) {
            continue;
        }
        let find = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string());
        let framing = if find("transfer-encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked")) {
            Framing::Chunked { left: 0, done: false }
        } else if let Some(n) = find("content-length").and_then(|n| n.parse::<u64>().ok()) {
            Framing::Length(n)
        } else if status == 204 || status == 304 {
            Framing::Length(0)
        } else {
            Framing::Eof
        };
        return Ok(Response { status, headers, reader, framing });
    }
}

fn read_line(r: &mut BufReader<Box<dyn Read + Send>>) -> io::Result<String> {
    let mut line = Vec::new();
    let n = r.by_ref().take(64 * 1024).read_until(b'\n', &mut line)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the server closed the connection"));
    }
    Ok(String::from_utf8_lossy(&line).trim_end_matches(['\r', '\n']).to_string())
}

fn read_head(r: &mut BufReader<Box<dyn Read + Send>>) -> io::Result<(u16, Vec<(String, String)>)> {
    let status_line = read_line(r)?;
    let status = status_line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("not an HTTP answer: {status_line}")))?;
    let mut headers = Vec::new();
    loop {
        let line = read_line(r)?;
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    Ok((status, headers))
}

enum Framing {
    Length(u64),
    Chunked { left: u64, done: bool },
    Eof,
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    reader: BufReader<Box<dyn Read + Send>>,
    framing: Framing,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    /// The whole body, at most `limit` bytes.
    pub fn bytes(mut self, limit: usize) -> Res<Vec<u8>> {
        let mut out = Vec::new();
        let n = self.by_ref().take(limit as u64 + 1).read_to_end(&mut out).map_err(|e| SqlError::new(502, format!("The answer was cut off: {e}")))?;
        if n > limit {
            return Err(SqlError::new(502, "The answer is too large."));
        }
        Ok(out)
    }

    pub fn text(self, limit: usize) -> Res<String> {
        Ok(String::from_utf8_lossy(&self.bytes(limit)?).into_owned())
    }

    /// The body line by line (without the line end) until it ends or `f` returns false.
    pub fn lines(self, mut f: impl FnMut(&str) -> bool) -> Res<()> {
        let mut r = BufReader::with_capacity(64 * 1024, self);
        let mut line = Vec::new();
        loop {
            line.clear();
            let n = r.read_until(b'\n', &mut line).map_err(|e| SqlError::new(502, format!("The answer was cut off: {e}")))?;
            if n == 0 {
                return Ok(());
            }
            let text = String::from_utf8_lossy(&line);
            if !f(text.trim_end_matches(['\r', '\n'])) {
                return Ok(());
            }
        }
    }
}

impl Read for Response {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match &mut self.framing {
            Framing::Eof => self.reader.read(out),
            Framing::Length(left) => {
                if *left == 0 || out.is_empty() {
                    return Ok(0);
                }
                let max = out.len().min(*left as usize);
                let n = self.reader.read(&mut out[..max])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the server closed the connection"));
                }
                *left -= n as u64;
                Ok(n)
            }
            Framing::Chunked { left, done } => {
                if *done || out.is_empty() {
                    return Ok(0);
                }
                if *left == 0 {
                    let mut line = read_line(&mut self.reader)?;
                    if line.is_empty() {
                        // the CRLF after the previous chunk
                        line = read_line(&mut self.reader)?;
                    }
                    let size = u64::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk size"))?;
                    if size == 0 {
                        *done = true;
                        return Ok(0);
                    }
                    *left = size;
                }
                let max = out.len().min(*left as usize);
                let n = self.reader.read(&mut out[..max])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the server closed the connection"));
                }
                *left -= n as u64;
                Ok(n)
            }
        }
    }
}

/// Standard base64 (with padding).
pub fn base64(bytes: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
pub(crate) fn response_of(raw: &str) -> Response {
    read_response(Box::new(io::Cursor::new(raw.as_bytes().to_vec()))).expect("response")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_http_urls() {
        assert_eq!(Url::parse("https://db.example.com").unwrap(), Url { https: true, host: "db.example.com".into(), port: 443, path: String::new() });
        assert_eq!(Url::parse("http://127.0.0.1:8080/base/").unwrap(), Url { https: false, host: "127.0.0.1".into(), port: 8080, path: "/base".into() });
        assert_eq!(Url::parse("http://[::1]:8123").unwrap().host, "::1");
        assert_eq!(Url::parse("http://[::1]:8123").unwrap().authority(), "[::1]:8123");
        assert_eq!(Url::parse("https://user@h:8443/x").unwrap().to_text(), "https://h:8443/x");
        assert!(Url::parse("ftp://x").is_err());
        assert!(Url::parse("http://h:99999").is_err());
        assert_eq!(query_string(&[("query_id", "a b"), ("x", "é&=")]), "query_id=a%20b&x=%C3%A9%26%3D");
        assert_eq!(base64(b"hi!"), "aGkh");
    }

    #[test]
    fn sql_http_bodies() {
        let r = response_of("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nX-A: 1\r\n\r\nhello-extra");
        assert_eq!(r.status, 200);
        assert_eq!(r.header("x-a"), Some("1"));
        assert_eq!(r.text(100).unwrap(), "hello");
        let r = response_of("HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nab\nc\r\n3;ext=1\r\nd\ne\r\n0\r\n\r\n");
        let mut lines = Vec::new();
        r.lines(|l| {
            lines.push(l.to_string());
            true
        })
        .unwrap();
        assert_eq!(lines, vec!["ab", "cd", "e"]);
        let r = response_of("HTTP/1.0 500 Internal Server Error\r\n\r\nCode: 62. DB::Exception: Syntax error");
        assert_eq!(r.status, 500);
        assert_eq!(r.text(1000).unwrap(), "Code: 62. DB::Exception: Syntax error");
        let r = response_of("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789");
        assert!(r.bytes(5).is_err());
        let r = response_of("HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123");
        assert!(r.bytes(100).is_err());
        assert!(read_response(Box::new(io::Cursor::new(b"garbage\r\n\r\n".to_vec()))).is_err());
    }
}
