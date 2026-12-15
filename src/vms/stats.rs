//! Live stats of the VMs: the QEMU process of a VM run by Neximus (/proc/PID: CPU time, resident memory, bytes read
//! and written), the disk counters of QMP (filled in by the caller), the counters of libvirt's domstats, rates
//! between two samples, and a short history for the graphs.
//!
//! The network of a user-mode (NAT) VM is not counted by QEMU: it is estimated (≈) from the process's own I/O, as
//! what it read (`rchar`) less the disk reads, and what it wrote (`wchar`) less the disk writes and the bytes the
//! display client received. Everything else QEMU reads or writes (QMP, serial) is small next to it.
#![allow(dead_code)]
use crate::os::posix::libc;
use super::host::Host;
use super::libvirt::DomStats;
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sample {
    /// seconds since the epoch, when it was read
    pub at: f64,
    /// utime + stime of /proc/PID/stat
    pub cpu_ticks: u64,
    pub rss_kib: u64,
    pub rchar: u64,
    pub wchar: u64,
    pub disk_rd: u64,
    pub disk_wr: u64,
    pub net_rx: u64,
    pub net_tx: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rates {
    /// 100 = one core of the host
    pub cpu_pct: f32,
    /// 0..100 of the VM's vCPUs
    pub cpu_pct_vm: f32,
    pub mem_mib: f32,
    pub disk_rd_bps: f64,
    pub disk_wr_bps: f64,
    pub net_rx_bps: f64,
    pub net_tx_bps: f64,
}

pub fn now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// The clock ticks per second of this machine (/proc/PID/stat counts in them).
pub fn clk_tck() -> u64 {
    let t = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if t > 0 {
        t as u64
    } else {
        100
    }
}

fn tck_cache() -> &'static Mutex<HashMap<String, u64>> {
    static C: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The clock ticks per second of a host: this machine's, or the one a server reported at its last sample (100
/// until then, the value of nearly every Linux).
pub fn clk_tck_of(host: &Host) -> u64 {
    match host {
        Host::Local => clk_tck(),
        Host::Remote(_) => tck_cache().lock().get(&host.id()).copied().unwrap_or(100),
    }
}

/// A shell script that prints, for each pid, its stat line, VmRSS and rchar / wchar (after `tck N`).
pub fn proc_script(pids: &[u32]) -> String {
    let list = pids.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(" ");
    format!("echo \"tck $(getconf CLK_TCK 2>/dev/null)\"\nfor p in {list}; do echo \"@@ $p\"; cat /proc/$p/stat 2>/dev/null; grep '^VmRSS:' /proc/$p/status 2>/dev/null; grep -E '^(rchar|wchar):' /proc/$p/io 2>/dev/null; done\n")
}

/// The `tck N` line of the script's output.
pub fn parse_tck(text: &str) -> Option<u64> {
    text.lines().find_map(|l| l.strip_prefix("tck ")).and_then(|v| v.trim().parse().ok()).filter(|t| *t > 0)
}

/// utime + stime of a /proc/PID/stat line (fields 14 and 15; the command name may hold spaces and parentheses).
pub fn stat_ticks(line: &str) -> Option<u64> {
    let rest = &line[line.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // after the name: state is field 3, so utime (14) is index 11
    let utime: u64 = f.get(11)?.parse().ok()?;
    let stime: u64 = f.get(12)?.parse().ok()?;
    Some(utime + stime)
}

/// The samples of the script's output, by pid (without disk and network; `at` is now).
pub fn parse_proc(text: &str) -> HashMap<u32, Sample> {
    let at = now();
    let mut out = HashMap::new();
    for block in text.split("@@ ").skip(1) {
        let mut lines = block.lines();
        let Some(pid) = lines.next().and_then(|p| p.trim().parse::<u32>().ok()) else { continue };
        let mut s = Sample { at, ..Default::default() };
        let mut found = false;
        for l in lines {
            if let Some(v) = l.strip_prefix("VmRSS:") {
                s.rss_kib = v.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
            } else if let Some(v) = l.strip_prefix("rchar:") {
                s.rchar = v.trim().parse().unwrap_or(0);
            } else if let Some(v) = l.strip_prefix("wchar:") {
                s.wchar = v.trim().parse().unwrap_or(0);
            } else if let Some(t) = stat_ticks(l) {
                s.cpu_ticks = t;
                found = true;
            }
        }
        if found {
            out.insert(pid, s);
        }
    }
    out
}

/// A sample of a local process, read from /proc directly.
fn local_sample(pid: u32, at: f64) -> Option<Sample> {
    let stat = crate::os::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let mut s = Sample { at, cpu_ticks: stat_ticks(stat.trim())?, ..Default::default() };
    if let Ok(status) = crate::os::fs::read_to_string(format!("/proc/{pid}/status")) {
        if let Some(v) = status.lines().find_map(|l| l.strip_prefix("VmRSS:")) {
            s.rss_kib = v.split_whitespace().next().and_then(|n| n.parse().ok()).unwrap_or(0);
        }
    }
    if let Ok(io) = crate::os::fs::read_to_string(format!("/proc/{pid}/io")) {
        for l in io.lines() {
            if let Some(v) = l.strip_prefix("rchar:") {
                s.rchar = v.trim().parse().unwrap_or(0);
            } else if let Some(v) = l.strip_prefix("wchar:") {
                s.wchar = v.trim().parse().unwrap_or(0);
            }
        }
    }
    Some(s)
}

/// A sample of each VM's QEMU process (blocking: one command on a server). VMs whose process is gone are left out.
pub fn sample_all(host: &Host, pids: &[(String, u32)]) -> HashMap<String, Sample> {
    let mut out = HashMap::new();
    if pids.is_empty() {
        return out;
    }
    match host {
        Host::Local => {
            let at = now();
            for (id, pid) in pids {
                if let Some(s) = local_sample(*pid, at) {
                    out.insert(id.clone(), s);
                }
            }
        }
        Host::Remote(_) => {
            let list: Vec<u32> = pids.iter().map(|p| p.1).collect();
            let Ok(o) = host.sh(&proc_script(&list)) else { return out };
            if let Some(t) = parse_tck(&o.stdout) {
                tck_cache().lock().insert(host.id(), t);
            }
            let by_pid = parse_proc(&o.stdout);
            for (id, pid) in pids {
                if let Some(s) = by_pid.get(pid) {
                    out.insert(id.clone(), *s);
                }
            }
        }
    }
    out
}

/// Fills the estimated network counters of a NAT VM (see the top of the file), once `disk_rd` / `disk_wr` are set.
/// `display_bytes`: what the display client received from the VM so far.
pub fn estimate_net(s: &mut Sample, display_bytes: u64) {
    s.net_rx = s.rchar.saturating_sub(s.disk_rd);
    s.net_tx = s.wchar.saturating_sub(s.disk_wr).saturating_sub(display_bytes);
}

/// Per second of a counter; a counter that went back (QEMU restarted, a disk detached) counts as 0.
fn per_sec(prev: u64, cur: u64, dt: f64) -> f64 {
    if cur < prev || dt <= 0.0 {
        0.0
    } else {
        (cur - prev) as f64 / dt
    }
}

/// The rates between two samples of the same process.
pub fn rates(prev: &Sample, cur: &Sample, clk_tck: u64, vcpus: u32) -> Rates {
    let dt = cur.at - prev.at;
    let mem_mib = cur.rss_kib as f32 / 1024.0;
    if dt <= 0.0 {
        return Rates { mem_mib, ..Default::default() };
    }
    let ticks = per_sec(prev.cpu_ticks, cur.cpu_ticks, dt);
    let cpu_pct = (ticks / clk_tck.max(1) as f64 * 100.0) as f32;
    Rates {
        cpu_pct,
        cpu_pct_vm: (cpu_pct / vcpus.max(1) as f32).clamp(0.0, 100.0),
        mem_mib,
        disk_rd_bps: per_sec(prev.disk_rd, cur.disk_rd, dt),
        disk_wr_bps: per_sec(prev.disk_wr, cur.disk_wr, dt),
        net_rx_bps: per_sec(prev.net_rx, cur.net_rx, dt),
        net_tx_bps: per_sec(prev.net_tx, cur.net_tx, dt),
    }
}

/// The rates of a libvirt domain between two domstats `secs` apart.
pub fn from_domstats(prev: &DomStats, cur: &DomStats, secs: f64) -> Rates {
    let mem_kib = if cur.rss_kib > 0 { cur.rss_kib } else { cur.mem_kib };
    let mem_mib = mem_kib as f32 / 1024.0;
    if secs <= 0.0 {
        return Rates { mem_mib, ..Default::default() };
    }
    let cpu_pct = (per_sec(prev.cpu_time_ns, cur.cpu_time_ns, secs) / 1e9 * 100.0) as f32;
    Rates {
        cpu_pct,
        cpu_pct_vm: (cpu_pct / cur.vcpus.max(1) as f32).clamp(0.0, 100.0),
        mem_mib,
        disk_rd_bps: per_sec(prev.rd_bytes, cur.rd_bytes, secs),
        disk_wr_bps: per_sec(prev.wr_bytes, cur.wr_bytes, secs),
        net_rx_bps: per_sec(prev.rx_bytes, cur.rx_bytes, secs),
        net_tx_bps: per_sec(prev.tx_bytes, cur.tx_bytes, secs),
    }
}

/// The last `cap` rates of a VM, one queue per graph.
pub struct History {
    pub cap: usize,
    /// % of the VM's vCPUs
    pub cpu: VecDeque<f64>,
    /// MiB
    pub mem: VecDeque<f64>,
    /// bytes per second
    pub disk_rd: VecDeque<f64>,
    pub disk_wr: VecDeque<f64>,
    pub net_rx: VecDeque<f64>,
    pub net_tx: VecDeque<f64>,
    pub last: Option<Rates>,
}

impl History {
    pub fn new(cap: usize) -> History {
        let q = || VecDeque::with_capacity(cap);
        History { cap: cap.max(1), cpu: q(), mem: q(), disk_rd: q(), disk_wr: q(), net_rx: q(), net_tx: q(), last: None }
    }

    pub fn push(&mut self, r: Rates) {
        let cap = self.cap;
        let add = |q: &mut VecDeque<f64>, v: f64| {
            if q.len() >= cap {
                q.pop_front();
            }
            q.push_back(v);
        };
        add(&mut self.cpu, r.cpu_pct_vm as f64);
        add(&mut self.mem, r.mem_mib as f64);
        add(&mut self.disk_rd, r.disk_rd_bps);
        add(&mut self.disk_wr, r.disk_wr_bps);
        add(&mut self.net_rx, r.net_rx_bps);
        add(&mut self.net_tx, r.net_tx_bps);
        self.last = Some(r);
    }

    /// cpu | mem | disk_rd | disk_wr | net_rx | net_tx, oldest first.
    pub fn series(&self, which: &str) -> Vec<f64> {
        let q = match which {
            "cpu" => &self.cpu,
            "mem" => &self.mem,
            "disk_rd" => &self.disk_rd,
            "disk_wr" => &self.disk_wr,
            "net_rx" => &self.net_rx,
            "net_tx" => &self.net_tx,
            _ => return Vec::new(),
        };
        q.iter().copied().collect()
    }

    pub fn len(&self) -> usize {
        self.cpu.len()
    }

    pub fn is_empty(&self) -> bool {
        self.cpu.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_lines() {
        let l = "1011014 (cat) R 1011013 1011013 1011013 0 -1 4194304 129 0 0 0 7 3 0 0 16 -4 1 0 13254459 6672384 562";
        assert_eq!(stat_ticks(l), Some(10));
        let odd = "42 (qemu (x) y) S 1 1 1 0 -1 0 0 0 0 0 100 50 0 0 20 0 9 0 1 2 3";
        assert_eq!(stat_ticks(odd), Some(150));
        assert_eq!(stat_ticks("garbage"), None);
        // this process
        let me = crate::os::fs::read_to_string("/proc/self/stat").unwrap();
        assert!(stat_ticks(me.trim()).is_some());
    }

    #[test]
    fn script_output() {
        let t = "tck 100\n@@ 42\n42 (qemu-system-x86) S 1 1 1 0 -1 0 0 0 0 0 300 200 0 0 20 0 9 0 1 2 3\nVmRSS:\t  204800 kB\nrchar: 1000\nwchar: 2000\n@@ 43\n";
        assert_eq!(parse_tck(t), Some(100));
        let m = parse_proc(t);
        assert_eq!(m.len(), 1);
        let s = m[&42];
        assert_eq!((s.cpu_ticks, s.rss_kib, s.rchar, s.wchar), (500, 204800, 1000, 2000));
        assert!(proc_script(&[1, 2]).contains("for p in 1 2;"));
        // the real script on this machine, for this process
        let me = std::process::id();
        let o = Host::Local.sh(&proc_script(&[me])).unwrap();
        let m = parse_proc(&o.stdout);
        assert!(m[&me].rss_kib > 0);
        assert!(parse_tck(&o.stdout).unwrap() > 0);
        let local = sample_all(&Host::Local, &[("vm".into(), me), ("gone".into(), 999_999_999)]);
        assert!(local.contains_key("vm") && !local.contains_key("gone"));
    }

    #[test]
    fn rate_math() {
        let a = Sample { at: 10.0, cpu_ticks: 100, rss_kib: 1024, disk_rd: 0, disk_wr: 0, rchar: 5000, wchar: 9000, ..Default::default() };
        let mut b = Sample { at: 12.0, cpu_ticks: 400, rss_kib: 2048, disk_rd: 2000, disk_wr: 4000, rchar: 9000, wchar: 20000, ..Default::default() };
        let mut a2 = a;
        estimate_net(&mut a2, 0);
        estimate_net(&mut b, 1000);
        assert_eq!((b.net_rx, b.net_tx), (7000, 15000));
        let r = rates(&a2, &b, 100, 2);
        assert_eq!(r.cpu_pct, 150.0);
        assert_eq!(r.cpu_pct_vm, 75.0);
        assert_eq!(r.mem_mib, 2.0);
        assert_eq!(r.disk_rd_bps, 1000.0);
        assert_eq!(r.net_rx_bps, 1000.0);
        // a counter that went back
        let r = rates(&b, &a2, 100, 2);
        assert_eq!(r.cpu_pct, 0.0);
        let r = rates(&a, &a, 100, 1);
        assert_eq!((r.cpu_pct, r.mem_mib), (0.0, 1.0));
        let p = DomStats { cpu_time_ns: 1_000_000_000, vcpus: 4, rd_bytes: 0, ..Default::default() };
        let c = DomStats { cpu_time_ns: 3_000_000_000, vcpus: 4, rss_kib: 4096, rd_bytes: 1000, ..Default::default() };
        let r = from_domstats(&p, &c, 1.0);
        assert_eq!((r.cpu_pct, r.cpu_pct_vm, r.mem_mib, r.disk_rd_bps), (200.0, 50.0, 4.0, 1000.0));
    }

    #[test]
    fn history() {
        let mut h = History::new(3);
        for i in 0..5 {
            h.push(Rates { cpu_pct_vm: i as f32, mem_mib: 10.0, ..Default::default() });
        }
        assert_eq!(h.series("cpu"), vec![2.0, 3.0, 4.0]);
        assert_eq!(h.series("mem").len(), 3);
        assert!(h.series("nope").is_empty());
        assert_eq!(h.last.unwrap().cpu_pct_vm, 4.0);
        assert_eq!(h.len(), 3);
    }
}
