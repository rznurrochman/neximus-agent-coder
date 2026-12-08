//! The store of the Android app: a replica of the server's, so that the views read it as fast as on the desktop.
//!
//! - At the start (`pull_now`) the app loads the server's whole store into its own (src/store.rs `load_dump`).
//! - A change made in the app (Store::put / delete / set_setting) is written locally and `forward`ed to the server,
//!   in order, by one thread (retried while the server is away).
//! - The server pushes a stamp over the requests' socket when its store changed (src/server/os_api.rs); when it is
//!   not the one last loaded, the same thread pulls the store again (after the app's own changes went out).
//!
//! On the desktop and the server (no link) every function here does nothing.
use parking_lot::{Condvar, Mutex};
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::sync::OnceLock;
use std::time::Duration;

enum Job {
    Write(Value),
    Pull,
}

#[derive(Default)]
struct State {
    jobs: VecDeque<Job>,
    /// the stamp of the store last loaded
    stamp: String,
    running: bool,
}

fn state() -> &'static (Mutex<State>, Condvar) {
    static S: OnceLock<(Mutex<State>, Condvar)> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Loads the server's store into this one, now (the app's start, before the window: a few hundred ms).
pub fn pull_now() -> Result<(), String> {
    let Some(link) = super::link::get() else { return Ok(()) };
    let dump = link.request(json!({ "op": "store.dump" }))?;
    load(&dump)
}

fn load(dump: &Value) -> Result<(), String> {
    let store = crate::store::Store::open().map_err(|e| e.to_string())?;
    let empty = serde_json::Map::new();
    let settings = dump["settings"].as_object().unwrap_or(&empty);
    let items = dump["items"].as_array().cloned().unwrap_or_default();
    store.load_dump(settings, &items).map_err(|e| e.to_string())?;
    state().0.lock().stamp = dump["stamp"].as_str().unwrap_or("").to_string();
    Ok(())
}

/// A change made in the app: to the server (the Store calls it for every write).
pub fn forward(req: Value) {
    if super::link::get().is_none() {
        return;
    }
    enqueue(Job::Write(req));
}

/// The server's store changed (its push).
pub fn server_changed(stamp: &str) {
    if stamp.is_empty() || state().0.lock().stamp == stamp {
        return;
    }
    let mut st = state().0.lock();
    if !st.jobs.iter().any(|j| matches!(j, Job::Pull)) {
        st.jobs.push_back(Job::Pull);
    }
    drop(st);
    wake();
}

/// The requests' socket closed: a pull when it is back (the pushes come again on the new socket).
pub fn connection_lost() {
    if super::link::get().is_some() {
        server_changed("lost");
    }
}

fn enqueue(job: Job) {
    state().0.lock().jobs.push_back(job);
    wake();
}

/// Starts the worker when needed, or wakes it.
fn wake() {
    let (m, cv) = state();
    let mut st = m.lock();
    if !st.running {
        st.running = true;
        drop(st);
        let _ = std::thread::Builder::new().name("nx-replica".into()).spawn(work);
    } else {
        drop(st);
        cv.notify_one();
    }
}

/// The worker: one job at a time, in order; waits (without waking up) when there is none.
fn work() {
    let (m, cv) = state();
    let mut backoff = Duration::from_secs(1);
    loop {
        let job = {
            let mut st = m.lock();
            // nothing to do: sleep until a job comes (no wake-up meanwhile)
            while st.jobs.is_empty() {
                cv.wait(&mut st);
            }
            st.jobs.pop_front()
        };
        let Some(job) = job else { continue };
        let Some(link) = super::link::get() else {
            continue;
        };
        let r = match &job {
            Job::Write(req) => link.request(req.clone()).map(|_| ()),
            Job::Pull => link.request(json!({ "op": "store.dump" })).and_then(|d| load(&d)),
        };
        match r {
            Ok(()) => backoff = Duration::from_secs(1),
            Err(_) => {
                // the server is away: the job goes back first, and the worker waits a little longer each time
                m.lock().jobs.push_front(job);
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(Duration::from_secs(30));
            }
        }
    }
}
