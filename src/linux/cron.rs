//! Cron: schedules (parseCron / nextCronRuns of legacy/server/publish.js), crontab lines and files, the changes the
//! menu makes to them (legacy/server/linux.js), and a schedule in words (legacy/public/js/linux.js describeCron).
use super::{civil, weekday, MONTHS, WEEKDAYS};
use serde::{Deserialize, Serialize};

const ALIASES: &[(&str, &str)] = &[
    ("@hourly", "0 * * * *"),
    ("@daily", "0 0 * * *"),
    ("@midnight", "0 0 * * *"),
    ("@weekly", "0 0 * * 0"),
    ("@monthly", "0 0 1 * *"),
    ("@yearly", "0 0 1 1 *"),
    ("@annually", "0 0 1 1 *"),
];
pub const MACROS: &[&str] = &["@reboot", "@yearly", "@annually", "@monthly", "@weekly", "@daily", "@midnight", "@hourly"];
const MONTH_NAMES: &[&str] = &["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAY_NAMES: &[&str] = &["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

pub const SYSTEM_FILE: &str = "/etc/crontab";
pub const CRON_D: &str = "/etc/cron.d";
pub const NEW_SYSTEM_FILE: &str = "/etc/cron.d/neximus";

/// The presets of the job dialog.
pub const PRESETS: &[(&str, &str)] = &[
    ("Every minute", "* * * * *"),
    ("Every 5 min", "*/5 * * * *"),
    ("Every 15 min", "*/15 * * * *"),
    ("Hourly", "0 * * * *"),
    ("Daily 02:00", "0 2 * * *"),
    ("Weekdays 08:00", "0 8 * * 1-5"),
    ("Sundays 03:00", "0 3 * * 0"),
    ("Monthly", "0 4 1 * *"),
    ("At boot", "@reboot"),
];

#[derive(Debug, Clone)]
pub struct Cron {
    minute: Vec<bool>,
    hour: Vec<bool>,
    dom: Vec<bool>,
    month: Vec<bool>,
    dow: Vec<bool>,
    dom_any: bool,
    dow_any: bool,
}

fn field(text: &str, min: u32, max: u32, names: Option<&[&str]>, offset: u32) -> Result<Vec<bool>, String> {
    let mut set = vec![false; max as usize + 1];
    for part in text.to_lowercase().split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => {
                if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(format!("\"{part}\" is not a valid cron value."));
                }
                (r, Some(s.parse::<u32>().unwrap_or(0)))
            }
            None => (part, None),
        };
        let value = |v: &str| -> Result<u32, String> {
            if v.is_empty() || !v.bytes().all(|b| b.is_ascii_alphanumeric()) {
                return Err(format!("\"{part}\" is not a valid cron value."));
            }
            let named = names.and_then(|n| n.iter().position(|x| *x == v)).map(|i| i as u32 + offset);
            let n = match named {
                Some(n) => n,
                None => v.parse::<u32>().map_err(|_| format!("\"{v}\" is out of range ({min}-{max})."))?,
            };
            if n < min || n > max {
                return Err(format!("\"{v}\" is out of range ({min}-{max})."));
            }
            Ok(n)
        };
        let step_n = step.unwrap_or(1);
        if step_n == 0 {
            return Err("A cron step cannot be 0.".into());
        }
        let (a, b) = if range == "*" {
            (min, max)
        } else if let Some((x, y)) = range.split_once('-') {
            (value(x)?, value(y)?)
        } else {
            let a = value(range)?;
            (a, if step.is_some() { max } else { a })
        };
        if a > b {
            return Err(format!("\"{part}\" is an empty range."));
        }
        let mut v = a;
        while v <= b {
            set[v as usize] = true;
            v += step_n;
        }
    }
    Ok(set)
}

