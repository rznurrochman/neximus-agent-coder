//! Scheduled runs of a preset, as the SQL menu's saved tasks do it (src/sql/tasks/systemd.rs, whose helpers are
//! used here): ~/.config/systemd/user/neximus-cleanjob-<id>.service runs `"$APPIMAGE" --clean-job <id>`, the .timer
//! next to it says when (OnCalendar, Persistent=true). The run scans with the preset, writes a report (the run's log
//! under <data>/cleaner/logs), remembers how it went (Background tasks shows it) and sends a desktop notification.
//! Deleting is permanent: a scheduled run deletes only when HAPUS was typed when the schedule was saved, and Docker
//! images, system logs and global caches only when each was ticked then too; otherwise it reports what it found.
use super::delete::{self, RunLog, Totals};
use super::presets::{self, Preset};
use super::{fmt_size, Found, Section};
use crate::views::sql::sqlcore::tasks::systemd::{self, Units};
use serde_json::json;
use std::path::Path;
use std::sync::atomic::AtomicBool;

pub fn unit_name(id: &str) -> String {
    format!("neximus-cleanjob-{id}")
}

fn check_id(id: &str) -> Result<(), String> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err("This preset cannot be scheduled (its id).".into());
    }
    Ok(())
}

fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().replace('%', "%%")
}

pub fn service_text(p: &Preset, exe: &str, data: Option<&str>) -> String {
    let env = data.map(|d| format!("Environment={}\n", systemd::quote(&format!("NEXIMUS_DATA={d}")))).unwrap_or_default();
    format!(
        "# Written by Neximus Agent Coder (Build cleaner, scheduled preset). Remove it from the preset's Schedule.\n[Unit]\nDescription=Neximus Build cleaner: {}\n\n[Service]\nType=oneshot\n{env}ExecStart={} --clean-job {}\nNice=15\nIOSchedulingClass=idle\n",
        one_line(&p.name),
        systemd::quote(exe),
        p.id
    )
}

pub fn timer_text(p: &Preset) -> String {
    format!(
        "# Written by Neximus Agent Coder (Build cleaner, scheduled preset).\n[Unit]\nDescription=Neximus Build cleaner timer: {}\n\n[Timer]\nOnCalendar={}\nPersistent=true\nUnit={}.service\n\n[Install]\nWantedBy=timers.target\n",
        one_line(&p.name),
        one_line(p.schedule.trim()),
        unit_name(&p.id)
    )
}

/// Writes the units and enables the timer.
pub fn install(u: &Units, p: &Preset) -> Result<(), String> {
    check_id(&p.id)?;
    if p.schedule.trim().is_empty() {
        return Err("The preset has no schedule.".into());
    }
    std::fs::create_dir_all(&u.dir).map_err(|e| format!("Cannot make {}: {e}", u.dir.display()))?;
    let name = unit_name(&p.id);
    let data = std::env::var("NEXIMUS_DATA").ok().filter(|d| !d.is_empty());
    std::fs::write(u.dir.join(format!("{name}.service")), service_text(p, &systemd::exe(), data.as_deref())).map_err(|e| format!("Cannot write the service unit: {e}"))?;
    std::fs::write(u.dir.join(format!("{name}.timer")), timer_text(p)).map_err(|e| format!("Cannot write the timer unit: {e}"))?;
    (u.run)(&["daemon-reload"])?;
    (u.run)(&["enable", "--now", &format!("{name}.timer")])?;
    Ok(())
}

/// Disables the timer and removes the units (nothing happens when there are none).
pub fn remove(u: &Units, id: &str) -> Result<(), String> {
    check_id(id)?;
    let name = unit_name(id);
    let timer = u.dir.join(format!("{name}.timer"));
    let service = u.dir.join(format!("{name}.service"));
    if !timer.exists() && !service.exists() {
        return Ok(());
    }
    let _ = (u.run)(&["disable", "--now", &format!("{name}.timer")]);
    let _ = std::fs::remove_file(timer);
    let _ = std::fs::remove_file(service);
    (u.run)(&["daemon-reload"])?;
    Ok(())
}

pub fn installed(u: &Units, id: &str) -> bool {
    u.dir.join(format!("{}.timer", unit_name(id))).exists()
}

/// Turns the timer of a saved preset on (its schedule) or off.
pub fn apply(p: &Preset) -> Result<(), String> {
    let u = Units::user();
    if p.schedule.trim().is_empty() {
        remove(&u, &p.id)
    } else {
        systemd::check_calendar(&p.schedule)?;
        install(&u, p)
    }
}

