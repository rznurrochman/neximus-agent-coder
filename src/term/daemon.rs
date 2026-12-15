//! Terminals that outlive the app: `neximus --pty-daemon` holds the pseudo-terminals of the agents and keeps their
//! programs running when the window closes. The app talks to it over a unix socket; on connect it gets each session's
//! recent output (the last 512 KB, with the terminal modes switched before it, as legacy/server/pty-sessions.js) and
//! draws the screen again.
//!
//! Frames: [kind: u8][len: u32 LE][payload]. Client → daemon: SPAWN (json), ATTACH (id), INPUT (id\0bytes),
//! RESIZE (json), STOP (id), REMOVE (id), LIST. Daemon → client: SESSIONS (json), REPLAY (id\0bytes),
//! OUTPUT (id\0bytes), EXIT (json), ERROR (json).
// (Windows: the terminals run in the app for now, docs/windows.md; the daemon's parts are kept compiled)
#![cfg_attr(windows, allow(dead_code, unused_imports))]
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use parking_lot::Mutex;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use crate::os::posix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;

pub const SPAWN: u8 = 1;
pub const ATTACH: u8 = 2;
pub const INPUT: u8 = 3;
pub const RESIZE: u8 = 4;
pub const STOP: u8 = 5;
pub const REMOVE: u8 = 6;
pub const LIST: u8 = 7;
pub const SESSIONS: u8 = 20;
pub const REPLAY: u8 = 21;
pub const OUTPUT: u8 = 22;
pub const EXIT: u8 = 23;
pub const ERROR: u8 = 24;

const BUFFER_LIMIT: usize = 512 * 1024;

pub fn socket_path() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| std::env::temp_dir().join(format!("neximus-{}", unsafe { libc::getuid() })));
    let _ = crate::os::fs::create_dir_all(&dir);
    dir.join("neximus-pty.sock")
}

pub fn write_frame(w: &mut impl Write, kind: u8, payload: &[u8]) -> std::io::Result<()> {
    let mut head = [0u8; 5];
    head[0] = kind;
    head[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    w.write_all(&head)?;
    w.write_all(payload)?;
    w.flush()
}

pub fn read_frame(r: &mut impl Read) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    r.read_exact(&mut head)?;
    let len = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
    if len > 64 * 1024 * 1024 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "frame too large"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok((head[0], buf))
}

pub fn split_id(payload: &[u8]) -> (String, &[u8]) {
    match payload.iter().position(|b| *b == 0) {
        Some(i) => (String::from_utf8_lossy(&payload[..i]).into_owned(), &payload[i + 1..]),
        None => (String::from_utf8_lossy(payload).into_owned(), &[]),
    }
}

pub fn with_id(id: &str, bytes: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(id.len() + 1 + bytes.len());
    v.extend_from_slice(id.as_bytes());
    v.push(0);
    v.extend_from_slice(bytes);
    v
}