pub fn parse(expr: &str) -> Result<Cron, String> {
    let t = expr.trim().to_lowercase();
    let text = ALIASES.iter().find(|a| a.0 == t).map(|a| a.1.to_string()).unwrap_or_else(|| expr.trim().to_string());
    let parts: Vec<&str> = text.split_whitespace().collect();
    if parts.len() != 5 {
        return Err("A cron expression has 5 fields: minute hour day month weekday.".into());
    }
    let mut dow = field(parts[4], 0, 7, Some(DAY_NAMES), 0)?;
    if dow[7] {
        dow[0] = true;
    }
    Ok(Cron {
        minute: field(parts[0], 0, 59, None, 0)?,
        hour: field(parts[1], 0, 23, None, 0)?,
        dom: field(parts[2], 1, 31, None, 0)?,
        month: field(parts[3], 1, 12, Some(MONTH_NAMES), 1)?,
        dow,
        dom_any: parts[2] == "*",
        dow_any: parts[4] == "*",
    })
}

impl Cron {
    fn day_matches(&self, days: i64) -> bool {
        let (_, m, d) = civil(days);
        if !self.month[m as usize] {
            return false;
        }
        let dom = self.dom[d as usize];
        let dow = self.dow[weekday(days) as usize];
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (true, false) => dow,
            (false, true) => dom,
            // like cron: either day field may match
            _ => dom || dow,
        }
    }
}

pub fn valid_schedule(s: &str) -> bool {
    s.eq_ignore_ascii_case("@reboot") || parse(s).is_ok()
}

/// The next `count` runs after `now_ms` (UTC ms) of a schedule read on a clock `offset_min` from UTC (the server's).
pub fn next_runs(expr: &str, offset_min: i64, now_ms: i64, count: usize) -> Vec<i64> {
    if expr.trim().eq_ignore_ascii_case("@reboot") {
        return Vec::new();
    }
    let Ok(c) = parse(expr) else { return Vec::new() };
    let mut out = Vec::new();
    let start = now_ms.div_euclid(60_000) + offset_min;
    let mut m = start + 1;
    let end = start + 2 * 366 * 1440;
    while m < end && out.len() < count {
        let days = m.div_euclid(1440);
        let mins = m.rem_euclid(1440);
        if !c.day_matches(days) {
            m = (days + 1) * 1440;
            continue;
        }
        if !c.hour[(mins / 60) as usize] {
            m = days * 1440 + (mins / 60 + 1) * 60;
            continue;
        }
        if c.minute[(mins % 60) as usize] {
            out.push((m - offset_min) * 60_000);
        }
        m += 1;
    }
    out
}

fn weekdays_text(field: &str) -> Option<String> {
    let day = |v: &str| -> Option<usize> {
        if let Some(i) = DAY_NAMES.iter().position(|d| *d == v) {
            return Some(i);
        }
        (v.len() == 1 && v.as_bytes()[0].is_ascii_digit()).then(|| v.parse().unwrap_or(0)).filter(|d: &usize| *d <= 7)
    };
    if let Some((a, b)) = field.split_once('-') {
        if a.chars().all(|c| c.is_alphanumeric()) && b.chars().all(|c| c.is_alphanumeric()) {
            let (a, b) = (day(a), day(b));
            if a == Some(1) && b == Some(5) {
                return Some("Monday to Friday".into());
            }
            return match (a, b) {
                (Some(a), Some(b)) => Some(format!("{} to {}", WEEKDAYS[a], WEEKDAYS[b])),
                _ => None,
            };
        }
    }
    let list: Vec<Option<usize>> = field.split(',').map(day).collect();
    if list.iter().any(Option::is_none) {
        return None;
    }
    let list: Vec<usize> = list.into_iter().flatten().collect();
    if list.len() == 2 && list.contains(&6) && (list.contains(&0) || list.contains(&7)) {
        return Some("Saturday and Sunday".into());
    }
    Some(format!("Every {}", list.iter().map(|d| WEEKDAYS[*d]).collect::<Vec<_>>().join(", ")))
}

