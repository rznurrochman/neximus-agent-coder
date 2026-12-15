//! The AVD Manager's backend (Android Virtual Devices) on the machine running Neximus: the SDK and its tools
//! (sdk.rs), the AVDs in ~/.android/avd read and written directly (avds.rs), system images through sdkmanager
//! (images.rs), every SDK package for the SDK Manager of Help › Dependencies (pkgs.rs), the emulator (emu.rs), device tools over adb (adb.rs), background jobs with progress (jobs.rs), the
//! JSON both UIs read (json.rs) and a command line for development (`neximus --avd …`, cli.rs).
//!
//! Every function blocks: call it off the UI thread / async runtime. Every function takes the `SdkInfo` of
//! `sdk::detect()`, which also carries the folders (AVD home, logs, cache) and the environment the tools get, so tests
//! point it at fake folders through `sdk::detect_with(&Env)`. Nothing here builds a shell string from user input:
//! names, serials and package paths are checked (`valid_*`) and passed as arguments.
// the desktop and web UIs build on this API: parts of it are not called from the rest of the app yet
#![allow(dead_code)]
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod adb;
pub mod avds;
pub mod cli;
pub mod emu;
pub mod images;
pub mod jobs;
pub mod json;
pub mod pkgs;
pub mod sdk;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use sdk::{detect, detect_with, Env, SdkInfo};

use std::io::Read;
use std::path::Path;
use crate::os::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub type R<T> = Result<T, String>;

/// AVD (and snapshot) names: `^[A-Za-z0-9._-]{1,64}$`.
pub fn valid_avd_name(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) && s != "." && s != ".."
}

/// adb serials: `^[A-Za-z0-9.:_-]{1,64}$` (emulator-5554, 192.168.1.5:5555, R58M123ABC).
pub fn valid_serial(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.chars().all(|c| c.is_ascii_alphanumeric() || ".:_-".contains(c))
}

/// System image package paths: `^system-images;android-[0-9A-Za-z.-]+;[a-z0-9_-]+;[a-z0-9_-]+$`.
pub fn valid_pkg(s: &str) -> bool {
    let p: Vec<&str> = s.split(';').collect();
    let low = |x: &str| !x.is_empty() && x.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_-".contains(c));
    p.len() == 4
        && p[0] == "system-images"
        && p[1].strip_prefix("android-").is_some_and(|a| !a.is_empty() && a.chars().all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)))
        && low(p[2])
        && low(p[3])
}

pub(crate) fn check_name(s: &str) -> R<()> {
    if valid_avd_name(s) {
        Ok(())
    } else {
        Err(format!("Not a valid AVD name: \"{s}\" (letters, digits, dot, dash and underscore, at most 64)."))
    }
}

pub(crate) fn check_serial(s: &str) -> R<()> {
    if valid_serial(s) {
        Ok(())
    } else {
        Err(format!("Not a valid device serial: \"{s}\"."))
    }
}

/// What a finished command gave.
pub(crate) struct Out {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
    pub timed_out: bool,
}

impl Out {
    pub fn ok(&self) -> bool {
        self.code == Some(0) && !self.timed_out
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    /// The last lines of stderr, else stdout: for an error message.
    pub fn error(&self, what: &str) -> String {
        let mut t = self.stderr.trim().to_string();
        if t.is_empty() {
            t = self.text().trim().to_string();
        }
        let tail: Vec<&str> = t.lines().filter(|l| !l.trim().is_empty()).collect();
        let tail = tail[tail.len().saturating_sub(4)..].join(" ");
        if self.timed_out {
            format!("{what}: no answer in time. {tail}").trim().to_string()
        } else if tail.is_empty() {
            format!("{what} failed (exit {:?}).", self.code)
        } else {
            format!("{what}: {tail}")
        }
    }
}

/// A command for a tool of the SDK, with the SDK's environment and in its own process group (so a timeout or a
/// cancel ends the Java behind sdkmanager too, and nothing else).
pub(crate) fn command(sdk: &SdkInfo, prog: &Path, args: &[String]) -> Command {
    use crate::os::process::CommandExt;
    let mut c = Command::new(prog);
    c.args(args).envs(sdk::tool_env(sdk)).process_group(0);
    c
}

/// Runs a tool and waits for it (at most `timeout`; then its process group is killed).
pub(crate) fn run(sdk: &SdkInfo, prog: &Path, args: &[String], stdin: Option<Vec<u8>>, timeout: Duration) -> R<Out> {
    let mut c = command(sdk, prog, args);
    c.stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = c.spawn().map_err(|e| format!("{}: {e}", prog.display()))?;
    if let (Some(data), Some(mut w)) = (stdin, child.stdin.take()) {
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = w.write_all(&data);
        });
    }
    let rx_out = reader(child.stdout.take());
    let rx_err = reader(child.stderr.take());
    let start = Instant::now();
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > timeout => {
                kill_group(child.id(), libc::SIGKILL);
                timed_out = true;
                break child.wait().ok();
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.to_string()),
        }
    };
    // a daemon the tool left behind (the adb server) may keep the pipes open: don't wait for it for long
    let stdout = rx_out.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
    let stderr = String::from_utf8_lossy(&rx_err.recv_timeout(Duration::from_secs(1)).unwrap_or_default()).into_owned();
    Ok(Out { code: status.and_then(|s| s.code()), stdout, stderr, timed_out })
}