/// DEC private modes switched on or off in `bytes` (alternate screen, mouse tracking, bracketed paste...), applied to
/// `modes`; a full reset (ESC c) forgets them. Kept for the output dropped from the buffer.
pub fn track_modes(modes: &mut BTreeMap<String, u8>, bytes: &[u8]) {
    // (nothing to look for without an ESC, which is most of what a program prints; the pattern is compiled once: this
    // runs for every chunk of output of every session)
    if !bytes.contains(&0x1b) {
        return;
    }
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\x1b\[\?([\d;]+)([hl])|\x1bc").expect("a valid pattern"));
    let text = String::from_utf8_lossy(bytes);
    for c in re.captures_iter(&text) {
        match c.get(1) {
            None => modes.clear(),
            Some(nums) => {
                let v = c.get(2).map(|m| m.as_str().as_bytes()[0]).unwrap_or(b'l');
                for n in nums.as_str().split(';').filter(|n| !n.is_empty()) {
                    modes.insert(n.to_string(), v);
                }
            }
        }
    }
}

/// The sequences that put a fresh terminal into `modes`, the alternate screen first.
pub fn mode_prefix(modes: &BTreeMap<String, u8>) -> Vec<u8> {
    let alt = |n: &str| matches!(n, "47" | "1047" | "1049");
    let mut order: Vec<(&String, &u8)> = modes.iter().collect();
    order.sort_by_key(|(n, _)| !alt(n));
    order.iter().flat_map(|(n, v)| format!("\x1b[?{}{}", n, **v as char).into_bytes()).collect()
}

// ---------- the daemon ----------

struct DSession {
    meta: Value,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    pid: Option<u32>,
    buffer: Mutex<(Vec<u8>, BTreeMap<String, u8>)>,
    exit: Mutex<Option<i32>>,
}

type Clients = Arc<Mutex<Vec<Arc<Mutex<UnixStream>>>>>;

fn broadcast(clients: &Clients, kind: u8, payload: &[u8]) {
    let list = clients.lock().clone();
    let mut dead = Vec::new();
    for (i, c) in list.iter().enumerate() {
        if write_frame(&mut *c.lock(), kind, payload).is_err() {
            dead.push(i);
        }
    }
    if !dead.is_empty() {
        let mut l = clients.lock();
        l.retain(|c| !dead.iter().any(|i| Arc::ptr_eq(c, &list[*i])));
    }
}

fn session_info(id: &str, s: &DSession) -> Value {
    // (the size of its terminal: the app that adopts the session shows the kept output at the width it was printed
    // for; at another width the screen of a full-screen program came back garbled)
    let size = s.master.lock().get_size().ok();
    json!({"id": id, "meta": s.meta, "pid": s.pid, "exit": *s.exit.lock(), "cols": size.as_ref().map(|z| z.cols), "rows": size.as_ref().map(|z| z.rows)})
}

/// Windows: no daemon yet (the terminals live in the app, and end with it).
#[cfg(windows)]
pub fn run_daemon() {
    eprintln!("neximus: the terminal daemon is not available on Windows yet");
}

/// Runs the daemon until it has no session and no client for a while.
#[cfg(unix)]
pub fn run_daemon() {
    let path = socket_path();
    if crate::os::net::unix_connect(&path).is_ok() {
        return; // one is running already
    }
    let _ = crate::os::fs::remove_file(&path);
    let Ok(listener) = UnixListener::bind(&path) else { return };
    use crate::os::posix::fs::PermissionsExt;
    let _ = crate::os::fs::set_permissions(&path, crate::os::fs::Permissions::from_mode(0o600));
    let sessions: Arc<Mutex<HashMap<String, Arc<DSession>>>> = Arc::new(Mutex::new(HashMap::new()));
    let clients: Clients = Arc::new(Mutex::new(Vec::new()));
    // the resource guard runs here, so it keeps watching with the window closed (src/guard)
    {
        let sessions = sessions.clone();
        crate::guard::start_in_daemon(Box::new(move || sessions.lock().values().filter_map(|s| s.pid).collect()));
    }

    // leaves when nothing is running and nobody is connected for two minutes
    {
        let sessions = sessions.clone();
        let clients = clients.clone();
        std::thread::spawn(move || {
            let mut idle = 0;
            loop {
                std::thread::sleep(std::time::Duration::from_secs(10));
                let live = sessions.lock().values().any(|s| s.exit.lock().is_none());
                if !live && clients.lock().is_empty() && !crate::guard::keeps_daemon_alive() {
                    idle += 1;
                    if idle >= 12 {
                        let _ = crate::os::fs::remove_file(socket_path());
                        std::process::exit(0);
                    }
                } else {
                    idle = 0;
                }
            }
        });
    }

    for stream in listener.incoming().flatten() {
        let sessions = sessions.clone();
        let clients = clients.clone();
        std::thread::spawn(move || {
            let Ok(mut reader) = stream.try_clone() else { return };
            let me = Arc::new(Mutex::new(stream));
            clients.lock().push(me.clone());
            while let Ok((kind, payload)) = read_frame(&mut reader) {
                match kind {
                    LIST => {
                        let list: Vec<Value> = sessions.lock().iter().map(|(id, s)| session_info(id, s)).collect();
                        let _ = write_frame(&mut *me.lock(), SESSIONS, json!(list).to_string().as_bytes());
                    }
                    ATTACH => {
                        let id = String::from_utf8_lossy(&payload).into_owned();
                        if let Some(s) = sessions.lock().get(&id).cloned() {
                            let (buf, modes) = &*s.buffer.lock();
                            let mut replay = mode_prefix(modes);
                            replay.extend_from_slice(buf);
                            let _ = write_frame(&mut *me.lock(), REPLAY, &with_id(&id, &replay));
                            if let Some(code) = *s.exit.lock() {
                                let _ = write_frame(&mut *me.lock(), EXIT, json!({"id": id, "code": code}).to_string().as_bytes());
                            }
                        }
                    }
                    SPAWN => {
                        let v: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                        let id = v["id"].as_str().unwrap_or("").to_string();
                        match spawn(&v) {
                            Ok(s) => {
                                let s = Arc::new(s);
                                if let Some(old) = sessions.lock().insert(id.clone(), s.clone()) {
                                    let _ = old.child.lock().kill();
                                }
                                let banner = v["banner"].as_str().unwrap_or("").as_bytes().to_vec();
                                if !banner.is_empty() {
                                    s.buffer.lock().0.extend_from_slice(&banner);
                                }
                                start_reader(id.clone(), s.clone(), clients.clone());
                                let _ = write_frame(&mut *me.lock(), SESSIONS, json!([session_info(&id, &s)]).to_string().as_bytes());
                                if !banner.is_empty() {
                                    broadcast(&clients, OUTPUT, &with_id(&id, &banner));
                                }
                            }
                            Err(e) => {
                                let _ = write_frame(&mut *me.lock(), ERROR, json!({"id": id, "error": e}).to_string().as_bytes());
                            }
                        }
                    }
                    INPUT => {
                        let (id, bytes) = split_id(&payload);
                        // (the list is let go before the write: a program that does not read its input blocks a large
                        // paste, and with the list held nothing else could be typed, started or listed meanwhile)
                        let target = sessions.lock().get(&id).cloned();
                        if let Some(s) = target {
                            let mut w = s.writer.lock();
                            let _ = w.write_all(bytes);
                            let _ = w.flush();
                        }
                    }
                    RESIZE => {
                        let v: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                        if let Some(s) = v["id"].as_str().and_then(|id| sessions.lock().get(id).cloned()) {
                            let (c, r) = (v["cols"].as_u64().unwrap_or(120) as u16, v["rows"].as_u64().unwrap_or(32) as u16);
                            let (cw, ch) = (v["cw"].as_u64().unwrap_or(8) as u16, v["ch"].as_u64().unwrap_or(16) as u16);
                            let _ = s.master.lock().resize(PtySize { rows: r, cols: c, pixel_width: c * cw, pixel_height: r * ch });
                        }
                    }
                    STOP => {
                        let id = String::from_utf8_lossy(&payload).into_owned();
                        if let Some(s) = sessions.lock().get(&id).cloned() {
                            if let Some(pid) = s.pid {
                                unsafe {
                                    crate::os::kill(-(pid as i32), libc::SIGHUP);
                                    crate::os::kill(pid as i32, libc::SIGHUP);
                                }
                            }
                            std::thread::spawn(move || {
                                std::thread::sleep(std::time::Duration::from_millis(1500));
                                if s.exit.lock().is_none() {
                                    let _ = s.child.lock().kill();
                                }
                            });
                        }
                    }
                    REMOVE => {
                        let id = String::from_utf8_lossy(&payload).into_owned();
                        if let Some(s) = sessions.lock().remove(&id) {
                            let _ = s.child.lock().kill();
                        }
                    }
                    _ => {}
                }
            }
            clients.lock().retain(|c| !Arc::ptr_eq(c, &me));
        });
    }
}

fn spawn(v: &Value) -> Result<DSession, String> {
    let cols = v["cols"].as_u64().unwrap_or(120) as u16;
    let rows = v["rows"].as_u64().unwrap_or(32) as u16;
    let pair = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).map_err(|e| e.to_string())?;
    // an agent's terminal starts in its own systemd scope when the guard asks for it (NEXIMUS_GUARD_SCOPE)
    let (program, args) = crate::guard::daemon_command(v);
    let program = program.as_str();
    let mut cmd = CommandBuilder::new(program);
    for a in &args {
        cmd.arg(a);
    }
    cmd.cwd(v["cwd"].as_str().unwrap_or("/"));
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    for pair_ in v["env"].as_array().into_iter().flatten() {
        if let (Some(k), Some(val)) = (pair_[0].as_str(), pair_[1].as_str()) {
            cmd.env(k, val);
        }
    }
    let child = pair.slave.spawn_command(cmd).map_err(|e| format!("could not start {program}: {e}"))?;
    drop(pair.slave);
    let pid = child.process_id();
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    Ok(DSession {
        meta: v["meta"].clone(),
        master: Mutex::new(pair.master),
        // (queued: a program that does not read its input must not block the thread that serves the app)
        writer: Mutex::new(super::session::queued_writer(writer)),
        child: Mutex::new(child),
        pid,
        buffer: Mutex::new((Vec::new(), BTreeMap::new())),
        exit: Mutex::new(None),
    })
}

