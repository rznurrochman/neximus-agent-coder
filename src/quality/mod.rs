//! The logic of the Quality menu without widgets: dependency updates and advisories (deps), the secret scanner and
//! its pre-commit hook (secrets, hook), GitHub Actions through the `gh` CLI (ci), and the linters and test runners of
//! a project (lint). Versions are compared by `semver`. Everything here runs on worker threads or in the headless
//! `neximus --scan-secrets` and is unit-tested with fixture outputs.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod ci;
pub mod deps;
pub mod hook;
pub mod lint;
pub mod secrets;
pub mod semver;
#[cfg(test)]
mod real_tests;

use std::io::Read;
use std::path::{Path, PathBuf};
use crate::os::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A folder without its trailing slash.
pub fn norm(folder: &str) -> String {
    let f = folder.trim();
    if f.len() > 1 { f.trim_end_matches('/').to_string() } else { f.to_string() }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

/// The folders where language tool chains put the programs they install (`cargo install`, `go install`, pipx...),
/// often missing from the PATH of a desktop session.
pub fn extra_bins() -> Vec<PathBuf> {
    let h = home();
    let mut v = vec![h.join(".cargo/bin"), h.join("go/bin"), h.join(".local/bin"), h.join(".config/composer/vendor/bin"), h.join(".composer/vendor/bin")];
    if let Some(gp) = std::env::var_os("GOPATH") {
        v.push(PathBuf::from(gp).join("bin"));
    }
    v
}

/// PATH with the folders of `extra_bins` after it.
pub fn path_env() -> String {
    let mut parts: Vec<String> = std::env::var("PATH").unwrap_or_default().split(':').filter(|s| !s.is_empty()).map(String::from).collect();
    for b in extra_bins() {
        let s = b.to_string_lossy().into_owned();
        if !parts.contains(&s) {
            parts.push(s);
        }
    }
    parts.join(":")
}

/// The full path of a program found in PATH or the folders of `extra_bins`.
pub fn which(name: &str) -> Option<String> {
    if name.contains('/') {
        return is_exec(Path::new(name)).then(|| name.to_string());
    }
    let candidates: Vec<std::path::PathBuf> = path_env().split(':').filter(|d| !d.is_empty()).map(|d| Path::new(d).join(name)).collect();
    crate::os::first_file(&candidates, true).map(|p| p.to_string_lossy().into_owned())
}

pub fn is_exec(p: &Path) -> bool {
    use crate::os::posix::fs::PermissionsExt;
    crate::os::fs::metadata(p).map(|m| m.nx_is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false)
}

/// What a command printed and how it ended.
#[derive(Clone, Debug, Default)]
pub struct Out {
    /// None: killed (timeout or cancelled) or ended by a signal
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
    pub cancelled: bool,
}

impl Out {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
    /// stdout and stderr together (stderr after), for the raw output.
    pub fn both(&self) -> String {
        match (self.stdout.trim().is_empty(), self.stderr.trim().is_empty()) {
            (_, true) => self.stdout.clone(),
            (true, false) => self.stderr.clone(),
            _ => format!("{}\n{}", self.stdout.trim_end(), self.stderr),
        }
    }
}

/// Most of an output kept (the beginning and the end) when it is longer than `max` bytes.
pub fn cap(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut head = max * 2 / 3;
    while !s.is_char_boundary(head) {
        head -= 1;
    }
    let mut tail = s.len() - (max - head);
    while !s.is_char_boundary(tail) {
        tail += 1;
    }
    format!("{}\n\n[… {} bytes left out …]\n\n{}", &s[..head], tail - head, &s[tail..])
}

/// Runs a program in `dir` (stdin closed, PATH with `extra_bins`), in its own process group so that a timeout or a
/// cancel ends what it started too (cargo's rustc, npm's node). Blocking: call it from a thread.
pub fn run(dir: &str, program: &str, args: &[&str], env: &[(&str, &str)], timeout: Duration, cancel: Option<&AtomicBool>) -> Result<Out, String> {
    use crate::os::process::CommandExt;
    let exe = which(program).ok_or_else(|| format!("{program}: not installed"))?;
    let mut cmd = Command::new(&exe);
    cmd.args(args).current_dir(dir).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env("PATH", path_env());
    cmd.env("NO_COLOR", "1").env("CLICOLOR", "0").env("TERM", "dumb");
    for (k, v) in env {
        cmd.env(k, v);
    }
    cmd.process_group(0);
    let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
    let pid = child.id() as i32;
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let start = Instant::now();
    let (mut timed_out, mut cancelled) = (false, false);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) => {}
            Err(_) => break None,
        }
        if start.elapsed() > timeout {
            timed_out = true;
        }
        if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            cancelled = true;
        }
        if timed_out || cancelled {
            unsafe {
                crate::os::kill(-pid, libc::SIGTERM);
            }
            std::thread::sleep(Duration::from_millis(300));
            unsafe {
                crate::os::kill(-pid, libc::SIGKILL);
            }
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(40));
    };
    let stdout = String::from_utf8_lossy(&t1.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&t2.join().unwrap_or_default()).into_owned();
    Ok(Out { code: status.and_then(|s| s.code()), stdout, stderr, timed_out, cancelled })
}