/// A plain description of a schedule, or "" when it is not a common shape.
pub fn describe(expr: &str) -> String {
    let s = expr.trim().to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ");
    let macro_text = match s.as_str() {
        "@reboot" => Some("At every boot"),
        "@yearly" | "@annually" => Some("Every year on 1 Jan at 00:00"),
        "@monthly" => Some("On the 1st of every month at 00:00"),
        "@weekly" => Some("Every Sunday at 00:00"),
        "@daily" | "@midnight" => Some("Every day at 00:00"),
        "@hourly" => Some("Every hour at :00"),
        _ => None,
    };
    if let Some(t) = macro_text {
        return t.into();
    }
    let p: Vec<&str> = s.split(' ').collect();
    if p.len() != 5 {
        return String::new();
    }
    let (mi, h, dom, mon, dow) = (p[0], p[1], p[2], p[3], p[4]);
    let num = |v: &str| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit());
    let every = |v: &str| v.strip_prefix("*/").filter(|n| num(n)).and_then(|n| n.parse::<u32>().ok()).filter(|n| *n > 0);
    let two = |v: &str| format!("{v:0>2}");
    let rest_any = dom == "*" && mon == "*" && dow == "*";
    if p.iter().all(|x| *x == "*") {
        return "Every minute".into();
    }
    if let (Some(n), true, true) = (every(mi), h == "*", rest_any) {
        return format!("Every {n} minutes");
    }
    if num(mi) && h == "*" && rest_any {
        return format!("Every hour at :{}", two(mi));
    }
    if let (true, Some(n), true) = (num(mi), every(h), rest_any) {
        return format!("Every {n} hours at :{}", two(mi));
    }
    if num(mi) && num(h) {
        let time = format!("{}:{}", two(h), two(mi));
        if mon == "*" && dom == "*" && dow == "*" {
            return format!("Every day at {time}");
        }
        if mon == "*" && dom == "*" {
            return weekdays_text(dow).map(|d| format!("{d} at {time}")).unwrap_or_default();
        }
        if mon == "*" && num(dom) && dow == "*" {
            return format!("On day {dom} of every month at {time}");
        }
        if num(mon) && num(dom) && dow == "*" {
            let m: usize = mon.parse().unwrap_or(0);
            if (1..=12).contains(&m) {
                return format!("Every year on {dom} {} at {time}", MONTHS[m - 1]);
            }
        }
    }
    String::new()
}

// ---------- crontab lines and files ----------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Job {
    pub file: String,
    pub line: usize,
    pub raw: String,
    pub enabled: bool,
    pub schedule: String,
    pub user: Option<String>,
    pub command: String,
    pub name: String,
    pub name_line: Option<usize>,
}

impl Job {
    pub fn key(&self) -> String {
        format!("{}#{}", self.file, self.line)
    }
}

/// A cron line: "<5 fields | @macro> [user] command". with_user: the system files' user column.
pub fn parse_job_line(text: &str, with_user: bool) -> Option<(String, Option<String>, String)> {
    let t = text.trim_start();
    let (schedule, rest) = if t.starts_with('@') {
        let end = t.find(char::is_whitespace)?;
        let word = &t[..end];
        if !word[1..].chars().all(|c| c.is_ascii_alphabetic()) || word.len() < 2 {
            return None;
        }
        if !MACROS.contains(&word.to_lowercase().as_str()) {
            return None;
        }
        (word.to_string(), t[end..].trim_start())
    } else {
        let mut rest = t;
        let mut fields = Vec::new();
        for _ in 0..5 {
            let end = rest.find(char::is_whitespace)?;
            fields.push(&rest[..end]);
            rest = rest[end..].trim_start();
        }
        if !fields.iter().all(|f| f.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '*' | '/' | ',' | '-'))) {
            return None;
        }
        (fields.join(" "), rest)
    };
    if !valid_schedule(&schedule) {
        return None;
    }
    let mut rest = rest.to_string();
    let mut user = None;
    if with_user {
        let r = rest.trim_start();
        let end = r.find(char::is_whitespace)?;
        user = Some(r[..end].to_string());
        rest = r[end..].trim_start().to_string();
    }
    if rest.trim().is_empty() {
        return None;
    }
    Some((schedule, user, rest.trim().to_string()))
}

fn is_comment(line: &str) -> bool {
    line.trim_start().starts_with('#')
}

fn uncomment(line: &str) -> String {
    let t = line.trim_start().trim_start_matches('#');
    t.strip_prefix(' ').unwrap_or(t).to_string()
}

