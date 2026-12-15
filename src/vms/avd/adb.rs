//! Tools for a running device over adb: install an APK, screenshots and input (what makes a headless emulator usable
//! from the web), logcat as a stream, the argv of `adb shell` for a terminal, and emulator snapshots (console).
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::images::{split_lines, Progress};
use super::{args, check_name, check_serial, run, SdkInfo, R};
use serde::{Deserialize, Serialize};
use crate::os::process::{Child, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

pub const KEY_BACK: &str = "KEYCODE_BACK";
pub const KEY_HOME: &str = "KEYCODE_HOME";
pub const KEY_RECENTS: &str = "KEYCODE_APP_SWITCH";
pub const KEY_POWER: &str = "KEYCODE_POWER";
pub const KEY_ENTER: &str = "KEYCODE_ENTER";

fn adb_run(sdk: &SdkInfo, serial: &str, rest: &[&str], timeout: Duration) -> R<super::Out> {
    check_serial(serial)?;
    let adb = sdk.tool("adb")?;
    let mut a = args(&["-s", serial]);
    a.extend(rest.iter().map(|s| s.to_string()));
    run(sdk, adb, &a, None, timeout)
}

/// Installs (or replaces) an APK: `adb -s X install -r -t <file>`. Returns adb's last line ("Success").
pub fn install_apk(sdk: &SdkInfo, serial: &str, path: &std::path::Path, progress: &dyn Fn(Progress)) -> R<String> {
    if !path.nx_is_file() {
        return Err(format!("{} is not a file.", path.display()));
    }
    let size = crate::os::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    progress(Progress { percent: None, text: format!("Installing {} ({})…", path.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(), super::super::bytes(size as f64)) });
    let p = path.to_string_lossy().into_owned();
    let o = adb_run(sdk, serial, &["install", "-r", "-t", &p], Duration::from_secs(600))?;
    let text = format!("{}\n{}", o.text(), o.stderr);
    let last = text.lines().map(str::trim).filter(|l| !l.is_empty()).last().unwrap_or_default().to_string();
    if o.ok() && text.lines().any(|l| l.trim() == "Success") {
        progress(Progress { percent: Some(100), text: "Installed".into() });
        Ok("Success".into())
    } else {
        let fail = text.lines().map(str::trim).find(|l| l.contains("Failure") || l.starts_with("adb: failed") || l.starts_with("error:")).unwrap_or(&last).to_string();
        Err(format!("The APK was not installed: {fail}"))
    }
}

/// A PNG of the screen (`adb exec-out screencap -p`).
pub fn screenshot(sdk: &SdkInfo, serial: &str) -> R<Vec<u8>> {
    let o = adb_run(sdk, serial, &["exec-out", "screencap", "-p"], Duration::from_secs(15))?;
    if !o.ok() {
        return Err(o.error("screencap"));
    }
    if !o.stdout.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("The device did not send a PNG (is it still booting?).".into());
    }
    Ok(o.stdout)
}

fn input(sdk: &SdkInfo, serial: &str, rest: &[&str]) -> R<()> {
    let mut a = vec!["shell", "input"];
    a.extend_from_slice(rest);
    let o = adb_run(sdk, serial, &a, Duration::from_secs(10))?;
    // `input` prints its usage or an exception on errors, and adb shell passes its exit code
    let out = o.text();
    if !o.ok() || out.contains("Exception") || out.contains("Usage: input") {
        return Err(o.error("input"));
    }
    Ok(())
}

/// A tap at device pixels.
pub fn tap(sdk: &SdkInfo, serial: &str, x: u32, y: u32) -> R<()> {
    input(sdk, serial, &["tap", &x.to_string(), &y.to_string()])
}

/// A swipe (also a long press when both points are the same), `ms` long.
pub fn swipe(sdk: &SdkInfo, serial: &str, from: (u32, u32), to: (u32, u32), ms: u32) -> R<()> {
    input(sdk, serial, &["swipe", &from.0.to_string(), &from.1.to_string(), &to.0.to_string(), &to.1.to_string(), &ms.min(10_000).to_string()])
}

