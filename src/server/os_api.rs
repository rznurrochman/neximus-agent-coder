//! The server's side of the native Android app (docs/mobile-port.md): the app runs the desktop program on the phone and
//! asks this server for the machine. Paired devices only (a device token; not a browser session).
//!
//! - `/ws/os`: requests and answers as JSON text frames `{id, op, ...}` → `{id, ok}` / `{id, err}`, one at a time per
//!   request (each runs on a blocking thread, answers may come out of order): the store (a replica on the phone is
//!   filled and kept current from it), files, a command run to its end, `call` (a function of this same program).
//! - `/ws/os/tunnel?unix=PATH` or `?tcp=HOST:PORT`: a byte stream to a socket of this machine (the terminal daemon,
//!   docker.sock, a database, an SSH server this machine reaches), binary frames both ways.
//! - `/ws/os/spawn`: a process with its pipes: a first text frame `{program, args, cwd, env}`, then binary frames:
//!   to the server stdin (an empty frame closes it), from it `[1, …]` stdout and `[2, …]` stderr, and a last text
//!   frame `{exit}`.
use crate::os::posix::libc;
use super::Caller;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::Query;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Extension, Router};
use base64::Engine;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;

/// The version of these calls: the app says it needs this one (an older server answers 404 to /ws/os).
pub const OS_API: u32 = 1;

pub fn routes() -> Router {
    Router::new().route("/ws/os", get(os_ws)).route("/ws/os/tunnel", get(tunnel_ws)).route("/ws/os/spawn", get(spawn_ws))
}

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

/// Only an app paired with this server (its device token) reaches the machine this way.
fn paired(caller: &Option<Extension<Caller>>) -> bool {
    caller.as_ref().is_some_and(|c| c.0.device.is_some())
}

fn refused() -> Response {
    (StatusCode::FORBIDDEN, "Only the paired Neximus app uses this.").into_response()
}

// ---------- /ws/os: requests ----------

