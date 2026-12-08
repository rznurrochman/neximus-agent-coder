//! The Android app's answers of the server, kept a little: each request is a round trip (a few ms on the LAN, a few
//! hundred through a tunnel), and the menus' timers read the same files again and again on the UI thread (the meters'
//! /proc/stat, the sockets' folder, the indicator's processes, the accounts' logins of every card drawn again):
//! asked each time, an idle app waited for the server most of every second and Android called it not responding.
//!
//! What only reads (a file, a folder, a stat, a read-only call) is answered from here, as `crate::rt::context` says:
//! - what the user just did (an action, the `later`s it made) and every other thread: an answer of the last `FRESH`,
//!   otherwise the server is asked;
//! - a repeating timer: the answer kept, up to `KEEP_POLL` old, at once; one older than `FRESH` is asked again in the
//!   background for the next tick (a timer that polls sees the server one tick later, as if it polled a bit slower);
//! - anything else on the UI thread (a view drawn again because the store changed, a widget's callback): the same,
//!   up to `KEEP_OTHER` old.
//!
//! A write, a removal or a rename of a path forgets what was kept of it, of what is inside it and of its folder; any
//! change (a command or a call the user made too) makes every other answer old (not fresh, still good for a timer).
//! `mkdir -p` of a folder made a moment ago is not asked again.
use crate::rt::Ctx;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use super::link::Link;

/// An answer younger than this is used as it is.
const FRESH: Duration = Duration::from_millis(1500);
/// How old an answer a timer, or other code of the UI thread, may get (asked again in the background).
const KEEP_POLL: Duration = Duration::from_secs(600);
const KEEP_OTHER: Duration = Duration::from_secs(30);
/// How many answers are kept, and the biggest one.
const MAX_ENTRIES: usize = 2000;
const MAX_BYTES: usize = 1 << 20;
/// A folder made with `mkdir -p` is not made again for this long.
const MKDIR_KEEP: Duration = Duration::from_secs(300);

struct Entry {
    at: Instant,
    /// the request's path ("" for a call)
    path: String,
    answer: Result<Value, String>,
}

#[derive(Default)]
struct State {
    answers: HashMap<String, Entry>,
    /// asked again in the background now
    refreshing: HashSet<String>,
    /// folders made (`mkdir -p`) and when
    made: HashMap<String, Instant>,
    /// +1 at every change: an answer asked before a change is not kept after it
    generation: u64,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

/// The requests that only read.
fn reads(req: &Value) -> bool {
    match req["op"].as_str().unwrap_or("") {
        "fs.read" | "fs.stat" | "fs.list" | "fs.readlink" | "fs.canonical" => true,
        "call" => matches!(req["name"].as_str().unwrap_or(""), "fs.first_file" | "procs.children" | "procs.own" | "procs.raw" | "linux.local_fast" | "linux.local_procs" | "sync.listing"),
        _ => false,
    }
}

fn size(answer: &Result<Value, String>) -> usize {
    match answer {
        Ok(Value::String(s)) => s.len(),
        Ok(Value::Array(a)) => a.len() * 160,
        Ok(v) if v.is_object() => v.to_string().len(),
        _ => 16,
    }
}

fn keep(key: String, path: String, answer: &Result<Value, String>, generation: u64) {
    if size(answer) > MAX_BYTES {
        return;
    }
    let mut s = state().lock();
    if s.generation != generation {
        return;
    }
    if s.answers.len() >= MAX_ENTRIES && !s.answers.contains_key(&key) {
        // the oldest goes
        if let Some(old) = s.answers.iter().min_by_key(|(_, e)| e.at).map(|(k, _)| k.clone()) {
            s.answers.remove(&old);
        }
    }
    s.answers.insert(key, Entry { at: Instant::now(), path, answer: answer.clone() });
}

/// A folder's listing holds its entries' metadata: kept as their stats too (a menu that lists a folder then looks at
/// each entry asks nothing more). Symbolic links are left out (their stat follows them).
fn keep_listing(dir: &str, answer: &Result<Value, String>, generation: u64) {
    let Ok(Value::Array(entries)) = answer else { return };
    if entries.len() > 300 {
        return;
    }
    for e in entries {
        if e["link"].as_bool() == Some(true) || e["meta"].is_null() {
            continue;
        }
        let Some(name) = e["name"].as_str() else { continue };
        let path = format!("{}/{name}", dir.trim_end_matches('/'));
        for follow in [true, false] {
            // (the same request as crate::os::fs's stat, for the same key)
            let mut req = serde_json::json!({ "op": "fs.stat", "follow": follow });
            req["path"] = Value::String(path.clone());
            keep(req.to_string(), path.clone(), &Ok(e["meta"].clone()), generation);
        }
    }
}

/// Something may have changed on the server: no answer is fresh any more (what the user does next asks again), but a
/// timer still gets the one kept (and asks again in the background), so that it does not wait after every action.
fn age_all(s: &mut State) {
    let old = Instant::now().checked_sub(FRESH).unwrap_or_else(Instant::now);
    for e in s.answers.values_mut() {
        if e.at > old {
            e.at = old;
        }
    }
    s.generation += 1;
}

/// `path` changed (written, removed, renamed): what was kept of it, of what it holds and of its folder goes.
fn forget_path(s: &mut State, path: &str) {
    if path.is_empty() {
        return;
    }
    let parent = std::path::Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let inside = format!("{}/", path.trim_end_matches('/'));
    s.answers.retain(|_, e| !(e.path == path || e.path == parent || e.path.starts_with(&inside)));
    s.made.retain(|p, _| !(p == path || p.starts_with(&inside)));
}

/// Forgets every answer and the folders made (another server).
pub fn forget_all() {
    let mut s = state().lock();
    s.answers.clear();
    s.made.clear();
    s.generation += 1;
}

/// The background askers: a few threads, so that the answers of one tick come in about one round trip.
fn refresher() -> &'static mpsc::Sender<(String, String, Value, u64)> {
    static TX: OnceLock<mpsc::Sender<(String, String, Value, u64)>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<(String, String, Value, u64)>();
        let rx = Arc::new(std::sync::Mutex::new(rx));
        for i in 0..3 {
            let rx = rx.clone();
            let _ = std::thread::Builder::new().name(format!("nx-refresh{i}")).spawn(move || loop {
                let job = rx.lock().unwrap_or_else(|e| e.into_inner()).recv();
                let Ok((key, path, req, generation)) = job else { return };
                if let Some(link) = super::link::get() {
                    let list = req["op"] == "fs.list";
                    let answer = link.request_now(req);
                    if list {
                        keep_listing(&path, &answer, generation);
                    }
                    keep(key.clone(), path, &answer, generation);
                }
                state().lock().refreshing.remove(&key);
            });
        }
        tx
    })
}