fn is_env(line: &str) -> bool {
    let t = line.trim_start();
    let mut chars = t.chars();
    let first_ok = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    if !first_ok {
        return false;
    }
    let name_end = t.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(t.len());
    t[name_end..].trim_start().starts_with('=')
}

/// Every job of one file, and its variable lines. A single comment line straight above a job (not part of a longer
/// comment block) is its name.
pub fn parse_file(text: &str, file: &str, with_user: bool) -> (Vec<Job>, Vec<String>) {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut jobs = Vec::new();
    let mut env = Vec::new();
    let plain_comment = |i: Option<usize>| -> bool {
        match i.and_then(|i| lines.get(i)) {
            Some(l) => is_comment(l) && parse_job_line(&uncomment(l), with_user).is_none(),
            None => false,
        }
    };
    for (i, line) in lines.iter().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let (job, enabled) = if is_comment(line) {
            (parse_job_line(&uncomment(line), with_user), false)
        } else if is_env(line) {
            env.push(line.trim().to_string());
            continue;
        } else {
            (parse_job_line(line, with_user), true)
        };
        let Some((schedule, user, command)) = job else { continue };
        let prev = i.checked_sub(1);
        let prev2 = i.checked_sub(2);
        let named = plain_comment(prev) && !plain_comment(prev2);
        // a commented "job" inside a longer comment block is documentation, like the example in Debian's /etc/crontab
        if !enabled && plain_comment(prev) && !named {
            continue;
        }
        jobs.push(Job {
            file: file.to_string(),
            line: i,
            raw: line.to_string(),
            enabled,
            schedule: schedule.split_whitespace().collect::<Vec<_>>().join(" "),
            user,
            command,
            name: if named { uncomment(lines[i - 1]).trim().to_string() } else { String::new() },
            name_line: if named { Some(i - 1) } else { None },
        });
    }
    (jobs, env)
}

/// cron turns an unescaped % into a newline; text after the first one is the command's stdin.
pub fn split_percent(command: &str) -> (String, Option<String>) {
    let b = command.as_bytes();
    let at = (0..b.len()).find(|&i| b[i] == b'%' && (i == 0 || b[i - 1] != b'\\'));
    let unescape = |s: &str| s.replace("\\%", "%");
    match at {
        None => (unescape(command), None),
        Some(i) => {
            let rest = &command[i + 1..];
            // the other unescaped % are newlines
            let mut stdin = String::new();
            let rb = rest.as_bytes();
            let mut j = 0;
            while j < rb.len() {
                if rb[j] == b'\\' && j + 1 < rb.len() && rb[j + 1] == b'%' {
                    stdin.push('%');
                    j += 2;
                    continue;
                }
                if rb[j] == b'%' {
                    stdin.push('\n');
                    j += 1;
                    continue;
                }
                let ch = rest[j..].chars().next().unwrap_or(' ');
                stdin.push(ch);
                j += ch.len_utf8();
            }
            (unescape(&command[..i]), Some(stdin))
        }
    }
}

pub fn valid_user(u: &str) -> bool {
    let re = regex::Regex::new(r"(?i)^[a-z_][a-z0-9_.-]*\$?$").unwrap();
    re.is_match(u)
}

/// The line of a job, checked.
pub fn job_line(schedule: &str, user: Option<&str>, command: &str, with_user: bool) -> Result<String, String> {
    let s = schedule.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.is_empty() {
        return Err("A job needs a schedule.".into());
    }
    if !valid_schedule(&s) {
        return Err(match parse(&s) {
            Err(e) => format!("Schedule \"{s}\": {e}"),
            Ok(_) => format!("\"{s}\" is not a valid schedule."),
        });
    }
    let cmd = command.trim();
    if cmd.is_empty() {
        return Err("A job needs a command.".into());
    }
    if cmd.contains('\n') || cmd.contains('\r') {
        return Err("A cron command must be one line. Put longer scripts in a file and run that.".into());
    }
    let u = user.unwrap_or("").trim();
    if with_user && !valid_user(u) {
        return Err("System cron jobs need the user they run as (e.g. root).".into());
    }
    Ok(if with_user { format!("{s} {u} {cmd}") } else { format!("{s} {cmd}") })
}

