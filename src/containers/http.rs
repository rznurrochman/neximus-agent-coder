//! The Docker Engine API over a byte stream: a unix socket, a TCP address, a bridge process (sudo + socat / python3 /
//! nc) or an SSH channel (a forwarded socket, `docker system dial-stdio`). Hand-written HTTP/1.1 with one connection
//! per request (`Connection: close`), as legacy/server/docker.js does with Node's http and createConnection.
use crate::os::posix::libc;
use serde_json::Value;
use std::io::{self, Read, Write};
use crate::os::posix::io::{AsRawFd, RawFd};
use crate::os::posix::net::UnixStream;
use crate::os::process::{Child, ChildStdin, ChildStdout};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What went wrong, with the HTTP status the legacy server would have answered (400 for the user's mistakes).
#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
}

impl ApiError {
    pub fn new(status: u16, message: impl Into<String>) -> ApiError {
        ApiError { status, message: message.into() }
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

pub type R<T> = Result<T, ApiError>;

pub fn fail<T>(status: u16, message: impl Into<String>) -> R<T> {
    Err(ApiError::new(status, message))
}

/// Waits until `fd` can be read (or written). False on timeout.
pub fn wait_fd(fd: RawFd, write: bool, ms: i32) -> bool {
    let mut p = libc::pollfd { fd, events: if write { libc::POLLOUT } else { libc::POLLIN }, revents: 0 };
    let n = unsafe { libc::poll(&mut p, 1, ms) };
    n != 0
}

pub enum Kind {
    Unix(UnixStream),
    Tcp(std::net::TcpStream),
    /// a process whose stdin / stdout is the connection (sudo + bridge)
    Proc { child: Child, stdin: Option<ChildStdin>, stdout: ChildStdout },
    Ssh(super::ssh::Chan),
}

/// One connection to the engine.
pub struct Conn {
    pub kind: Kind,
    /// set from another thread to end a stream (a log that follows, a pull)
    pub cancel: Arc<AtomicBool>,
    pub deadline: Option<Instant>,
    /// what the bridge process or the remote command printed on stderr
    pub stderr: Arc<Mutex<String>>,
}

impl Conn {
    pub fn new(kind: Kind) -> Conn {
        Conn { kind, cancel: Arc::new(AtomicBool::new(false)), deadline: None, stderr: Arc::new(Mutex::new(String::new())) }
    }

    /// Why the connection failed, when the bridge said so.
    pub fn dial_error(&self) -> String {
        if let Kind::Ssh(c) = &self.kind {
            return c.stderr();
        }
        self.stderr.lock().map(|s| s.trim().to_string()).unwrap_or_default()
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if let Kind::Proc { child, stdin, .. } = &mut self.kind {
            stdin.take();
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn cancelled() -> io::Error {
    io::Error::new(io::ErrorKind::Interrupted, "cancelled")
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err(cancelled());
            }
            if self.deadline.is_some_and(|d| Instant::now() > d) {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "timed out"));
            }
            match &mut self.kind {
                Kind::Unix(s) => {
                    if wait_fd(s.as_raw_fd(), false, 200) {
                        return s.read(buf);
                    }
                }
                Kind::Tcp(s) => {
                    if wait_fd(s.as_raw_fd(), false, 200) {
                        return s.read(buf);
                    }
                }
                Kind::Proc { stdout, .. } => {
                    if wait_fd(stdout.as_raw_fd(), false, 200) {
                        return stdout.read(buf);
                    }
                }
                Kind::Ssh(c) => match c.try_read(buf)? {
                    Some(n) => return Ok(n),
                    None => c.wait(200),
                },
            }
        }
    }
}

impl Write for Conn {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            return Err(cancelled());
        }
        match &mut self.kind {
            Kind::Unix(s) => s.write(data),
            Kind::Tcp(s) => s.write(data),
            Kind::Proc { stdin, .. } => match stdin {
                Some(s) => s.write(data),
                None => Err(io::Error::new(io::ErrorKind::BrokenPipe, "closed")),
            },
            Kind::Ssh(c) => c.write_some(data),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.kind {
            Kind::Proc { stdin: Some(s), .. } => s.flush(),
            Kind::Ssh(c) => c.flush_all(),
            _ => Ok(()),
        }
    }
}

