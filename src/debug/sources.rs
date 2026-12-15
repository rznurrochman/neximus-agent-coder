//! The sources of the combined log viewer, each read by a thread: a file (followed as `tail -F` does, through
//! rotations), the journal (`journalctl -f -o json`, of the user or of the system), a Docker container
//! (`docker logs -f --timestamps`, read only), the output of an agent (its session recording, see src/history.rs)
//! and any command. Lines are handed over in batches a few times a second.
use crate::os::posix::libc;
use super::logs::{self, Level, LineSplitter, Raw};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use crate::os::posix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use crate::os::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    File(String),
    /// the system journal (true) or the user's; a unit, or all
    Journal { system: bool, unit: String },
    Docker(String),
    /// an agent: its id and name
    Agent { id: String, name: String },
    /// a shell command whose output is followed
    Command(String),
}

impl Kind {
    pub fn label(&self) -> String {
        match self {
            Kind::File(p) => Path::new(p).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_else(|| p.clone()),
            Kind::Journal { system, unit } => format!("{}{}", if *system { "journal" } else { "journal (user)" }, if unit.is_empty() { String::new() } else { format!(": {unit}") }),
            Kind::Docker(c) => format!("docker: {c}"),
            Kind::Agent { name, .. } => format!("agent: {name}"),
            Kind::Command(c) => format!("$ {}", c.chars().take(30).collect::<String>()),
        }
    }

    pub fn detail(&self) -> String {
        match self {
            Kind::File(p) => p.clone(),
            Kind::Journal { system, unit } => format!("journalctl{} -f -o json{}", if *system { "" } else { " --user" }, if unit.is_empty() { String::new() } else { format!(" -u {unit}") }),
            Kind::Docker(c) => format!("docker logs -f --timestamps {c}"),
            Kind::Agent { id, .. } => format!("recording of agent {id}"),
            Kind::Command(c) => c.clone(),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Kind::File(p) => json!({"kind": "file", "path": p}),
            Kind::Journal { system, unit } => json!({"kind": "journal", "system": system, "unit": unit}),
            Kind::Docker(c) => json!({"kind": "docker", "container": c}),
            Kind::Agent { id, name } => json!({"kind": "agent", "id": id, "name": name}),
            Kind::Command(c) => json!({"kind": "command", "command": c}),
        }
    }

    pub fn from_json(v: &Value) -> Option<Kind> {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Some(match v["kind"].as_str()? {
            "file" => Kind::File(s("path")),
            "journal" => Kind::Journal { system: v["system"].as_bool().unwrap_or(false), unit: s("unit") },
            "docker" => Kind::Docker(s("container")),
            "agent" => Kind::Agent { id: s("id"), name: s("name") },
            "command" => Kind::Command(s("command")),
            _ => return None,
        })
    }
}

pub type Sink = Arc<dyn Fn(Vec<Raw>) + Send + Sync>;

/// A source being read: stop it with `stop` (the threads end and the command it runs is killed).
pub struct Running {
    stop: Arc<AtomicBool>,
    pid: Arc<Mutex<Option<u32>>>,
}

impl Running {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(pid) = self.pid.lock().ok().and_then(|mut p| p.take()) {
            unsafe {
                crate::os::kill(-(pid as i32), libc::SIGTERM);
            }
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Collects lines and hands them to the sink every 100 ms.
#[derive(Clone)]
struct Batch {
    lines: Arc<Mutex<Vec<Raw>>>,
}

impl Batch {
    fn start(sink: Sink, stop: Arc<AtomicBool>) -> Batch {
        let b = Batch { lines: Arc::new(Mutex::new(Vec::new())) };
        let lines = b.lines.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(100));
            let batch: Vec<Raw> = lines.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default();
            if !batch.is_empty() {
                sink(batch);
            }
            if stop.load(Ordering::SeqCst) && lines.lock().map(|l| l.is_empty()).unwrap_or(true) {
                return;
            }
        });
        b
    }

    fn push(&self, r: Raw) {
        if let Ok(mut l) = self.lines.lock() {
            // a source far ahead of the screen: keep the newest
            if l.len() > 20_000 {
                l.drain(..10_000);
            }
            l.push(r);
        }
    }

    fn note(&self, text: &str, level: Level) {
        self.push(Raw { ts: None, level: Some(level), text: format!("── {text}") });
    }
}