pub fn clean_name(name: &str) -> String {
    name.replace(['\r', '\n'], " ").trim().chars().take(200).collect()
}

/// What the job dialog saves.
#[derive(Debug, Clone, Default)]
pub struct JobInput {
    pub name: String,
    pub schedule: String,
    pub command: String,
    pub user: Option<String>,
    pub enabled: bool,
}

const CHANGED: &str = "This cron file was changed on the server meanwhile. Refresh and try again.";

fn find(lines: &[String], job: &Job) -> Result<usize, String> {
    match lines.get(job.line) {
        Some(l) if *l == job.raw => Ok(job.line),
        _ => Err(CHANGED.into()),
    }
}

pub fn add(lines: &[String], input: &JobInput, with_user: bool) -> Result<Vec<String>, String> {
    let mut out = lines.to_vec();
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    let name = clean_name(&input.name);
    let line = job_line(&input.schedule, input.user.as_deref(), &input.command, with_user)?;
    if !out.is_empty() {
        out.push(String::new());
    }
    if !name.is_empty() {
        out.push(format!("# {name}"));
    }
    out.push(if input.enabled { line } else { format!("# {line}") });
    Ok(out)
}

pub fn update(lines: &[String], job: &Job, input: &JobInput, with_user: bool) -> Result<Vec<String>, String> {
    let at = find(lines, job)?;
    let named = job.name_line == at.checked_sub(1) && at > 0 && is_comment(&lines[at - 1]);
    let name = clean_name(&input.name);
    let line = job_line(&input.schedule, input.user.as_deref(), &input.command, with_user)?;
    let mut replacement = Vec::new();
    if !name.is_empty() {
        replacement.push(format!("# {name}"));
    }
    replacement.push(if input.enabled { line } else { format!("# {line}") });
    let mut out = lines.to_vec();
    let from = if named { at - 1 } else { at };
    out.splice(from..=at, replacement);
    Ok(out)
}

pub fn toggle(lines: &[String], job: &Job, enabled: bool) -> Result<Vec<String>, String> {
    let at = find(lines, job)?;
    let mut out = lines.to_vec();
    out[at] = if enabled { uncomment(&lines[at]) } else { format!("# {}", lines[at]) };
    Ok(out)
}

pub fn delete(lines: &[String], job: &Job) -> Result<Vec<String>, String> {
    let at = find(lines, job)?;
    let named = job.name_line == at.checked_sub(1) && at > 0 && is_comment(&lines[at - 1]);
    let mut out = lines.to_vec();
    let i = if named { at - 1 } else { at };
    out.drain(i..=at);
    // no double blank line where the job was
    if i > 0 && out.get(i - 1).is_some_and(|l| l.trim().is_empty()) && out.get(i).is_none_or(|l| l.trim().is_empty()) && i < out.len() {
        out.remove(i);
    }
    Ok(out)
}

/// A bulk change of several jobs (the bulk bar of the menu).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BulkOp {
    Enable,
    Disable,
    Delete,
}

impl BulkOp {
    pub fn of(name: &str) -> Option<BulkOp> {
        match name {
            "enable" => Some(BulkOp::Enable),
            "disable" => Some(BulkOp::Disable),
            "delete" => Some(BulkOp::Delete),
            _ => None,
        }
    }
}

