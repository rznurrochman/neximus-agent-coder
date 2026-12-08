//! Schedules of saved tasks as systemd --user timers: ~/.config/systemd/user/neximus-sqljob-<id>.service runs
//! `"$APPIMAGE" --sql-job <id>` (the program itself outside an AppImage), the .timer next to it says when
//! (OnCalendar, Persistent=true so a missed run happens at the next start). The folder and the systemctl runner
//! are injectable so the tests never touch the real ones.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::{Res, SqlError};
use super::Task;
use std::path::PathBuf;

pub struct Units {
    pub dir: PathBuf,
    /// runs `systemctl --user <args>`
    pub run: Box<dyn Fn(&[&str]) -> Result<String, String>>,
}

impl Units {
    /// The user's own systemd folder and systemctl.
    pub fn user() -> Units {
        let base = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".config"));
        Units { dir: base.join("systemd/user"), run: Box::new(systemctl) }
    }
}

fn systemctl(args: &[&str]) -> Result<String, String> {
    let out = crate::os::process::Command::new("systemctl").arg("--user").args(args).output().map_err(|e| format!("Cannot run systemctl: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if out.status.success() {
        Ok(text)
    } else {
        Err(format!("systemctl --user {} failed: {}", args.join(" "), text.trim()))
    }
}

pub fn unit_name(id: &str) -> String {
    format!("neximus-sqljob-{id}")
}

/// What the timer starts: the AppImage when Neximus runs from one, else this program.
pub fn exe() -> String {
    std::env::var("APPIMAGE").ok().filter(|p| !p.is_empty()).unwrap_or_else(|| std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "neximus".into()))
}

/// A word of a unit file's command line: in double quotes, with what systemd expands escaped.
pub fn quote(arg: &str) -> String {
    let mut s = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '%' => s.push_str("%%"),
            '$' => s.push_str("$$"),
            '\n' | '\r' => s.push(' '),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().replace('%', "%%")
}

/// The ids end up in file names and command lines: only these characters.
fn check_id(id: &str) -> Res<()> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return Err(SqlError::bad("This task id cannot be scheduled."));
    }
    Ok(())
}

pub fn service_text(task: &Task, exe: &str, data: Option<&str>) -> String {
    let env = data.map(|d| format!("Environment={}\n", quote(&format!("NEXIMUS_DATA={d}")))).unwrap_or_default();
    format!(
        "# Written by Neximus Agent Coder (SQL menu, saved tasks). Remove it with \"Unschedule\".\n[Unit]\nDescription=Neximus SQL task: {}\nAfter=network-online.target\nWants=network-online.target\n\n[Service]\nType=oneshot\n{env}ExecStart={} --sql-job {}\nNice=10\n",
        one_line(&task.name),
        quote(exe),
        task.id
    )
}

pub fn timer_text(task: &Task) -> String {
    format!(
        "# Written by Neximus Agent Coder (SQL menu, saved tasks).\n[Unit]\nDescription=Neximus SQL task timer: {}\n\n[Timer]\nOnCalendar={}\nPersistent=true\nUnit={}.service\n\n[Install]\nWantedBy=timers.target\n",
        one_line(&task.name),
        one_line(task.schedule.trim()),
        unit_name(&task.id)
    )
}

/// OnCalendar of the presets. hhmm: "02:30"; weekday: Mon..Sun.
pub fn preset(kind: &str, hhmm: &str, weekday: &str) -> String {
    let t = if hhmm.len() == 5 && hhmm.as_bytes()[2] == b':' && hhmm[..2].parse::<u8>().is_ok_and(|h| h < 24) && hhmm[3..].parse::<u8>().is_ok_and(|m| m < 60) { hhmm.to_string() } else { "02:00".into() };
    match kind {
        "hourly" => "hourly".into(),
        "weekly" => format!("{} *-*-* {t}:00", if weekday.is_empty() { "Mon" } else { weekday }),
        _ => format!("*-*-* {t}:00"),
    }
}

/// Which preset an OnCalendar is: (kind, HH:MM, weekday), or raw.
pub fn parse_preset(expr: &str) -> (String, String, String) {
    let e = expr.trim();
    if e == "hourly" {
        return ("hourly".into(), "02:00".into(), "Mon".into());
    }
    let w: Vec<&str> = e.split_whitespace().collect();
    let time = |t: &str| t.strip_suffix(":00").filter(|x| x.len() == 5).map(String::from);
    match w.as_slice() {
        ["*-*-*", t] => match time(t) {
            Some(t) => ("daily".into(), t, "Mon".into()),
            None => ("raw".into(), "02:00".into(), "Mon".into()),
        },
        [d, "*-*-*", t] if ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].contains(d) => match time(t) {
            Some(t) => ("weekly".into(), t, d.to_string()),
            None => ("raw".into(), "02:00".into(), "Mon".into()),
        },
        _ => ("raw".into(), "02:00".into(), "Mon".into()),
    }
}

/// Checks an OnCalendar with `systemd-analyze calendar` (read-only); the next time it fires.
pub fn check_calendar(expr: &str) -> Result<String, String> {
    if expr.trim().is_empty() || expr.contains('\n') {
        return Err("Type when the task runs.".into());
    }
    let out = crate::os::process::Command::new("systemd-analyze").args(["calendar", expr.trim()]).output().map_err(|e| format!("Cannot run systemd-analyze: {e}"))?;
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    if !out.status.success() {
        return Err(format!("Not a valid OnCalendar: {}", text.trim().lines().last().unwrap_or("")));
    }
    Ok(text.lines().find_map(|l| l.trim().strip_prefix("Next elapse:").map(|s| s.trim().to_string())).unwrap_or_default())
}