/// One request through the kept answers (see the module).
pub fn request(link: &Link, req: Value) -> Result<Value, String> {
    let op = req["op"].as_str().unwrap_or("").to_string();
    let path = req["path"].as_str().unwrap_or("").to_string();
    let ctx = crate::rt::context();
    if op == "fs.mkdir" && req["all"].as_bool() == Some(true) && state().lock().made.get(&path).is_some_and(|t| t.elapsed() < MKDIR_KEEP) {
        return Ok(Value::Null);
    }
    if !reads(&req) {
        let to = req["to"].as_str().unwrap_or("").to_string();
        let mkdir_all = op == "fs.mkdir" && req["all"].as_bool() == Some(true);
        let r = link.request_now(req);
        let mut s = state().lock();
        match op.as_str() {
            "fs.write" | "fs.mkdir" | "fs.remove" | "fs.rename" | "fs.copy" | "fs.chmod" => {
                forget_path(&mut s, &path);
                forget_path(&mut s, &to);
                age_all(&mut s);
                if mkdir_all && r.is_ok() {
                    s.made.insert(path, Instant::now());
                }
            }
            "db.exec" | "db.batch" | "sqlfile.exec" | "sqlfile.run" => age_all(&mut s),
            // (a timer's commands look (git status, systemctl is-active); what the user runs may change files)
            "exec" | "call" if ctx == Ctx::User => age_all(&mut s),
            _ => {}
        }
        return r;
    }
    let key = req.to_string();
    let keep_for = match ctx {
        Ctx::User => FRESH,
        Ctx::Poll => KEEP_POLL,
        Ctx::Other => KEEP_OTHER,
    };
    let generation = {
        let mut s = state().lock();
        let generation = s.generation;
        if let Some(e) = s.answers.get(&key) {
            let age = e.at.elapsed();
            if age < FRESH {
                return e.answer.clone();
            }
            if age < keep_for {
                let answer = e.answer.clone();
                if s.refreshing.insert(key.clone()) {
                    drop(s);
                    if refresher().send((key.clone(), path, req, generation)).is_err() {
                        state().lock().refreshing.remove(&key);
                    }
                }
                return answer;
            }
        }
        generation
    };
    let list = op == "fs.list";
    let answer = link.request_now(req);
    if list {
        keep_listing(&path, &answer, generation);
    }
    keep(key, path, &answer, generation);
    answer
}