/// Starts reading a source.
pub fn start(kind: &Kind, sink: Sink) -> Running {
    let stop = Arc::new(AtomicBool::new(false));
    let pid = Arc::new(Mutex::new(None));
    let batch = Batch::start(sink, stop.clone());
    let (k, st, p) = (kind.clone(), stop.clone(), pid.clone());
    std::thread::spawn(move || match k {
        Kind::File(path) => tail_file(&path, &batch, &st),
        Kind::Journal { system, unit } => {
            let mut a: Vec<String> = vec!["-f".into(), "-o".into(), "json".into(), "-n".into(), "300".into(), "--no-pager".into()];
            if !system {
                a.push("--user".into());
            }
            if !unit.is_empty() {
                a.push(if system { "-u".into() } else { "--user-unit".into() });
                a.push(unit);
            }
            run(&k_cmd("journalctl", a), &batch, &st, &p, Mode::Journal);
        }
        Kind::Docker(c) => run(&k_cmd("docker", vec!["logs".into(), "-f".into(), "--timestamps".into(), "--tail".into(), "300".into(), c]), &batch, &st, &p, Mode::Docker),
        Kind::Agent { id, .. } => tail_agent(&id, &batch, &st),
        Kind::Command(c) => run(&k_cmd("sh", vec!["-c".into(), c]), &batch, &st, &p, Mode::Plain),
    });
    Running { stop, pid }
}

fn k_cmd(program: &str, args: Vec<String>) -> (String, Vec<String>) {
    (program.to_string(), args)
}

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Journal,
    Docker,
    Plain,
}

fn run(cmd: &(String, Vec<String>), batch: &Batch, stop: &Arc<AtomicBool>, pid: &Arc<Mutex<Option<u32>>>, mode: Mode) {
    use crate::os::process::CommandExt;
    let mut c = Command::new(&cmd.0);
    c.args(&cmd.1).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
    let mut child = match c.spawn() {
        Ok(ch) => ch,
        Err(e) => {
            let hint = if e.kind() == std::io::ErrorKind::NotFound { format!("{} is not installed", cmd.0) } else { e.to_string() };
            batch.note(&format!("cannot start {}: {hint}", cmd.0), Level::Error);
            return;
        }
    };
    if let Ok(mut p) = pid.lock() {
        *p = Some(child.id());
    }
    if stop.load(Ordering::SeqCst) {
        unsafe { crate::os::kill(-(child.id() as i32), libc::SIGTERM) };
    }
    let err = child.stderr.take();
    let b2 = batch.clone();
    let err_thread = err.map(|e| {
        std::thread::spawn(move || {
            for line in BufReader::new(e).lines().map_while(Result::ok) {
                // docker writes the container's stderr there: those are log lines; journalctl's are about itself
                match mode {
                    Mode::Docker => b2.push(logs::parse_docker(&line)),
                    Mode::Plain => b2.push(Raw::text(line)),
                    Mode::Journal => b2.push(Raw { ts: None, level: Some(Level::Warn), text: format!("journalctl: {line}") }),
                }
            }
        })
    });
    if let Some(out) = child.stdout.take() {
        for line in BufReader::new(out).lines().map_while(Result::ok) {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            match mode {
                Mode::Journal => {
                    if let Some(r) = logs::parse_journal(&line) {
                        batch.push(r);
                    }
                }
                Mode::Docker => batch.push(logs::parse_docker(&line)),
                Mode::Plain => batch.push(Raw::text(logs::strip_ansi(&line))),
            }
        }
    }
    if let Some(t) = err_thread {
        let _ = t.join();
    }
    let status = child.wait();
    if let Ok(mut p) = pid.lock() {
        *p = None;
    }
    if !stop.load(Ordering::SeqCst) {
        let s = status.map(|s| s.to_string()).unwrap_or_else(|e| e.to_string());
        batch.note(&format!("{} ended ({s})", cmd.0), Level::Other);
    }
}

/// The lines at the end of a file (at most `max_bytes` of it), without the cut first line.
fn tail_text(f: &mut crate::os::fs::File, len: u64, max_bytes: u64) -> (String, u64) {
    let start = len.saturating_sub(max_bytes);
    let _ = f.seek(SeekFrom::Start(start));
    let mut buf = Vec::new();
    let _ = f.take(max_bytes).read_to_end(&mut buf);
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if start > 0 {
        if let Some(i) = text.find('\n') {
            text.drain(..=i);
        }
    }
    (text, start + buf.len() as u64)
}