async fn os_ws(ws: WebSocketUpgrade, caller: Option<Extension<Caller>>) -> Response {
    if !paired(&caller) {
        return refused();
    }
    ws.max_message_size(64 << 20).on_upgrade(|socket| async move {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        // the store changed (by anyone): the phone is told, and pulls it when its replica is older. The check is
        // SQLite's data_version on a connection of its own, cheap; the phone itself never polls.
        let push = tx.clone();
        std::thread::Builder::new()
            .name("nx-os-push".into())
            .spawn(move || {
                let Ok(st) = crate::store::Store::open() else { return };
                let mut last = st.change_stamp().1;
                while !push.is_closed() {
                    std::thread::sleep(std::time::Duration::from_millis(1500));
                    let now = st.change_stamp().1;
                    if now != last {
                        last = now;
                        if push.send(json!({ "push": "store", "stamp": stamp() }).to_string()).is_err() {
                            break;
                        }
                    }
                }
            })
            .ok();
        let (mut sink, mut stream) = futures_split(socket);
        let writer = tokio::spawn(async move {
            while let Some(text) = rx.recv().await {
                if sink.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
        });
        while let Some(Ok(msg)) = stream.recv().await {
            let Message::Text(text) = msg else {
                if matches!(msg, Message::Close(_)) {
                    break;
                }
                continue;
            };
            let req: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let tx = tx.clone();
            tokio::task::spawn_blocking(move || {
                let id = req["id"].clone();
                let answer = match handle(&req) {
                    Ok(v) => json!({ "id": id, "ok": v }),
                    Err(e) => json!({ "id": id, "err": e }),
                };
                let _ = tx.send(answer.to_string());
            });
        }
        drop(tx);
        let _ = writer.await;
    })
}

/// axum's socket as a sender and a receiver that can be used from two tasks.
fn futures_split(socket: WebSocket) -> (Sink, Stream) {
    let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<Message>();
    let (in_tx, in_rx) = tokio::sync::mpsc::unbounded_channel::<Result<Message, axum::Error>>();
    tokio::spawn(async move {
        let mut socket = socket;
        loop {
            tokio::select! {
                out = out_rx.recv() => match out {
                    Some(m) => if socket.send(m).await.is_err() { break },
                    None => break,
                },
                inc = socket.recv() => match inc {
                    Some(m) => if in_tx.send(m).is_err() { break },
                    None => break,
                },
            }
        }
    });
    (Sink(out_tx), Stream(in_rx))
}

struct Sink(tokio::sync::mpsc::UnboundedSender<Message>);
impl Sink {
    async fn send(&mut self, m: Message) -> Result<(), ()> {
        self.0.send(m).map_err(|_| ())
    }
}
struct Stream(tokio::sync::mpsc::UnboundedReceiver<Result<Message, axum::Error>>);
impl Stream {
    async fn recv(&mut self) -> Option<Result<Message, axum::Error>> {
        self.0.recv().await
    }
}

fn s<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn path_of(req: &Value) -> Result<&Path, String> {
    let p = s(req, "path");
    if !p.starts_with('/') {
        return Err(format!("not an absolute path: {p:?}"));
    }
    Ok(Path::new(p))
}

fn io(e: std::io::Error) -> String {
    e.to_string()
}

/// One request (on a blocking thread).
pub fn handle(req: &Value) -> Result<Value, String> {
    match s(req, "op") {
        "info" => Ok(info()),
        // ---- the store: the phone keeps a replica ----
        "store.stamp" => Ok(json!(stamp())),
        "store.dump" => dump(),
        "store.put" => {
            store()?.put(s(req, "collection"), s(req, "id"), &req["data"]);
            Ok(Value::Null)
        }
        "store.delete" => {
            store()?.delete(s(req, "collection"), s(req, "id"));
            Ok(Value::Null)
        }
        "store.set" => {
            store()?.set_setting(s(req, "key"), &req["value"]);
            Ok(Value::Null)
        }
        // ---- files ----
        "fs.read" => {
            let p = path_of(req)?;
            let limit = req["limit"].as_u64().unwrap_or(64 << 20);
            let mut f = std::fs::File::open(p).map_err(io)?;
            let mut buf = Vec::new();
            Read::by_ref(&mut f).take(limit).read_to_end(&mut buf).map_err(io)?;
            Ok(json!(b64().encode(buf)))
        }
        "fs.write" => {
            let p = path_of(req)?;
            let data = b64().decode(s(req, "data")).map_err(|e| e.to_string())?;
            if req["append"].as_bool() == Some(true) {
                std::fs::OpenOptions::new().create(true).append(true).open(p).and_then(|mut f| f.write_all(&data)).map_err(io)?;
            } else {
                std::fs::write(p, data).map_err(io)?;
            }
            Ok(Value::Null)
        }
        "fs.stat" => {
            let p = path_of(req)?;
            let m = if req["follow"].as_bool() == Some(false) { std::fs::symlink_metadata(p) } else { std::fs::metadata(p) };
            Ok(m.map(|m| stat_json(&m)).unwrap_or(Value::Null))
        }
        "fs.list" => {
            let p = path_of(req)?;
            let mut out = Vec::new();
            for e in std::fs::read_dir(p).map_err(io)?.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                let meta = e.metadata().ok().map(|m| stat_json(&m)).unwrap_or(Value::Null);
                let link = e.file_type().map(|t| t.is_symlink()).unwrap_or(false);
                out.push(json!({ "name": name, "meta": meta, "link": link }));
            }
            Ok(Value::Array(out))
        }
        "fs.mkdir" => {
            let p = path_of(req)?;
            if req["all"].as_bool() == Some(false) { std::fs::create_dir(p) } else { std::fs::create_dir_all(p) }.map_err(io)?;
            Ok(Value::Null)
        }
        "fs.remove" => {
            let p = path_of(req)?;
            let m = std::fs::symlink_metadata(p).map_err(io)?;
            if m.is_dir() {
                if req["all"].as_bool() == Some(true) { std::fs::remove_dir_all(p) } else { std::fs::remove_dir(p) }.map_err(io)?;
            } else {
                std::fs::remove_file(p).map_err(io)?;
            }
            Ok(Value::Null)
        }
        "fs.rename" => {
            let from = path_of(req)?;
            let to = s(req, "to");
            std::fs::rename(from, to).map_err(io)?;
            Ok(Value::Null)
        }
        "fs.copy" => {
            let from = path_of(req)?;
            Ok(json!(std::fs::copy(from, s(req, "to")).map_err(io)?))
        }
        "fs.chmod" => {
            use crate::os::posix::fs::PermissionsExt;
            let p = path_of(req)?;
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(req["mode"].as_u64().unwrap_or(0o644) as u32)).map_err(io)?;
            Ok(Value::Null)
        }
        "fs.canonical" => Ok(json!(std::fs::canonicalize(path_of(req)?).map_err(io)?.to_string_lossy())),
        "fs.readlink" => Ok(json!(std::fs::read_link(path_of(req)?).map_err(io)?.to_string_lossy())),
        // ---- a command run to its end ----
        "exec" => exec(req),
        "call" => crate::os::calls::run(s(req, "name"), &req["args"]),
        "db.exec" | "db.batch" | "db.query" => crate::os::db::serve(s(req, "op"), req),
        op if op.starts_with("sqlfile.") => crate::views::sql::sqlcore::drv_remote::serve(op, req),
        other => Err(format!("unknown request: {other}")),
    }
}

