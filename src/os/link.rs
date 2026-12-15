//! The Android app's connection to its paired server (src/server/os_api.rs): the server's address and the device
//! token, one WebSocket for requests (answered by id, from any thread), and new WebSockets for streams (tunnels,
//! processes with pipes).
//!
//! Configured by `connect(url, token)` (the app, after pairing) or the environment (NEXIMUS_SERVER_URL and
//! NEXIMUS_SERVER_TOKEN: tests, development). Without it there is no link and the machine is this one.
use crate::os::posix::libc;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// How long a request waits for its answer.
const TIMEOUT: Duration = Duration::from_secs(120);

/// A TCP connection, with TLS for https.
pub enum Stream {
    Plain(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Stream {
    pub fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(s) => s.get_ref(),
        }
    }
    pub fn set_read_timeout(&self, d: Option<Duration>) {
        let _ = self.tcp().set_read_timeout(d);
    }
    pub fn set_nonblocking(&self, on: bool) -> std::io::Result<()> {
        self.tcp().set_nonblocking(on)
    }
    pub fn raw_fd(&self) -> crate::os::posix::fd::RawFd {
        use crate::os::posix::fd::AsRawFd;
        self.tcp().as_raw_fd()
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

pub type Socket = tungstenite::WebSocket<Stream>;

/// "https://host:port/prefix" in parts.
#[derive(Clone, Debug, PartialEq)]
pub struct Address {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub prefix: String,
}

pub fn parse(url: &str) -> Result<Address, String> {
    let url = url.trim().trim_end_matches('/');
    let (tls, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("not an http(s) address: {url}"));
    };
    let (hostport, prefix) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, String::new()),
    };
    let (host, port) = if let Some(h) = hostport.strip_prefix('[') {
        // [::1]:4777
        let (h, p) = h.split_once(']').ok_or("bad address")?;
        (h.to_string(), p.strip_prefix(':').and_then(|p| p.parse().ok()))
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().ok()),
            None => (hostport.to_string(), None),
        }
    };
    if host.is_empty() {
        return Err(format!("no host in {url}"));
    }
    Ok(Address { tls, port: port.unwrap_or(if tls { 443 } else { 80 }), host, prefix })
}

pub struct Link {
    pub url: String,
    addr: Address,
    token: String,
    next: AtomicU64,
    pending: Arc<Mutex<HashMap<u64, mpsc::Sender<Result<Value, String>>>>>,
    /// the requests' socket: its writer side (a channel to the thread that owns the socket)
    out: Arc<Mutex<Option<Outbox>>>,
    info: OnceLock<Value>,
}

/// The requests waiting to go, and the pipe that wakes the socket's thread for them.
#[derive(Clone)]
struct Outbox {
    tx: mpsc::Sender<String>,
    wake: Arc<Wake>,
}

struct Wake(i32);

