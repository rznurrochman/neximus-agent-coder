//! Work that has no registry of its own (an SQL transfer, a Neximus backup) shows in Background tasks through a
//! handle: `track(...)` lists it as running until the handle is finished or dropped. The work updates its progress
//! and log through the handle and looks at `cancelled()` between its steps; Cancel in the menu only asks.
use super::{Kind, OpenTarget, State, Task};
use parking_lot::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

const KEEP_FINISHED: usize = 30;
const LOG_MAX: usize = 200 * 1024;

struct Item {
    task: Mutex<Task>,
    log: Mutex<String>,
    cancel: AtomicBool,
    cancellable: bool,
}

fn items() -> &'static Mutex<Vec<Arc<Item>>> {
    static I: OnceLock<Mutex<Vec<Arc<Item>>>> = OnceLock::new();
    I.get_or_init(|| Mutex::new(Vec::new()))
}

/// A tracked piece of work. Finished (as done) when dropped without `finish`.
pub struct Tracked(Arc<Item>);

/// Lists a piece of work: `source_label` says what it is ("SQL transfer"), `title` what it works on, `target` where.
/// `cancellable`: the work looks at `cancelled()`.
pub fn track(source_label: &str, title: &str, target: &str, open: Option<OpenTarget>, cancellable: bool) -> Tracked {
    let mut t = Task::new(Kind::Job, "adhoc", &crate::agents::uuid(), source_label, title);
    t.target = target.to_string();
    t.started_ms = Some(super::now_ms());
    t.open = open;
    t.can_cancel = cancellable;
    t.has_log = true;
    let item = Arc::new(Item { task: Mutex::new(t), log: Mutex::new(String::new()), cancel: AtomicBool::new(false), cancellable });
    let mut all = items().lock();
    all.push(item.clone());
    let finished: Vec<usize> = all.iter().enumerate().filter(|(_, i)| !i.task.lock().state.active()).map(|(n, _)| n).collect();
    if finished.len() > KEEP_FINISHED {
        let drop = finished.len() - KEEP_FINISHED;
        let mut n = 0;
        all.retain(|i| {
            if n < drop && !i.task.lock().state.active() {
                n += 1;
                return false;
            }
            true
        });
    }
    Tracked(item)
}

impl Tracked {
    pub fn progress(&self, p: Option<f32>) {
        self.0.task.lock().progress = p.map(|p| p.clamp(0.0, 1.0));
    }
    /// What it does now, and how fast (`unit`: "B" or "rows").
    pub fn status(&self, text: &str, rate: Option<f64>, unit: &'static str) {
        let mut t = self.0.task.lock();
        t.status = text.to_string();
        t.rate = rate;
        t.rate_unit = unit;
    }
    /// (for work that moves bytes: the speed and the time left are worked out from them)
    #[allow(dead_code)]
    pub fn bytes(&self, done: u64, total: Option<u64>) {
        let mut t = self.0.task.lock();
        t.done_bytes = Some(done);
        t.total_bytes = total;
    }
    pub fn log(&self, text: &str) {
        let mut l = self.0.log.lock();
        l.push_str(text);
        if !text.ends_with('\n') {
            l.push('\n');
        }
        if l.len() > LOG_MAX {
            *l = super::tail(&l, LOG_MAX / 2);
        }
    }
    pub fn cancelled(&self) -> bool {
        self.0.cancel.load(Ordering::Relaxed)
    }
    /// Ends it: Err is a failure (a cancelled one ends as cancelled).
    pub fn finish(self, result: Result<(), String>) {
        end(&self.0, result);
    }
}

fn end(item: &Item, result: Result<(), String>) {
    let mut t = item.task.lock();
    if !t.state.active() {
        return;
    }
    t.finished_ms = Some(super::now_ms());
    t.can_cancel = false;
    t.rate = None;
    match result {
        Ok(()) => {
            t.state = State::Done;
            t.progress = Some(1.0);
        }
        Err(_) if item.cancel.load(Ordering::Relaxed) => t.state = State::Cancelled,
        Err(e) => {
            t.state = State::Failed;
            t.error = Some(e);
        }
    }
}

impl Drop for Tracked {
    fn drop(&mut self) {
        end(&self.0, Ok(()));
    }
}

pub struct Adhoc;

impl super::Source for Adhoc {
    fn key(&self) -> &'static str {
        "adhoc"
    }
    fn list(&self, out: &mut Vec<Task>) {
        for i in items().lock().iter() {
            out.push(i.task.lock().clone());
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        let id = format!("adhoc:{local}");
        let all = items().lock();
        let item = all.iter().find(|i| i.task.lock().id == id).ok_or("This item is gone.")?;
        if !item.cancellable {
            return Err("This work cannot be stopped halfway.".into());
        }
        item.cancel.store(true, Ordering::Relaxed);
        item.task.lock().status = "Cancelling…".into();
        Ok(())
    }
    fn log(&self, local: &str) -> Option<String> {
        let id = format!("adhoc:{local}");
        items().lock().iter().find(|i| i.task.lock().id == id).map(|i| i.log.lock().clone())
    }
    fn clear_finished(&self) {
        items().lock().retain(|i| i.task.lock().state.active());
    }
}

#[cfg(test)]
mod tests {
    use super::super::Source;
    use super::*;

    #[test]
    fn tracked_work_is_listed_until_it_ends() {
        let t = track("Test work", "copy x", "here", None, true);
        let id = t.0.task.lock().id.clone();
        let local = id.trim_start_matches("adhoc:").to_string();
        t.progress(Some(0.5));
        t.log("step 1");
        let find = || {
            let mut v = Vec::new();
            Adhoc.list(&mut v);
            v.into_iter().find(|x| x.id == id).unwrap()
        };
        assert_eq!(find().state, State::Running);
        assert_eq!(find().progress, Some(0.5));
        Adhoc.cancel(&local).unwrap();
        assert!(t.cancelled());
        t.finish(Err("stopped".into()));
        assert_eq!(find().state, State::Cancelled);
        assert_eq!(Adhoc.log(&local).unwrap(), "step 1\n");
        let u = track("Test work", "other", "", None, false);
        let uid = u.0.task.lock().id.clone();
        assert!(Adhoc.cancel(uid.trim_start_matches("adhoc:")).is_err());
        drop(u);
        let mut v = Vec::new();
        Adhoc.list(&mut v);
        assert_eq!(v.iter().find(|x| x.id == uid).unwrap().state, State::Done);
    }
}