pub fn scheduled(id: &str) -> bool {
    installed(&Units::user(), id)
}

/// "every Sun at 03:00", for the screens.
pub fn describe(expr: &str) -> String {
    if expr.trim().is_empty() {
        return "not scheduled".into();
    }
    match systemd::parse_preset(expr) {
        (k, _, _) if k == "hourly" => "every hour".into(),
        (k, t, _) if k == "daily" => format!("every day at {t}"),
        (k, t, d) if k == "weekly" => format!("every {d} at {t}"),
        _ => format!("OnCalendar {expr}"),
    }
}

/// Which items a scheduled run deletes: project folders when deleting at all, the extras only when ticked for it.
pub fn to_delete(p: &Preset, found: &Found) -> Vec<super::Item> {
    if !p.schedule_delete {
        return Vec::new();
    }
    found
        .items
        .iter()
        .filter(|i| match i.section {
            Some(Section::Project) => true,
            Some(Section::Cache) => p.schedule_caches,
            Some(Section::Docker) => p.schedule_docker,
            Some(Section::Log) => p.schedule_logs,
            Some(Section::Temp) => !super::temp::needs_sudo(i) || p.schedule_temp_sudo,
            None => false,
        })
        .cloned()
        .collect()
}

/// Runs a preset as its schedule does: the scan, the report, the deletion it was saved with. The run's record.
pub fn run_preset(p: &Preset, logs_dir: &Path) -> serde_json::Value {
    let started = super::now_ms();
    let cancel = AtomicBool::new(false);
    let found = super::collect(p, &cancel, &mut |_| {});
    let header = format!("Scheduled run of the preset \"{}\" ({})\nroots: {}\nmode: {}\n", p.name, describe(&p.schedule), p.roots.join(", "), if p.schedule_delete { "delete" } else { "preview only (HAPUS was not typed for the schedule)" });
    let log = RunLog::create(logs_dir, &header);
    for l in super::report(&found).lines() {
        log.line(l);
    }
    let total: u64 = found.items.iter().map(|i| i.size).sum();
    let items = to_delete(p, &found);
    let mut totals = Totals::default();
    if p.schedule_delete {
        log.line("");
        log.line(&format!("=== DELETING {} items ===", items.len()));
        for i in &items {
            let g = super::delete_item(i, p, &log);
            totals.add(&g);
        }
        log.line(&totals.text());
    }
    let message = if p.schedule_delete { totals.text() } else { format!("Found {} in {} items (preview only: nothing deleted).", fmt_size(total), found.items.len()) };
    let ok = totals.failed == 0 && totals.partly == 0;
    json!({
        "at": started, "ok": ok, "deleted": p.schedule_delete, "freed": totals.freed, "found": total, "items": found.items.len(),
        "message": message, "log": log.path.to_string_lossy(), "ms": super::now_ms() - started,
    })
}

fn notify(title: &str, body: &str, urgent: bool) {
    if !cfg!(test) && crate::agents::which("notify-send").is_some() {
        let _ = crate::os::process::Command::new("notify-send").args(["-a", "Neximus", "-u", if urgent { "critical" } else { "normal" }, title, body]).status();
    }
}

