//! A Debug Adapter Protocol client: messages framed with a `Content-Length` header (as LSP), over the stdio of an
//! adapter we start (gdb -i dap, lldb-dap, python -m debugpy.adapter) or over TCP to an adapter that listens (delve,
//! js-debug, a debugpy started with --listen). Requests get their answer through a callback (or a blocking wait);
//! events, reverse requests (runInTerminal, startDebugging) and what the adapter writes on stderr go to one handler.
//! The callbacks run on the reader thread: the screens hand them to the UI thread with `rt::post`.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use crate::os::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

/// NEXIMUS_DAP_TRACE=1 prints every message on stderr (to see what an adapter is told and answers).
fn trace(dir: &str, v: &Value) {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    if *ON.get_or_init(|| std::env::var("NEXIMUS_DAP_TRACE").is_ok()) {
        eprintln!("dap {dir} {}", v.to_string().chars().take(400).collect::<String>());
    }
}

/// One message as it goes on the wire.
pub fn encode(msg: &Value) -> Vec<u8> {
    let body = serde_json::to_vec(msg).unwrap_or_default();
    let mut out = format!("Content-Length: {}\r\n\r\n", body.len()).into_bytes();
    out.extend_from_slice(&body);
    out
}

/// Cuts a byte stream into messages. Bytes come in any pieces; `next` gives a message once all of it arrived.
#[derive(Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next whole message: None while one is incomplete, Err for a message that is not JSON (it is skipped) or a
    /// header without a length (the header is skipped).
    pub fn next(&mut self) -> Option<Result<Value, String>> {
        let end = find(&self.buf, b"\r\n\r\n")?;
        let header = String::from_utf8_lossy(&self.buf[..end]).to_string();
        let len = header.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim().eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok()).flatten()
        });
        let Some(len) = len else {
            self.buf.drain(..end + 4);
            return Some(Err(format!("a header without Content-Length: {}", header.trim())));
        };
        if self.buf.len() < end + 4 + len {
            return None;
        }
        let body: Vec<u8> = self.buf[end + 4..end + 4 + len].to_vec();
        self.buf.drain(..end + 4 + len);
        Some(serde_json::from_slice(&body).map_err(|e| format!("not JSON ({e}): {}", String::from_utf8_lossy(&body).chars().take(200).collect::<String>())))
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// How to reach an adapter.
#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
    /// starts it and talks over its stdin / stdout
    Stdio { program: String, args: Vec<String>, cwd: String, env: Vec<(String, String)> },
    /// connects to one that already listens ("host:port")
    Tcp { addr: String },
    /// starts it (its arguments name the port) and connects to it once it listens
    SpawnTcp { program: String, args: Vec<String>, cwd: String, env: Vec<(String, String)>, addr: String },
}

/// What comes from the adapter without being asked.
#[derive(Clone, Debug)]
pub enum Incoming {
    Event(String, Value),
    /// a reverse request: the whole message (answer it with `respond`)
    Request(Value),
    /// a line the adapter wrote on stderr (or on stdout, for adapters reached over TCP)
    Stderr(String),
    /// the connection ended (and why)
    Closed(String),
}

type Reply = Box<dyn FnOnce(Result<Value, String>) + Send>;
type Handler = Arc<dyn Fn(Incoming) + Send + Sync>;

pub struct Client {
    writer: Mutex<Box<dyn Write + Send>>,
    seq: AtomicU64,
    pending: Mutex<HashMap<u64, (String, Reply)>>,
    child: Mutex<Option<Child>>,
    closed: AtomicBool,
    /// a TCP stream to shut when stopping (the reader thread holds a clone)
    tcp: Mutex<Option<TcpStream>>,
    /// the capabilities of the adapter (the body of the initialize answer)
    pub caps: Mutex<Value>,
    /// where it was reached (for children of startDebugging over TCP)
    pub addr: Option<String>,
}

/// A free TCP port on the loopback, for an adapter that listens.
pub fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).map(|a| a.port()).unwrap_or(0)
}

