//! WebSocket (RFC 6455) client framing and a connection thread, and a Server-Sent Events reader. Messages come back
//! through a callback, from the connection's thread.
use super::client::{self, Timing};
use crate::views::tools::tools_core::http;
use base64::Engine;
use std::io::{Read, Write};
use std::sync::mpsc;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

pub const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub fn accept_key(key: &str) -> String {
    use sha1::Digest;
    let mut h = sha1::Sha1::new();
    h.update(key.as_bytes());
    h.update(GUID.as_bytes());
    base64::engine::general_purpose::STANDARD.encode(h.finalize())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Cont = 0,
    Text = 1,
    Binary = 2,
    Close = 8,
    Ping = 9,
    Pong = 10,
}

impl Op {
    fn from(b: u8) -> Option<Op> {
        Some(match b {
            0 => Op::Cont,
            1 => Op::Text,
            2 => Op::Binary,
            8 => Op::Close,
            9 => Op::Ping,
            10 => Op::Pong,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub fin: bool,
    pub op: Op,
    pub payload: Vec<u8>,
}

/// A frame as bytes; a client masks it with `mask`.
pub fn encode(op: Op, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = vec![0x80 | op as u8];
    let m = if mask.is_some() { 0x80 } else { 0 };
    let n = payload.len();
    if n < 126 {
        out.push(m | n as u8);
    } else if n <= 0xFFFF {
        out.push(m | 126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(m | 127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    match mask {
        Some(k) => {
            out.extend_from_slice(&k);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ k[i % 4]));
        }
        None => out.extend_from_slice(payload),
    }
    out
}

/// The first frame of `buf`, and how many bytes it took. None while it is incomplete.
pub fn decode(buf: &[u8]) -> Result<Option<(Frame, usize)>, String> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let fin = buf[0] & 0x80 != 0;
    let op = Op::from(buf[0] & 0x0F).ok_or(format!("unknown opcode {}", buf[0] & 0x0F))?;
    let masked = buf[1] & 0x80 != 0;
    let mut len = (buf[1] & 0x7F) as usize;
    let mut at = 2;
    if len == 126 {
        if buf.len() < 4 {
            return Ok(None);
        }
        len = u16::from_be_bytes([buf[2], buf[3]]) as usize;
        at = 4;
    } else if len == 127 {
        if buf.len() < 10 {
            return Ok(None);
        }
        len = u64::from_be_bytes(buf[2..10].try_into().unwrap()) as usize;
        at = 10;
    }
    if len > 64 * 1024 * 1024 {
        return Err("a frame larger than 64 MB".into());
    }
    let key = if masked {
        if buf.len() < at + 4 {
            return Ok(None);
        }
        let k = [buf[at], buf[at + 1], buf[at + 2], buf[at + 3]];
        at += 4;
        Some(k)
    } else {
        None
    };
    if buf.len() < at + len {
        return Ok(None);
    }
    let mut payload = buf[at..at + len].to_vec();
    if let Some(k) = key {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= k[i % 4];
        }
    }
    Ok(Some((Frame { fin, op, payload }, at + len)))
}

/// What the connection reports.
#[derive(Clone, Debug)]
pub enum Event {
    Open(Vec<(String, String)>),
    Text(String),
    Binary(Vec<u8>),
    Ping,
    Closed(Option<u16>, String),
    Error(String),
}

pub enum Out {
    Text(String),
    Ping,
    Close,
}

/// A live connection: send with `tx`.
pub struct Conn {
    pub tx: mpsc::Sender<Out>,
}

fn mask() -> [u8; 4] {
    super::vars::random_u64().to_le_bytes()[..4].try_into().unwrap()
}

/// Opens a WebSocket in a thread. `on` gets the events (from that thread).
pub fn connect(url: &str, headers: Vec<(String, String)>, verify: bool, on: impl Fn(Event) + Send + 'static) -> Conn {
    let (tx, rx) = mpsc::channel::<Out>();
    let url = url.to_string();
    std::thread::spawn(move || {
        if let Err(e) = run(&url, &headers, verify, &rx, &on) {
            on(Event::Error(e));
        }
    });
    Conn { tx }
}

fn run(url: &str, headers: &[(String, String)], verify: bool, rx: &mpsc::Receiver<Out>, on: &dyn Fn(Event)) -> Result<(), String> {
    let http_url = if let Some(r) = url.strip_prefix("wss://") { format!("https://{r}") } else if let Some(r) = url.strip_prefix("ws://") { format!("http://{r}") } else { url.to_string() };
    let u = http::parse_url(&http_url)?;
    let mut t = Timing::default();
    let (mut s, sock) = client::connect_socket(&u, verify, Duration::from_secs(15), &mut t).map_err(|e| e.msg)?;
    let mut keyb = [0u8; 16];
    keyb[..8].copy_from_slice(&super::vars::random_u64().to_le_bytes());
    keyb[8..].copy_from_slice(&super::vars::random_u64().to_le_bytes());
    let key = base64::engine::general_purpose::STANDARD.encode(keyb);
    let mut head = format!("GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n", u.target, client::host_header(&u));
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).map_err(|e| e.to_string())?;
    let mut buf: Vec<u8> = vec![];
    let mut chunk = vec![0u8; 64 * 1024];
    let end = loop {
        let n = s.read(&mut chunk).map_err(|e| format!("Handshake: {e}"))?;
        if n == 0 {
            return Err("The server closed the connection during the handshake.".into());
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
    };
    let resp_head = String::from_utf8_lossy(&buf[..end]).to_string();
    let status = resp_head.split_whitespace().nth(1).unwrap_or("");
    if status != "101" {
        return Err(format!("The server did not switch to WebSocket: {}", resp_head.lines().next().unwrap_or("")));
    }
    let resp_headers: Vec<(String, String)> = resp_head.lines().skip(1).filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_string(), v.trim().to_string())).collect();
    let accept = resp_headers.iter().find(|(k, _)| k.eq_ignore_ascii_case("sec-websocket-accept")).map(|(_, v)| v.clone()).unwrap_or_default();
    if accept != accept_key(&key) {
        return Err("The server's Sec-WebSocket-Accept is wrong.".into());
    }
    on(Event::Open(resp_headers));
    let mut pending: Vec<u8> = buf[end + 4..].to_vec();
    // short reads so that what is typed goes out quickly
    let _ = sock.set_read_timeout(Some(Duration::from_millis(80)));
    let mut message: Vec<u8> = vec![];
    let mut message_op = Op::Text;
    let mut closing = false;
    let mut last_ping = Instant::now();
    loop {
        loop {
            match rx.try_recv() {
                Ok(Out::Text(t)) => s.write_all(&encode(Op::Text, t.as_bytes(), Some(mask()))).map_err(|e| e.to_string())?,
                Ok(Out::Ping) => s.write_all(&encode(Op::Ping, b"neximus", Some(mask()))).map_err(|e| e.to_string())?,
                Ok(Out::Close) | Err(mpsc::TryRecvError::Disconnected) => {
                    if !closing {
                        let _ = s.write_all(&encode(Op::Close, &1000u16.to_be_bytes(), Some(mask())));
                        closing = true;
                    }
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        // a keep-alive ping every 30 s
        if last_ping.elapsed() > Duration::from_secs(30) && !closing {
            let _ = s.write_all(&encode(Op::Ping, b"", Some(mask())));
            last_ping = Instant::now();
        }
        while let Some((f, used)) = decode(&pending)? {
            pending.drain(..used);
            match f.op {
                Op::Ping => {
                    s.write_all(&encode(Op::Pong, &f.payload, Some(mask()))).map_err(|e| e.to_string())?;
                    on(Event::Ping);
                }
                Op::Pong => {}
                Op::Close => {
                    let code = (f.payload.len() >= 2).then(|| u16::from_be_bytes([f.payload[0], f.payload[1]]));
                    let reason = String::from_utf8_lossy(f.payload.get(2..).unwrap_or(&[])).into_owned();
                    if !closing {
                        let _ = s.write_all(&encode(Op::Close, &f.payload[..f.payload.len().min(2)], Some(mask())));
                    }
                    on(Event::Closed(code, reason));
                    return Ok(());
                }
                Op::Text | Op::Binary | Op::Cont => {
                    if f.op != Op::Cont {
                        message_op = f.op;
                        message.clear();
                    }
                    message.extend_from_slice(&f.payload);
                    if f.fin {
                        let m = std::mem::take(&mut message);
                        on(if message_op == Op::Text { Event::Text(String::from_utf8_lossy(&m).into_owned()) } else { Event::Binary(m) });
                    }
                }
            }
        }
        match s.read(&mut chunk) {
            Ok(0) => {
                on(Event::Closed(None, "The connection was closed.".into()));
                return Ok(());
            }
            Ok(n) => pending.extend_from_slice(&chunk[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => {
                if closing {
                    on(Event::Closed(None, String::new()));
                    return Ok(());
                }
                return Err(e.to_string());
            }
        }
    }
}

// ---------- Server-Sent Events ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
    pub id: String,
    pub retry: Option<u64>,
}

/// Parses the stream as it comes: feed it text, get the complete events.
#[derive(Default)]
pub struct SseParser {
    buf: String,
    cur: SseEvent,
    has_data: bool,
    /// the text so far ended in "\r": a "\n" that starts the next piece belongs to that line end
    cr: bool,
}

impl SseParser {
    pub fn feed(&mut self, text: &str) -> Vec<SseEvent> {
        let mut text = text;
        if std::mem::take(&mut self.cr) {
            text = text.strip_prefix('\n').unwrap_or(text);
        }
        self.cr = text.ends_with('\r');
        self.buf.push_str(&text.replace("\r\n", "\n").replace('\r', "\n"));
        let mut out = vec![];
        while let Some(i) = self.buf.find('\n') {
            let line: String = self.buf[..i].to_string();
            self.buf.drain(..=i);
            if line.is_empty() {
                if self.has_data {
                    let mut e = std::mem::take(&mut self.cur);
                    if e.data.ends_with('\n') {
                        e.data.pop();
                    }
                    if e.event.is_empty() {
                        e.event = "message".into();
                    }
                    out.push(e);
                } else {
                    self.cur = SseEvent::default();
                }
                self.has_data = false;
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((f, v)) => (f.to_string(), v.strip_prefix(' ').unwrap_or(v).to_string()),
                None => (line.clone(), String::new()),
            };
            match field.as_str() {
                "event" => self.cur.event = value,
                "data" => {
                    self.cur.data.push_str(&value);
                    self.cur.data.push('\n');
                    self.has_data = true;
                }
                "id" => self.cur.id = value,
                "retry" => self.cur.retry = value.parse().ok(),
                _ => {}
            }
        }
        out
    }
}

/// Undoes chunked transfer encoding as bytes arrive.
#[derive(Default)]
pub struct Dechunker {
    buf: Vec<u8>,
    /// bytes left in the current chunk; None: reading a size line
    left: Option<usize>,
    /// the CRLF after a chunk is due
    crlf: bool,
    pub done: bool,
}

impl Dechunker {
    pub fn feed(&mut self, data: &[u8]) -> Vec<u8> {
        self.buf.extend_from_slice(data);
        let mut out = vec![];
        while !self.done {
            if self.crlf {
                if self.buf.len() < 2 {
                    break;
                }
                self.buf.drain(..2);
                self.crlf = false;
            }
            match self.left {
                Some(n) => {
                    let take = n.min(self.buf.len());
                    out.extend(self.buf.drain(..take));
                    if take < n {
                        self.left = Some(n - take);
                        break;
                    }
                    self.left = None;
                    self.crlf = true;
                }
                None => {
                    let Some(eol) = self.buf.windows(2).position(|w| w == b"\r\n") else { break };
                    let size = usize::from_str_radix(String::from_utf8_lossy(&self.buf[..eol]).split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
                    self.buf.drain(..eol + 2);
                    if size == 0 {
                        self.done = true;
                    } else {
                        self.left = Some(size);
                    }
                }
            }
        }
        out
    }
}

/// Reads an event stream until `stop` is set or the server closes it.
pub fn sse(url: &str, headers: Vec<(String, String)>, verify: bool, stop: Arc<AtomicBool>, on: impl Fn(Result<SseEvent, String>) + Send + 'static) {
    let url = url.to_string();
    std::thread::spawn(move || {
        let run = || -> Result<(), String> {
            let u = http::parse_url(&url)?;
            let mut t = Timing::default();
            let (mut s, sock) = client::connect_socket(&u, verify, Duration::from_secs(30), &mut t).map_err(|e| e.msg)?;
            let mut h = headers.clone();
            if !h.iter().any(|(k, _)| k.eq_ignore_ascii_case("accept")) {
                h.push(("Accept".into(), "text/event-stream".into()));
            }
            h.push(("Cache-Control".into(), "no-cache".into()));
            h.push(("Accept-Encoding".into(), "identity".into()));
            let (bytes, _) = client::request_bytes("GET", &u, &h, &[], true);
            s.write_all(&bytes).map_err(|e| e.to_string())?;
            let mut buf = vec![];
            let mut chunk = vec![0u8; 16 * 1024];
            let end = loop {
                let n = s.read(&mut chunk).map_err(|e| e.to_string())?;
                if n == 0 {
                    return Err("The server closed the connection.".into());
                }
                buf.extend_from_slice(&chunk[..n]);
                if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break i;
                }
            };
            let head = String::from_utf8_lossy(&buf[..end]).to_string();
            let status = head.split_whitespace().nth(1).unwrap_or("");
            if !status.starts_with('2') {
                return Err(format!("HTTP {}", head.lines().next().unwrap_or("")));
            }
            let chunked = head.to_ascii_lowercase().contains("transfer-encoding: chunked");
            let mut de = Dechunker::default();
            let mut parser = SseParser::default();
            // bytes of a character cut by the end of a read wait here for the rest of it
            let mut carry: Vec<u8> = Vec::new();
            let mut feed = |data: &[u8]| {
                carry.extend(if chunked { de.feed(data) } else { data.to_vec() });
                let whole = match std::str::from_utf8(&carry) {
                    Err(e) if e.error_len().is_none() => e.valid_up_to(),
                    _ => carry.len(),
                };
                let text = String::from_utf8_lossy(&carry[..whole]).into_owned();
                carry.drain(..whole);
                for e in parser.feed(&text) {
                    on(Ok(e));
                }
            };
            feed(&buf[end + 4..]);
            // short reads so that Stop is seen
            let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
            while !stop.load(Ordering::Relaxed) {
                match s.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => feed(&chunk[..n]),
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                    Err(e) => return Err(e.to_string()),
                }
            }
            if !stop.load(Ordering::Relaxed) {
                return Err("The server closed the stream.".into());
            }
            Ok(())
        };
        if let Err(e) = run() {
            on(Err(e));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_line_end_cut_between_reads() {
        let mut p = SseParser::default();
        let mut got = p.feed("data: one\r");
        got.extend(p.feed("\ndata: two\r\n\r\n"));
        assert_eq!(got.len(), 1, "{got:?}");
        assert_eq!(got[0].data, "one\ntwo");
    }

    #[test]
    fn framing() {
        // RFC 6455 1.3
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        // 5.7: a masked "Hello"
        let f = encode(Op::Text, b"Hello", Some([0x37, 0xfa, 0x21, 0x3d]));
        assert_eq!(f, [0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58]);
        let (d, used) = decode(&f).unwrap().unwrap();
        assert_eq!((d.op, d.payload.as_slice(), used), (Op::Text, b"Hello".as_slice(), 11));
        let big = vec![7u8; 70_000];
        let e = encode(Op::Binary, &big, None);
        assert_eq!(e[1], 127);
        assert_eq!(decode(&e[..100]).unwrap(), None);
        assert_eq!(decode(&e).unwrap().unwrap().0.payload.len(), 70_000);
        let mid = encode(Op::Text, &[b'a'; 300], None);
        assert_eq!((mid[1], mid[2], mid[3]), (126, 1, 44));
    }

    #[test]
    fn sse_and_chunks() {
        let mut p = SseParser::default();
        assert!(p.feed("data: hel").is_empty());
        let ev = p.feed("lo\n\nevent: tick\nid: 3\ndata: a\ndata: b\n\n: comment\n\n");
        assert_eq!(ev, vec![SseEvent { event: "message".into(), data: "hello".into(), ..Default::default() }, SseEvent { event: "tick".into(), data: "a\nb".into(), id: "3".into(), retry: None }]);
        let mut d = Dechunker::default();
        let mut out = d.feed(b"5\r\nhel");
        out.extend(d.feed(b"lo\r\n3\r\n wo\r\n0\r\n\r\n"));
        assert_eq!(out, b"hello wo");
        assert!(d.done);
    }

    #[test]
    fn echo_server_round_trip() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = l.accept().unwrap();
            let mut buf = vec![0u8; 4096];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let key = req.lines().find_map(|l| l.strip_prefix("Sec-WebSocket-Key: ")).unwrap().trim().to_string();
            s.write_all(format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_key(&key)).as_bytes()).unwrap();
            let mut pending = vec![];
            loop {
                let n = s.read(&mut buf).unwrap();
                if n == 0 {
                    return;
                }
                pending.extend_from_slice(&buf[..n]);
                while let Some((f, used)) = decode(&pending).unwrap() {
                    pending.drain(..used);
                    if f.op == Op::Close {
                        s.write_all(&encode(Op::Close, &1000u16.to_be_bytes(), None)).unwrap();
                        return;
                    }
                    let mut echo = b"echo: ".to_vec();
                    echo.extend_from_slice(&f.payload);
                    s.write_all(&encode(Op::Text, &echo, None)).unwrap();
                }
            }
        });
        let (etx, erx) = mpsc::channel();
        let conn = connect(&format!("ws://127.0.0.1:{port}/socket"), vec![], true, move |e| {
            let _ = etx.send(e);
        });
        assert!(matches!(erx.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Open(_)));
        conn.tx.send(Out::Text("hi".into())).unwrap();
        match erx.recv_timeout(Duration::from_secs(5)).unwrap() {
            Event::Text(t) => assert_eq!(t, "echo: hi"),
            other => panic!("{other:?}"),
        }
        conn.tx.send(Out::Close).unwrap();
        assert!(matches!(erx.recv_timeout(Duration::from_secs(5)).unwrap(), Event::Closed(Some(1000), _)));
    }
}