/// The headless `neximus --clean-job <id>`: the exit code.
pub fn run_job_cli(id: &str) -> i32 {
    let Some(p) = presets::get(id) else {
        let msg = format!("neximus --clean-job: there is no saved preset {id}");
        eprintln!("{msg}");
        notify("Build cleaner", &msg, true);
        return 2;
    };
    let run = run_preset(&p, &delete::logs_dir());
    presets::remember_run(&p.id, &run);
    let message = run["message"].as_str().unwrap_or("").to_string();
    let ok = run["ok"].as_bool().unwrap_or(false);
    eprintln!("neximus --clean-job: {}: {message}", p.name);
    notify(&format!("Build cleaner: {}", p.name), &format!("{message}\nReport: {}", run["log"].as_str().unwrap_or("")), !ok);
    if ok {
        0
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn preset() -> Preset {
        Preset { id: "9c1e-77".into(), name: "Weekly 100% clean".into(), roots: vec!["/x/projects".into()], schedule: "Sun *-*-* 03:00:00".into(), ..Default::default() }
    }

    #[test]
    fn cleaner_schedule_unit_texts() {
        let s = service_text(&preset(), "/home/me/Apps/Neximus $x.AppImage", Some("/data/neximus.db"));
        assert!(s.contains("Description=Neximus Build cleaner: Weekly 100%% clean\n"));
        assert!(s.contains("ExecStart=\"/home/me/Apps/Neximus $$x.AppImage\" --clean-job 9c1e-77\n"));
        assert!(s.contains("Environment=\"NEXIMUS_DATA=/data/neximus.db\"\n"));
        assert!(s.contains("Type=oneshot"));
        let t = timer_text(&preset());
        assert!(t.contains("OnCalendar=Sun *-*-* 03:00:00\n"));
        assert!(t.contains("Persistent=true\n"));
        assert!(t.contains("Unit=neximus-cleanjob-9c1e-77.service\n"));
        assert_eq!(describe("Sun *-*-* 03:00:00"), "every Sun at 03:00");
        assert_eq!(describe(""), "not scheduled");
    }

    /// The timer files and the systemctl calls, in a folder of the test with a fake systemctl (no real timer).
    #[test]
    fn cleaner_schedule_install_with_fake_systemctl() {
        let dir = std::env::temp_dir().join(format!("nx-clean-units-{}", std::process::id()));
        let calls: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let c2 = calls.clone();
        let u = Units { dir: dir.clone(), run: Box::new(move |a: &[&str]| { c2.borrow_mut().push(a.join(" ")); Ok(String::new()) }) };
        install(&u, &preset()).unwrap();
        assert!(installed(&u, "9c1e-77"));
        assert!(std::fs::read_to_string(dir.join("neximus-cleanjob-9c1e-77.service")).unwrap().contains("--clean-job 9c1e-77"));
        assert_eq!(*calls.borrow(), vec!["daemon-reload".to_string(), "enable --now neximus-cleanjob-9c1e-77.timer".to_string()]);
        remove(&u, "9c1e-77").unwrap();
        assert!(!installed(&u, "9c1e-77"));
        assert_eq!(calls.borrow()[2], "disable --now neximus-cleanjob-9c1e-77.timer");
        assert!(install(&u, &Preset { id: "../x".into(), ..preset() }).is_err());
        assert!(install(&u, &Preset { schedule: String::new(), ..preset() }).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A schedule saved without HAPUS deletes nothing; with it, the project folders, and the extras only when each
    /// was ticked for the schedule. The run itself on a fake tree: report only, then deleting.
    #[test]
    fn cleaner_schedule_deletes_only_what_was_confirmed() {
        let it = |id: &str, s: Section| super::super::Item { id: id.into(), section: Some(s), ..Default::default() };
        let found = Found { items: vec![it("p:/a/b/c", Section::Project), it("c:pip", Section::Cache), it("d:docker:build", Section::Docker), it("l:journal", Section::Log)], ..Default::default() };
        let ids = |p: &Preset| to_delete(p, &found).into_iter().map(|i| i.id).collect::<Vec<_>>();
        assert!(ids(&preset()).is_empty());
        assert_eq!(ids(&Preset { schedule_delete: true, ..preset() }), vec!["p:/a/b/c"]);
        assert_eq!(ids(&Preset { schedule_delete: true, schedule_docker: true, schedule_logs: true, schedule_caches: true, ..preset() }), vec!["p:/a/b/c", "c:pip", "d:docker:build", "l:journal"]);
        // a real run on a fake tree
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("nx-clean-sched-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("projects/web/node_modules/a")).unwrap();
        std::fs::write(d.join("projects/web/package.json"), b"{}").unwrap();
        std::fs::write(d.join("projects/web/node_modules/a/i.js"), vec![7u8; 5000]).unwrap();
        let p = Preset { id: "t1".into(), roots: vec![d.join("projects").to_string_lossy().into()], ..preset() };
        let r = run_preset(&p, &d.join("logs"));
        assert_eq!(r["deleted"], false);
        assert_eq!(r["items"], 1);
        assert!(d.join("projects/web/node_modules").exists());
        let report = std::fs::read_to_string(r["log"].as_str().unwrap()).unwrap();
        assert!(report.contains("web") && report.contains("preview only"), "{report}");
        let r = run_preset(&Preset { schedule_delete: true, ..p }, &d.join("logs"));
        assert_eq!(r["ok"], true);
        assert!(r["freed"].as_u64().unwrap() >= 5000);
        assert!(!d.join("projects/web/node_modules").exists());
        assert!(d.join("projects/web/package.json").exists());
        let _ = std::fs::remove_dir_all(&d);
    }
}
