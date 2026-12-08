//! systemd: the service list (list-units + list-unit-files merged), `systemctl show`, timers, and unit files to and
//! from the form of the service dialog (legacy/server/linux.js, legacy/public/js/linux.js).
#[allow(unused_imports)]
use crate::os::NxPath;
use std::collections::HashMap;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Service {
    pub name: String,
    pub description: String,
    pub load: String,
    pub active: String,
    pub sub: String,
    /// enabled, disabled, static, masked, ...
    pub state: String,
    pub preset: String,
    /// a unit file in the admin folder (/etc/systemd/system or ~/.config/systemd/user): yours to edit and delete
    pub custom: bool,
    pub template: bool,
}

pub fn unit_dir(user: bool) -> &'static str {
    if user {
        "\"$HOME/.config/systemd/user\""
    } else {
        "/etc/systemd/system"
    }
}

pub fn ctl(user: bool) -> &'static str {
    if user {
        "systemctl --user"
    } else {
        "systemctl"
    }
}

pub const UNIT_ACTIONS: &[&str] = &["start", "stop", "restart", "reload", "enable", "disable", "mask", "unmask"];

/// Stopping or disabling these can lock you out of the server or break it.
pub fn critical(name: &str) -> bool {
    let re = regex::Regex::new(r"^(ssh|sshd|dbus|dbus-broker|systemd-[a-z-]+|networking|NetworkManager|network|systemd-networkd|getty@.*|serial-getty@.*)\.service$").unwrap();
    re.is_match(name)
}

pub fn short_name(name: &str) -> &str {
    name.strip_suffix(".service").unwrap_or(name)
}

/// The script that lists the services of a scope.
pub fn list_script(user: bool) -> String {
    format!(
        "{c} list-units --type=service --all --no-legend --no-pager --plain; echo @@FILES@@; {c} list-unit-files --type=service --no-legend --no-pager; echo @@CUSTOM@@; find {d} -maxdepth 1 -name '*.service' -type f 2>/dev/null",
        c = ctl(user),
        d = unit_dir(user)
    )
}

/// A checked unit name: "my-app" becomes "my-app.service".
pub fn service_name(value: &str) -> Result<String, String> {
    let mut name = value.trim().to_string();
    if name.is_empty() {
        return Err("A service needs a name.".into());
    }
    if !name.ends_with(".service") {
        name.push_str(".service");
    }
    let re = regex::Regex::new(r"^[A-Za-z0-9][A-Za-z0-9:_.@\\-]*\.service$").unwrap();
    if !re.is_match(&name) || name.len() > 200 {
        return Err("A service name may only use letters, digits and : _ . @ - (e.g. my-app.service).".into());
    }
    Ok(name)
}