/// Makes connections to one engine: called once per request.
pub type Dialer = Arc<dyn Fn() -> R<Conn> + Send + Sync>;

/// A stream with a read buffer (the head of a response, then its body).
pub struct Buffered {
    pub conn: Conn,
    buf: Vec<u8>,
    start: usize,
}

impl Buffered {
    fn new(conn: Conn) -> Buffered {
        Buffered { conn, buf: Vec::with_capacity(16 * 1024), start: 0 }
    }

    fn available(&self) -> &[u8] {
        &self.buf[self.start..]
    }

    fn fill(&mut self) -> io::Result<usize> {
        if self.start > 0 && self.start == self.buf.len() {
            self.buf.clear();
            self.start = 0;
        }
        let mut chunk = [0u8; 32 * 1024];
        let n = self.conn.read(&mut chunk)?;
        self.buf.extend_from_slice(&chunk[..n]);
        Ok(n)
    }

    /// One line without its CRLF.
    fn line(&mut self) -> io::Result<String> {
        loop {
            if let Some(i) = self.available().iter().position(|b| *b == b'\n') {
                let line = String::from_utf8_lossy(&self.buf[self.start..self.start + i]).trim_end_matches('\r').to_string();
                self.start += i + 1;
                return Ok(line);
            }
            if self.available().len() > 64 * 1024 {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "header line too long"));
            }
            if self.fill()? == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed"));
            }
        }
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.conn.cancel.clone()
    }
}

impl Read for Buffered {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.available().is_empty() && self.fill()? == 0 {
            return Ok(0);
        }
        let n = out.len().min(self.available().len());
        out[..n].copy_from_slice(&self.buf[self.start..self.start + n]);
        self.start += n;
        Ok(n)
    }
}

impl Write for Buffered {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.conn.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.conn.flush()
    }
}

enum Framing {
    None,
    Length(u64),
    Chunked { left: u64, done: bool },
    Eof,
}

pub struct Response {
    pub headers: Vec<(String, String)>,
    stream: Buffered,
    framing: Framing,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn cancel_handle(&self) -> Arc<AtomicBool> {
        self.stream.cancel_handle()
    }

    /// The whole body (up to `limit` bytes).
    pub fn bytes(mut self, limit: usize) -> R<Vec<u8>> {
        let mut out = Vec::new();
        let mut chunk = [0u8; 32 * 1024];
        loop {
            let n = self.read(&mut chunk).map_err(io_error)?;
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&chunk[..n]);
            if out.len() > limit {
                return fail(502, "The container engine sent too much data.");
            }
        }
    }

    pub fn json(self) -> R<Value> {
        let bytes = self.bytes(64 * 1024 * 1024)?;
        if bytes.iter().all(|b| b.is_ascii_whitespace()) {
            return Ok(Value::Null);
        }
        serde_json::from_slice(&bytes).map_err(|e| ApiError::new(502, format!("Unexpected answer from the engine: {e}")))
    }

    /// Reads the body line by line (JSON lines of events and pulls) until it ends or `f` returns false.
    pub fn lines(mut self, mut f: impl FnMut(&str) -> bool) -> R<()> {
        let mut tail: Vec<u8> = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let n = self.read(&mut chunk).map_err(io_error)?;
            if n == 0 {
                if !tail.is_empty() {
                    f(&String::from_utf8_lossy(&tail));
                }
                return Ok(());
            }
            tail.extend_from_slice(&chunk[..n]);
            while let Some(i) = tail.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = tail.drain(..=i).collect();
                let text = String::from_utf8_lossy(&line);
                let text = text.trim();
                if !text.is_empty() && !f(text) {
                    return Ok(());
                }
            }
        }
    }
}

