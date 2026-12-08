//! Continuous SQL syncs (sql/sync/continuous.rs): the background job of each saved continuous sync task, as a
//! service of Neximus - running (between runs too) or stopped, its last run, the rows copied, the failed runs.
//! Stop stops the job; Retry starts it again; the log is the task's log file (one section per run).
use super::super::{Kind, OpenTarget, RunResult, Source, State, Task};
use crate::views::sql::sqlcore::sync::continuous;
use std::cell::RefCell;

pub struct SqlSync;

thread_local! {
    /// (when, the saved continuous tasks): read again every 5 s
    static C: RefCell<(i64, Vec<continuous::BgInfo>)> = const { RefCell::new((0, Vec::new())) };
}

impl Source for SqlSync {
    fn key(&self) -> &'static str {
        "sqlsync"
    }
    fn list(&self, out: &mut Vec<Task>) {
        // the jobs that were on when the app last closed come back (once)
        continuous::resume();
        let now = super::super::now_ms();
        let saved = C.with(|c| {
            let mut c = c.borrow_mut();
            if now - c.0 > 5_000 {
                c.1 = continuous::saved();
                c.0 = now;
            }
            c.1.clone()
        });
        // the jobs themselves as they are now (a task saved since: listed once it runs)
        let mut list = continuous::merge(saved);
        for j in continuous::live() {
            if j.running && !list.iter().any(|i| i.task_id == j.task_id) {
                list.push(j);
            }
        }
        for i in list {
            let mut t = Task::new(Kind::Service, "sqlsync", &i.task_id, "Continuous SQL sync", &i.name);
            t.target = i.label.clone();
            t.subtitle = format!("every {} min · {}", i.interval_min, i.label);
            t.state = if i.running { State::Running } else { State::Stopped };
            t.status = i.status();
            t.started_ms = i.started_at.filter(|_| i.running);
            t.next_run_ms = i.next_at;
            t.error = i.last_error.clone().filter(|_| !i.last_ok && i.last_at.is_some());
            t.can_cancel = i.running;
            t.can_retry = !i.running;
            t.has_log = true;
            if let Some(at) = i.last_at {
                t.last_runs = vec![RunResult { at, ok: i.last_ok, text: if i.last_ok { format!("{} rows", i.last_rows) } else { i.last_error.clone().unwrap_or_default() } }];
            }
            t.open = OpenTarget::new("sql", "", "sql", "SQL › Sync");
            out.push(t);
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        continuous::stop(local);
        C.with(|c| c.borrow_mut().0 = 0);
        Ok(())
    }
    fn retry(&self, local: &str) -> Result<(), String> {
        let r = continuous::start(local).map_err(|e| e.message);
        C.with(|c| c.borrow_mut().0 = 0);
        r
    }
    fn log(&self, local: &str) -> Option<String> {
        Some(continuous::log_tail(local))
    }
}