/// A key: `KEYCODE_BACK`… (KEY_* constants) or a number.
pub fn key(sdk: &SdkInfo, serial: &str, keycode: &str) -> R<()> {
    let ok = keycode.strip_prefix("KEYCODE_").is_some_and(|k| !k.is_empty() && k.len() <= 40 && k.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_'))
        || (!keycode.is_empty() && keycode.len() <= 3 && keycode.chars().all(|c| c.is_ascii_digit()));
    if !ok {
        return Err(format!("Not a key code: \"{keycode}\"."));
    }
    input(sdk, serial, &["keyevent", keycode])
}

/// The argument of `input text` as the device's shell must get it: spaces as %s, the whole single-quoted (adb shell
/// joins its arguments into one command line for the device's sh). Printable ASCII only (`input text` types nothing
/// else).
pub fn input_text_arg(s: &str) -> R<String> {
    if s.is_empty() {
        return Err("Nothing to type.".into());
    }
    if s.len() > 1000 {
        return Err("At most 1000 characters at a time.".into());
    }
    if let Some(c) = s.chars().find(|c| !(' '..='~').contains(c)) {
        return Err(format!("Only plain ASCII text can be typed (not \"{c}\")."));
    }
    Ok(super::super::sh_quote(&s.replace(' ', "%s")))
}

/// Types text; a newline presses Enter.
pub fn text(sdk: &SdkInfo, serial: &str, s: &str) -> R<()> {
    let parts: Vec<&str> = s.split('\n').collect();
    for (i, part) in parts.iter().enumerate() {
        let part = part.trim_end_matches('\r');
        if !part.is_empty() {
            let arg = input_text_arg(part)?;
            input(sdk, serial, &["text", &arg])?;
        }
        if i + 1 < parts.len() {
            key(sdk, serial, KEY_ENTER)?;
        }
    }
    Ok(())
}

/// The argv of an interactive shell on the device for a terminal (run it with `sdk::tool_env`, which carries the
/// adb server port).
pub fn shell_command(sdk: &SdkInfo, serial: &str) -> R<Vec<String>> {
    check_serial(serial)?;
    let adb = sdk.tool("adb")?;
    Ok(vec![adb.to_string_lossy().into_owned(), "-s".into(), serial.into(), "shell".into()])
}

// ---------- logcat ----------

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LogLine {
    /// "11-28 13:16:01.123"
    pub time: String,
    pub pid: u32,
    pub tid: u32,
    /// V D I W E F (A), "" for lines that are not log entries ("--------- beginning of main")
    pub level: String,
    pub tag: String,
    pub msg: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LogcatFilter {
    /// the lowest level shown: V D I W E F ("" = all)
    pub level: String,
    /// part of the tag (any case)
    pub tag: String,
    /// part of the tag or message (any case)
    pub text: String,
    /// how many old lines to show first (0 = 500)
    pub backlog: u32,
}

fn level_rank(l: &str) -> u8 {
    match l {
        "V" => 1,
        "D" => 2,
        "I" => 3,
        "W" => 4,
        "E" => 5,
        "F" | "A" => 6,
        _ => 0,
    }
}

impl LogcatFilter {
    pub fn matches(&self, l: &LogLine) -> bool {
        if !self.level.is_empty() && !l.level.is_empty() && level_rank(&l.level) < level_rank(&self.level.to_ascii_uppercase()) {
            return false;
        }
        if !self.tag.is_empty() && !l.tag.to_lowercase().contains(&self.tag.to_lowercase()) {
            return false;
        }
        if !self.text.is_empty() {
            let q = self.text.to_lowercase();
            if !l.msg.to_lowercase().contains(&q) && !l.tag.to_lowercase().contains(&q) {
                return false;
            }
        }
        true
    }
}

/// Parses a `logcat -v threadtime` line: `11-28 13:16:01.123  1234  5678 I ActivityManager: Start proc …`. Other
/// lines come back with an empty level and the whole line as the message.
pub fn parse_threadtime(line: &str) -> LogLine {
    let raw = LogLine { msg: line.to_string(), ..Default::default() };
    // date, time, pid, tid, level (separated by runs of spaces), then "Tag: message"
    let mut it = line.split_whitespace();
    let (Some(date), Some(time), Some(pid), Some(tid), Some(level)) = (it.next(), it.next(), it.next(), it.next(), it.next()) else { return raw };
    let date_ok = date.len() == 5 && date.as_bytes()[2] == b'-';
    let time_ok = time.len() >= 8 && time.as_bytes()[2] == b':';
    let (Ok(pid), Ok(tid)) = (pid.parse::<u32>(), tid.parse::<u32>()) else { return raw };
    if !date_ok || !time_ok || level.len() != 1 || level_rank(level) == 0 {
        return raw;
    }
    // the rest after the level letter: "Tag: message" (the tag may hold spaces; it ends at the first ": ")
    let Some(pos) = find_level(line, time, level) else { return raw };
    let rest = &line[pos..];
    let (tag, msg) = match rest.find(": ") {
        Some(i) => (rest[..i].trim(), &rest[i + 2..]),
        None => match rest.strip_suffix(':') {
            Some(t) => (t.trim(), ""),
            None => (rest.trim(), ""),
        },
    };
    LogLine { time: format!("{date} {time}"), pid, tid, level: level.to_string(), tag: tag.to_string(), msg: msg.to_string() }
}

/// Where the text after the level letter starts.
fn find_level(line: &str, time: &str, level: &str) -> Option<usize> {
    let after_time = line.find(time)? + time.len();
    let b = line.as_bytes();
    let mut i = after_time;
    // skip "  pid  tid "
    for _ in 0..2 {
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    if line.get(i..i + 1)? != level {
        return None;
    }
    Some((i + 2).min(line.len()))
}

/// A running `adb logcat`, its lines (filtered) through a channel. Dropping it ends adb.
pub struct LogcatStream {
    child: Child,
    rx: Receiver<LogLine>,
}

impl LogcatStream {
    /// The next line, or None after `timeout` (or when logcat ended: see `alive`).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<LogLine> {
        self.rx.recv_timeout(timeout).ok()
    }

    /// The lines waiting now, at most `max`.
    pub fn drain(&self, max: usize) -> Vec<LogLine> {
        self.rx.try_iter().take(max).collect()
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn stop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            super::kill_group(self.child.id(), libc::SIGTERM);
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}

impl Drop for LogcatStream {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Starts `adb -s X logcat -v threadtime -T <backlog> *:<level>`; the tag and text filters apply to each line here.
pub fn logcat(sdk: &SdkInfo, serial: &str, filter: &LogcatFilter) -> R<LogcatStream> {
    check_serial(serial)?;
    let adb = sdk.tool("adb")?;
    let lvl = filter.level.to_ascii_uppercase();
    if !lvl.is_empty() && level_rank(&lvl) == 0 {
        return Err(format!("Log level: one of V D I W E F (not \"{}\").", filter.level));
    }
    let backlog = if filter.backlog == 0 { 500 } else { filter.backlog.min(100_000) };
    let mut a = args(&["-s", serial, "logcat", "-v", "threadtime", "-T", &backlog.to_string()]);
    if !lvl.is_empty() {
        a.push(format!("*:{lvl}"));
    }
    let mut c = super::command(sdk, adb, &a);
    c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    let mut child = c.spawn().map_err(|e| format!("{}: {e}", adb.display()))?;
    let out = child.stdout.take().ok_or("no output")?;
    let (tx, rx) = mpsc::sync_channel::<LogLine>(20_000);
    let f = filter.clone();
    std::thread::spawn(move || {
        split_lines(out, |l| {
            let line = parse_threadtime(&l);
            if f.matches(&line) {
                // a reader that is too slow loses lines rather than blocking adb
                return !matches!(tx.try_send(line), Err(mpsc::TrySendError::Disconnected(_)));
            }
            true
        })
    });
    Ok(LogcatStream { child, rx })
}

/// Clears the device's log buffers (`adb logcat -c`).
pub fn logcat_clear(sdk: &SdkInfo, serial: &str) -> R<()> {
    let o = adb_run(sdk, serial, &["logcat", "-c"], Duration::from_secs(10))?;
    if o.ok() {
        Ok(())
    } else {
        Err(o.error("logcat -c"))
    }
}

// ---------- snapshots (emulator console through adb) ----------

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Snapshot {
    pub name: String,
    /// as the console prints it ("264M")
    pub size: String,
    /// "2026-11-28 10:00:00"
    pub date: String,
}

fn console(sdk: &SdkInfo, serial: &str, rest: &[&str]) -> R<String> {
    if !serial.starts_with("emulator-") {
        return Err(format!("{serial} is not an emulator: snapshots are for emulators."));
    }
    let mut a = vec!["emu"];
    a.extend_from_slice(rest);
    let o = adb_run(sdk, serial, &a, Duration::from_secs(120))?;
    let text = o.text();
    if let Some(ko) = text.lines().find(|l| l.trim_start().starts_with("KO")) {
        return Err(ko.trim().trim_start_matches("KO").trim_start_matches(':').trim().to_string());
    }
    if !o.ok() {
        return Err(o.error("emulator console"));
    }
    Ok(text)
}

/// Parses `adb emu avd snapshot list` (a qemu-style table under "List of snapshots…", then OK).
pub fn parse_snapshot_list(text: &str) -> Vec<Snapshot> {
    let mut out = Vec::new();
    for line in text.lines() {
        let t: Vec<&str> = line.split_whitespace().collect();
        if t.len() < 2 || t[0] == "ID" || t[0] == "OK" || line.starts_with("List of") || line.starts_with("There is no") {
            continue;
        }
        if !(t[0] == "--" || t[0].chars().all(|c| c.is_ascii_digit())) {
            continue;
        }
        out.push(Snapshot { name: t[1].to_string(), size: t.get(2).unwrap_or(&"").to_string(), date: t.get(3..5).map(|d| d.join(" ")).unwrap_or_default() });
    }
    out
}

pub fn snapshot_list(sdk: &SdkInfo, serial: &str) -> R<Vec<Snapshot>> {
    Ok(parse_snapshot_list(&console(sdk, serial, &["avd", "snapshot", "list"])?))
}

pub fn snapshot_save(sdk: &SdkInfo, serial: &str, name: &str) -> R<()> {
    check_name(name)?;
    console(sdk, serial, &["avd", "snapshot", "save", name]).map(|_| ())
}

pub fn snapshot_load(sdk: &SdkInfo, serial: &str, name: &str) -> R<()> {
    check_name(name)?;
    console(sdk, serial, &["avd", "snapshot", "load", name]).map(|_| ())
}

pub fn snapshot_delete(sdk: &SdkInfo, serial: &str, name: &str) -> R<()> {
    check_name(name)?;
    console(sdk, serial, &["avd", "snapshot", "delete", name]).map(|_| ())
}