impl Read for Response {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        match &mut self.framing {
            Framing::None => Ok(0),
            Framing::Eof => self.stream.read(out),
            Framing::Length(left) => {
                if *left == 0 {
                    return Ok(0);
                }
                let max = out.len().min(*left as usize);
                let n = self.stream.read(&mut out[..max])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the engine closed the connection"));
                }
                *left -= n as u64;
                Ok(n)
            }
            Framing::Chunked { left, done } => {
                if *done {
                    return Ok(0);
                }
                if *left == 0 {
                    let mut line = self.stream.line()?;
                    if line.is_empty() {
                        line = self.stream.line()?;
                    }
                    let size = u64::from_str_radix(line.split(';').next().unwrap_or("").trim(), 16)
                        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "bad chunk"))?;
                    if size == 0 {
                        *done = true;
                        return Ok(0);
                    }
                    *left = size;
                }
                let max = out.len().min(*left as usize);
                let n = self.stream.read(&mut out[..max])?;
                if n == 0 {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "the engine closed the connection"));
                }
                *left -= n as u64;
                if *left == 0 {
                    // the CRLF after the chunk is read with the next size line
                }
                Ok(n)
            }
        }
    }
}

pub fn io_error(e: io::Error) -> ApiError {
    match e.kind() {
        io::ErrorKind::TimedOut => ApiError::new(504, "The container engine did not answer in time."),
        io::ErrorKind::Interrupted => ApiError::new(499, "Cancelled."),
        _ => ApiError::new(502, e.to_string()),
    }
}

pub enum Body {
    Empty,
    Json(Value),
    Bytes(Vec<u8>, &'static str),
    /// sent with chunked transfer encoding
    Stream(Box<dyn Read + Send>, &'static str),
}

/// The message of an error answer, as legacy `dockerError`: the engine reports most failed operations as 500, which
/// are the user's to fix (400).
pub fn engine_error(status: u16, text: &str, engine: &str) -> ApiError {
    let message = serde_json::from_str::<Value>(text)
        .ok()
        .and_then(|v| v.get("message").and_then(|m| m.as_str()).map(String::from))
        .unwrap_or_else(|| text.trim().to_string());
    let message = if message.is_empty() { format!("{engine} answered {status}.") } else { message };
    ApiError::new(if status >= 500 { 400 } else { status }, message)
}

fn read_head(stream: &mut Buffered) -> io::Result<(u16, Vec<(String, String)>)> {
    let status_line = stream.line()?;
    let status = status_line.split_whitespace().nth(1).and_then(|s| s.parse::<u16>().ok()).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("Unexpected answer: {status_line}")))?;
    let mut headers = Vec::new();
    loop {
        let line = stream.line()?;
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    Ok((status, headers))
}

fn write_body(conn: &mut Conn, body: Body) -> io::Result<()> {
    match body {
        Body::Empty => Ok(()),
        Body::Json(v) => conn.write_all(v.to_string().as_bytes()),
        Body::Bytes(b, _) => conn.write_all(&b),
        Body::Stream(mut r, _) => {
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                let n = r.read(&mut chunk)?;
                if n == 0 {
                    conn.write_all(b"0\r\n\r\n")?;
                    return conn.flush();
                }
                conn.write_all(format!("{n:x}\r\n").as_bytes())?;
                conn.write_all(&chunk[..n])?;
                conn.write_all(b"\r\n")?;
            }
        }
    }
}

pub struct Options {
    pub timeout: Option<Duration>,
    /// resolve with the response as soon as its head arrived (no timeout on the body)
    pub stream: bool,
    pub engine: &'static str,
}