fn store() -> Result<crate::store::Store, String> {
    crate::store::Store::open().map_err(|e| format!("the data of this server: {e}"))
}

/// A value that changes with every write to the store, by any process: a hash of all its rows (the phone asks it
/// every few seconds and pulls a new dump when it moved). SQLite's data_version only counts changes seen by one
/// connection, so a fresh connection per request cannot use it.
pub fn stamp() -> String {
    let Ok(st) = store() else { return String::new() };
    let (settings, items) = st.dump();
    let mut h = crate::os::Fnv::default();
    h.write(serde_json::to_string(&settings).unwrap_or_default().as_bytes());
    h.write(serde_json::to_string(&items).unwrap_or_default().as_bytes());
    format!("{:016x}", h.finish())
}

/// Everything of the store: settings and every collection's documents in their order.
fn dump() -> Result<Value, String> {
    let st = store()?;
    let (settings, items) = st.dump();
    let mut h = crate::os::Fnv::default();
    h.write(serde_json::to_string(&settings).unwrap_or_default().as_bytes());
    h.write(serde_json::to_string(&items).unwrap_or_default().as_bytes());
    Ok(json!({ "stamp": format!("{:016x}", h.finish()), "settings": settings, "items": items }))
}

fn stat_json(m: &std::fs::Metadata) -> Value {
    use crate::os::posix::fs::MetadataExt;
    let secs = |t: std::io::Result<std::time::SystemTime>| t.ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64());
    json!({
        "dir": m.is_dir(), "file": m.is_file(), "link": m.file_type().is_symlink(), "len": m.len(), "mode": m.mode(),
        "uid": m.uid(), "gid": m.gid(), "mtime": secs(m.modified()), "atime": secs(m.accessed()), "ctime": m.ctime(),
        "ino": m.ino(), "dev": m.dev(), "nlink": m.nlink(),
    })
}

/// What the phone needs to know about this machine.
fn info() -> Value {
    json!({
        "api": OS_API,
        "version": env!("CARGO_PKG_VERSION"),
        "home": crate::store::home().to_string_lossy(),
        "dataDir": crate::store::data_dir().to_string_lossy(),
        // the program on this machine (the AppImage when it is one): agents' nx-vault, hooks, timers name it
        "exe": std::env::var("APPIMAGE").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()),
        "daemonSocket": crate::term::daemon::socket_path().to_string_lossy(),
        "user": std::env::var("USER").unwrap_or_default(),
        "uid": unsafe { libc::getuid() },
        "gid": unsafe { libc::getgid() },
        "hostname": std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default().trim(),
        "env": {
            "PATH": std::env::var("PATH").unwrap_or_default(),
            "DOCKER_HOST": std::env::var("DOCKER_HOST").unwrap_or_default(),
            "CONTAINER_HOST": std::env::var("CONTAINER_HOST").unwrap_or_default(),
            "KUBECONFIG": std::env::var("KUBECONFIG").unwrap_or_default(),
            "XDG_RUNTIME_DIR": std::env::var("XDG_RUNTIME_DIR").unwrap_or_default(),
            "LANG": std::env::var("LANG").unwrap_or_default(),
            "SHELL": std::env::var("SHELL").unwrap_or_default(),
            // the folders this server keeps its data in (the accounts' profiles, the XDG ones when they are set)
            "NEXIMUS_ACCOUNTS_DIR": crate::views::settings::local::env::profile_root().to_string_lossy(),
            "XDG_CONFIG_HOME": std::env::var("XDG_CONFIG_HOME").unwrap_or_default(),
            "XDG_DATA_HOME": std::env::var("XDG_DATA_HOME").unwrap_or_default(),
            "XDG_CACHE_HOME": std::env::var("XDG_CACHE_HOME").unwrap_or_default(),
            "XDG_STATE_HOME": std::env::var("XDG_STATE_HOME").unwrap_or_default(),
        },
    })
}