/// Several jobs of one file changed in one go, for one write of the file: the jobs are taken from the bottom of the
/// file up, so a delete never moves a line read above it. One result per job, in the order given; a job whose line
/// changed fails alone (the others still change), a job that is already as asked is left as it is.
pub fn bulk(lines: &[String], jobs: &[Job], op: BulkOp) -> (Vec<String>, Vec<Result<(), String>>) {
    let mut out = lines.to_vec();
    let mut results: Vec<Result<(), String>> = vec![Ok(()); jobs.len()];
    let mut order: Vec<usize> = (0..jobs.len()).collect();
    order.sort_by(|a, b| jobs[*b].line.cmp(&jobs[*a].line));
    let mut seen = std::collections::HashSet::new();
    for i in order {
        let j = &jobs[i];
        if !seen.insert(j.line) {
            continue;
        }
        let r = match op {
            BulkOp::Enable | BulkOp::Disable if j.enabled == (op == BulkOp::Enable) => find(&out, j).map(|_| out.clone()),
            BulkOp::Enable => toggle(&out, j, true),
            BulkOp::Disable => toggle(&out, j, false),
            BulkOp::Delete => delete(&out, j),
        };
        match r {
            Ok(next) => out = next,
            Err(e) => results[i] = Err(e),
        }
    }
    (out, results)
}

/// The text a crontab gets back: lines joined, one newline at the end ("" when nothing is left).
pub fn crontab_text(lines: &[String]) -> String {
    let t = lines.join("\n");
    let t = format!("{}\n", t.trim_end_matches('\n'));
    if t.trim().is_empty() {
        String::new()
    } else {
        t
    }
}

/// "in 5 min", "in 3 h", "in 2 days".
pub fn relative(ms: i64, now: i64) -> String {
    let mins = ((ms - now) as f64 / 60_000.0).round() as i64;
    if mins < 1 {
        "in < 1 min".into()
    } else if mins < 60 {
        format!("in {mins} min")
    } else if mins < 48 * 60 {
        format!("in {} h", (mins as f64 / 60.0).round() as i64)
    } else {
        format!("in {} days", (mins as f64 / 1440.0).round() as i64)
    }
}