/// Seconds since the epoch of an ISO 8601 UTC time ("2024-05-01T10:02:03Z", fractions and offsets allowed).
pub fn iso_secs(s: &str) -> Option<i64> {
    let s = s.trim();
    if s.len() < 19 || s.starts_with("0001-") {
        return None;
    }
    let num = |a: usize, b: usize| s.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, se) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    // days from civil (Howard Hinnant)
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = if y2 >= 0 { y2 } else { y2 - 399 } / 400;
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut secs = days * 86400 + h * 3600 + mi * 60 + se;
    // an offset (+07:00) after the seconds and their fraction
    let rest = &s[19..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-') {
        let off = &rest[1..];
        let oh = off.get(0..2).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        let om = off.get(3..5).or_else(|| off.get(2..4)).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        let o = oh * 3600 + om * 60;
        secs += if sign == '+' { -o } else { o };
    }
    Some(secs)
}

/// Nanoseconds of the clock, for unique temporary names.
pub fn now_nanos() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
}

/// "1h 02m", "3m 05s", "42s".
pub fn duration_text(secs: i64) -> String {
    let s = secs.max(0);
    if s >= 3600 {
        format!("{}h {:02}m", s / 3600, (s % 3600) / 60)
    } else if s >= 60 {
        format!("{}m {:02}s", s / 60, s % 60)
    } else {
        format!("{s}s")
    }
}

/// A path relative to `root` when it is inside it ("./" removed), else as given.
pub fn rel_to(root: &str, path: &str) -> String {
    let p = path.trim_start_matches("./");
    let r = norm(root);
    if let Some(x) = p.strip_prefix(&format!("{r}/")) {
        return x.to_string();
    }
    p.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_times() {
        assert_eq!(iso_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(iso_secs("2024-05-01T10:02:03Z"), Some(1714557723));
        assert_eq!(iso_secs("2024-05-01T10:02:03.123Z"), Some(1714557723));
        assert_eq!(iso_secs("2024-05-01T17:02:03+07:00"), Some(1714557723));
        assert_eq!(iso_secs("0001-01-01T00:00:00Z"), None);
        assert_eq!(iso_secs(""), None);
        assert_eq!(duration_text(3725), "1h 02m");
        assert_eq!(duration_text(185), "3m 05s");
        assert_eq!(duration_text(42), "42s");
    }

    #[test]
    fn run_and_cancel() {
        let o = run("/tmp", "sh", &["-c", "echo out; echo err >&2; exit 3"], &[], Duration::from_secs(10), None).unwrap();
        assert_eq!(o.code, Some(3));
        assert_eq!(o.stdout.trim(), "out");
        assert_eq!(o.stderr.trim(), "err");
        let t = Instant::now();
        let o = run("/tmp", "sh", &["-c", "sleep 20"], &[], Duration::from_millis(200), None).unwrap();
        assert!(o.timed_out && o.code.is_none());
        assert!(t.elapsed() < Duration::from_secs(5));
        assert!(run("/tmp", "no-such-program-nx", &[], &[], Duration::from_secs(1), None).is_err());
    }

    #[test]
    fn caps_and_paths() {
        let s = "a".repeat(1000);
        let c = cap(&s, 100);
        assert!(c.len() < 200 && c.contains("left out"));
        assert_eq!(rel_to("/p/x/", "/p/x/src/a.rs"), "src/a.rs");
        assert_eq!(rel_to("/p/x", "./src/a.rs"), "src/a.rs");
        assert_eq!(rel_to("/p/x", "/other/a.rs"), "/other/a.rs");
    }
}