/// `list-units --plain` and `list-unit-files`, merged; the third part lists the files of the admin folder.
pub fn parse_services(text: &str) -> Vec<Service> {
    let mut parts = vec![String::new(), String::new(), String::new()];
    let mut i = 0;
    for line in text.split('\n') {
        let t = line.trim();
        if t == "@@FILES@@" {
            i = 1;
            continue;
        }
        if t == "@@CUSTOM@@" {
            i = 2;
            continue;
        }
        parts[i].push_str(line);
        parts[i].push('\n');
    }
    let mut order: Vec<String> = Vec::new();
    let mut by: HashMap<String, Service> = HashMap::new();
    fn get(by: &mut HashMap<String, Service>, order: &mut Vec<String>, name: &str) -> String {
        if !by.contains_key(name) {
            by.insert(name.to_string(), Service { name: name.to_string(), active: "inactive".into(), sub: "dead".into(), template: name.contains("@."), ..Default::default() });
            order.push(name.to_string());
        }
        name.to_string()
    }
    let mut units = Vec::new();
    for line in parts[0].lines() {
        let t = line.trim_start().trim_start_matches(['●', '*']).trim_start();
        let cols: Vec<&str> = {
            let mut v = Vec::new();
            let mut rest = t;
            for _ in 0..4 {
                let r = rest.trim_start();
                let end = r.find(char::is_whitespace).unwrap_or(r.len());
                if end == 0 {
                    break;
                }
                v.push(&r[..end]);
                rest = &r[end..];
            }
            v.push(rest.trim());
            v
        };
        if cols.len() < 5 || !cols[0].ends_with(".service") || cols[3].is_empty() {
            continue;
        }
        units.push((cols[0].to_string(), cols[1].to_string(), cols[2].to_string(), cols[3].to_string(), cols[4].to_string()));
    }
    for (name, load, active, sub, desc) in units {
        let k = get(&mut by, &mut order, &name);
        let s = by.get_mut(&k).unwrap();
        s.load = load;
        s.active = active;
        s.sub = sub;
        s.description = desc;
    }
    for line in parts[1].lines() {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 2 || !cols[0].ends_with(".service") {
            continue;
        }
        let k = get(&mut by, &mut order, cols[0]);
        let s = by.get_mut(&k).unwrap();
        s.state = cols[1].to_string();
        s.preset = cols.get(2).map(|x| x.to_string()).unwrap_or_default();
    }
    for line in parts[2].lines() {
        let name = line.trim().rsplit('/').next().unwrap_or("");
        if name.ends_with(".service") {
            let k = get(&mut by, &mut order, name);
            by.get_mut(&k).unwrap().custom = true;
        }
    }
    let mut out: Vec<Service> = order.into_iter().filter_map(|n| by.remove(&n)).filter(|s| s.load != "not-found" || !s.state.is_empty() || s.custom).collect();
    out.sort_by(|a, b| b.custom.cmp(&a.custom).then_with(|| a.name.cmp(&b.name)));
    out
}

/// `systemctl show` output: one block per unit, separated by blank lines.
pub fn parse_show(text: &str) -> Vec<HashMap<String, String>> {
    let mut out = Vec::new();
    let mut cur = HashMap::new();
    for line in text.split('\n') {
        if line.trim().is_empty() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                cur.insert(k.to_string(), v.to_string());
            }
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Info {
    pub name: String,
    pub description: String,
    pub load: String,
    pub active: String,
    pub sub: String,
    pub state: String,
    pub path: String,
    pub pid: Option<i64>,
    pub since: String,
    pub load_error: String,
}

pub const INFO_PROPS: &[&str] = &["Id", "Description", "LoadState", "ActiveState", "SubState", "UnitFileState", "FragmentPath", "MainPID", "ActiveEnterTimestamp", "LoadError"];

pub fn parse_info(name: &str, text: &str) -> Info {
    let kv = parse_show(text).into_iter().next().unwrap_or_default();
    let g = |k: &str| kv.get(k).cloned().unwrap_or_default();
    Info {
        name: name.to_string(),
        description: g("Description"),
        load: g("LoadState"),
        active: g("ActiveState"),
        sub: g("SubState"),
        state: g("UnitFileState"),
        path: g("FragmentPath"),
        pid: g("MainPID").parse::<i64>().ok().filter(|p| *p > 0),
        since: g("ActiveEnterTimestamp"),
        load_error: g("LoadError"),
    }
}

// ---------- timers ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Timer {
    pub name: String,
    pub description: String,
    pub active: String,
    pub sub: String,
    pub state: String,
    pub unit: String,
    /// UTC microseconds of the next and the last run (0: none)
    pub next_us: i64,
    pub last_us: i64,
    /// the same as systemd wrote them (older systemd has no --timestamp=unix)
    pub next_raw: String,
    pub last_raw: String,
    pub custom: bool,
}

const TIMER_PROPS: &str = "-p Id -p Description -p ActiveState -p SubState -p UnitFileState -p Unit -p NextElapseUSecRealtime -p LastTriggerUSec -p FragmentPath";

