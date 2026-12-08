//! The app's side of the terminal daemon (daemon.rs): one connection, a thread that hands each session its output,
//! and the sessions the daemon already held when the app started (agents that kept running).
use super::daemon::{self, Client};
use super::Session;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

struct Remote {
    client: Arc<Client>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
}

static REMOTE: OnceLock<Option<Remote>> = OnceLock::new();

fn remote() -> Option<&'static Remote> {
    REMOTE.get().and_then(|r| r.as_ref())
}

pub fn available() -> bool {
    remote().is_some()
}

/// Connects (starting the daemon when needed) and returns the sessions it holds: (id, meta, session).
pub fn init(cols: u16, rows: u16) -> Vec<(String, Value, Arc<Session>)> {
    let mut adopted = Vec::new();
    let r = (|| {
        let (client, mut reader) = daemon::connect()?;
        client.send(daemon::LIST, b"");
        // the answer to LIST. An agent that prints right now may get an OUTPUT frame in before it (the daemon adds this
        // client to its listeners first): taking that frame for an empty list showed every running agent as stopped,
        // and starting one again then killed the one that ran. What is skipped here comes again with the replay.
        let mut list: Vec<Value> = Vec::new();
        for _ in 0..100_000 {
            let (kind, payload) = daemon::read_frame(&mut reader).ok()?;
            if kind == daemon::SESSIONS {
                list = serde_json::from_slice(&payload).unwrap_or_default();
                break;
            }
        }
        let mut map = HashMap::new();
        for info in list {
            let id = info["id"].as_str().unwrap_or("").to_string();
            let meta = info["meta"].clone();
            let command = meta["command"].as_str().unwrap_or("").to_string();
            let started = meta["startedAt"].as_i64().unwrap_or(0);
            // at the size the program runs at (an older daemon does not tell: the default then)
            let size_of = |k: &str, default: u16, range: std::ops::RangeInclusive<u64>| info[k].as_u64().filter(|n| range.contains(n)).map(|n| n as u16).unwrap_or(default);
            let s = Session::remote(client.clone(), &id, command, size_of("cols", cols, 10..=500), size_of("rows", rows, 4..=300), started);
            if let Some(pid) = info["pid"].as_u64() {
                s.set_pid(pid as u32);
            }
            map.insert(id.clone(), s.clone());
            adopted.push((id.clone(), meta, s));
            client.send(daemon::ATTACH, id.as_bytes());
        }
        Some((Remote { client, sessions: Mutex::new(map) }, reader))
    })();
    let (r, reader) = match r {
        Some((r, reader)) => (Some(r), Some(reader)),
        None => (None, None),
    };
    // set before the thread starts: it asks for it at its first frame, and one that found nothing ended for good
    // (blank terminals, and the daemon blocked on a socket nobody read)
    let _ = REMOTE.set(r);
    if let Some(mut reader) = reader {
        let _ = std::thread::Builder::new()
            .name("pty-daemon-client".into())
            .spawn(move || {
                while let Ok((kind, payload)) = daemon::read_frame(&mut reader) {
                    let Some(r) = remote() else { break };
                    match kind {
                        daemon::OUTPUT | daemon::REPLAY => {
                            let (id, bytes) = daemon::split_id(&payload);
                            if let Some(s) = r.sessions.lock().get(&id).cloned() {
                                s.on_output(bytes, kind == daemon::REPLAY);
                            }
                        }
                        daemon::EXIT => {
                            let v: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                            if let Some(s) = v["id"].as_str().and_then(|id| r.sessions.lock().get(id).cloned()) {
                                s.on_exit(v["code"].as_i64().unwrap_or(-1) as i32);
                            }
                        }
                        daemon::SESSIONS => {
                            for info in serde_json::from_slice::<Vec<Value>>(&payload).unwrap_or_default() {
                                if let (Some(id), Some(pid)) = (info["id"].as_str(), info["pid"].as_u64()) {
                                    if let Some(s) = r.sessions.lock().get(id) {
                                        s.set_pid(pid as u32);
                                    }
                                }
                            }
                        }
                        daemon::ERROR => {
                            let v: Value = serde_json::from_slice(&payload).unwrap_or(Value::Null);
                            if let Some(s) = v["id"].as_str().and_then(|id| r.sessions.lock().get(id).cloned()) {
                                s.feed(format!("\r\n\x1b[31m[neximus] {}\x1b[0m\r\n", v["error"].as_str().unwrap_or("error")).as_bytes());
                                s.on_exit(-1);
                            }
                        }
                        _ => {}
                    }
                }
                // the daemon is gone (killed, crashed): its programs went with it. Say so in each terminal instead of
                // leaving them "running" with keys that go nowhere
                if let Some(r) = remote() {
                    let all: Vec<Arc<Session>> = r.sessions.lock().values().cloned().collect();
                    for s in all.into_iter().filter(|s| s.is_live()) {
                        s.feed(b"\r\n\x1b[31m[neximus] The terminal daemon stopped: this program ended with it. Restart Neximus to start agents again.\x1b[0m\r\n");
                        s.on_exit(-1);
                    }
                }
            });
    }
    adopted
}

/// Starts a program in the daemon under `id` (replacing a finished one).
pub fn spawn(id: &str, launch: &super::Launch, cols: u16, rows: u16, meta: Value) -> Result<Arc<Session>, String> {
    let r = remote().ok_or("The terminal daemon is not running.")?;
    let command = std::iter::once(launch.program.clone()).chain(launch.args.iter().cloned()).collect::<Vec<_>>().join(" ");
    let started = super::session::now_ms();
    let s = Session::remote(r.client.clone(), id, command, cols, rows, started);
    r.sessions.lock().insert(id.to_string(), s.clone());
    let mut meta = meta;
    meta["startedAt"] = json!(started);
    let payload = json!({
        "id": id, "program": launch.program, "args": launch.args, "cwd": launch.cwd,
        "env": launch.env.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
        "banner": launch.banner, "cols": cols, "rows": rows, "meta": meta,
    });
    if !r.client.send(daemon::SPAWN, payload.to_string().as_bytes()) {
        r.sessions.lock().remove(id);
        return Err("The terminal daemon is not reachable.".into());
    }
    Ok(s)
}

/// The sessions the daemon holds for this app, by id ("agent:…", "shell:…"): Background tasks lists them.
pub fn sessions() -> Vec<(String, Arc<Session>)> {
    let mut v: Vec<(String, Arc<Session>)> = remote().map(|r| r.sessions.lock().iter().map(|(k, s)| (k.clone(), s.clone())).collect()).unwrap_or_default();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// Ends every session the daemon holds for this app (Settings > "Keep agents running" off, at quit).
pub fn stop_all() {
    if let Some(r) = remote() {
        let sessions: Vec<Arc<Session>> = r.sessions.lock().values().cloned().collect();
        for s in sessions {
            s.stop();
        }
    }
}

/// Forgets a finished session in the daemon.
pub fn remove(id: &str) {
    if let Some(r) = remote() {
        r.sessions.lock().remove(id);
        r.client.send(daemon::REMOVE, id.as_bytes());
    }
}