fn start_reader(id: String, s: Arc<DSession>, clients: Clients) {
    let Ok(mut reader) = s.master.lock().try_clone_reader() else { return };
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    {
                        let mut b = s.buffer.lock();
                        b.0.extend_from_slice(&buf[..n]);
                        if b.0.len() > BUFFER_LIMIT {
                            let cut = b.0.len() - BUFFER_LIMIT;
                            let dropped: Vec<u8> = b.0.drain(..cut).collect();
                            track_modes(&mut b.1, &dropped);
                        }
                    }
                    broadcast(&clients, OUTPUT, &with_id(&id, &buf[..n]));
                }
            }
        }
        let code = s.child.lock().wait().ok().map(|st| st.exit_code() as i32).unwrap_or(-1);
        *s.exit.lock() = Some(code);
        broadcast(&clients, EXIT, json!({"id": id, "code": code}).to_string().as_bytes());
    });
}

// ---------- the client (in the app) ----------

pub struct Client {
    stream: Mutex<UnixStream>,
}

impl Client {
    pub fn send(&self, kind: u8, payload: &[u8]) -> bool {
        write_frame(&mut *self.stream.lock(), kind, payload).is_ok()
    }
}

/// Windows: no daemon yet, so never reached (every terminal is a session of the app, src/term/session.rs).
#[cfg(windows)]
pub fn connect() -> Option<(Arc<Client>, UnixStream)> {
    None
}