fn command_of(req: &Value) -> Result<std::process::Command, String> {
    let program = s(req, "program");
    if program.is_empty() {
        return Err("no program".into());
    }
    let mut cmd = std::process::Command::new(program);
    if let Some(args) = req["args"].as_array() {
        cmd.args(args.iter().map(|a| a.as_str().unwrap_or("")));
    }
    if !s(req, "cwd").is_empty() {
        cmd.current_dir(s(req, "cwd"));
    }
    if req["clearEnv"].as_bool() == Some(true) {
        cmd.env_clear();
    }
    if let Some(env) = req["env"].as_object() {
        for (k, v) in env {
            match v.as_str() {
                Some(v) => cmd.env(k, v),
                None => cmd.env_remove(k),
            };
        }
    }
    Ok(cmd)
}

fn exec(req: &Value) -> Result<Value, String> {
    use std::process::Stdio;
    let mut cmd = command_of(req)?;
    let input = b64().decode(s(req, "stdin")).unwrap_or_default();
    cmd.stdin(if input.is_empty() { Stdio::null() } else { Stdio::piped() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("{}: {e}", s(req, "program")))?;
    if let Some(mut stdin) = child.stdin.take() {
        std::thread::spawn(move || {
            let _ = stdin.write_all(&input);
        });
    }
    let out = child.wait_with_output().map_err(io)?;
    use crate::os::posix::process::ExitStatusExt;
    Ok(json!({
        "code": out.status.code(), "signal": out.status.signal(),
        "stdout": b64().encode(&out.stdout), "stderr": b64().encode(&out.stderr),
    }))
}

// ---------- /ws/os/tunnel: a socket of this machine ----------

async fn tunnel_ws(ws: WebSocketUpgrade, Query(q): Query<HashMap<String, String>>, caller: Option<Extension<Caller>>) -> Response {
    if !paired(&caller) {
        return refused();
    }
    ws.on_upgrade(move |socket| async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut rd, mut wr): (Box<dyn tokio::io::AsyncRead + Send + Unpin>, Box<dyn tokio::io::AsyncWrite + Send + Unpin>) = if let Some(path) = q.get("unix") {
            #[cfg(unix)]
            match tokio::net::UnixStream::connect(path).await {
                Ok(s) => {
                    let (r, w) = s.into_split();
                    (Box::new(r), Box::new(w))
                }
                Err(_) => return,
            }
            // (Windows: tokio has no unix sockets; the phone's tunnels to the PC's sockets come with the terminal
            // daemon of Windows, docs/windows.md)
            #[cfg(windows)]
            {
                let _ = path;
                return;
            }
        } else if let Some(addr) = q.get("tcp") {
            match tokio::net::TcpStream::connect(addr).await {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    let (r, w) = s.into_split();
                    (Box::new(r), Box::new(w))
                }
                Err(_) => return,
            }
        } else {
            return;
        };
        let (mut sink, mut stream) = futures_split(socket);
        let up = tokio::spawn(async move {
            let mut buf = vec![0u8; 64 * 1024];
            loop {
                match rd.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if sink.send(Message::Binary(buf[..n].to_vec().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let _ = sink.send(Message::Close(None)).await;
        });
        while let Some(Ok(msg)) = stream.recv().await {
            match msg {
                Message::Binary(b) => {
                    if wr.write_all(&b).await.is_err() {
                        break;
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = wr.shutdown().await;
        up.abort();
    })
}

// ---------- /ws/os/spawn: a process with its pipes ----------

async fn spawn_ws(ws: WebSocketUpgrade, caller: Option<Extension<Caller>>) -> Response {
    if !paired(&caller) {
        return refused();
    }
    ws.on_upgrade(|socket| async move {
        let (mut sink, mut stream) = futures_split(socket);
        let Some(Ok(Message::Text(first))) = stream.recv().await else { return };
        let req: Value = serde_json::from_str(&first).unwrap_or(Value::Null);
        let mut cmd = match command_of(&req) {
            Ok(c) => tokio::process::Command::from(c),
            Err(e) => {
                let _ = sink.send(Message::Text(json!({ "error": e }).to_string().into())).await;
                return;
            }
        };
        cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).kill_on_drop(true);
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                let _ = sink.send(Message::Text(json!({ "error": format!("{}: {e}", s(&req, "program")) }).to_string().into())).await;
                return;
            }
        };
        let _ = sink.send(Message::Text(json!({ "pid": child.id() }).to_string().into())).await;
        let (out_tx, mut out_rx) = tokio::sync::mpsc::unbounded_channel::<(u8, Vec<u8>)>();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for (tag, pipe) in [(1u8, child.stdout.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>)), (2u8, child.stderr.take().map(|p| Box::new(p) as Box<dyn tokio::io::AsyncRead + Send + Unpin>))] {
            if let Some(mut pipe) = pipe {
                let tx = out_tx.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 32 * 1024];
                    while let Ok(n) = pipe.read(&mut buf).await {
                        if n == 0 || tx.send((tag, buf[..n].to_vec())).is_err() {
                            break;
                        }
                    }
                });
            }
        }
        drop(out_tx);
        let mut stdin = child.stdin.take();
        let mut pipes_open = true;
        loop {
            tokio::select! {
                out = out_rx.recv(), if pipes_open => match out {
                    Some((tag, data)) => {
                        let mut frame = Vec::with_capacity(data.len() + 1);
                        frame.push(tag);
                        frame.extend(data);
                        if sink.send(Message::Binary(frame.into())).await.is_err() { break }
                    }
                    None => pipes_open = false,
                },
                msg = stream.recv() => match msg {
                    Some(Ok(Message::Binary(b))) => {
                        if b.is_empty() {
                            stdin = None;
                        } else if let Some(i) = stdin.as_mut() {
                            if i.write_all(&b).await.is_err() { stdin = None; }
                        }
                    }
                    Some(Ok(Message::Text(t))) if t.contains("\"kill\"") => { let _ = child.start_kill(); }
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => { let _ = child.start_kill(); break }
                    _ => {}
                },
                status = child.wait(), if !pipes_open => {
                    use crate::os::posix::process::ExitStatusExt;
                    let st = status.ok();
                    let _ = sink.send(Message::Text(json!({ "exit": st.and_then(|s| s.code()), "signal": st.and_then(|s| s.signal()) }).to_string().into())).await;
                    break;
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_and_commands() {
        let dir = std::env::temp_dir().join(format!("nx-os-api-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = dir.to_string_lossy().to_string();
        handle(&json!({ "op": "fs.mkdir", "path": format!("{d}/a/b") })).unwrap();
        handle(&json!({ "op": "fs.write", "path": format!("{d}/a/f.txt"), "data": b64().encode("hello") })).unwrap();
        handle(&json!({ "op": "fs.write", "path": format!("{d}/a/f.txt"), "data": b64().encode(" you"), "append": true })).unwrap();
        let r = handle(&json!({ "op": "fs.read", "path": format!("{d}/a/f.txt") })).unwrap();
        assert_eq!(b64().decode(r.as_str().unwrap()).unwrap(), b"hello you");
        let list = handle(&json!({ "op": "fs.list", "path": format!("{d}/a") })).unwrap();
        let mut names: Vec<&str> = list.as_array().unwrap().iter().map(|e| e["name"].as_str().unwrap()).collect();
        names.sort();
        assert_eq!(names, ["b", "f.txt"]);
        let st = handle(&json!({ "op": "fs.stat", "path": format!("{d}/a/f.txt") })).unwrap();
        assert_eq!((st["len"].as_u64(), st["file"].as_bool()), (Some(9), Some(true)));
        assert_eq!(handle(&json!({ "op": "fs.stat", "path": format!("{d}/none") })).unwrap(), Value::Null);
        handle(&json!({ "op": "fs.rename", "path": format!("{d}/a/f.txt"), "to": format!("{d}/a/g.txt") })).unwrap();
        handle(&json!({ "op": "fs.remove", "path": format!("{d}/a"), "all": true })).unwrap();
        assert!(!dir.join("a").exists());
        assert!(handle(&json!({ "op": "fs.read", "path": "relative" })).is_err());
        let out = handle(&json!({ "op": "exec", "program": "sh", "args": ["-c", "cat; echo err >&2; exit 3"], "stdin": b64().encode("in") })).unwrap();
        assert_eq!((out["code"].as_i64(), b64().decode(out["stdout"].as_str().unwrap()).unwrap()), (Some(3), b"in".to_vec()));
        assert_eq!(b64().decode(out["stderr"].as_str().unwrap()).unwrap(), b"err\n");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