impl Drop for Wake {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

impl Outbox {
    fn send(&self, text: String) -> Result<(), String> {
        self.tx.send(text).map_err(|_| "the connection to the server is gone".to_string())?;
        let b = [1u8];
        unsafe { libc::write(self.wake.0, b.as_ptr() as *const libc::c_void, 1) };
        Ok(())
    }
}

/// Something the server sent without being asked (`{push: kind, ...}`): the store changed, a notification.
fn push(v: &Value) {
    if v["push"] == "store" {
        crate::os::replica::server_changed(v["stamp"].as_str().unwrap_or(""));
    }
}

/// The requests' socket closed: what depends on it learns it (the replica reconnects when the app uses the server).
fn on_lost() {
    crate::os::replica::connection_lost();
}

thread_local! {
    static ON_UI: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// (debug builds) requests made on the UI thread: op → (count, ms waited)
static UI_STATS: std::sync::LazyLock<Mutex<HashMap<String, (u64, u64)>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

/// (debug builds) The calling thread is the UI's: its requests are counted (`ui_stats`).
pub fn mark_ui_thread() {
    ON_UI.with(|u| u.set(true));
}

/// (debug builds) What the UI thread waited for since the last call: "N requests, M ms: op ×n ms, ...".
pub fn ui_stats() -> String {
    let mut s = UI_STATS.lock();
    let mut v: Vec<(String, (u64, u64))> = s.drain().collect();
    v.sort_by(|a, b| b.1 .1.cmp(&a.1 .1));
    let (n, ms) = v.iter().fold((0, 0), |a, (_, (c, m))| (a.0 + c, a.1 + m));
    let top: Vec<String> = v.iter().take(40).map(|(o, (c, m))| format!("{o} ×{c} {m}ms")).collect();
    format!("{n} requests, {ms} ms: {}", top.join(", "))
}

static LINK: OnceLock<Mutex<Option<Arc<Link>>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<Arc<Link>>> {
    LINK.get_or_init(|| {
        let from_env = match (std::env::var("NEXIMUS_SERVER_URL"), std::env::var("NEXIMUS_SERVER_TOKEN")) {
            (Ok(u), Ok(t)) if !u.is_empty() && !t.is_empty() => Link::new(&u, &t).ok().map(Arc::new),
            _ => None,
        };
        Mutex::new(from_env)
    })
}

/// The link to the server, when the machine is a server.
pub fn get() -> Option<Arc<Link>> {
    slot().lock().clone()
}

/// Sets (or, with None, clears) the server: after pairing, or when the app forgets its server.
pub fn set(server: Option<(&str, &str)>) -> Result<(), String> {
    let link = match server {
        Some((url, token)) => Some(Arc::new(Link::new(url, token)?)),
        None => None,
    };
    *slot().lock() = link;
    super::cache::forget_all();
    Ok(())
}

impl Link {
    pub fn new(url: &str, token: &str) -> Result<Link, String> {
        Ok(Link {
            url: url.trim_end_matches('/').to_string(),
            addr: parse(url)?,
            token: token.to_string(),
            next: AtomicU64::new(1),
            pending: Arc::new(Mutex::new(HashMap::new())),
            out: Arc::new(Mutex::new(None)),
            info: OnceLock::new(),
        })
    }

    fn stream(&self) -> Result<Stream, String> {
        let tcp = TcpStream::connect((self.addr.host.as_str(), self.addr.port)).map_err(|e| format!("{}: {e}", self.url))?;
        let _ = tcp.set_nodelay(true);
        if !self.addr.tls {
            return Ok(Stream::Plain(tcp));
        }
        let connector = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
        let tls = connector.connect(&self.addr.host, tcp).map_err(|e| format!("{}: {e}", self.url))?;
        Ok(Stream::Tls(Box::new(tls)))
    }

    /// A new WebSocket to `path` (with its query) of the server, logged in with the device token.
    pub fn open(&self, path: &str) -> Result<Socket, String> {
        let stream = self.stream()?;
        let scheme = if self.addr.tls { "wss" } else { "ws" };
        let default_port = if self.addr.tls { 443 } else { 80 };
        let host = if self.addr.port == default_port { self.addr.host.clone() } else { format!("{}:{}", self.addr.host, self.addr.port) };
        let uri = format!("{scheme}://{host}{}{path}", self.addr.prefix);
        let req = tungstenite::http::Request::builder()
            .uri(&uri)
            .header("Host", &host)
            .header("Authorization", format!("Bearer {}", self.token))
            .header("Connection", "Upgrade")
            .header("Upgrade", "websocket")
            .header("Sec-WebSocket-Version", "13")
            .header("Sec-WebSocket-Key", tungstenite::handshake::client::generate_key())
            .body(())
            .map_err(|e| e.to_string())?;
        let (socket, _) = tungstenite::client(req, stream).map_err(|e| match e {
            tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r)) => format!("the server answered {} to {path}", r.status()),
            other => format!("{path}: {other}"),
        })?;
        Ok(socket)
    }

