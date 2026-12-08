//! The finished items of the last 24 hours: what left Running (with the state it ended in), and finished jobs seen
//! for the first time (they ended before anyone looked). Kept in memory and in `<data>/tasks-history.json`, so the
//! list survives a restart; "Clear finished" empties it.
use super::{Kind, State, Task};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::OnceLock;

/// How long an entry is kept.
pub const KEEP_MS: i64 = 24 * 3_600_000;
const MAX: usize = 400;

#[derive(Default)]
struct Store {
    loaded: bool,
    /// newest first
    entries: Vec<Task>,
    /// the active items of the last look, by id
    prev: HashMap<String, Task>,
    /// "id@finished" of what is recorded already
    recorded: HashSet<String>,
    dirty: bool,
    saved_at: i64,
}

fn store() -> &'static Mutex<Store> {
    static S: OnceLock<Mutex<Store>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Store::default()))
}

/// Tests point the file elsewhere.
fn file() -> PathBuf {
    if let Some(p) = std::env::var_os("NEXIMUS_TASKS_HISTORY") {
        return p.into();
    }
    crate::store::data_dir().join("tasks-history.json")
}

fn key_of(t: &Task) -> String {
    format!("{}@{}", t.id, t.finished_ms.unwrap_or(0))
}

fn load(s: &mut Store) {
    if s.loaded {
        return;
    }
    s.loaded = true;
    let Ok(text) = crate::os::fs::read_to_string(file()) else { return };
    let Ok(Value::Array(list)) = serde_json::from_str::<Value>(&text) else { return };
    let cut = super::now_ms() - KEEP_MS;
    s.entries = list.iter().map(Task::from_json).filter(|t| t.finished_ms.unwrap_or(0) >= cut && !t.id.is_empty()).collect();
    s.recorded = s.entries.iter().map(key_of).collect();
}

fn save(s: &mut Store, now: i64) {
    if !s.dirty || now - s.saved_at < 2000 {
        return;
    }
    let list: Vec<Value> = s.entries.iter().map(|t| t.to_json()).collect();
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = crate::os::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if crate::os::fs::write(&tmp, Value::Array(list).to_string()).is_ok() {
        let _ = crate::os::fs::rename(&tmp, &path);
    }
    s.dirty = false;
    s.saved_at = now;
}

fn prune(s: &mut Store, now: i64) {
    let before = s.entries.len();
    s.entries.retain(|t| t.finished_ms.unwrap_or(0) >= now - KEEP_MS);
    s.entries.truncate(MAX);
    if s.entries.len() != before {
        s.dirty = true;
    }
}

fn record(s: &mut Store, mut t: Task, now: i64) {
    if t.finished_ms.is_none() {
        t.finished_ms = Some(now);
    }
    // what is live only (CPU, children, the log) is not kept
    t.children.clear();
    t.cpu = None;
    t.rss = None;
    t.rate = None;
    t.eta_secs = None;
    let k = key_of(&t);
    if !s.recorded.insert(k) {
        return;
    }
    // a newer run of the same item replaces an entry that only said "it went away"
    s.entries.insert(0, t);
    s.dirty = true;
}

/// A helper process that ran less than a minute is not history (a probe, a short command).
fn worth_keeping(t: &Task, now: i64) -> bool {
    t.source != "proc" || t.started_ms.is_none_or(|s| now - s >= 60_000)
}

