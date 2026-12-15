//! Readers of /proc and /sys for the guard. Every parser takes the text of the file, so the tests feed fixtures; the
//! readers around them only open the file. Nothing here keeps state.
use crate::os::posix::libc;
use std::path::Path;

/// The first line of /proc/stat (`cpu  user nice system idle iowait irq softirq steal ...`), in clock ticks.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CpuTimes {
    pub user: u64,
    pub nice: u64,
    pub system: u64,
    pub idle: u64,
    pub iowait: u64,
    pub irq: u64,
    pub softirq: u64,
    pub steal: u64,
}

impl CpuTimes {
    pub fn total(&self) -> u64 {
        self.user + self.nice + self.system + self.idle + self.iowait + self.irq + self.softirq + self.steal
    }
    pub fn busy(&self) -> u64 {
        self.total() - self.idle - self.iowait
    }
}

pub fn parse_stat_cpu(text: &str) -> Option<CpuTimes> {
    let line = text.lines().find(|l| l.starts_with("cpu "))?;
    let n: Vec<u64> = line.split_whitespace().skip(1).map(|v| v.parse().unwrap_or(0)).collect();
    if n.len() < 4 {
        return None;
    }
    let g = |i: usize| n.get(i).copied().unwrap_or(0);
    Some(CpuTimes { user: g(0), nice: g(1), system: g(2), idle: g(3), iowait: g(4), irq: g(5), softirq: g(6), steal: g(7) })
}

/// Busy and iowait share of the time between two readings, in percent.
pub fn cpu_percent(prev: &CpuTimes, now: &CpuTimes) -> (f64, f64) {
    let total = now.total().saturating_sub(prev.total());
    if total == 0 {
        return (0.0, 0.0);
    }
    let busy = now.busy().saturating_sub(prev.busy());
    let wait = now.iowait.saturating_sub(prev.iowait);
    (busy as f64 * 100.0 / total as f64, wait as f64 * 100.0 / total as f64)
}

/// /proc/meminfo, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MemInfo {
    pub total: u64,
    pub available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

impl MemInfo {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
    pub fn ram_pct(&self) -> f64 {
        if self.total == 0 {
            0.0
        } else {
            self.used() as f64 * 100.0 / self.total as f64
        }
    }
    pub fn swap_used(&self) -> u64 {
        self.swap_total.saturating_sub(self.swap_free)
    }
    pub fn swap_pct(&self) -> f64 {
        if self.swap_total == 0 {
            0.0
        } else {
            self.swap_used() as f64 * 100.0 / self.swap_total as f64
        }
    }
}

pub fn parse_meminfo(text: &str) -> MemInfo {
    let mut m = MemInfo::default();
    let mut free = None;
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let (Some(key), Some(v)) = (it.next(), it.next()) else { continue };
        let kb: u64 = v.parse().unwrap_or(0);
        let bytes = kb * 1024;
        match key {
            "MemTotal:" => m.total = bytes,
            "MemAvailable:" => m.available = bytes,
            "MemFree:" => free = Some(bytes),
            "SwapTotal:" => m.swap_total = bytes,
            "SwapFree:" => m.swap_free = bytes,
            _ => {}
        }
    }
    // kernels before 3.14 have no MemAvailable
    if m.available == 0 {
        m.available = free.unwrap_or(0);
    }
    m
}

/// One file of /proc/pressure: the share of the last 10 s in which some (or all) tasks waited.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Psi {
    pub some10: f64,
    pub full10: f64,
}

pub fn parse_psi(text: &str) -> Psi {
    let mut p = Psi::default();
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let kind = it.next().unwrap_or("");
        let avg10 = it.find_map(|f| f.strip_prefix("avg10=")).and_then(|v| v.parse::<f64>().ok()).unwrap_or(0.0);
        match kind {
            "some" => p.some10 = avg10,
            "full" => p.full10 = avg10,
            _ => {}
        }
    }
    p
}

/// The fields of /proc/<pid>/stat the guard uses. `start`: clock ticks after boot (with the pid, it names one
/// process: a pid used again has another start).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PidStat {
    pub pid: u32,
    pub comm: String,
    pub state: char,
    pub ppid: u32,
    pub utime: u64,
    pub stime: u64,
    pub nice: i64,
    pub threads: i64,
    pub start: u64,
    pub rss_pages: u64,
}

pub fn parse_pid_stat(text: &str) -> Option<PidStat> {
    // the name is in parentheses and may hold spaces and parentheses itself: it ends at the last ')'
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    if close < open {
        return None;
    }
    let pid = text[..open].trim().parse().ok()?;
    let comm = text[open + 1..close].to_string();
    let rest: Vec<&str> = text[close + 1..].split_whitespace().collect();
    // rest[0] is field 3 (state)
    let f = |n: usize| rest.get(n - 3).copied().unwrap_or("0");
    Some(PidStat {
        pid,
        comm,
        state: f(3).chars().next().unwrap_or('?'),
        ppid: f(4).parse().unwrap_or(0),
        utime: f(14).parse().unwrap_or(0),
        stime: f(15).parse().unwrap_or(0),
        nice: f(19).parse().unwrap_or(0),
        threads: f(20).parse().unwrap_or(0),
        start: f(22).parse().unwrap_or(0),
        rss_pages: f(24).parse().unwrap_or(0),
    })
}

