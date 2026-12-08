//! What Neximus itself runs on a schedule: Publish flows with a Schedule trigger (publish/manager.rs ticks them) and
//! SQL tasks with a systemd --user timer (sql/tasks.rs). Not the system's crontab: that is the Cron Jobs menu.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::{Kind, OpenTarget, RunResult, Source, State, Task};
use super::jobs::flows_cached;
use serde_json::Value;

pub struct Flows;

fn truthy(v: &Value) -> bool {
    crate::views::publish::kit::flow::truthy(v)
}

impl Source for Flows {
    fn key(&self) -> &'static str {
        "flowsched"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::views::publish::kit::{flow, manager, nodes};
        let default = nodes::node_type("trigger.schedule").and_then(|t| t.fields.first()).map(|f| f.default_text()).unwrap_or_default();
        let now = super::super::now_ms();
        for f in flows_cached() {
            let fid = f["id"].as_str().unwrap_or("").to_string();
            let active = truthy(&f["active"]);
            let schedules: Vec<Value> = f["nodes"].as_array().cloned().unwrap_or_default().into_iter().filter(|n| n["type"] == "trigger.schedule" && !truthy(&n["disabled"])).collect();
            if schedules.is_empty() {
                continue;
            }
            let live = manager::live_of(&fid);
            let runs: Vec<Value> = manager::runs(&fid).into_iter().filter(|r| r["state"] != "running").take(5).collect();
            for n in schedules {
                let expr = n["config"]["cron"].as_str().filter(|s| !s.trim().is_empty()).map(String::from).unwrap_or_else(|| default.clone());
                let mut t = Task::new(Kind::Scheduled, "flowsched", &format!("{fid}.{}", n["id"].as_str().unwrap_or("")), "Publish flow", f["name"].as_str().unwrap_or("Flow"));
                t.subtitle = n["name"].as_str().unwrap_or("Schedule").to_string();
                t.schedule = expr.clone();
                t.state = if live.is_some() {
                    State::Running
                } else if active {
                    State::Queued
                } else {
                    State::Stopped
                };
                t.status = if active { String::new() } else { "The flow is off: its schedule does not fire".into() };
                if active {
                    match flow::next_cron_runs(&expr, 1, now / 1000) {
                        Ok(next) => t.next_run_ms = next.first().map(|s| s * 1000),
                        Err(e) => t.error = Some(format!("The schedule is not valid: {e}")),
                    }
                }
                t.last_runs = runs
                    .iter()
                    .map(|r| RunResult { at: r["startedAt"].as_i64().unwrap_or(0), ok: r["state"] == "success", text: r["error"].as_str().map(String::from).unwrap_or_else(|| format!("{} ({} trigger)", r["state"].as_str().unwrap_or(""), r["trigger"]["type"].as_str().unwrap_or(""))) })
                    .collect();
                t.started_ms = live.as_ref().and_then(|l| l.snapshot()["startedAt"].as_i64());
                t.can_cancel = live.is_some();
                t.stop_label = "Cancel run";
                t.has_log = !runs.is_empty() || live.is_some();
                t.open = OpenTarget::new("publish", &format!("publish.open:{fid}"), "publish", "Publish");
                out.push(t);
            }
        }
    }
    fn cancel(&self, local: &str) -> Result<(), String> {
        let (fid, _) = local.split_once('.').ok_or("This flow is gone.")?;
        crate::views::publish::kit::manager::cancel(fid);
        Ok(())
    }
    fn log(&self, local: &str) -> Option<String> {
        let (fid, _) = local.split_once('.')?;
        let runs = crate::views::publish::kit::manager::runs(fid);
        let run = runs.first()?;
        super::jobs::FlowRuns.log(&format!("{fid}.{}", run["id"].as_str().unwrap_or("")))
    }
}

pub struct SqlTasks;