    /// The requests' socket, opened when needed: a thread owns it and sleeps in poll(2) until the server sends
    /// something, a request is waiting to go (a byte on a pipe wakes it), or the keepalive is due (30 s): no wake-up
    /// otherwise, so an idle phone spends no CPU on it.
    #[cfg(unix)]
    fn sender(&self) -> Result<Outbox, String> {
        let mut out = self.out.lock();
        if let Some(o) = out.as_ref() {
            return Ok(o.clone());
        }
        let mut socket = self.open("/ws/os")?;
        let fd = {
            use crate::os::posix::fd::AsRawFd;
            let tcp = socket.get_ref().tcp();
            tcp.set_nonblocking(true).map_err(|e| e.to_string())?;
            tcp.as_raw_fd()
        };
        let mut pipe = [0i32; 2];
        if unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
            return Err("pipe".into());
        }
        let (tx, rx) = mpsc::channel::<String>();
        let outbox = Outbox { tx, wake: Arc::new(Wake(pipe[1])) };
        let pending = self.pending.clone();
        let slot = self.out.clone();
        let wake_rd = pipe[0];
        std::thread::Builder::new()
            .name("nx-link".into())
            .spawn(move || {
                let fail = |why: String| {
                    for (_, w) in pending.lock().drain() {
                        let _ = w.send(Err(why.clone()));
                    }
                };
                let mut want_write = false;
                let why = 'run: loop {
                    let mut fds = [
                        libc::pollfd { fd, events: libc::POLLIN | if want_write { libc::POLLOUT } else { 0 }, revents: 0 },
                        libc::pollfd { fd: wake_rd, events: libc::POLLIN, revents: 0 },
                    ];
                    let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, 30_000) };
                    if n == 0 {
                        // the keepalive (also finds out about a connection that died quietly)
                        match socket.send(tungstenite::Message::Ping(Vec::new().into())) {
                            Ok(()) => {}
                            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => want_write = true,
                            Err(e) => break 'run format!("the server: {e}"),
                        }
                        continue;
                    }
                    if fds[1].revents != 0 {
                        let mut buf = [0u8; 64];
                        while unsafe { libc::read(wake_rd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) } > 0 {}
                        loop {
                            match rx.try_recv() {
                                Ok(text) => match socket.send(tungstenite::Message::text(text)) {
                                    Ok(()) => {}
                                    Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => want_write = true,
                                    Err(e) => break 'run format!("the server: {e}"),
                                },
                                Err(mpsc::TryRecvError::Empty) => break,
                                Err(mpsc::TryRecvError::Disconnected) => break 'run "closed".into(),
                            }
                        }
                    }
                    if want_write && fds[0].revents & libc::POLLOUT != 0 {
                        match socket.flush() {
                            Ok(()) => want_write = false,
                            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                            Err(e) => break 'run format!("the server: {e}"),
                        }
                    }
                    if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 || fds[1].revents != 0 {
                        loop {
                            match socket.read() {
                                Ok(tungstenite::Message::Text(t)) => {
                                    let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                                    if let Some(id) = v["id"].as_u64() {
                                        if let Some(w) = pending.lock().remove(&id) {
                                            let r = if v.get("err").is_some() { Err(v["err"].as_str().unwrap_or("failed").to_string()) } else { Ok(v["ok"].clone()) };
                                            let _ = w.send(r);
                                        }
                                    } else if v.get("push").is_some() {
                                        push(&v);
                                    }
                                }
                                Ok(tungstenite::Message::Close(_)) => break 'run "the server closed the connection".into(),
                                Ok(_) => {}
                                Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                                Err(e) => break 'run format!("the server: {e}"),
                            }
                        }
                    }
                };
                fail(why);
                unsafe { libc::close(wake_rd) };
                // (the next request opens a new socket)
                *slot.lock() = None;
                on_lost();
            })
            .map_err(|e| e.to_string())?;
        *out = Some(outbox.clone());
        Ok(outbox)
    }

    /// (the phone's link to its server: Windows is never the phone)
    #[cfg(windows)]
    fn sender(&self) -> Result<Outbox, String> {
        Err("a link to a server is not available on Windows".into())
    }

    /// One request (`{op, ...}`) and its answer, or the answer kept of a read (src/os/cache.rs). Blocks: not on the
    /// UI thread for anything slow.
    pub fn request(&self, req: Value) -> Result<Value, String> {
        if !cfg!(debug_assertions) || !ON_UI.with(|u| u.get()) {
            return super::cache::request(self, req);
        }
        let op = format!("{} {}{}", req["op"].as_str().unwrap_or("?"), req["path"].as_str().unwrap_or(""), req["name"].as_str().unwrap_or(""));
        let t = std::time::Instant::now();
        let r = super::cache::request(self, req);
        let ms = t.elapsed().as_millis() as u64;
        // (an answer kept is no wait)
        if ms >= 1 {
            let mut s = UI_STATS.lock();
            let e = s.entry(op).or_insert((0, 0));
            e.0 += 1;
            e.1 += ms;
        }
        r
    }

    /// One request and its answer, from the server.
    pub(crate) fn request_now(&self, mut req: Value) -> Result<Value, String> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        req["id"] = json!(id);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().insert(id, tx);
        let send = self.sender().and_then(|o| o.send(req.to_string()));
        if let Err(e) = send {
            self.pending.lock().remove(&id);
            return Err(e);
        }
        match rx.recv_timeout(TIMEOUT) {
            Ok(r) => r,
            Err(_) => {
                self.pending.lock().remove(&id);
                Err("the server did not answer".into())
            }
        }
    }

    /// What the server says about itself (asked once).
    pub fn info(&self) -> Result<Value, String> {
        if let Some(v) = self.info.get() {
            return Ok(v.clone());
        }
        let v = self.request(json!({ "op": "info" }))?;
        let _ = self.info.set(v.clone());
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(parse("https://nx.example.com").unwrap(), Address { tls: true, host: "nx.example.com".into(), port: 443, prefix: String::new() });
        assert_eq!(parse("http://192.168.1.5:4779/").unwrap(), Address { tls: false, host: "192.168.1.5".into(), port: 4779, prefix: String::new() });
        assert_eq!(parse("https://ex.com:8443/nx").unwrap().prefix, "/nx");
        assert_eq!(parse("http://[::1]:4777").unwrap().host, "::1");
        assert!(parse("ftp://x").is_err());
    }
}