/// Compares the items with the last look: returns the items that ended since (to be told), and records them.
pub fn observe(tasks: &[Task], now: i64) -> Vec<Task> {
    let mut s = store().lock();
    load(&mut s);
    let mut ended = Vec::new();
    let mut active = HashMap::new();
    for t in tasks {
        if t.kind == Kind::Scheduled {
            continue;
        }
        if t.state.active() {
            active.insert(t.id.clone(), t.clone());
            continue;
        }
        let was_active = s.prev.contains_key(&t.id) && worth_keeping(t, now);
        if was_active {
            let mut e = t.clone();
            // a source that does not say when it ended: now
            if e.finished_ms.is_none() {
                e.finished_ms = Some(now);
            }
            record(&mut s, e.clone(), now);
            ended.push(e);
        } else if t.kind == Kind::Job && t.finished_ms.is_some_and(|f| f >= now - KEEP_MS) && !s.recorded.contains(&key_of(t)) {
            // finished before anyone looked: kept, not told
            record(&mut s, t.clone(), now);
        }
    }
    // gone while it ran (its registry dropped it): it ended, the state it ended in is not known
    let gone: Vec<Task> = s.prev.values().filter(|p| !active.contains_key(&p.id) && !tasks.iter().any(|t| t.id == p.id) && worth_keeping(p, now)).cloned().collect();
    for mut g in gone {
        g.state = if g.kind == Kind::Job { State::Done } else { State::Stopped };
        g.status = "Ended (no longer listed by its menu)".into();
        g.progress = None;
        g.finished_ms = Some(now);
        record(&mut s, g.clone(), now);
        // (only jobs that were seen ending are told: this one may have been cleared by hand)
        if g.kind != Kind::Job {
            ended.push(g);
        }
    }
    s.prev = active;
    prune(&mut s, now);
    save(&mut s, now);
    ended
}

/// Newest first.
pub fn list() -> Vec<Task> {
    let mut s = store().lock();
    load(&mut s);
    s.entries.clone()
}

pub fn find(id: &str) -> Option<Task> {
    let mut s = store().lock();
    load(&mut s);
    s.entries.iter().find(|t| t.id == id).cloned()
}

/// Failed items that ended after `since` (ms).
pub fn failed_since(since: i64) -> usize {
    let mut s = store().lock();
    load(&mut s);
    s.entries.iter().filter(|t| t.state == State::Failed && t.finished_ms.unwrap_or(0) > since).count()
}

pub fn clear() {
    let mut s = store().lock();
    load(&mut s);
    s.entries.clear();
    s.dirty = true;
    s.saved_at = 0;
    save(&mut s, super::now_ms());
}

#[cfg(test)]
pub(crate) static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn reset_for_test(path: &std::path::Path) {
    std::env::set_var("NEXIMUS_TASKS_HISTORY", path);
    *store().lock() = Store::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(id: &str, state: State, started: i64, finished: Option<i64>) -> Task {
        let mut t = Task::new(Kind::Job, "t", id, "Test", id);
        t.state = state;
        t.started_ms = Some(started);
        t.finished_ms = finished;
        t
    }

    #[test]
    fn records_what_ends_and_keeps_it_in_a_file() {
        let _l = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-tasks-hist-{}", std::process::id()));
        let _ = crate::os::fs::create_dir_all(&dir);
        let path = dir.join("h.json");
        let _ = crate::os::fs::remove_file(&path);
        reset_for_test(&path);
        let now = super::super::now_ms();
        // a job runs, then fails; another one was finished before the first look; a third one goes away
        assert!(observe(&[job("a", State::Running, now - 9000, None), job("old", State::Done, now - 60_000, Some(now - 30_000)), job("c", State::Running, now - 1000, None)], now).is_empty());
        let ended = observe(&[job("a", State::Failed, now - 9000, Some(now))], now + 10_000);
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].state, State::Failed);
        let l = list();
        assert_eq!(l.len(), 3, "{:?}", l.iter().map(|t| &t.id).collect::<Vec<_>>());
        assert!(l.iter().any(|t| t.id == "t:c" && t.state == State::Done));
        assert_eq!(failed_since(now - 1), 1);
        // the same end is not recorded twice
        observe(&[job("a", State::Failed, now - 9000, Some(now))], now + 20_000);
        assert_eq!(list().len(), 3);
        // the file brings it back after a restart
        {
            let mut s = store().lock();
            s.saved_at = 0;
            s.dirty = true;
            save(&mut s, now + 30_000);
        }
        reset_for_test(&path);
        assert_eq!(list().len(), 3);
        // older than a day: gone
        let mut s = store().lock();
        load(&mut s);
        prune(&mut s, now + KEEP_MS + 60_000);
        assert!(s.entries.is_empty());
        drop(s);
        clear();
        assert!(list().is_empty());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