/// A systemd OnCalendar of the SQL task presets as a cron expression (the next run is worked out the same way as
/// for the flows); None for an expression written by hand.
pub fn calendar_to_cron(expr: &str) -> Option<String> {
    let e = expr.trim();
    if e == "hourly" {
        return Some("0 * * * *".into());
    }
    if e == "daily" {
        return Some("0 0 * * *".into());
    }
    let w: Vec<&str> = e.split_whitespace().collect();
    let hm = |t: &str| -> Option<(u32, u32)> {
        let p: Vec<&str> = t.split(':').collect();
        if p.len() < 2 {
            return None;
        }
        Some((p[0].parse().ok().filter(|h| *h < 24)?, p[1].parse().ok().filter(|m| *m < 60)?))
    };
    match w.as_slice() {
        ["*-*-*", t] => hm(t).map(|(h, m)| format!("{m} {h} * * *")),
        [d, "*-*-*", t] => {
            let days = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
            let n = days.iter().position(|x| x == d)?;
            hm(t).map(|(h, m)| format!("{m} {h} * * {n}"))
        }
        _ => None,
    }
}

impl Source for SqlTasks {
    fn key(&self) -> &'static str {
        "sqltask"
    }
    fn list(&self, out: &mut Vec<Task>) {
        use crate::views::sql::sqlcore::tasks;
        use std::cell::RefCell;
        thread_local! {
            /// (when, the scheduled tasks with their last run): read again every 10 s (files and the store)
            static C: RefCell<(i64, Vec<(tasks::Task, Option<Value>)>)> = const { RefCell::new((0, Vec::new())) };
        }
        let now = super::super::now_ms();
        let list = C.with(|c| {
            let mut c = c.borrow_mut();
            if now - c.0 > 10_000 {
                c.1 = tasks::list(None).into_iter().filter(|t| !t.schedule.trim().is_empty() && tasks::scheduled(&t.id)).map(|t| {
                    let last = tasks::last_run(&t.id);
                    (t, last)
                }).collect();
                c.0 = now;
            }
            c.1.clone()
        });
        for (task, last) in list {
            let label = match task.kind.as_str() {
                "backup" => "SQL backup task",
                "compare" => "SQL compare task",
                "transfer" => "SQL transfer task",
                "sync" => "SQL sync task",
                _ => "SQL task",
            };
            let mut t = Task::new(Kind::Scheduled, "sqltask", &task.id, label, &task.name);
            t.state = State::Queued;
            t.schedule = task.schedule.clone();
            t.subtitle = format!("systemd --user timer neximus-sqljob-{}", task.id);
            if let Some(cron) = calendar_to_cron(&task.schedule) {
                if let Ok(next) = crate::views::publish::kit::flow::next_cron_runs(&cron, 1, now / 1000) {
                    t.next_run_ms = next.first().map(|s| s * 1000);
                }
            }
            if let Some(r) = last {
                t.last_runs = vec![RunResult { at: r["at"].as_i64().unwrap_or(0), ok: r["ok"].as_bool().unwrap_or(false), text: r["message"].as_str().unwrap_or("").to_string() }];
            }
            t.has_log = tasks::log_file(&task.id).nx_exists();
            t.open = OpenTarget::new("sql", "", "sql", "SQL › Tasks");
            out.push(t);
        }
    }
    fn log(&self, local: &str) -> Option<String> {
        crate::os::fs::read_to_string(crate::views::sql::sqlcore::tasks::log_file(local)).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calendars() {
        assert_eq!(calendar_to_cron("*-*-* 02:30:00").as_deref(), Some("30 2 * * *"));
        assert_eq!(calendar_to_cron("Mon *-*-* 14:05:00").as_deref(), Some("5 14 * * 1"));
        assert_eq!(calendar_to_cron("hourly").as_deref(), Some("0 * * * *"));
        assert_eq!(calendar_to_cron("Mon..Fri 9:00"), None);
    }
}