/// One request on a new connection.
pub fn request(dial: &Dialer, method: &str, path: &str, body: Body, opt: Options) -> R<Response> {
    let mut conn = dial()?;
    conn.deadline = opt.timeout.map(|t| Instant::now() + t);
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: docker\r\nUser-Agent: Neximus\r\nConnection: close\r\n");
    match &body {
        Body::Empty => {
            if method == "POST" || method == "PUT" {
                head.push_str("Content-Length: 0\r\n");
            }
        }
        Body::Json(v) => head.push_str(&format!("Content-Type: application/json\r\nContent-Length: {}\r\n", v.to_string().len())),
        Body::Bytes(b, t) => head.push_str(&format!("Content-Type: {t}\r\nContent-Length: {}\r\n", b.len())),
        Body::Stream(_, t) => head.push_str(&format!("Content-Type: {t}\r\nTransfer-Encoding: chunked\r\n")),
    }
    head.push_str("\r\n");
    let wrap = |conn: &Conn, e: io::Error| {
        let why = conn.dial_error();
        if !why.is_empty() && e.kind() != io::ErrorKind::TimedOut && e.kind() != io::ErrorKind::Interrupted {
            ApiError::new(502, why)
        } else if e.kind() == io::ErrorKind::TimedOut {
            ApiError::new(504, format!("{} did not answer in time.", opt.engine))
        } else {
            io_error(e)
        }
    };
    if let Err(e) = conn.write_all(head.as_bytes()).and_then(|_| write_body(&mut conn, body)).and_then(|_| conn.flush()) {
        // the engine may have answered already (an error before the whole body was sent)
        let mut stream = Buffered::new(conn);
        if let Ok((status, _)) = read_head(&mut stream) {
            if status >= 400 {
                let mut text = Vec::new();
                let _ = stream.take(1024 * 1024).read_to_end(&mut text);
                return Err(engine_error(status, &String::from_utf8_lossy(&text), opt.engine));
            }
        }
        return Err(wrap(&stream.conn, e));
    }
    let mut stream = Buffered::new(conn);
    let (status, headers) = match read_head(&mut stream) {
        Ok(h) => h,
        Err(e) => return Err(wrap(&stream.conn, e)),
    };
    let get = |name: &str| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
    let framing = if method == "HEAD" || status == 204 || status == 304 {
        Framing::None
    } else if get("Transfer-Encoding").is_some_and(|v| v.to_ascii_lowercase().contains("chunked")) {
        Framing::Chunked { left: 0, done: false }
    } else if let Some(len) = get("Content-Length").and_then(|v| v.parse::<u64>().ok()) {
        Framing::Length(len)
    } else {
        Framing::Eof
    };
    let mut res = Response { headers, stream, framing };
    if status >= 400 {
        let mut text = Vec::new();
        let _ = (&mut res).take(1024 * 1024).read_to_end(&mut text);
        return Err(engine_error(status, &String::from_utf8_lossy(&text), opt.engine));
    }
    if opt.stream {
        res.stream.conn.deadline = None;
    }
    Ok(res)
}

/// A hijacked connection (exec start): after the 101 / 200 answer the stream carries the raw process streams.
pub fn hijack(dial: &Dialer, path: &str, body: &Value, engine: &str) -> R<Buffered> {
    let mut conn = dial()?;
    conn.deadline = Some(Instant::now() + Duration::from_secs(30));
    let json = body.to_string();
    let head = format!("POST {path} HTTP/1.1\r\nHost: docker\r\nContent-Type: application/json\r\nConnection: Upgrade\r\nUpgrade: tcp\r\nContent-Length: {}\r\n\r\n{json}", json.len());
    if let Err(e) = conn.write_all(head.as_bytes()) {
        let why = conn.dial_error();
        return fail(502, if why.is_empty() { e.to_string() } else { why });
    }
    let mut stream = Buffered::new(conn);
    let (status, headers) = match read_head(&mut stream) {
        Ok(h) => h,
        Err(e) => {
            let why = stream.conn.dial_error();
            return fail(502, if why.is_empty() { format!("{engine} closed the connection ({e}).") } else { why });
        }
    };
    if status == 101 || status == 200 {
        stream.conn.deadline = None;
        return Ok(stream);
    }
    if status >= 400 {
        let len = headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("Content-Length")).and_then(|(_, v)| v.parse::<u64>().ok()).unwrap_or(64 * 1024);
        let mut text = Vec::new();
        let _ = (&mut stream).take(len).read_to_end(&mut text);
        return Err(engine_error(status, &String::from_utf8_lossy(&text), engine));
    }
    fail(502, format!("Unexpected answer from {engine}: {status}"))
}

/// Non-TTY exec output and logs come as frames: [stream type, 0, 0, 0, size (u32 BE)] + payload. None at the end.
pub fn read_frame(r: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut head = [0u8; 8];
    let mut got = 0;
    while got < 8 {
        let n = r.read(&mut head[got..])?;
        if n == 0 {
            return if got == 0 { Ok(None) } else { Err(io::Error::new(io::ErrorKind::UnexpectedEof, "cut frame")) };
        }
        got += n;
    }
    let size = u32::from_be_bytes([head[4], head[5], head[6], head[7]]) as usize;
    let mut payload = vec![0u8; size];
    r.read_exact(&mut payload)?;
    Ok(Some((head[0], payload)))
}

/// `encodeURIComponent`
pub fn enc(text: &str) -> String {
    let mut out = String::new();
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