/// read_bytes / write_bytes of /proc/<pid>/io: what reached the disk.
pub fn parse_pid_io(text: &str) -> (u64, u64) {
    let mut r = (0, 0);
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("read_bytes:") {
            r.0 = v.trim().parse().unwrap_or(0);
        } else if let Some(v) = line.strip_prefix("write_bytes:") {
            r.1 = v.trim().parse().unwrap_or(0);
        }
    }
    r
}

/// The cgroup v2 path of /proc/<pid>/cgroup (the `0::` line).
pub fn parse_cgroup(text: &str) -> Option<String> {
    text.lines().find_map(|l| l.strip_prefix("0::")).map(|p| p.trim().to_string())
}

/// The id of the Neximus agent whose slice holds a cgroup path (`.../neximus-agent-<id>.slice/...`).
pub fn agent_of_cgroup(path: &str) -> Option<String> {
    path.split('/').find_map(|seg| seg.strip_prefix("neximus-agent-").and_then(|s| s.strip_suffix(".slice"))).filter(|s| !s.is_empty()).map(String::from)
}

/// Sectors read and written by the whole disks of /proc/diskstats (not their partitions, loop or ram devices).
pub fn parse_diskstats(text: &str, is_disk: impl Fn(&str) -> bool) -> (u64, u64) {
    let mut r = (0, 0);
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 10 || !is_disk(f[2]) {
            continue;
        }
        r.0 += f[5].parse::<u64>().unwrap_or(0);
        r.1 += f[9].parse::<u64>().unwrap_or(0);
    }
    r
}

/// `usage_usec` of a cgroup's cpu.stat.
pub fn parse_cpu_usage(text: &str) -> Option<u64> {
    text.lines().find_map(|l| l.strip_prefix("usage_usec ")).and_then(|v| v.trim().parse().ok())
}

/// The bytes read and written by a cgroup (io.stat: one line per device, `rbytes=` `wbytes=`).
pub fn parse_io_stat(text: &str) -> (u64, u64) {
    let mut r = (0, 0);
    for line in text.lines() {
        for f in line.split_whitespace() {
            if let Some(v) = f.strip_prefix("rbytes=") {
                r.0 += v.parse::<u64>().unwrap_or(0);
            } else if let Some(v) = f.strip_prefix("wbytes=") {
                r.1 += v.parse::<u64>().unwrap_or(0);
            }
        }
    }
    r
}

/// One variable of /proc/<pid>/environ (NUL separated).
pub fn environ_var(bytes: &[u8], key: &str) -> Option<String> {
    bytes.split(|b| *b == 0).find_map(|kv| {
        let s = std::str::from_utf8(kv).ok()?;
        let (k, v) = s.split_once('=')?;
        (k == key).then(|| v.to_string())
    })
}

/// The argv of /proc/<pid>/cmdline.
pub fn parse_cmdline(bytes: &[u8]) -> Vec<String> {
    bytes.split(|b| *b == 0).filter(|a| !a.is_empty()).map(|a| String::from_utf8_lossy(a).into_owned()).collect()
}

// ---------- readers ----------

pub fn read(path: impl AsRef<Path>) -> Option<String> {
    crate::os::fs::read_to_string(path).ok()
}

pub fn pid_stat(pid: u32) -> Option<PidStat> {
    parse_pid_stat(&read(format!("/proc/{pid}/stat"))?)
}

/// The start of a process now (None when it is gone).
pub fn start_of(pid: u32) -> Option<u64> {
    pid_stat(pid).map(|s| s.start)
}

pub fn meminfo() -> MemInfo {
    parse_meminfo(&read("/proc/meminfo").unwrap_or_default())
}

pub fn psi(kind: &str) -> Psi {
    parse_psi(&read(format!("/proc/pressure/{kind}")).unwrap_or_default())
}

pub fn oom_score_adj(pid: u32) -> Option<i32> {
    read(format!("/proc/{pid}/oom_score_adj"))?.trim().parse().ok()
}

/// The disks of /sys/block that count for the IO rate.
pub fn whole_disks() -> Vec<String> {
    crate::os::fs::read_dir("/sys/block")
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| !n.starts_with("loop") && !n.starts_with("ram") && !n.starts_with("zram") && !n.starts_with("dm-") && !n.starts_with("md"))
                .collect()
        })
        .unwrap_or_default()
}

pub fn clock_ticks() -> f64 {
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if t > 0 {
        t as f64
    } else {
        100.0
    }
}

pub fn page_size() -> u64 {
    let p = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if p > 0 {
        p as u64
    } else {
        4096
    }
}

pub fn cores() -> usize {
    std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1)
}

