//! Build cleaner presets with a schedule (src/cleaner/schedule.rs: systemd --user timers running
//! `neximus --clean-job <id>`): when they run next, the last run (what it freed or found) and its report.
use super::super::{Kind, OpenTarget, RunResult, Source, State, Task};
use crate::cleaner::{presets, schedule};
use serde_json::Value;
use std::cell::RefCell;

pub struct Cleaner;

thread_local! {
    /// (when, the scheduled presets with their last run): read again every 10 s
    static C: RefCell<(i64, Vec<(presets::Preset, Option<Value>)>)> = const { RefCell::new((0, Vec::new())) };
}

impl Source for Cleaner {
    fn key(&self) -> &'static str {
        "cleaner"
    }
    fn list(&self, out: &mut Vec<Task>) {
        let now = super::super::now_ms();
        let list = C.with(|c| {
            let mut c = c.borrow_mut();
            if now - c.0 > 10_000 {
                c.1 = presets::list().into_iter().filter(|p| !p.schedule.trim().is_empty() && schedule::scheduled(&p.id)).map(|p| {
                    let last = presets::last_run(&p.id);
                    (p, last)
                }).collect();
                c.0 = now;
            }
            c.1.clone()
        });
        for (p, last) in list {
            let mut t = Task::new(Kind::Scheduled, "cleaner", &p.id, "Build cleaner", &p.name);
            t.state = State::Queued;
            t.schedule = p.schedule.clone();
            t.subtitle = format!("{} · {} · systemd --user timer {}", schedule::describe(&p.schedule), if p.schedule_delete { "deletes" } else { "preview only" }, schedule::unit_name(&p.id));
            t.target = p.roots.join(", ");
            if let Some(cron) = super::scheduled::calendar_to_cron(&p.schedule) {
                if let Ok(next) = crate::views::publish::kit::flow::next_cron_runs(&cron, 1, now / 1000) {
                    t.next_run_ms = next.first().map(|s| s * 1000);
                }
            }
            if let Some(r) = &last {
                t.last_runs = vec![RunResult { at: r["at"].as_i64().unwrap_or(0), ok: r["ok"].as_bool().unwrap_or(false), text: r["message"].as_str().unwrap_or("").to_string() }];
            }
            t.has_log = last.as_ref().and_then(|r| r["log"].as_str()).is_some_and(|l| std::path::Path::new(l).exists());
            t.open = OpenTarget::new("cleaner", "", "", "Build cleaner");
            out.push(t);
        }
    }
    fn log(&self, local: &str) -> Option<String> {
        let r = presets::last_run(local)?;
        std::fs::read_to_string(r["log"].as_str()?).ok()
    }
}