/// Follows a file: its last lines, then what is added; a new file under the same name (rotation) or a file that
/// shrank (truncation) is read again from its start.
fn tail_file(path: &str, batch: &Batch, stop: &Arc<AtomicBool>) {
    let mut announced_missing = false;
    let mut first = true;
    'reopen: while !stop.load(Ordering::SeqCst) {
        let mut f = match crate::os::fs::File::open(path) {
            Ok(f) => f,
            Err(e) => {
                if !announced_missing {
                    batch.note(&format!("{path}: {e} — waiting for it"), Level::Warn);
                    announced_missing = true;
                }
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
        };
        let meta = match f.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        let ino = meta.ino();
        let mut pos = if first {
            let (text, pos) = tail_text(&mut f, meta.len(), 128 * 1024);
            let lines: Vec<&str> = text.lines().collect();
            for l in lines.iter().skip(lines.len().saturating_sub(500)) {
                batch.push(Raw::text(*l));
            }
            pos
        } else {
            if announced_missing {
                batch.note(&format!("{path} is back"), Level::Other);
            } else {
                batch.note(&format!("{path} was rotated: reading the new file"), Level::Other);
            }
            0
        };
        first = false;
        announced_missing = false;
        let mut part = String::new();
        loop {
            if stop.load(Ordering::SeqCst) {
                return;
            }
            let _ = f.seek(SeekFrom::Start(pos));
            let mut buf = Vec::new();
            let n = (&f).take(4 * 1024 * 1024).read_to_end(&mut buf).unwrap_or(0);
            if n > 0 {
                pos += n as u64;
                part.push_str(&String::from_utf8_lossy(&buf));
                while let Some(i) = part.find('\n') {
                    let line: String = part.drain(..=i).collect();
                    batch.push(Raw::text(line.trim_end_matches(['\n', '\r'])));
                }
                continue;
            }
            std::thread::sleep(Duration::from_millis(250));
            match crate::os::fs::metadata(path) {
                Ok(m) if m.ino() != ino => {
                    // the rest of the old file first
                    if !part.is_empty() {
                        batch.push(Raw::text(std::mem::take(&mut part)));
                    }
                    continue 'reopen;
                }
                Ok(m) if m.len() < pos => {
                    batch.note(&format!("{path} was truncated"), Level::Other);
                    pos = 0;
                    part.clear();
                }
                Ok(_) => {}
                Err(_) => {
                    // gone (rotated away, the new one not made yet)
                    std::thread::sleep(Duration::from_millis(250));
                    if crate::os::fs::metadata(path).is_ok() {
                        continue 'reopen;
                    }
                }
            }
        }
    }
}

fn newest_recording(id: &str) -> Option<PathBuf> {
    crate::history::recordings(Some(id)).into_iter().next().map(|r| r.path)
}

/// Follows an agent's output: its newest session recording, then the next one when it starts again.
fn tail_agent(id: &str, batch: &Batch, stop: &Arc<AtomicBool>) {
    let mut current: Option<PathBuf> = None;
    let mut waiting_said = false;
    while !stop.load(Ordering::SeqCst) {
        let newest = newest_recording(id);
        if newest.is_none() {
            if !waiting_said {
                batch.note("this agent has no recording yet: start it, its output shows here", Level::Info);
                waiting_said = true;
            }
            std::thread::sleep(Duration::from_secs(2));
            continue;
        }
        if newest == current {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        let path = newest.unwrap();
        let first = current.is_none();
        current = Some(path.clone());
        if !first {
            batch.note("a new session of the agent started", Level::Info);
        }
        follow_cast(&path, first, batch, stop, id);
    }
}

/// Reads a recording and what is appended to it, until a newer recording appears or the source stops.
fn follow_cast(path: &Path, backlog: bool, batch: &Batch, stop: &Arc<AtomicBool>, id: &str) {
    let Ok(mut f) = crate::os::fs::File::open(path) else { return };
    let mut header = String::new();
    let _ = BufReader::new(&f).read_line(&mut header);
    let start_ms = logs::cast_start(&header).unwrap_or_else(logs::now_ms);
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut pos = if backlog {
        let (text, pos) = tail_text(&mut f, len, 256 * 1024);
        let mut sp = LineSplitter::default();
        let mut lines: Vec<Raw> = Vec::new();
        for l in text.lines() {
            if let Some((t, out)) = logs::cast_event(l) {
                for line in sp.push(&out) {
                    lines.push(Raw { ts: Some(start_ms + (t * 1000.0) as i64), level: None, text: line });
                }
            }
        }
        for r in lines.iter().skip(lines.len().saturating_sub(400)) {
            batch.push(r.clone());
        }
        pos
    } else {
        header.len() as u64
    };
    let mut part = String::new();
    let mut sp = LineSplitter::default();
    let mut idle = 0;
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let _ = f.seek(SeekFrom::Start(pos));
        let mut buf = Vec::new();
        let n = (&f).take(4 * 1024 * 1024).read_to_end(&mut buf).unwrap_or(0);
        if n > 0 {
            idle = 0;
            pos += n as u64;
            part.push_str(&String::from_utf8_lossy(&buf));
            while let Some(i) = part.find('\n') {
                let l: String = part.drain(..=i).collect();
                if let Some((t, out)) = logs::cast_event(l.trim_end()) {
                    for line in sp.push(&out) {
                        batch.push(Raw { ts: Some(start_ms + (t * 1000.0) as i64), level: None, text: line });
                    }
                }
            }
            continue;
        }
        std::thread::sleep(Duration::from_millis(300));
        idle += 1;
        if idle % 7 == 0 && newest_recording(id).as_deref() != Some(path) {
            return;
        }
    }
}