pub fn uid() -> u32 {
    unsafe { libc::getuid() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_cpu_and_percent() {
        let a = parse_stat_cpu("cpu  100 0 50 800 50 0 0 0 0 0\ncpu0 1 2 3 4\n").unwrap();
        let b = parse_stat_cpu("cpu  200 0 100 900 100 0 0 0 0 0\n").unwrap();
        assert_eq!(a.total(), 1000);
        let (busy, wait) = cpu_percent(&a, &b);
        assert!((busy - 50.0).abs() < 1e-9, "{busy}");
        assert!((wait - 16.666).abs() < 0.01, "{wait}");
        assert!(parse_stat_cpu("intr 1 2 3").is_none());
        assert_eq!(cpu_percent(&a, &a), (0.0, 0.0));
    }

    #[test]
    fn meminfo() {
        let m = parse_meminfo("MemTotal:       16000000 kB\nMemFree:  1000 kB\nMemAvailable:    4000000 kB\nSwapTotal:      8000000 kB\nSwapFree:       2000000 kB\n");
        assert_eq!(m.total, 16_000_000 * 1024);
        assert!((m.ram_pct() - 75.0).abs() < 1e-9);
        assert!((m.swap_pct() - 75.0).abs() < 1e-9);
        let old = parse_meminfo("MemTotal: 100 kB\nMemFree: 40 kB\n");
        assert_eq!(old.available, 40 * 1024);
        assert_eq!(old.swap_pct(), 0.0);
    }

    #[test]
    fn psi() {
        let p = parse_psi("some avg10=12.50 avg60=0.03 avg300=1.53 total=75081576\nfull avg10=21.04 avg60=0.01 avg300=1.11 total=61509144\n");
        assert_eq!(p, Psi { some10: 12.5, full10: 21.04 });
        // the cpu file of old kernels has no full line
        assert_eq!(parse_psi("some avg10=3.00 avg60=1 avg300=1 total=1\n").full10, 0.0);
        assert_eq!(parse_psi(""), Psi::default());
    }

    #[test]
    fn pid_stat_with_odd_names() {
        let s = parse_pid_stat("1093126 (cat) R 1093110 1093110 1093110 0 -1 4194304 128 0 0 0 7 3 0 0 16 -4 1 0 13319562 6672384 558 18446744073709551615 0").unwrap();
        assert_eq!((s.pid, s.comm.as_str(), s.state, s.ppid, s.utime, s.stime, s.nice, s.threads, s.start, s.rss_pages), (1093126, "cat", 'R', 1093110, 7, 3, -4, 1, 13319562, 558));
        let odd = parse_pid_stat("42 (a) b (c)) S 7 1 1 0 -1 0 0 0 0 0 1 1 0 0 20 19 4 0 999 100 25 0").unwrap();
        assert_eq!(odd.comm, "a) b (c)");
        assert_eq!((odd.ppid, odd.nice, odd.threads, odd.start, odd.rss_pages), (7, 19, 4, 999, 25));
        assert!(parse_pid_stat("garbage").is_none());
    }

    #[test]
    fn io_uids_cgroup_environ() {
        assert_eq!(parse_pid_io("rchar: 2884\nwchar: 8\nread_bytes: 4096\nwrite_bytes: 8192\ncancelled_write_bytes: 0\n"), (4096, 8192));
        let cg = "0::/user.slice/user-1000.slice/user@1000.service/neximus.slice/neximus-agent.slice/neximus-agent-3f2a9c.slice/neximus-3f2a9c-cli-ab12.scope\n";
        let path = parse_cgroup(cg).unwrap();
        assert_eq!(agent_of_cgroup(&path).as_deref(), Some("3f2a9c"));
        assert_eq!(agent_of_cgroup("/user.slice/user-1000.slice/user@1000.service/app.slice/kitty.scope"), None);
        assert_eq!(environ_var(b"A=1\0NEXIMUS_AGENT_ID=abc\0B=x=y\0", "NEXIMUS_AGENT_ID").as_deref(), Some("abc"));
        assert_eq!(environ_var(b"A=1\0", "B"), None);
        assert_eq!(parse_cmdline(b"node\0/x/tsc\0--build\0"), vec!["node", "/x/tsc", "--build"]);
    }

    #[test]
    fn disks_and_cgroup_files() {
        let ds = " 259       0 nvme1n1 1179638 6 100 222479 160606 4936990 200 339101 0\n 259       1 nvme1n1p1 1179579 6 57391616 222438 160606 4936990 40779248 339101 0\n   7 0 loop0 1 2 3 4 5 6 7 8 9\n";
        assert_eq!(parse_diskstats(ds, |n| n == "nvme1n1"), (100, 200));
        assert_eq!(parse_cpu_usage("usage_usec 1658\nuser_usec 0\n"), Some(1658));
        assert_eq!(parse_io_stat("259:0 rbytes=100 wbytes=50 rios=1 wios=1\n8:0 rbytes=1 wbytes=2\n"), (101, 52));
    }
}
