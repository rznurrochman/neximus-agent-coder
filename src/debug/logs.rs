//! The combined log viewer without its screen: lines from several sources in one buffer ordered by time (bounded),
//! the level of a line guessed from its text, the time of a line read from its text (ISO 8601, RFC 3339, syslog),
//! the filters (levels, text or regular expression, hidden sources), and the parsers of `journalctl -o json`,
//! `docker logs --timestamps` and asciicast recordings.
use crate::os::posix::libc;
use regex::Regex;
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    /// no level could be told
    Other,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
            Level::Other => "",
        }
    }
    pub fn index(self) -> usize {
        self as usize
    }
}

fn level_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?i)(?:^|[^A-Za-z0-9_])(fatal|panic(?:ked)?|crit(?:ical)?|emerg(?:ency)?|alert|err(?:or)?|exception|traceback|severe|warn(?:ing)?|info|notice|debug|trace|verbose)(?:[^A-Za-z0-9_]|$)"#).unwrap()
    })
}

fn word_level(w: &str) -> Level {
    match w.to_ascii_lowercase().as_str() {
        "fatal" | "panic" | "panicked" | "crit" | "critical" | "emerg" | "emergency" | "alert" | "err" | "error" | "exception" | "traceback" | "severe" => Level::Error,
        "warn" | "warning" => Level::Warn,
        "info" | "notice" => Level::Info,
        "debug" | "trace" | "verbose" => Level::Debug,
        _ => Level::Other,
    }
}

/// The level of a line: a JSON "level" field, a one-letter glog / Android prefix ("E1116", "W/Tag"), else the first
/// level word of the line (so "INFO no errors" is info).
pub fn detect_level(line: &str) -> Level {
    let t = line.trim_start();
    if t.starts_with('{') {
        if let Ok(v) = serde_json::from_str::<Value>(t) {
            for k in ["level", "lvl", "severity", "log.level", "levelname"] {
                if let Some(s) = v[k].as_str() {
                    let l = word_level(s);
                    if l != Level::Other {
                        return l;
                    }
                }
                if let Some(n) = v[k].as_u64() {
                    // pino / bunyan numbers
                    return match n {
                        n if n >= 50 => Level::Error,
                        40..=49 => Level::Warn,
                        30..=39 => Level::Info,
                        _ => Level::Debug,
                    };
                }
            }
        }
    }
    let b = t.as_bytes();
    if b.len() > 5 && matches!(b[0], b'E' | b'W' | b'I' | b'D' | b'F') && b[1].is_ascii_digit() && b[2].is_ascii_digit() && b[3].is_ascii_digit() && b[4].is_ascii_digit() {
        return match b[0] {
            b'E' | b'F' => Level::Error,
            b'W' => Level::Warn,
            b'I' => Level::Info,
            _ => Level::Debug,
        };
    }
    if b.len() > 2 && b[1] == b'/' && matches!(b[0], b'E' | b'W' | b'I' | b'D' | b'V' | b'F') {
        return match b[0] {
            b'E' | b'F' => Level::Error,
            b'W' => Level::Warn,
            b'I' => Level::Info,
            _ => Level::Debug,
        };
    }
    if let Some(c) = level_re().captures(line) {
        return word_level(&c[1]);
    }
    Level::Other
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's algorithm).
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// The offset of local time from UTC now, in seconds.
pub fn local_offset() -> i64 {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_gmtoff
    }
}

fn num(s: &[u8]) -> Option<u32> {
    if s.is_empty() || !s.iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    std::str::from_utf8(s).ok()?.parse().ok()
}