/// Lists the timers with their next and last runs: `systemctl show` of every timer unit, in microseconds. Template
/// units (name@.timer) are left out: `systemctl show` refuses them, and then shows none of the timers after them.
pub fn timers_script(user: bool) -> String {
    let c = ctl(user);
    format!("t=$({c} list-units --type=timer --all --no-legend --no-pager --plain 2>/dev/null | awk '{{print $1}}' | grep '\\.timer$'); f=$({c} list-unit-files --type=timer --no-legend --no-pager 2>/dev/null | awk '{{print $1}}' | grep '\\.timer$'); all=$(printf '%s\\n%s\\n' \"$t\" \"$f\" | sort -u | grep . | grep -v '@\\.timer$'); [ -n \"$all\" ] && {c} show --timestamp=unix {TIMER_PROPS} $all 2>/dev/null || {{ [ -n \"$all\" ] && {c} show {TIMER_PROPS} $all; }}")
}

fn parse_stamp(v: &str) -> i64 {
    let v = v.trim();
    if v.is_empty() || v == "n/a" || v == "0" {
        return 0;
    }
    if let Some(n) = v.strip_prefix('@') {
        return n.parse::<i64>().map(|s| s * 1_000_000).unwrap_or(0);
    }
    if let Ok(n) = v.parse::<i64>() {
        return n;
    }
    0
}

pub fn parse_timers(text: &str, admin_dir: &str) -> Vec<Timer> {
    let mut out: Vec<Timer> = parse_show(text)
        .into_iter()
        .filter(|kv| kv.get("Id").is_some_and(|i| i.ends_with(".timer")))
        .map(|kv| {
            let g = |k: &str| kv.get(k).cloned().unwrap_or_default();
            Timer {
                name: g("Id"),
                description: g("Description"),
                active: g("ActiveState"),
                sub: g("SubState"),
                state: g("UnitFileState"),
                unit: g("Unit"),
                next_us: parse_stamp(&g("NextElapseUSecRealtime")),
                last_us: parse_stamp(&g("LastTriggerUSec")),
                next_raw: g("NextElapseUSecRealtime"),
                last_raw: g("LastTriggerUSec"),
                custom: !admin_dir.is_empty() && g("FragmentPath").starts_with(admin_dir),
            }
        })
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

// ---------- unit files <-> the form ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct UnitForm {
    pub description: String,
    pub after: String,
    pub kind: String,
    pub user: String,
    pub working_directory: String,
    pub environment: Vec<String>,
    pub exec_start: String,
    pub restart: String,
    pub restart_sec: String,
    pub wanted_by: String,
}

pub const TYPES: &[&str] = &["simple", "exec", "forking", "oneshot", "notify"];
pub const RESTARTS: &[&str] = &["no", "on-failure", "always", "on-abnormal"];

/// The form's values, or None when the file has anything the form would lose (comments, other settings, ...).
pub fn parse_unit(text: &str) -> Option<UnitForm> {
    let keys: &[(&str, &[&str])] = &[
        ("Unit", &["Description", "After"]),
        ("Service", &["Type", "User", "WorkingDirectory", "Environment", "ExecStart", "Restart", "RestartSec"]),
        ("Install", &["WantedBy"]),
    ];
    let mut out = UnitForm::default();
    let mut seen = std::collections::HashSet::new();
    let mut section: Option<&[&str]> = None;
    for raw in text.replace("\r\n", "\n").split('\n') {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') || line.starts_with(';') || line.ends_with('\\') {
            return None;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let name = &line[1..line.len() - 1];
            if !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return None;
            }
            section = Some(keys.iter().find(|k| k.0 == name)?.1);
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim();
        let value = value.trim_start();
        if !key.chars().all(|c| c.is_ascii_alphabetic()) || key.is_empty() {
            return None;
        }
        let allowed = section?;
        if !allowed.contains(&key) {
            return None;
        }
        if key == "Environment" {
            let re = regex::Regex::new(r#""((?:[^"\\]|\\.)*)"|(\S+)"#).unwrap();
            let unesc = regex::Regex::new(r"\\(.)").unwrap();
            for c in re.captures_iter(value) {
                if let Some(q) = c.get(1) {
                    out.environment.push(unesc.replace_all(q.as_str(), "$1").into_owned());
                } else if let Some(p) = c.get(2) {
                    out.environment.push(p.as_str().to_string());
                }
            }
            continue;
        }
        if !seen.insert(key.to_string()) {
            return None;
        }
        let v = value.to_string();
        match key {
            "Description" => out.description = v,
            "After" => out.after = v,
            "Type" => out.kind = v,
            "User" => out.user = v,
            "WorkingDirectory" => out.working_directory = v,
            "ExecStart" => out.exec_start = v,
            "Restart" => out.restart = v,
            "RestartSec" => out.restart_sec = v,
            "WantedBy" => out.wanted_by = v,
            _ => return None,
        }
    }
    Some(out)
}