/// One HTTP POST of JSON (the pairing calls, before there is a token), following one redirect (http:// typed for an
/// https:// site): (status, the JSON answer).
pub fn http_post(url: &str, path: &str, body: &Value, bearer: Option<&str>) -> Result<(u16, Value), String> {
    http("POST", url, path, body, bearer)
}

/// One HTTP request with a JSON body (see http_post).
pub fn http(method: &str, url: &str, path: &str, body: &Value, bearer: Option<&str>) -> Result<(u16, Value), String> {
    let mut base = url.trim_end_matches('/').to_string();
    for _ in 0..3 {
        let addr = parse(&base)?;
        let link = Link::new(&base, bearer.unwrap_or(""))?;
        let mut s = link.stream()?;
        s.set_read_timeout(Some(Duration::from_secs(30)));
        let host = if addr.port == if addr.tls { 443 } else { 80 } { addr.host.clone() } else { format!("{}:{}", addr.host, addr.port) };
        let data = body.to_string();
        let auth = bearer.map(|t| format!("Authorization: Bearer {t}\r\n")).unwrap_or_default();
        let req = format!(
            "{method} {}{path} HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nAccept: application/json\r\n{auth}Content-Length: {}\r\nConnection: close\r\n\r\n{data}",
            addr.prefix,
            data.len()
        );
        s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        let _ = s.read_to_end(&mut out);
        let text = String::from_utf8_lossy(&out).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status: u16 = head.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
        let header = |name: &str| head.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case(name)).map(|(_, v)| v.trim().to_string()));
        if (300..400).contains(&status) {
            if let Some(loc) = header("Location").filter(|l| l.starts_with("http")) {
                base = loc.split(path).next().unwrap_or(&loc).trim_end_matches('/').to_string();
                continue;
            }
        }
        let body = if header("Transfer-Encoding").is_some_and(|v| v.eq_ignore_ascii_case("chunked")) { dechunk(body) } else { body.to_string() };
        return Ok((status, serde_json::from_str(&body).unwrap_or(Value::Null)));
    }
    Err("too many redirects".into())
}

fn dechunk(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((size, after)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 || after.len() < n {
            break;
        }
        out.push_str(&after[..n]);
        rest = after[n..].trim_start_matches("\r\n");
    }
    out
}