/// "CET, UTC+01:00".
pub fn tz_label(name: &str, offset: i64) -> String {
    let a = offset.abs();
    format!("{}UTC{}{:02}:{:02}", if name.is_empty() { String::new() } else { format!("{name}, ") }, if offset < 0 { '-' } else { '+' }, a / 60, a % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bulk_changes_many_jobs_in_one_pass() {
        let text = "MAILTO=me\n\n# backup\n0 2 * * * /bin/backup\n*/5 * * * * /bin/ping\n# 0 3 * * * /bin/off\n\n# report\n30 6 * * 1 /bin/report\n";
        let lines: Vec<String> = text.split('\n').map(String::from).collect();
        let (jobs, _) = parse_file(text, "crontab:me", false);
        assert_eq!(jobs.len(), 4);
        let by = |c: &str| jobs.iter().find(|j| j.command == c).unwrap().clone();
        // deleting the first and the last job: both names go, the lines between stay
        let (out, res) = bulk(&lines, &[by("/bin/backup"), by("/bin/report")], BulkOp::Delete);
        assert!(res.iter().all(|r| r.is_ok()));
        let t = crontab_text(&out);
        assert!(!t.contains("backup") && !t.contains("report") && t.contains("/bin/ping") && t.contains("# 0 3 * * * /bin/off"), "{t}");
        // disabling: the enabled ones get a #, the one that is off already stays as it was
        let (out, res) = bulk(&lines, &[by("/bin/ping"), by("/bin/off"), by("/bin/report")], BulkOp::Disable);
        assert!(res.iter().all(|r| r.is_ok()));
        let (again, _) = parse_file(&crontab_text(&out), "crontab:me", false);
        assert!(again.iter().all(|j| !j.enabled || j.command == "/bin/backup"));
        assert_eq!(out.iter().filter(|l| l.starts_with("# # ")).count(), 0);
        // a job whose line changed fails alone
        let mut stale = by("/bin/ping");
        stale.raw = "*/5 * * * * /bin/other".into();
        let (out, res) = bulk(&lines, &[stale, by("/bin/off")], BulkOp::Enable);
        assert!(res[0].is_err() && res[1].is_ok());
        assert!(crontab_text(&out).contains("\n0 3 * * * /bin/off\n"));
    }

    #[test]
    fn schedules() {
        assert!(parse("*/5 * * * *").is_ok());
        assert!(parse("0 2 * * mon-fri").is_ok());
        assert!(parse("0 25 * * *").is_err());
        assert!(parse("1 2 3").is_err());
        assert!(valid_schedule("@reboot"));
        assert_eq!(describe("0 2 * * *"), "Every day at 02:00");
        assert_eq!(describe("*/15 * * * *"), "Every 15 minutes");
        assert_eq!(describe("0 8 * * 1-5"), "Monday to Friday at 08:00");
        assert_eq!(describe("30 * * * *"), "Every hour at :30");
        assert_eq!(describe("0 4 1 * *"), "On day 1 of every month at 04:00");
        assert_eq!(describe("0 0 25 12 *"), "Every year on 25 Dec at 00:00");
        assert_eq!(describe("0 3 * * 6,0"), "Saturday and Sunday at 03:00");
        assert_eq!(describe("@weekly"), "Every Sunday at 00:00");
        // 2026-11-15 (Sunday) 10:00 UTC; daily at 02:00 on UTC+7 -> 2026-11-15 19:00 UTC
        let now = 20_772 * 86_400_000 + 10 * 3_600_000;
        let next = next_runs("0 2 * * *", 420, now, 2);
        assert_eq!(next[0], 20_772 * 86_400_000 + 19 * 3_600_000);
        assert_eq!(next[1] - next[0], 86_400_000);
        let weekly = next_runs("0 3 * * 1", 0, now, 1);
        assert_eq!(weekly[0], 20_773 * 86_400_000 + 3 * 3_600_000);
        assert!(next_runs("@reboot", 0, now, 3).is_empty());
    }

    #[test]
    fn files() {
        let text = "SHELL=/bin/sh\n# Example of job definition:\n# m h dom mon dow user command\n# 17 * * * * root cd / && run-parts --report /etc/cron.hourly\n\n# Nightly backup\n0 2 * * * root /usr/local/bin/backup.sh\n# 5 4 * * * www-data php /srv/cron.php\n@reboot root /opt/start.sh\n";
        let (jobs, env) = parse_file(text, "/etc/crontab", true);
        assert_eq!(env, vec!["SHELL=/bin/sh"]);
        assert_eq!(jobs.len(), 3, "{jobs:?}");
        assert_eq!(jobs[0].name, "Nightly backup");
        assert_eq!(jobs[0].user.as_deref(), Some("root"));
        assert_eq!(jobs[0].name_line, Some(5));
        assert!(!jobs[1].enabled);
        assert_eq!(jobs[1].command, "php /srv/cron.php");
        assert_eq!(jobs[2].schedule, "@reboot");

        let user = "*/5 * * * * /bin/check\n";
        let (j, _) = parse_file(user, "crontab:me", false);
        assert_eq!(j[0].schedule, "*/5 * * * *");
        let lines: Vec<String> = user.split('\n').map(String::from).collect();
        let input = JobInput { name: "Ping".into(), schedule: "0 * * * *".into(), command: "/bin/ping -c1 x".into(), user: None, enabled: true };
        let added = add(&lines, &input, false).unwrap();
        assert_eq!(crontab_text(&added), "*/5 * * * * /bin/check\n\n# Ping\n0 * * * * /bin/ping -c1 x\n");
        let (j2, _) = parse_file(&crontab_text(&added), "crontab:me", false);
        assert_eq!(j2[1].name, "Ping");
        let lines2: Vec<String> = crontab_text(&added).split('\n').map(String::from).collect();
        let off = toggle(&lines2, &j2[0], false).unwrap();
        assert_eq!(off[0], "# */5 * * * * /bin/check");
        let gone = delete(&lines2, &j2[1]).unwrap();
        assert_eq!(crontab_text(&gone), "*/5 * * * * /bin/check\n");
        let mut stale = j2[0].clone();
        stale.raw = "x".into();
        assert!(delete(&lines2, &stale).is_err());
        assert!(job_line("0 2 * * *", None, "a\nb", false).is_err());
        assert!(job_line("0 2 * * *", Some(""), "x", true).is_err());
        assert_eq!(split_percent("echo a%b%c"), ("echo a".into(), Some("b\nc".into())));
        assert_eq!(split_percent("date +\\%F"), ("date +%F".into(), None));
    }
}