/// The unit file the form describes.
pub fn unit_from_form(f: &UnitForm, user_scope: bool, name: &str) -> String {
    let mut lines: Vec<String> = vec!["[Unit]".into()];
    let desc = f.description.trim();
    lines.push(format!("Description={}", if desc.is_empty() { short_name(name) } else { desc }));
    if !f.after.trim().is_empty() {
        lines.push(format!("After={}", f.after.trim()));
    }
    lines.push(String::new());
    lines.push("[Service]".into());
    lines.push(format!("Type={}", if f.kind.is_empty() { "simple" } else { &f.kind }));
    if !user_scope && !f.user.trim().is_empty() {
        lines.push(format!("User={}", f.user.trim()));
    }
    if !f.working_directory.trim().is_empty() {
        lines.push(format!("WorkingDirectory={}", f.working_directory.trim()));
    }
    for l in f.environment.iter().map(|l| l.trim()).filter(|l| !l.is_empty() && l.contains('=')) {
        if l.contains(|c: char| c.is_whitespace() || c == '"' || c == '\\') {
            lines.push(format!("Environment=\"{}\"", l.replace('\\', "\\\\").replace('"', "\\\"")));
        } else {
            lines.push(format!("Environment={l}"));
        }
    }
    lines.push(format!("ExecStart={}", f.exec_start.trim()));
    let restart = if f.restart.is_empty() { "no" } else { &f.restart };
    lines.push(format!("Restart={restart}"));
    if restart != "no" && !f.restart_sec.trim().is_empty() {
        lines.push(format!("RestartSec={}", f.restart_sec.trim()));
    }
    lines.push(String::new());
    lines.push("[Install]".into());
    let wb = f.wanted_by.trim();
    lines.push(format!("WantedBy={}", if !wb.is_empty() { wb } else if user_scope { "default.target" } else { "multi-user.target" }));
    format!("{}\n", lines.join("\n"))
}