fn reader<T: Read + Send + 'static>(src: Option<T>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = src {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = tx.send(buf);
    });
    rx
}

/// Signals the process group a child of ours leads (`process_group(0)`).
pub(crate) fn kill_group(pid: u32, sig: i32) {
    if pid > 1 {
        unsafe { crate::os::kill(-(pid as i32), sig) };
    }
}

pub(crate) fn pid_alive(pid: u32) -> bool {
    pid > 1 && Path::new(&format!("/proc/{pid}")).nx_exists() && !is_zombie(pid)
}

fn is_zombie(pid: u32) -> bool {
    crate::os::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|s| s.rsplit_once(')').map(|(_, r)| r.trim_start().starts_with('Z')))
        .unwrap_or(false)
}

pub(crate) fn args(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

/// "2048", "2048M", "2 G", "512 MB", "66MB", "6442450944" → MiB. A bare number is in `bare_unit` (`b'M'` for
/// hw.ramSize, `b'B'` for disk.dataPartition.size as avdmanager writes it).
pub fn parse_size_mb(v: &str, bare_unit: u8) -> Option<u64> {
    let t = v.trim();
    let n_end = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let n: f64 = t[..n_end].parse().ok()?;
    let unit = t[n_end..].trim().to_ascii_uppercase();
    let unit = unit.trim_end_matches("IB").trim_end_matches('B');
    let mb = match unit.chars().next().map(|c| c as u8).unwrap_or(bare_unit) {
        b'K' => n / 1024.0,
        b'M' => n,
        b'G' => n * 1024.0,
        b'T' => n * 1024.0 * 1024.0,
        b'B' if t[n_end..].trim().is_empty() || unit.is_empty() => n / (1024.0 * 1024.0),
        _ => return None,
    };
    Some(mb.round() as u64)
}

/// Disk use of a file or folder in bytes (allocated blocks: the emulator's images are sparse).
pub fn disk_usage(p: &Path) -> u64 {
    use crate::os::posix::fs::MetadataExt;
    let Ok(m) = crate::os::fs::symlink_metadata(p) else { return 0 };
    if m.nx_is_dir() {
        crate::os::fs::read_dir(p).map(|rd| rd.flatten().map(|e| disk_usage(&e.path())).sum()).unwrap_or(0)
    } else if m.nx_is_file() {
        m.blocks() * 512
    } else {
        0
    }
}

pub(crate) fn mb(bytes: u64) -> u64 {
    bytes.div_ceil(1024 * 1024)
}

/// `key=value` lines (config.ini, <name>.ini, source.properties): comments, blank and unknown lines are skipped.
pub fn parse_ini(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| {
            let l = l.trim_start_matches('\u{feff}').trim();
            if l.is_empty() || l.starts_with('#') || l.starts_with(';') {
                return None;
            }
            let (k, v) = l.split_once('=')?;
            let k = k.trim();
            (!k.is_empty()).then(|| (k.to_string(), v.trim().to_string()))
        })
        .collect()
}

pub(crate) fn ini_get<'a>(kv: &'a [(String, String)], key: &str) -> Option<&'a str> {
    kv.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// Sets keys in an ini text: changed in place where they are, the others added at the end; other lines kept.
pub fn set_ini_keys(text: &str, keys: &[(&str, String)]) -> String {
    let mut done = vec![false; keys.len()];
    let mut out = String::new();
    for line in text.lines() {
        let key = line.split_once('=').map(|(k, _)| k.trim());
        match key.and_then(|k| keys.iter().position(|(kk, _)| *kk == k)) {
            Some(i) if !done[i] => {
                out.push_str(&format!("{}={}\n", keys[i].0, keys[i].1));
                done[i] = true;
            }
            Some(_) => {} // a repeated key: the first one holds the value
            None => {
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    for (i, (k, v)) in keys.iter().enumerate() {
        if !done[i] {
            out.push_str(&format!("{k}={v}\n"));
        }
    }
    out
}

/// Writes a file through a temporary file and a rename, so a crash never leaves half a config.ini.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> R<()> {
    let tmp = path.with_extension(format!("nx-tmp-{}", std::process::id()));
    crate::os::fs::write(&tmp, data).map_err(|e| format!("{}: {e}", tmp.display()))?;
    crate::os::fs::rename(&tmp, path).map_err(|e| {
        let _ = crate::os::fs::remove_file(&tmp);
        format!("{}: {e}", path.display())
    })
}

/// The last `n` lines of a text file ("" when it is missing).
pub fn tail_file(path: &Path, n: usize) -> String {
    let Ok(mut f) = crate::os::fs::File::open(path) else { return String::new() };
    use std::io::{Seek, SeekFrom};
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(256 * 1024);
    let _ = f.seek(SeekFrom::Start(start));
    let mut buf = Vec::new();
    let _ = f.read_to_end(&mut buf);
    let text = String::from_utf8_lossy(&buf);
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

pub(crate) fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}