/// A timestamp at the start of `s`: "2024-11-16T12:03:04.123456789Z", "2024-11-16 12:03:04,123 +0700",
/// "2024/11/16 12:03:04". Without a zone it is local time. Returns (ms since the epoch, bytes used).
pub fn parse_iso(s: &str) -> Option<(i64, usize)> {
    let b = s.as_bytes();
    if b.len() < 19 {
        return None;
    }
    let y = num(&b[0..4])? as i64;
    if !(b[4] == b'-' || b[4] == b'/') || b[7] != b[4] {
        return None;
    }
    let mo = num(&b[5..7])?;
    let d = num(&b[8..10])?;
    if !(b[10] == b'T' || b[10] == b' ') || b[13] != b':' || b[16] != b':' {
        return None;
    }
    let h = num(&b[11..13])?;
    let mi = num(&b[14..16])?;
    let se = num(&b[17..19])?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut i = 19;
    let mut ms = 0i64;
    if i < b.len() && (b[i] == b'.' || b[i] == b',') {
        let start = i + 1;
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let frac = &s[start..i];
        let f3: String = frac.chars().chain("000".chars()).take(3).collect();
        ms = f3.parse().unwrap_or(0);
    }
    let base = (days_from_civil(y, mo, d) * 86400 + h as i64 * 3600 + mi as i64 * 60 + se as i64) * 1000 + ms;
    // the zone: Z, +07:00, +0700, " +0700"
    let mut j = i;
    if j < b.len() && b[j] == b' ' && j + 1 < b.len() && (b[j + 1] == b'+' || b[j + 1] == b'-') {
        j += 1;
    }
    if j < b.len() && (b[j] == b'Z' || b[j] == b'z') {
        return Some((base, j + 1));
    }
    if j < b.len() && (b[j] == b'+' || b[j] == b'-') {
        let sign = if b[j] == b'-' { -1 } else { 1 };
        let rest = &b[j + 1..];
        let (oh, om, used) = if rest.len() >= 5 && rest[2] == b':' {
            (num(&rest[0..2]), num(&rest[3..5]), 6)
        } else if rest.len() >= 4 && rest[..4].iter().all(|c| c.is_ascii_digit()) {
            (num(&rest[0..2]), num(&rest[2..4]), 5)
        } else if rest.len() >= 2 && rest[..2].iter().all(|c| c.is_ascii_digit()) {
            (num(&rest[0..2]), Some(0), 3)
        } else {
            (None, None, 0)
        };
        if let (Some(oh), Some(om)) = (oh, om) {
            return Some((base - sign * (oh as i64 * 3600 + om as i64 * 60) * 1000, j + used));
        }
    }
    Some((base - local_offset() * 1000, i))
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// A syslog time at the start: "Nov 16 12:03:04" (this year, local time; last year when that is in the future).
pub fn parse_syslog(s: &str, now_ms: i64) -> Option<(i64, usize)> {
    let b = s.as_bytes();
    if b.len() < 15 {
        return None;
    }
    let mo = MONTHS.iter().position(|m| s.starts_with(m))? as u32 + 1;
    if b[3] != b' ' {
        return None;
    }
    let dstr = s[4..6].trim();
    let d: u32 = dstr.parse().ok()?;
    if b[6] != b' ' || b[9] != b':' || b[12] != b':' {
        return None;
    }
    let h = num(&b[7..9])?;
    let mi = num(&b[10..12])?;
    let se = num(&b[13..15])?;
    let off = local_offset();
    let year = {
        let days = (now_ms / 1000 + off).div_euclid(86400);
        civil_year(days)
    };
    let at = |y: i64| (days_from_civil(y, mo, d) * 86400 + h as i64 * 3600 + mi as i64 * 60 + se as i64 - off) * 1000;
    let mut t = at(year);
    if t > now_ms + 86_400_000 {
        t = at(year - 1);
    }
    Some((t, 15))
}

fn civil_year(days: i64) -> i64 {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    yoe + era * 400 + if m <= 2 { 1 } else { 0 }
}

/// The time written at the start of a log line (after an optional "[" or level word), if any.
pub fn line_time(line: &str, now_ms: i64) -> Option<i64> {
    let t = line.trim_start();
    let t = t.strip_prefix('[').unwrap_or(t);
    parse_iso(t).map(|x| x.0).or_else(|| parse_syslog(t, now_ms).map(|x| x.0))
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// "12:03:04.123" (local time).
pub fn clock(ms: i64) -> String {
    let s = ms.div_euclid(1000) + local_offset();
    let sec = s.rem_euclid(86400);
    format!("{:02}:{:02}:{:02}.{:03}", sec / 3600, (sec / 60) % 60, sec % 60, ms.rem_euclid(1000))
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub ts: i64,
    pub seq: u64,
    pub src: u32,
    pub level: Level,
    pub text: String,
}

/// A line as a source reads it, before it gets its place.
#[derive(Clone, Debug, PartialEq)]
pub struct Raw {
    /// the time the source gives (journal, docker), else None (read from the text, else the time it arrived)
    pub ts: Option<i64>,
    pub level: Option<Level>,
    pub text: String,
}

impl Raw {
    pub fn text(t: impl Into<String>) -> Raw {
        Raw { ts: None, level: None, text: t.into() }
    }
}

/// The lines of all sources ordered by time (then by arrival), at most `cap`: the oldest go first.
pub struct Buffer {
    pub entries: VecDeque<Entry>,
    pub cap: usize,
    next_seq: u64,
    /// the last time of each source: lines without a time of their own (a stack trace) stay after it
    last: std::collections::HashMap<u32, (i64, Level)>,
    /// how many lines were dropped because the buffer was full
    pub dropped: u64,
}

impl Buffer {
    pub fn new(cap: usize) -> Buffer {
        Buffer { entries: VecDeque::new(), cap: cap.max(1), next_seq: 0, last: Default::default(), dropped: 0 }
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.dropped = 0;
    }

    /// Adds a line of source `src` that arrived at `now`. Returns its index in the buffer.
    pub fn push(&mut self, src: u32, raw: Raw, now: i64) -> usize {
        let text = raw.text.trim_end_matches(['\r', '\n']).to_string();
        let own = raw.ts.or_else(|| line_time(&text, now));
        // a continuation line (indented, "at ...", "Caused by", "File ..."): the level of the line it continues
        let cont = own.is_none() && (text.starts_with(' ') || text.starts_with('\t') || text.starts_with("Caused by") || text.starts_with("  File "));
        let prev = self.last.get(&src).copied();
        let ts = own.or(prev.map(|p| p.0)).unwrap_or(now);
        let level = raw.level.unwrap_or_else(|| {
            let l = detect_level(&text);
            if l == Level::Other && cont {
                prev.map(|p| p.1).unwrap_or(Level::Other)
            } else {
                l
            }
        });
        self.last.insert(src, (ts, level));
        let seq = self.next_seq;
        self.next_seq += 1;
        let e = Entry { ts, seq, src, level, text };
        // most lines come in order: look from the end
        let idx = if self.entries.back().is_none_or(|b| (b.ts, b.seq) <= (e.ts, e.seq)) {
            self.entries.len()
        } else {
            self.entries.partition_point(|x| (x.ts, x.seq) <= (e.ts, e.seq))
        };
        self.entries.insert(idx, e);
        let mut idx = idx;
        while self.entries.len() > self.cap {
            self.entries.pop_front();
            self.dropped += 1;
            idx = idx.saturating_sub(1);
        }
        idx
    }

    /// Forgets the lines of a source.
    pub fn remove_source(&mut self, src: u32) {
        self.entries.retain(|e| e.src != src);
        self.last.remove(&src);
    }
}

#[derive(Clone, Debug)]
pub struct Filter {
    /// shown levels, by Level::index (Other is shown with Info)
    pub levels: [bool; 5],
    pub text: String,
    pub regex: Option<Regex>,
    pub hidden: Vec<u32>,
}

impl Default for Filter {
    fn default() -> Filter {
        Filter { levels: [true; 5], text: String::new(), regex: None, hidden: vec![] }
    }
}

impl Filter {
    /// Sets the text of the filter; with `is_regex` it is a regular expression (Err: its error, the filter is the
    /// plain text meanwhile).
    pub fn set_text(&mut self, text: &str, is_regex: bool) -> Result<(), String> {
        self.text = text.to_string();
        self.regex = None;
        if is_regex && !text.is_empty() {
            match Regex::new(text) {
                Ok(r) => self.regex = Some(r),
                Err(e) => return Err(e.to_string().lines().last().unwrap_or("bad expression").to_string()),
            }
        }
        Ok(())
    }

    pub fn matches(&self, e: &Entry) -> bool {
        let li = if e.level == Level::Other { Level::Info.index() } else { e.level.index() };
        if !self.levels[li] || self.hidden.contains(&e.src) {
            return false;
        }
        if let Some(r) = &self.regex {
            return r.is_match(&e.text);
        }
        if self.text.is_empty() {
            return true;
        }
        let q = self.text.to_lowercase();
        e.text.to_lowercase().contains(&q)
    }
}

/// A line of `journalctl -o json`: (time, level, "unit: message").
pub fn parse_journal(line: &str) -> Option<Raw> {
    let v: Value = serde_json::from_str(line).ok()?;
    let us: i64 = v["__REALTIME_TIMESTAMP"].as_str().and_then(|s| s.parse().ok())?;
    let msg = match &v["MESSAGE"] {
        Value::String(s) => s.clone(),
        // not UTF-8: an array of bytes
        Value::Array(a) => String::from_utf8_lossy(&a.iter().filter_map(|b| b.as_u64().map(|b| b as u8)).collect::<Vec<u8>>()).into_owned(),
        _ => String::new(),
    };
    let who = v["SYSLOG_IDENTIFIER"].as_str().or(v["_SYSTEMD_UNIT"].as_str()).or(v["_SYSTEMD_USER_UNIT"].as_str()).or(v["_COMM"].as_str()).unwrap_or("");
    let pid = v["_PID"].as_str().map(|p| format!("[{p}]")).unwrap_or_default();
    let prio: Option<u32> = v["PRIORITY"].as_str().and_then(|p| p.parse().ok());
    let from_prio = prio.map(|p| match p {
        0..=3 => Level::Error,
        4 => Level::Warn,
        5 | 6 => Level::Info,
        _ => Level::Debug,
    });
    // the message's own level word beats the default "info" of programs that log everything at priority 6
    let level = match (from_prio, detect_level(&msg)) {
        (Some(Level::Info), l) if l != Level::Other => Some(l),
        (p, _) => p,
    };
    Some(Raw { ts: Some(us / 1000), level, text: if who.is_empty() { msg } else { format!("{who}{pid}: {msg}") } })
}

/// A line of `docker logs --timestamps`: the RFC 3339 time, then the line.
pub fn parse_docker(line: &str) -> Raw {
    if let Some((ts, used)) = parse_iso(line) {
        let rest = line[used..].strip_prefix(' ').unwrap_or(&line[used..]);
        return Raw { ts: Some(ts), level: None, text: rest.to_string() };
    }
    Raw::text(line)
}

/// The start time (ms) in the header of an asciicast v2 recording.
pub fn cast_start(header: &str) -> Option<i64> {
    let v: Value = serde_json::from_str(header).ok()?;
    v["timestamp"].as_f64().map(|t| (t * 1000.0) as i64)
}

/// An output event of a recording: (seconds since the start, text).
pub fn cast_event(line: &str) -> Option<(f64, String)> {
    let v: Value = serde_json::from_str(line).ok()?;
    if v[1].as_str() != Some("o") {
        return None;
    }
    Some((v[0].as_f64()?, v[2].as_str()?.to_string()))
}

/// Cuts terminal output into lines: the pieces come in any size, `push` returns the whole lines (escape sequences
/// removed, empty lines dropped); the rest waits for its end of line.
#[derive(Default)]
pub struct LineSplitter {
    part: String,
}

impl LineSplitter {
    pub fn push(&mut self, text: &str) -> Vec<String> {
        self.part.push_str(text);
        let mut out = Vec::new();
        while let Some(i) = self.part.find('\n') {
            let line: String = self.part.drain(..=i).collect();
            let clean = strip_ansi(&line);
            let clean = clean.trim_end();
            if !clean.trim().is_empty() {
                out.push(clean.to_string());
            }
        }
        // a terminal UI that never ends its lines: keep the piece bounded
        if self.part.len() > 16 * 1024 {
            let clean = strip_ansi(&std::mem::take(&mut self.part));
            if !clean.trim().is_empty() {
                out.push(clean.trim_end().to_string());
            }
        }
        out
    }
}

/// Text without terminal escape sequences and carriage returns (the last rewrite of a line wins).
pub fn strip_ansi(text: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"\x1b\[[0-9;?<>=]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b[()][A-Za-z0-9]|\x1b[=>78DEHMNOZc]|[\x00-\x08\x0b\x0c\x0e-\x1f\x7f]").unwrap());
    let s = re.replace_all(text, "");
    // "50%\r100%" shows "100%"
    s.split('\n').map(|l| l.trim_end_matches('\r').rsplit('\r').next().unwrap_or("").to_string()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_from_text() {
        assert_eq!(detect_level("2024-01-01 ERROR something broke"), Level::Error);
        assert_eq!(detect_level("[warn] disk almost full"), Level::Warn);
        assert_eq!(detect_level("INFO: no errors found"), Level::Info);
        assert_eq!(detect_level("level=debug msg=hello"), Level::Debug);
        assert_eq!(detect_level("Traceback (most recent call last):"), Level::Error);
        assert_eq!(detect_level("thread 'main' panicked at src/main.rs:3"), Level::Error);
        assert_eq!(detect_level("Exception in thread \"main\" java.lang.NullPointerException"), Level::Error);
        assert_eq!(detect_level(r#"{"level":"warn","msg":"x"}"#), Level::Warn);
        assert_eq!(detect_level(r#"{"level":50,"msg":"x"}"#), Level::Error);
        assert_eq!(detect_level("E1116 12:00:01.000 1 main.go:10] bad"), Level::Error);
        assert_eq!(detect_level("W/ActivityManager: slow"), Level::Warn);
        assert_eq!(detect_level("listening on :8080"), Level::Other);
        assert_eq!(detect_level("terrors and errorless words"), Level::Other);
        assert_eq!(detect_level("Warning: deprecated"), Level::Warn);
    }

    #[test]
    fn iso_times() {
        // 2024-11-16T12:03:04.5Z
        let base = days_from_civil(2024, 11, 16) * 86_400_000 + (12 * 3600 + 3 * 60 + 4) * 1000;
        assert_eq!(parse_iso("2024-11-16T12:03:04.5Z rest").unwrap(), (base + 500, 22));
        assert_eq!(parse_iso("2024-11-16T12:03:04.123456789Z x").unwrap().0, base + 123);
        assert_eq!(parse_iso("2024-11-16T19:03:04+07:00").unwrap().0, base);
        assert_eq!(parse_iso("2024-11-16 19:03:04,000 +0700 x").unwrap().0, base);
        assert_eq!(parse_iso("2024-11-16 12:03:04").unwrap().0, base - local_offset() * 1000);
        assert!(parse_iso("2024-13-16 12:03:04").is_none());
        assert!(parse_iso("not a time at all here").is_none());
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_year(days_from_civil(2023, 12, 31)), 2023);
        assert_eq!(civil_year(days_from_civil(2024, 1, 1)), 2024);
    }

    #[test]
    fn syslog_times() {
        let now = (days_from_civil(2026, 11, 16) * 86400 + 12 * 3600 - local_offset()) * 1000;
        let (t, used) = parse_syslog("Nov 16 11:00:00 host app: x", now).unwrap();
        assert_eq!(used, 15);
        assert_eq!(now - t, 3600 * 1000);
        // December seen in November is last year's
        let (t, _) = parse_syslog("Dec  1 00:00:00 x", now).unwrap();
        assert!(t < now);
        assert!(parse_syslog("Foo 16 11:00:00 xxxxx", now).is_none());
    }

    #[test]
    fn merge_order_and_bounds() {
        let mut b = Buffer::new(5);
        let t = |s: &str| Raw { ts: Some(s.parse().unwrap()), level: None, text: format!("at {s}") };
        b.push(0, t("100"), 1000);
        b.push(1, t("300"), 1000);
        b.push(0, t("200"), 1000); // older than the last: placed before it
        b.push(1, t("200"), 1000); // same time: after the one that came first
        assert_eq!(b.entries.iter().map(|e| (e.ts, e.src)).collect::<Vec<_>>(), vec![(100, 0), (200, 0), (200, 1), (300, 1)]);
        // a line without time follows the last line of its source
        b.push(0, Raw::text("    at foo()"), 5000);
        assert_eq!(b.entries.iter().position(|e| e.text.contains("foo")), Some(3));
        b.push(1, t("400"), 1000);
        b.push(1, t("500"), 1000);
        assert_eq!(b.entries.len(), 5);
        assert_eq!(b.dropped, 2);
        assert_eq!(b.entries.front().unwrap().ts, 200);
        assert_eq!(b.entries.back().unwrap().ts, 500);
        // the time written in the text
        let mut b = Buffer::new(10);
        b.push(0, Raw::text("2024-11-16T12:00:02Z second"), 0);
        b.push(1, Raw::text("2024-11-16T12:00:01Z first"), 0);
        assert!(b.entries[0].text.contains("first"));
        b.remove_source(1);
        assert_eq!(b.entries.len(), 1);
    }

    #[test]
    fn stack_traces_keep_the_level() {
        let mut b = Buffer::new(10);
        b.push(0, Raw::text("ERROR boom"), 10);
        b.push(0, Raw::text("    at a.b(C.java:3)"), 20);
        assert_eq!(b.entries[1].level, Level::Error);
        assert_eq!(b.entries[1].ts, 10);
    }

    #[test]
    fn filters() {
        let e = |l: Level, t: &str, s: u32| Entry { ts: 0, seq: 0, src: s, level: l, text: t.into() };
        let mut f = Filter::default();
        assert!(f.matches(&e(Level::Other, "x", 0)));
        f.levels[Level::Debug.index()] = false;
        assert!(!f.matches(&e(Level::Debug, "x", 0)));
        f.set_text("Timeout", false).unwrap();
        assert!(f.matches(&e(Level::Error, "a timeout here", 0)));
        assert!(!f.matches(&e(Level::Error, "fine", 0)));
        f.set_text(r"code=\d{3}", true).unwrap();
        assert!(f.matches(&e(Level::Warn, "code=503", 0)));
        assert!(!f.matches(&e(Level::Warn, "code=5", 0)));
        assert!(f.set_text("(", true).is_err());
        f.set_text("", false).unwrap();
        f.hidden.push(2);
        assert!(!f.matches(&e(Level::Info, "x", 2)));
    }

    #[test]
    fn journal_docker_cast() {
        let j = r#"{"__REALTIME_TIMESTAMP":"1731758584123456","PRIORITY":"3","SYSLOG_IDENTIFIER":"sshd","_PID":"42","MESSAGE":"fail"}"#;
        assert_eq!(parse_journal(j).unwrap(), Raw { ts: Some(1731758584123), level: Some(Level::Error), text: "sshd[42]: fail".into() });
        let j = r#"{"__REALTIME_TIMESTAMP":"1000","PRIORITY":"6","_SYSTEMD_UNIT":"app.service","MESSAGE":[104,105]}"#;
        assert_eq!(parse_journal(j).unwrap().text, "app.service: hi");
        let j = r#"{"__REALTIME_TIMESTAMP":"1000","PRIORITY":"6","MESSAGE":"WARNING low"}"#;
        assert_eq!(parse_journal(j).unwrap().level, Some(Level::Warn));
        assert!(parse_journal("-- No entries --").is_none());
        let d = parse_docker("2024-11-16T12:03:04.500000000Z GET / 200");
        assert_eq!(d.text, "GET / 200");
        assert_eq!(d.ts, Some(days_from_civil(2024, 11, 16) * 86_400_000 + (12 * 3600 + 184) * 1000 + 500));
        assert_eq!(cast_start(r#"{"version": 2, "width": 80, "height": 24, "timestamp": 1700000000.5}"#), Some(1_700_000_000_500));
        assert_eq!(cast_event(r#"[1.25, "o", "hi\r\n"]"#), Some((1.25, "hi\r\n".into())));
        assert_eq!(cast_event(r#"[1.25, "i", "x"]"#), None);
    }

    #[test]
    fn terminal_text_to_lines() {
        let mut s = LineSplitter::default();
        assert!(s.push("\x1b[31mERR").is_empty());
        assert_eq!(s.push("OR\x1b[0m boom\r\n\r\nnext"), vec!["ERROR boom"]);
        assert_eq!(s.push(" line\n"), vec!["next line"]);
        assert_eq!(strip_ansi("50%\r100%"), "100%");
    }

    #[test]
    fn clock_text() {
        let c = clock(1_000_123);
        assert_eq!(c.len(), 12);
        assert!(c.ends_with(".123"));
    }
}