/// Connects to the daemon, starting it when it is not running. None when it cannot be reached.
#[cfg(unix)]
pub fn connect() -> Option<(Arc<Client>, UnixStream)> {
    // (the Android app: the socket of the server's daemon, as the server says)
    let path = crate::os::link::get()
        .and_then(|l| l.info().ok())
        .and_then(|i| i["daemonSocket"].as_str().map(PathBuf::from))
        .unwrap_or_else(socket_path);
    let attempt = || crate::os::net::unix_connect(&path).ok();
    // (the Android app: the server's daemon, through a bridge; never one started here, paired or not)
    if crate::os::link::get().is_some() || cfg!(target_os = "android") {
        let stream = attempt()?;
        let reader = stream.try_clone().ok()?;
        return Some((Arc::new(Client { stream: Mutex::new(stream) }), reader));
    }
    let stream = attempt().or_else(|| {
        // from an AppImage: the image file itself (its own mount), as the app's mount goes away when it closes
        let exe = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.nx_exists()).or_else(|| std::env::current_exe().ok())?;
        let mut cmd = crate::os::process::Command::new(exe);
        cmd.arg("--pty-daemon").stdin(crate::os::process::Stdio::null()).stdout(crate::os::process::Stdio::null()).stderr(crate::os::process::Stdio::null());
        // its own session: it lives on when the app (and the terminal that started it) goes
        unsafe {
            use crate::os::process::CommandExt;
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
        cmd.spawn().ok()?;
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if let Some(s) = attempt() {
                return Some(s);
            }
        }
        None
    })?;
    let reader = stream.try_clone().ok()?;
    Some((Arc::new(Client { stream: Mutex::new(stream) }), reader))
}