/// Checks a unit file before it is saved.
pub fn check_unit(text: &str) -> Result<String, String> {
    let body = text.replace("\r\n", "\n");
    let has = |s: &str| body.lines().any(|l| l.trim_start().starts_with(s));
    if !has("[Unit]") && !has("[Service]") {
        return Err("A unit file needs a [Service] section (and usually [Unit] and [Install]).".into());
    }
    if !has("[Service]") {
        return Err("A service unit needs a [Service] section.".into());
    }
    if body.len() > 256 * 1024 {
        return Err("That unit file is too big.".into());
    }
    Ok(if body.ends_with('\n') { body } else { format!("{body}\n") })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn services() {
        let text = "  ssh.service       loaded active   running OpenBSD Secure Shell server\n● nginx.service loaded failed failed A high performance web server\nfoo.service not-found inactive dead foo.service\n@@FILES@@\nssh.service enabled enabled\nnginx.service disabled enabled\nmy-app.service enabled -\ngetty@.service enabled enabled\n@@CUSTOM@@\n/etc/systemd/system/my-app.service\n";
        let list = parse_services(text);
        let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["my-app.service", "getty@.service", "nginx.service", "ssh.service"]);
        let ssh = list.iter().find(|s| s.name == "ssh.service").unwrap();
        assert_eq!(ssh.active, "active");
        assert_eq!(ssh.sub, "running");
        assert_eq!(ssh.description, "OpenBSD Secure Shell server");
        assert_eq!(ssh.state, "enabled");
        let nginx = list.iter().find(|s| s.name == "nginx.service").unwrap();
        assert_eq!(nginx.active, "failed");
        assert!(list[0].custom && list[0].active == "inactive");
        assert!(list[1].template);
        assert!(critical("sshd.service") && critical("systemd-journald.service") && !critical("nginx.service"));
        assert_eq!(service_name("my-app").unwrap(), "my-app.service");
        assert!(service_name("bad name").is_err());
    }

    /// The services of the machine the tests run on (read-only systemctl), when it runs systemd.
    #[test]
    fn this_machine() {
        if !std::path::Path::new("/run/systemd/system").nx_exists() {
            return;
        }
        let out = crate::os::process::Command::new("sh").arg("-c").arg(list_script(false)).output().unwrap();
        let list = parse_services(&String::from_utf8_lossy(&out.stdout));
        assert!(list.len() > 5, "{} services", list.len());
        assert!(list.iter().any(|s| s.active == "active"));
        assert!(list.iter().all(|s| s.name.ends_with(".service")));
        let out = crate::os::process::Command::new("sh").arg("-c").arg(timers_script(false)).output().unwrap();
        let timers = parse_timers(&String::from_utf8_lossy(&out.stdout), "/etc/systemd/system");
        assert!(timers.iter().all(|t| t.name.ends_with(".timer")));
    }

    #[test]
    fn units() {
        let form = UnitForm {
            description: "My app".into(),
            after: "network.target".into(),
            kind: "simple".into(),
            user: "www-data".into(),
            working_directory: "/srv/app".into(),
            environment: vec!["NODE_ENV=production".into(), "GREETING=hello world".into()],
            exec_start: "/usr/bin/node server.js".into(),
            restart: "on-failure".into(),
            restart_sec: "5".into(),
            wanted_by: String::new(),
        };
        let text = unit_from_form(&form, false, "my-app.service");
        assert!(text.contains("Environment=\"GREETING=hello world\"\n"));
        assert!(text.contains("WantedBy=multi-user.target"));
        let back = parse_unit(&text).unwrap();
        assert_eq!(back.environment, form.environment);
        assert_eq!(back.exec_start, form.exec_start);
        assert_eq!(back.wanted_by, "multi-user.target");
        assert!(parse_unit("[Service]\nExecStart=/bin/x\nLimitNOFILE=1\n").is_none());
        assert!(parse_unit("# comment\n[Service]\nExecStart=/bin/x\n").is_none());
        assert!(check_unit("[Unit]\nDescription=x\n").is_err());
        let info = parse_info("x.service", "Id=x.service\nActiveState=active\nMainPID=42\nFragmentPath=/etc/systemd/system/x.service\n");
        assert_eq!(info.pid, Some(42));
        let timers = parse_timers("Id=apt-daily.timer\nUnit=apt-daily.service\nNextElapseUSecRealtime=@1763200000\nLastTriggerUSec=n/a\nActiveState=active\nFragmentPath=/usr/lib/systemd/system/apt-daily.timer\n\nId=x.timer\nNextElapseUSecRealtime=0\nFragmentPath=/etc/systemd/system/x.timer\n", "/etc/systemd/system");
        assert_eq!(timers.len(), 2);
        assert_eq!(timers[0].next_us, 1_763_200_000_000_000);
        assert_eq!(timers[0].unit, "apt-daily.service");
        assert!(timers[1].custom);
    }
}