fn spawn(program: &str, args: &[String], cwd: &str, env: &[(String, String)], piped_stdin: bool) -> Result<Child, String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(if piped_stdin { Stdio::piped() } else { Stdio::null() });
    if !cwd.is_empty() && std::path::Path::new(cwd).nx_is_dir() {
        cmd.current_dir(cwd);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    // its own process group: stopping it does not touch the app, and the debuggee it starts goes with it
    use crate::os::process::CommandExt;
    cmd.process_group(0);
    cmd.spawn().map_err(|e| format!("{program}: {e}"))
}

fn connect(addr: &str, deadline: Instant, child: Option<&mut Child>) -> Result<TcpStream, String> {
    let mut child = child;
    loop {
        let target = addr.to_socket_addrs().map_err(|e| format!("{addr}: {e}"))?.next().ok_or(format!("{addr}: no address"))?;
        match crate::os::net::connect_timeout(&target, Duration::from_millis(500)) {
            Ok(s) => return Ok(s),
            Err(e) => {
                if let Some(c) = child.as_deref_mut() {
                    if let Ok(Some(status)) = c.try_wait() {
                        return Err(format!("the adapter exited ({status}) before it listened on {addr}"));
                    }
                }
                if Instant::now() > deadline {
                    return Err(format!("could not connect to {addr}: {e}"));
                }
                std::thread::sleep(Duration::from_millis(150));
            }
        }
    }
}

fn pipe_lines(r: impl Read + Send + 'static, on: Handler) {
    std::thread::spawn(move || {
        for line in BufReader::new(r).lines() {
            let Ok(line) = line else { break };
            on(Incoming::Stderr(line));
        }
    });
}

impl Client {
    /// Starts or reaches the adapter and reads it in a thread. `on` gets the events and reverse requests.
    pub fn start(t: Transport, on: impl Fn(Incoming) + Send + Sync + 'static) -> Result<Arc<Client>, String> {
        let on: Handler = Arc::new(on);
        let (reader, writer, child, tcp, addr): (Box<dyn Read + Send>, Box<dyn Write + Send>, Option<Child>, Option<TcpStream>, Option<String>) = match t {
            Transport::Stdio { program, args, cwd, env } => {
                let mut child = spawn(&program, &args, &cwd, &env, true)?;
                let stdin = child.stdin.take().ok_or("no stdin")?;
                let stdout = child.stdout.take().ok_or("no stdout")?;
                if let Some(e) = child.stderr.take() {
                    pipe_lines(e, on.clone());
                }
                (Box::new(stdout), Box::new(stdin), Some(child), None, None)
            }
            Transport::Tcp { addr } => {
                let s = connect(&addr, Instant::now() + Duration::from_secs(5), None)?;
                let r = s.try_clone().map_err(|e| e.to_string())?;
                let keep = s.try_clone().ok();
                (Box::new(r), Box::new(s), None, keep, Some(addr))
            }
            Transport::SpawnTcp { program, args, cwd, env, addr } => {
                let mut child = spawn(&program, &args, &cwd, &env, false)?;
                if let Some(o) = child.stdout.take() {
                    pipe_lines(o, on.clone());
                }
                if let Some(e) = child.stderr.take() {
                    pipe_lines(e, on.clone());
                }
                let s = match connect(&addr, Instant::now() + Duration::from_secs(20), Some(&mut child)) {
                    Ok(s) => s,
                    Err(e) => {
                        kill_group(&mut child);
                        return Err(e);
                    }
                };
                let r = s.try_clone().map_err(|e| e.to_string())?;
                let keep = s.try_clone().ok();
                (Box::new(r), Box::new(s), Some(child), keep, Some(addr))
            }
        };
        let client = Arc::new(Client {
            writer: Mutex::new(writer),
            seq: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            child: Mutex::new(child),
            closed: AtomicBool::new(false),
            tcp: Mutex::new(tcp),
            caps: Mutex::new(Value::Null),
            addr,
        });
        let c = client.clone();
        std::thread::spawn(move || c.read_loop(reader, on));
        Ok(client)
    }

