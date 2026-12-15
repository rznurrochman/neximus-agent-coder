//! CPU and memory of the processes the sources report (and the process trees of the agents), read from /proc by a
//! thread of its own: once a second while someone looks (the menu, the popover, a web page asked in the last few
//! seconds), not at all otherwise. The UI thread only reads the last table.
use crate::os::posix::libc;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// One process of the last sample.
#[derive(Clone, Debug, Default)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    /// the command's name (comm), and its command line (shortened)
    pub comm: String,
    pub cmd: String,
    /// percent of one core over the last interval (None on the first sample of a process)
    pub cpu: Option<f32>,
    pub rss: u64,
}

#[derive(Default)]
struct Table {
    procs: HashMap<u32, Proc>,
    /// utime + stime in ticks at the last sample, for the next difference
    ticks: HashMap<u32, u64>,
    at: Option<Instant>,
}

fn table() -> &'static Mutex<Table> {
    static T: OnceLock<Mutex<Table>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(Table::default()))
}

/// When someone last looked (ms since 1970); the sampler runs while this is recent.
static WATCHED: AtomicI64 = AtomicI64::new(0);
/// How long a look keeps the sampler going.
const WATCH_MS: i64 = 4000;

/// Someone looks at CPU / RAM: keep sampling for a few seconds (starts the thread the first time).
pub fn watch() {
    WATCHED.store(super::now_ms(), Ordering::Relaxed);
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        let _ = std::thread::Builder::new().name("tasks-procs".into()).spawn(|| loop {
            if super::now_ms() - WATCHED.load(Ordering::Relaxed) < WATCH_MS {
                sample();
                std::thread::sleep(Duration::from_millis(1000));
            } else {
                std::thread::sleep(Duration::from_millis(400));
            }
        });
    });
}

/// The table is recent enough to show (a look that stopped long ago leaves old numbers: they are not shown).
pub fn fresh() -> bool {
    table().lock().at.is_some_and(|t| t.elapsed() < Duration::from_millis(3500))
}

pub fn get(pid: u32) -> Option<Proc> {
    let t = table().lock();
    if !t.at.is_some_and(|a| a.elapsed() < Duration::from_millis(3500)) {
        return None;
    }
    t.procs.get(&pid).cloned()
}

/// Every descendant of `pid` (children first, then theirs), from the last sample.
pub fn descendants(pid: u32) -> Vec<Proc> {
    let t = table().lock();
    if t.at.is_none() {
        return Vec::new();
    }
    let mut kids: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in t.procs.values() {
        kids.entry(p.ppid).or_default().push(p.pid);
    }
    let mut out = Vec::new();
    let mut stack = vec![pid];
    let mut seen = 0;
    while let Some(p) = stack.pop() {
        if let Some(list) = kids.get(&p) {
            let mut list = list.clone();
            list.sort_unstable();
            for c in list.into_iter().rev() {
                seen += 1;
                if seen > 2000 {
                    return out;
                }
                if let Some(x) = t.procs.get(&c) {
                    out.push(x.clone());
                }
                stack.push(c);
            }
        }
    }
    out.sort_by_key(|p| p.pid);
    out
}

fn clk_tck() -> f64 {
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if t > 0 {
        t as f64
    } else {
        100.0
    }
}

fn page_size() -> u64 {
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if p > 0 {
        p as u64
    } else {
        4096
    }
}

/// `/proc/PID/stat`: (comm, ppid, utime + stime, rss pages). The name is between the first "(" and the last ")".
pub fn parse_stat(text: &str) -> Option<(String, u32, u64, u64)> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let comm = text.get(open + 1..close)?.to_string();
    let rest: Vec<&str> = text.get(close + 1..)?.split_whitespace().collect();
    // rest[0] = state, [1] = ppid, [11] = utime, [12] = stime, [21] = rss
    let num = |i: usize| rest.get(i).and_then(|v| v.parse::<u64>().ok());
    Some((comm, num(1)? as u32, num(11)? + num(12)?, num(21).unwrap_or(0)))
}