/// The running containers (names), for the picker. Blocks.
pub fn docker_containers() -> Result<Vec<String>, String> {
    let out = Command::new("docker").args(["ps", "--format", "{{.Names}}\t{{.Image}}\t{{.Status}}"]).output().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            "Docker is not installed".to_string()
        } else {
            e.to_string()
        }
    })?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.is_empty()).map(String::from).collect())
}

/// The services of systemd (user or system), for the picker. Blocks.
pub fn units(system: bool) -> Vec<String> {
    let mut c = Command::new("systemctl");
    if !system {
        c.arg("--user");
    }
    c.args(["list-units", "--type=service", "--all", "--no-legend", "--plain", "--no-pager"]);
    let Ok(out) = c.output() else { return vec![] };
    String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.split_whitespace().next().map(String::from)).filter(|u| u.ends_with(".service")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collect() -> (Sink, Arc<Mutex<Vec<Raw>>>) {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        (Arc::new(move |v: Vec<Raw>| g.lock().unwrap().extend(v)), got)
    }

    fn wait_for(got: &Arc<Mutex<Vec<Raw>>>, f: impl Fn(&[Raw]) -> bool) -> bool {
        for _ in 0..60 {
            if f(&got.lock().unwrap()) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    }

    #[test]
    fn kinds_round_trip() {
        for k in [Kind::File("/a".into()), Kind::Journal { system: true, unit: "x.service".into() }, Kind::Docker("web".into()), Kind::Agent { id: "1".into(), name: "A".into() }, Kind::Command("echo".into())] {
            assert_eq!(Kind::from_json(&k.to_json()), Some(k));
        }
    }

    #[test]
    fn file_tail_follows_appends_and_rotation() {
        let dir = std::env::temp_dir().join(format!("nxdbg-tail-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("app.log");
        crate::os::fs::write(&p, "old 1\nold 2\n").unwrap();
        let (sink, got) = collect();
        let r = start(&Kind::File(p.to_string_lossy().into_owned()), sink);
        assert!(wait_for(&got, |g| g.iter().any(|l| l.text == "old 2")));
        use std::io::Write;
        crate::os::fs::OpenOptions::new().append(true).open(&p).unwrap().write_all(b"new 3\n").unwrap();
        assert!(wait_for(&got, |g| g.iter().any(|l| l.text == "new 3")));
        // rotation: the file is moved away and a new one made
        crate::os::fs::rename(&p, dir.join("app.log.1")).unwrap();
        crate::os::fs::write(&p, "fresh 4\n").unwrap();
        assert!(wait_for(&got, |g| g.iter().any(|l| l.text == "fresh 4")));
        // truncation
        std::thread::sleep(Duration::from_millis(400));
        crate::os::fs::write(&p, "t\n").unwrap();
        assert!(wait_for(&got, |g| g.iter().any(|l| l.text == "t")));
        r.stop();
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commands_and_missing_programs() {
        let (sink, got) = collect();
        let r = start(&Kind::Command("echo one; echo two >&2".into()), sink);
        assert!(wait_for(&got, |g| g.iter().any(|l| l.text == "one") && g.iter().any(|l| l.text == "two") && g.iter().any(|l| l.text.contains("ended"))));
        drop(r);
        let (sink, got) = collect();
        let r = start(&Kind::Docker("x".into()), sink);
        // with or without docker: something is said (an error, its message, or the end)
        assert!(wait_for(&got, |g| !g.is_empty()));
        r.stop();
    }
}