/// Writes the units and enables the timer.
pub fn install(u: &Units, task: &Task) -> Res<()> {
    check_id(&task.id)?;
    if task.schedule.trim().is_empty() {
        return Err(SqlError::bad("The task has no schedule."));
    }
    crate::os::fs::create_dir_all(&u.dir).map_err(|e| SqlError::bad(format!("Cannot make {}: {e}", u.dir.display())))?;
    let name = unit_name(&task.id);
    let data = std::env::var("NEXIMUS_DATA").ok().filter(|d| !d.is_empty());
    crate::os::fs::write(u.dir.join(format!("{name}.service")), service_text(task, &exe(), data.as_deref())).map_err(|e| SqlError::bad(format!("Cannot write the service unit: {e}")))?;
    crate::os::fs::write(u.dir.join(format!("{name}.timer")), timer_text(task)).map_err(|e| SqlError::bad(format!("Cannot write the timer unit: {e}")))?;
    (u.run)(&["daemon-reload"]).map_err(SqlError::bad)?;
    (u.run)(&["enable", "--now", &format!("{name}.timer")]).map_err(SqlError::bad)?;
    Ok(())
}

/// Disables the timer and removes the units (nothing happens when there are none).
pub fn remove(u: &Units, id: &str) -> Res<()> {
    check_id(id)?;
    let name = unit_name(id);
    let timer = u.dir.join(format!("{name}.timer"));
    let service = u.dir.join(format!("{name}.service"));
    if !timer.nx_exists() && !service.nx_exists() {
        return Ok(());
    }
    let _ = (u.run)(&["disable", "--now", &format!("{name}.timer")]);
    let _ = crate::os::fs::remove_file(timer);
    let _ = crate::os::fs::remove_file(service);
    (u.run)(&["daemon-reload"]).map_err(SqlError::bad)?;
    Ok(())
}

/// The timer's unit file exists.
pub fn installed(u: &Units, id: &str) -> bool {
    u.dir.join(format!("{}.timer", unit_name(id))).nx_exists()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn task() -> Task {
        Task { id: "3f2a-01".into(), kind: "backup".into(), name: "Nightly 100% shop".into(), schedule: "*-*-* 02:30:00".into(), ..Default::default() }
    }

    #[test]
    fn sql_tasks_unit_texts() {
        let s = service_text(&task(), "/home/me/Apps/Neximus $x.AppImage", Some("/data/state.json"));
        assert!(s.contains("Description=Neximus SQL task: Nightly 100%% shop\n"));
        assert!(s.contains("ExecStart=\"/home/me/Apps/Neximus $$x.AppImage\" --sql-job 3f2a-01\n"));
        assert!(s.contains("Environment=\"NEXIMUS_DATA=/data/state.json\"\n"));
        assert!(s.contains("Type=oneshot"));
        let t = timer_text(&task());
        assert!(t.contains("OnCalendar=*-*-* 02:30:00\n"));
        assert!(t.contains("Persistent=true\n"));
        assert!(t.contains("Unit=neximus-sqljob-3f2a-01.service\n"));
        assert!(t.contains("WantedBy=timers.target"));
        assert_eq!(quote("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }

    #[test]
    fn sql_tasks_presets() {
        assert_eq!(preset("daily", "02:30", ""), "*-*-* 02:30:00");
        assert_eq!(preset("weekly", "23:05", "Sun"), "Sun *-*-* 23:05:00");
        assert_eq!(preset("hourly", "", ""), "hourly");
        assert_eq!(preset("daily", "99:99", ""), "*-*-* 02:00:00");
        assert_eq!(parse_preset("Sun *-*-* 23:05:00"), ("weekly".to_string(), "23:05".to_string(), "Sun".to_string()));
        assert_eq!(parse_preset("*-*-* 02:30:00").0, "daily");
        assert_eq!(parse_preset("Mon..Fri *-*-* 08:00").0, "raw");
    }

    #[test]
    fn sql_tasks_install_and_remove_with_fake_systemctl() {
        let dir = std::env::temp_dir().join(format!("nx-sql-units-{}", std::process::id()));
        let calls: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let c2 = calls.clone();
        let u = Units { dir: dir.clone(), run: Box::new(move |a: &[&str]| { c2.borrow_mut().push(a.join(" ")); Ok(String::new()) }) };
        install(&u, &task()).unwrap();
        assert!(installed(&u, "3f2a-01"));
        assert!(dir.join("neximus-sqljob-3f2a-01.service").nx_exists());
        assert_eq!(*calls.borrow(), vec!["daemon-reload".to_string(), "enable --now neximus-sqljob-3f2a-01.timer".to_string()]);
        remove(&u, "3f2a-01").unwrap();
        assert!(!installed(&u, "3f2a-01"));
        assert_eq!(calls.borrow()[2], "disable --now neximus-sqljob-3f2a-01.timer");
        assert!(install(&u, &Task { id: "../x".into(), schedule: "daily".into(), ..Default::default() }).is_err());
        let _ = crate::os::fs::remove_dir_all(dir);
    }
}