fn cmdline(pid: u32) -> String {
    let raw = crate::os::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let mut s: String = raw.split(|b| *b == 0).filter(|p| !p.is_empty()).map(|p| String::from_utf8_lossy(p).into_owned()).collect::<Vec<_>>().join(" ");
    if s.chars().count() > 160 {
        s = s.chars().take(157).collect::<String>() + "…";
    }
    s
}

/// Every process's stat line; with `known`, also the command line of each process not in it (the server's side of
/// the Android app's sample).
fn raw(known: Option<&std::collections::HashSet<u32>>) -> Vec<(u32, String, Option<String>)> {
    let Ok(rd) = crate::os::fs::read_dir("/proc") else { return Vec::new() };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else { continue };
        let Ok(text) = crate::os::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
        let cmd = known.filter(|k| !k.contains(&pid)).map(|_| cmdline(pid));
        out.push((pid, text, cmd));
    }
    out
}

/// The "procs.raw" call of the Android app (src/os/calls.rs).
pub fn raw_for_phone(known: &[u32]) -> serde_json::Value {
    let known: std::collections::HashSet<u32> = known.iter().copied().collect();
    serde_json::json!({ "tck": clk_tck(), "page": page_size(), "rows": raw(Some(&known)) })
}

fn sample() {
    let tck = clk_tck();
    let page = page_size();
    let mut procs = HashMap::new();
    let mut ticks = HashMap::new();
    let (prev_ticks, prev_at, prev_cmd): (HashMap<u32, u64>, Option<Instant>, HashMap<u32, (String, String)>) = {
        let t = table().lock();
        (t.ticks.clone(), t.at, t.procs.iter().map(|(k, p)| (*k, (p.comm.clone(), p.cmd.clone()))).collect())
    };
    let now = Instant::now();
    let secs = prev_at.map(|a| now.duration_since(a).as_secs_f64()).unwrap_or(0.0);
    // (the Android app: the server's processes, their stat lines in one call, and the command lines of new ones)
    let (tck, page, rows) = if crate::os::remote() {
        let known: Vec<u32> = prev_cmd.keys().copied().collect();
        let Ok(v) = crate::os::calls::call("procs.raw", serde_json::json!({ "known": known })) else { return };
        let rows: Vec<(u32, String, Option<String>)> = serde_json::from_value(v["rows"].clone()).unwrap_or_default();
        (v["tck"].as_f64().unwrap_or(tck), v["page"].as_u64().unwrap_or(page), rows)
    } else {
        (tck, page, raw(None))
    };
    for (pid, text, cmd_there) in rows {
        let Some((comm, ppid, t, rss)) = parse_stat(&text) else { continue };
        let cpu = match prev_ticks.get(&pid) {
            Some(before) if secs > 0.05 => Some(((t.saturating_sub(*before)) as f64 / tck / secs * 100.0) as f32),
            _ => None,
        };
        // the command line is read once per process (it rarely changes, and reading it is the slow part)
        let cmd = match (prev_cmd.get(&pid), cmd_there) {
            (_, Some(cmd)) => cmd,
            (Some((c, cmd)), None) if *c == comm || crate::os::remote() => cmd.clone(),
            _ => cmdline(pid),
        };
        ticks.insert(pid, t);
        procs.insert(pid, Proc { pid, ppid, comm, cmd, cpu, rss: rss * page });
    }
    let mut t = table().lock();
    t.procs = procs;
    t.ticks = ticks;
    t.at = Some(now);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_lines() {
        let line = "1234 (cargo build (x)) S 1000 1234 1234 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 1 0 999 12345678 2048 18446744073709551615";
        let (comm, ppid, t, rss) = parse_stat(line).unwrap();
        assert_eq!(comm, "cargo build (x)");
        assert_eq!(ppid, 1000);
        assert_eq!(t, 300);
        assert_eq!(rss, 2048);
        assert!(parse_stat("garbage").is_none());
    }

    #[test]
    fn own_process_is_sampled() {
        watch();
        sample();
        std::thread::sleep(Duration::from_millis(80));
        sample();
        let me = get(std::process::id()).expect("this process");
        assert!(me.rss > 0);
        assert!(me.cpu.is_some());
    }
}