    fn read_loop(self: Arc<Self>, mut r: Box<dyn Read + Send>, on: Handler) {
        let mut dec = Decoder::default();
        let mut buf = vec![0u8; 64 * 1024];
        let why = loop {
            let n = match r.read(&mut buf) {
                Ok(0) => break "the adapter closed the connection".to_string(),
                Ok(n) => n,
                Err(e) => break format!("read error: {e}"),
            };
            dec.push(&buf[..n]);
            while let Some(m) = dec.next() {
                match m {
                    Ok(v) => self.dispatch(v, &on),
                    Err(e) => on(Incoming::Stderr(format!("[protocol] {e}"))),
                }
            }
        };
        self.closed.store(true, Ordering::SeqCst);
        let pending: Vec<(String, Reply)> = self.pending.lock().map(|mut p| p.drain().map(|(_, v)| v).collect()).unwrap_or_default();
        for (cmd, reply) in pending {
            reply(Err(format!("{cmd}: the adapter is gone")));
        }
        // reap the adapter process
        if let Ok(mut c) = self.child.lock() {
            if let Some(ch) = c.as_mut() {
                let deadline = Instant::now() + Duration::from_secs(2);
                while Instant::now() < deadline {
                    if let Ok(Some(_)) = ch.try_wait() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        }
        on(Incoming::Closed(why));
    }

    fn dispatch(&self, v: Value, on: &Handler) {
        trace("<<", &v);
        match v["type"].as_str() {
            Some("response") => {
                let seq = v["request_seq"].as_u64().unwrap_or(0);
                let entry = self.pending.lock().ok().and_then(|mut p| p.remove(&seq));
                if let Some((cmd, reply)) = entry {
                    reply(response_result(&cmd, &v));
                }
            }
            Some("event") => on(Incoming::Event(v["event"].as_str().unwrap_or("").to_string(), v.get("body").cloned().unwrap_or(Value::Null))),
            Some("request") => on(Incoming::Request(v)),
            _ => on(Incoming::Stderr(format!("[protocol] unknown message: {}", v.to_string().chars().take(200).collect::<String>()))),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn send(&self, msg: &Value) -> Result<(), String> {
        if self.is_closed() {
            return Err("the adapter is gone".into());
        }
        trace(">>", msg);
        let bytes = encode(msg);
        let mut w = self.writer.lock().map_err(|_| "writer poisoned".to_string())?;
        w.write_all(&bytes).and_then(|_| w.flush()).map_err(|e| format!("write: {e}"))
    }

    /// Sends a request; `reply` gets its body (or the error message of the adapter).
    pub fn request(&self, command: &str, args: Value, reply: impl FnOnce(Result<Value, String>) + Send + 'static) {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({"seq": seq, "type": "request", "command": command});
        if !args.is_null() {
            msg["arguments"] = args;
        }
        if let Ok(mut p) = self.pending.lock() {
            p.insert(seq, (command.to_string(), Box::new(reply)));
        }
        if let Err(e) = self.send(&msg) {
            let entry = self.pending.lock().ok().and_then(|mut p| p.remove(&seq));
            if let Some((_, reply)) = entry {
                reply(Err(e));
            }
        }
    }

    /// Sends a request and waits for its answer (off the UI thread only).
    pub fn request_wait(&self, command: &str, args: Value, timeout: Duration) -> Result<Value, String> {
        let (tx, rx) = mpsc::channel();
        self.request(command, args, move |r| {
            let _ = tx.send(r);
        });
        rx.recv_timeout(timeout).map_err(|_| format!("{command}: no answer in {}s", timeout.as_secs()))?
    }

    /// Answers a reverse request.
    pub fn respond(&self, req: &Value, success: bool, body: Value, message: &str) {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst);
        let mut msg = json!({"seq": seq, "type": "response", "request_seq": req["seq"], "command": req["command"], "success": success});
        if !body.is_null() {
            msg["body"] = body;
        }
        if !message.is_empty() {
            msg["message"] = json!(message);
        }
        let _ = self.send(&msg);
    }

    /// Ends the adapter: closes the connection and kills the process group it was started in.
    pub fn kill(&self) {
        if let Ok(mut t) = self.tcp.lock() {
            if let Some(s) = t.take() {
                let _ = s.shutdown(std::net::Shutdown::Both);
            }
        }
        if let Ok(mut c) = self.child.lock() {
            if let Some(ch) = c.as_mut() {
                kill_group(ch);
            }
        }
    }

    pub fn cap(&self, name: &str) -> bool {
        self.caps.lock().map(|c| c[name].as_bool().unwrap_or(false)).unwrap_or(false)
    }
}

fn kill_group(ch: &mut Child) {
    if let Ok(Some(_)) = ch.try_wait() {
        return;
    }
    let pid = ch.id() as i32;
    unsafe {
        crate::os::kill(-pid, libc::SIGTERM);
    }
    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        if let Ok(Some(_)) = ch.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    unsafe {
        crate::os::kill(-pid, libc::SIGKILL);
    }
    let _ = ch.wait();
}

/// The body of a response, or its error: the message, else the formatted error of the body.
pub fn response_result(command: &str, v: &Value) -> Result<Value, String> {
    if v["success"].as_bool().unwrap_or(false) {
        return Ok(v.get("body").cloned().unwrap_or(Value::Null));
    }
    let fmt = v["body"]["error"]["format"].as_str().map(|f| {
        // "{name}" placeholders filled from the variables of the error
        let vars = &v["body"]["error"]["variables"];
        let mut out = f.to_string();
        if let Some(m) = vars.as_object() {
            for (k, val) in m {
                out = out.replace(&format!("{{{k}}}"), val.as_str().unwrap_or(""));
            }
        }
        out
    });
    let msg = fmt.or_else(|| v["message"].as_str().map(String::from)).unwrap_or_else(|| "failed".into());
    Err(if msg.is_empty() { format!("{command} failed") } else { msg })
}

/// The arguments of `initialize` for every adapter.
pub fn initialize_args(adapter_id: &str) -> Value {
    json!({
        "clientID": "neximus",
        "clientName": "Neximus Agent Coder",
        "adapterID": adapter_id,
        "pathFormat": "path",
        "linesStartAt1": true,
        "columnsStartAt1": true,
        "supportsVariableType": true,
        "supportsVariablePaging": false,
        "supportsRunInTerminalRequest": true,
        "supportsStartDebuggingRequest": true,
        "supportsProgressReporting": false,
        "supportsInvalidatedEvent": true,
        "supportsMemoryReferences": false,
        "locale": "en"
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_has_the_length_of_the_utf8_body() {
        let m = json!({"seq": 1, "type": "request", "command": "evaluate", "arguments": {"expression": "é"}});
        let bytes = encode(&m);
        let text = String::from_utf8(bytes.clone()).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        assert_eq!(head, format!("Content-Length: {}", body.len()));
        assert!(body.len() > body.chars().count(), "the length counts bytes");
    }

    #[test]
    fn decoder_takes_pieces_and_several_messages() {
        let a = encode(&json!({"seq": 1, "type": "event", "event": "initialized"}));
        let b = encode(&json!({"seq": 2, "type": "response", "request_seq": 1, "success": true, "command": "initialize", "body": {"x": "ü"}}));
        let all: Vec<u8> = a.iter().chain(b.iter()).copied().collect();
        let mut d = Decoder::default();
        // byte by byte: nothing until a message is whole
        let mut got = Vec::new();
        for byte in &all {
            d.push(std::slice::from_ref(byte));
            while let Some(m) = d.next() {
                got.push(m.unwrap());
            }
        }
        assert_eq!(got.len(), 2);
        assert_eq!(got[0]["event"], "initialized");
        assert_eq!(got[1]["body"]["x"], "ü");
        // both at once
        let mut d = Decoder::default();
        d.push(&all);
        assert!(d.next().unwrap().is_ok());
        assert!(d.next().unwrap().is_ok());
        assert!(d.next().is_none());
    }

    #[test]
    fn decoder_reads_other_headers_and_any_case() {
        let body = br#"{"seq":3,"type":"event","event":"stopped"}"#;
        let mut raw = format!("content-type: application/vscode-jsonrpc; charset=utf-8\r\ncontent-length: {}\r\n\r\n", body.len()).into_bytes();
        raw.extend_from_slice(body);
        let mut d = Decoder::default();
        d.push(&raw);
        assert_eq!(d.next().unwrap().unwrap()["event"], "stopped");
    }

    #[test]
    fn decoder_skips_bad_messages() {
        let mut d = Decoder::default();
        d.push(b"X-Nothing: 1\r\n\r\n");
        d.push(b"Content-Length: 3\r\n\r\nabc");
        d.push(&encode(&json!({"ok": true})));
        assert!(d.next().unwrap().is_err());
        assert!(d.next().unwrap().is_err());
        assert_eq!(d.next().unwrap().unwrap()["ok"], true);
    }

    #[test]
    fn errors_use_the_format_of_the_body() {
        let v = json!({"success": false, "message": "", "body": {"error": {"format": "Unable to find {file}", "variables": {"file": "a.py"}}}});
        assert_eq!(response_result("launch", &v).unwrap_err(), "Unable to find a.py");
        let v = json!({"success": false, "message": "Unknown thread 1."});
        assert_eq!(response_result("continue", &v).unwrap_err(), "Unknown thread 1.");
        let v = json!({"success": true});
        assert_eq!(response_result("next", &v).unwrap(), Value::Null);
    }

    /// A fake adapter over TCP: answers initialize, sends an event and a reverse request.
    #[test]
    fn client_over_tcp_with_a_fake_adapter() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut d = Decoder::default();
            let mut buf = [0u8; 4096];
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    return;
                }
                d.push(&buf[..n]);
                while let Some(Ok(m)) = d.next() {
                    if m["type"] == "request" && m["command"] == "initialize" {
                        s.write_all(&encode(&json!({"seq": 1, "type": "response", "request_seq": m["seq"], "command": "initialize", "success": true, "body": {"supportsSetVariable": true}}))).unwrap();
                        s.write_all(&encode(&json!({"seq": 2, "type": "event", "event": "initialized"}))).unwrap();
                        s.write_all(&encode(&json!({"seq": 3, "type": "request", "command": "runInTerminal", "arguments": {"args": ["x"]}}))).unwrap();
                    } else if m["type"] == "response" {
                        s.write_all(&encode(&json!({"seq": 4, "type": "event", "event": "got", "body": {"ok": m["success"]}}))).unwrap();
                    } else if m["command"] == "fail" {
                        s.write_all(&encode(&json!({"seq": 5, "type": "response", "request_seq": m["seq"], "command": "fail", "success": false, "message": "nope"}))).unwrap();
                    }
                }
            }
        });
        let (tx, rx) = mpsc::channel::<Incoming>();
        let tx = Mutex::new(tx);
        let c = Client::start(Transport::Tcp { addr: format!("127.0.0.1:{port}") }, move |m| {
            let _ = tx.lock().unwrap().send(m);
        })
        .unwrap();
        let caps = c.request_wait("initialize", initialize_args("fake"), Duration::from_secs(5)).unwrap();
        assert_eq!(caps["supportsSetVariable"], true);
        let mut saw_init = false;
        let mut req = None;
        for _ in 0..2 {
            match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                Incoming::Event(e, _) if e == "initialized" => saw_init = true,
                Incoming::Request(r) => req = Some(r),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(saw_init);
        let req = req.unwrap();
        assert_eq!(req["command"], "runInTerminal");
        c.respond(&req, false, Value::Null, "not here");
        match rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            Incoming::Event(e, b) => {
                assert_eq!(e, "got");
                assert_eq!(b["ok"], false);
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(c.request_wait("fail", Value::Null, Duration::from_secs(5)).unwrap_err(), "nope");
        c.kill();
        // the connection is closed: pending and new requests fail, and Closed arrives
        let mut closed = false;
        while let Ok(m) = rx.recv_timeout(Duration::from_secs(5)) {
            if matches!(m, Incoming::Closed(_)) {
                closed = true;
                break;
            }
        }
        assert!(closed);
        assert!(c.request_wait("threads", Value::Null, Duration::from_secs(2)).is_err());
    }
}
