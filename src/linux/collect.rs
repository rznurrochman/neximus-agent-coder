//! Monitor menu: what one look at a Linux machine reads (/proc, /sys, df, ps, docker, nvidia-smi), and the pure
//! functions that turn two looks into rates (legacy/server/monitor-collect.js). All the scripts are POSIX sh and only
//! read.
#[cfg(unix)]
use crate::os::posix::libc;
use std::collections::HashMap;

pub fn fast_script(gpu: bool) -> String {
    let mut v = vec![
        "echo @@STAT@@; cat /proc/stat",
        "echo @@MEM@@; cat /proc/meminfo",
        "echo @@LOAD@@; cat /proc/loadavg",
        "echo @@UP@@; cat /proc/uptime",
        "echo @@NET@@; cat /proc/net/dev",
        "echo @@DISK@@; cat /proc/diskstats",
        "echo @@DF@@; df -P -k 2>/dev/null",
        r#"echo @@HWMON@@; for h in /sys/class/hwmon/hwmon*; do n=$(cat "$h/name" 2>/dev/null); for t in "$h"/temp*_input; do [ -r "$t" ] || continue; l=$(cat "${t%_input}_label" 2>/dev/null); echo "$n|$l|$(cat "$t" 2>/dev/null)"; done; done 2>/dev/null"#,
        r#"echo @@ZONE@@; for z in /sys/class/thermal/thermal_zone*; do [ -r "$z/temp" ] || continue; echo "$(cat "$z/type" 2>/dev/null)|$(cat "$z/temp" 2>/dev/null)"; done 2>/dev/null"#,
    ];
    if gpu {
        v.push("echo @@GPU@@; nvidia-smi --query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit --format=csv,noheader,nounits 2>/dev/null");
    }
    v.push("true");
    v.join("\n")
}

pub const PROC_SCRIPT: &str = "echo @@PSTAT@@; cat /proc/[0-9]*/stat 2>/dev/null\necho @@PS@@; (ps -eo pid=,user:32=,args= 2>/dev/null || ps -eo pid=,user=,args= 2>/dev/null) | cut -c1-400\ntrue";

// ---------- this machine, without a process ----------
//
// The scripts above run on a server through SSH. For this machine they meant, every 1.5 seconds, one `sh`, a `cat`
// for each file of /proc and of every temperature sensor and a `df`, and every 2.5 seconds a `cat` over all of
// /proc/*/stat and a `ps`: a few dozen processes started per look, for as long as the monitor runs. The functions
// below read the same files themselves and give the same text, so the parsers do not know the difference.

fn read(path: &str) -> String {
    crate::os::fs::read_to_string(path).unwrap_or_default()
}

/// The text `fast_script` prints, for this machine.
pub fn local_fast(gpu: bool) -> String {
    // (the Android app: "this machine" is the server, read there in one call)
    if crate::os::remote() {
        return crate::os::calls::call("linux.local_fast", serde_json::json!({ "gpu": gpu })).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    }
    let mut out = String::with_capacity(64 * 1024);
    for (name, file) in [("STAT", "/proc/stat"), ("MEM", "/proc/meminfo"), ("LOAD", "/proc/loadavg"), ("UP", "/proc/uptime"), ("NET", "/proc/net/dev"), ("DISK", "/proc/diskstats")] {
        out.push_str(&format!("@@{name}@@\n{}", read(file)));
        if !out.ends_with('\n') {
            out.push('\n');
        }
    }
    out.push_str("@@DF@@\n");
    out.push_str(&local_df());
    out.push_str("@@HWMON@@\n");
    for h in sorted_dir("/sys/class/hwmon", "hwmon") {
        let name = read(&format!("{h}/name")).trim().to_string();
        let mut inputs: Vec<String> = crate::os::fs::read_dir(&h).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with("temp") && n.ends_with("_input")).collect();
        inputs.sort();
        for i in inputs {
            let label = read(&format!("{h}/{}_label", i.trim_end_matches("_input"))).trim().to_string();
            out.push_str(&format!("{name}|{label}|{}\n", read(&format!("{h}/{i}")).trim()));
        }
    }
    out.push_str("@@ZONE@@\n");
    for z in sorted_dir("/sys/class/thermal", "thermal_zone") {
        let temp = read(&format!("{z}/temp"));
        if !temp.trim().is_empty() {
            out.push_str(&format!("{}|{}\n", read(&format!("{z}/type")).trim(), temp.trim()));
        }
    }
    if gpu {
        // (the one program left: the numbers of an NVIDIA card are not in a file)
        out.push_str("@@GPU@@\n");
        let smi = crate::os::process::Command::new("nvidia-smi")
            .args(["--query-gpu=index,name,utilization.gpu,memory.used,memory.total,temperature.gpu,power.draw,power.limit", "--format=csv,noheader,nounits"])
            .stdin(crate::os::process::Stdio::null())
            .stderr(crate::os::process::Stdio::null())
            .output();
        if let Ok(o) = smi {
            out.push_str(&String::from_utf8_lossy(&o.stdout));
        }
    }
    out
}

/// The folders of `dir` whose names start with `prefix`, in order.
fn sorted_dir(dir: &str, prefix: &str) -> Vec<String> {
    let mut v: Vec<String> = crate::os::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.starts_with(prefix)).map(|n| format!("{dir}/{n}")).collect();
    v.sort();
    v
}

/// What `df -P -k` prints, for the drives of Windows (C: and the others that are there).
#[cfg(windows)]
fn local_df() -> String {
    let mut out = String::from("Filesystem 1024-blocks Used Available Capacity Mounted on\n");
    for letter in b'A'..=b'Z' {
        let root = format!("{}:\\", letter as char);
        let Some((total, free, avail)) = crate::os::win::disk_space(std::path::Path::new(&root)) else { continue };
        if total == 0 {
            continue;
        }
        let (total, used, avail) = (total / 1024, total.saturating_sub(free) / 1024, avail / 1024);
        let cap = if used + avail == 0 { 0 } else { (used * 100).div_ceil(used + avail) };
        out.push_str(&format!("{}: {total} {used} {avail} {cap}% {root}\n", letter as char));
    }
    out
}

/// What `df -P -k` prints: a header, then "source 1K-blocks used available capacity% mount" for every mounted file
/// system that has blocks.
#[cfg(unix)]
fn local_df() -> String {
    let mut out = String::from("Filesystem 1024-blocks Used Available Capacity Mounted on\n");
    // (octal escapes of /proc/mounts: \040 is a space)
    let unescape = |s: &str| -> String {
        let b = s.as_bytes();
        let mut v = Vec::with_capacity(b.len());
        let mut i = 0;
        while i < b.len() {
            if b[i] == b'\\' && i + 3 < b.len() && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c)) {
                v.push((b[i + 1] - b'0') * 64 + (b[i + 2] - b'0') * 8 + (b[i + 3] - b'0'));
                i += 4;
            } else {
                v.push(b[i]);
                i += 1;
            }
        }
        String::from_utf8_lossy(&v).into_owned()
    };
    for line in read("/proc/self/mounts").lines() {
        let mut parts = line.split(' ');
        let (Some(source), Some(mount)) = (parts.next(), parts.next()) else { continue };
        let mount = unescape(mount);
        let Ok(c) = std::ffi::CString::new(mount.as_bytes()) else { continue };
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 || st.f_blocks == 0 {
            continue;
        }
        let unit = st.f_frsize as u64;
        let kb = |blocks: u64| blocks.saturating_mul(unit) / 1024;
        let (total, used, avail) = (kb(st.f_blocks as u64), kb((st.f_blocks as u64).saturating_sub(st.f_bfree as u64)), kb(st.f_bavail as u64));
        let cap = if used + avail == 0 { 0 } else { (used * 100).div_ceil(used + avail) };
        out.push_str(&format!("{} {total} {used} {avail} {cap}% {mount}\n", unescape(source).replace(' ', "_")));
    }
    out
}

/// The text `PROC_SCRIPT` prints, for this machine.
pub fn local_procs() -> String {
    if crate::os::remote() {
        return crate::os::calls::call("linux.local_procs", serde_json::json!({})).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    }
    use crate::os::posix::fs::MetadataExt;
    // the names of the users (ps prints the number for one it does not know)
    let users: HashMap<u32, String> = read("/etc/passwd")
        .lines()
        .filter_map(|l| {
            let mut p = l.split(':');
            let name = p.next()?;
            let uid = p.nth(1)?.parse().ok()?;
            Some((uid, name.to_string()))
        })
        .collect();
    let mut stat = String::with_capacity(128 * 1024);
    let mut ps = String::with_capacity(128 * 1024);
    for e in crate::os::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let name = e.file_name();
        let Some(pid) = name.to_str().filter(|n| n.bytes().all(|b| b.is_ascii_digit())) else { continue };
        let line = read(&format!("/proc/{pid}/stat"));
        if line.is_empty() {
            continue; // it ended meanwhile
        }
        stat.push_str(&line);
        if !stat.ends_with('\n') {
            stat.push('\n');
        }
        let uid = e.metadata().map(|m| m.uid()).unwrap_or(0);
        let user = users.get(&uid).cloned().unwrap_or_else(|| uid.to_string());
        let raw = crate::os::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
        let mut args: String = String::from_utf8_lossy(&raw).replace(['\0', '\n'], " ").trim().to_string();
        if args.is_empty() {
            // a kernel thread: its name in brackets, as ps shows it
            let comm = line.find('(').zip(line.rfind(')')).map(|(a, b)| &line[a + 1..b]).unwrap_or("");
            args = format!("[{comm}]");
        }
        if args.len() > 360 {
            let cut = (360..args.len()).find(|i| args.is_char_boundary(*i)).unwrap_or(args.len());
            args.truncate(cut);
        }
        ps.push_str(&format!("{pid} {user} {args}\n"));
    }
    format!("@@PSTAT@@\n{stat}@@PS@@\n{ps}")
}

pub const DOCKER_SCRIPT: &str = "docker stats --no-stream --format '{{json .}}' 2>&1";

pub const PROBE_SCRIPT: &str = r#"echo "clk=$(getconf CLK_TCK 2>/dev/null)"
echo "page=$(getconf PAGESIZE 2>/dev/null || getconf PAGE_SIZE 2>/dev/null)"
echo "cores=$(nproc 2>/dev/null || grep -c ^processor /proc/cpuinfo)"
echo "kernel=$(uname -r)"
echo "arch=$(uname -m)"
echo "model=$(grep -m1 -E '^(model name|Hardware|Model)' /proc/cpuinfo 2>/dev/null | cut -d: -f2- | sed 's/^ *//')"
command -v docker >/dev/null 2>&1 && echo docker=1
command -v nvidia-smi >/dev/null 2>&1 && nvidia-smi -L >/dev/null 2>&1 && echo gpu=1
true"#;

#[derive(Debug, Clone, Default)]
pub struct Probe {
    pub clk_tck: f64,
    pub page_size: f64,
    pub cores: u32,
    pub kernel: String,
    pub arch: String,
    pub model: String,
    pub docker: bool,
    pub gpu: bool,
}

pub fn kv_lines(text: &str) -> HashMap<String, String> {
    let mut kv = HashMap::new();
    for l in text.lines() {
        let l = l.trim();
        if let Some((k, v)) = l.split_once('=') {
            if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                kv.insert(k.to_string(), v.to_string());
            }
        }
    }
    kv
}

pub fn parse_probe(text: &str) -> Probe {
    let kv = kv_lines(text);
    let n = |k: &str| kv.get(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| *v > 0.0);
    Probe {
        clk_tck: n("clk").unwrap_or(100.0),
        page_size: n("page").unwrap_or(4096.0),
        cores: n("cores").unwrap_or(1.0) as u32,
        kernel: kv.get("kernel").cloned().unwrap_or_default(),
        arch: kv.get("arch").cloned().unwrap_or_default(),
        model: kv.get("model").cloned().unwrap_or_default().trim().to_string(),
        docker: kv.get("docker").map(String::as_str) == Some("1"),
        gpu: kv.get("gpu").map(String::as_str) == Some("1"),
    }
}

/// "@@NAME@@" lines split the output into sections.
pub fn split_sections(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut name: Option<String> = None;
    let mut lines: Vec<&str> = Vec::new();
    for line in text.split('\n') {
        let t = line.trim();
        if t.len() > 4 && t.starts_with("@@") && t.ends_with("@@") && t[2..t.len() - 2].chars().all(|c| c.is_ascii_uppercase()) {
            if let Some(n) = name.take() {
                out.insert(n, lines.join("\n"));
            }
            name = Some(t[2..t.len() - 2].to_string());
            lines.clear();
        } else if name.is_some() {
            lines.push(line);
        }
    }
    if let Some(n) = name {
        out.insert(n, lines.join("\n"));
    }
    out
}

fn num(v: &str) -> f64 {
    v.trim().parse::<f64>().ok().filter(|x| x.is_finite()).unwrap_or(0.0)
}
pub fn round1(n: f64) -> f64 {
    (n * 10.0).round() / 10.0
}
pub fn pct(part: f64, whole: f64) -> f64 {
    if whole > 0.0 {
        round1((part / whole * 100.0).clamp(0.0, 100.0))
    } else {
        0.0
    }
}

// ---------- CPU ----------

/// [idle ticks, total ticks] of the whole CPU and of each core.
#[derive(Debug, Clone, Default)]
pub struct CpuRaw {
    pub total: Option<(f64, f64)>,
    pub cores: Vec<(f64, f64)>,
}

pub fn parse_cpu(text: &str) -> CpuRaw {
    let mut total = None;
    let mut cores: Vec<(usize, (f64, f64))> = Vec::new();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("cpu") else { continue };
        let idx_end = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        let idx = &rest[..idx_end];
        let body = &rest[idx_end..];
        if !body.starts_with(char::is_whitespace) {
            continue;
        }
        let f: Vec<f64> = body.split_whitespace().map(num).collect();
        let idle = f.get(3).copied().unwrap_or(0.0) + f.get(4).copied().unwrap_or(0.0);
        let sum: f64 = f.iter().take(8).sum();
        if idx.is_empty() {
            total = Some((idle, sum));
        } else {
            cores.push((idx.parse().unwrap_or(0), (idle, sum)));
        }
    }
    cores.sort_by_key(|c| c.0);
    CpuRaw { total, cores: cores.into_iter().map(|c| c.1).collect() }
}

fn busy(prev: Option<(f64, f64)>, cur: Option<(f64, f64)>) -> f64 {
    match (prev, cur) {
        (Some(p), Some(c)) => {
            let dt = c.1 - p.1;
            if dt > 0.0 {
                pct(dt - (c.0 - p.0), dt)
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

// ---------- memory, load, uptime ----------

#[derive(Debug, Clone, Default)]
pub struct Mem {
    pub total: f64,
    pub used: f64,
    pub available: f64,
    pub cached: f64,
    pub pct: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Swap {
    pub total: f64,
    pub used: f64,
    pub pct: f64,
}

pub fn parse_meminfo(text: &str) -> (Mem, Swap) {
    let mut kb: HashMap<String, f64> = HashMap::new();
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            let n = v.split_whitespace().next().unwrap_or("");
            if n.bytes().all(|b| b.is_ascii_digit()) && !n.is_empty() {
                kb.insert(k.trim().to_string(), num(n));
            }
        }
    }
    let g = |k: &str| kb.get(k).copied();
    let total = g("MemTotal").unwrap_or(0.0) * 1024.0;
    let available = g("MemAvailable").unwrap_or_else(|| g("MemFree").unwrap_or(0.0) + g("Buffers").unwrap_or(0.0) + g("Cached").unwrap_or(0.0)) * 1024.0;
    let cached = (g("Cached").unwrap_or(0.0) + g("SReclaimable").unwrap_or(0.0)) * 1024.0;
    let swap_total = g("SwapTotal").unwrap_or(0.0) * 1024.0;
    let swap_used = (swap_total - g("SwapFree").unwrap_or(0.0) * 1024.0).max(0.0);
    let used = (total - available).max(0.0);
    (
        Mem { total, used, available, cached, pct: pct(used, total) },
        Swap { total: swap_total, used: swap_used, pct: pct(swap_used, swap_total) },
    )
}

pub fn parse_load(text: &str) -> ([f64; 3], (f64, f64)) {
    let f: Vec<&str> = text.split_whitespace().collect();
    let tasks = f.get(3).copied().unwrap_or("0/0");
    let (r, t) = tasks.split_once('/').unwrap_or(("0", "0"));
    ([num(f.first().copied().unwrap_or("0")), num(f.get(1).copied().unwrap_or("0")), num(f.get(2).copied().unwrap_or("0"))], (num(r), num(t)))
}

pub fn parse_uptime(text: &str) -> f64 {
    num(text.split_whitespace().next().unwrap_or("0")).round()
}

// ---------- network ----------

fn virtual_iface(name: &str) -> bool {
    ["lo", "veth", "br-", "docker", "virbr", "cni", "flannel", "cali", "vxlan", "kube", "tunl", "dummy"].iter().any(|p| name.starts_with(p))
}

pub fn parse_net_dev(text: &str) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let Some((name, rest)) = line.split_once(':') else { continue };
        let name = name.trim();
        if name.is_empty() || name.contains(char::is_whitespace) {
            continue;
        }
        let f: Vec<f64> = rest.split_whitespace().map(num).collect();
        if f.len() < 9 {
            continue;
        }
        out.push((name.to_string(), f[0], f[8]));
    }
    out
}

fn rate(prev: Option<f64>, cur: f64, dt: f64) -> f64 {
    match prev {
        Some(p) if dt > 0.0 && cur >= p => (cur - p) / dt,
        _ => 0.0,
    }
}

#[derive(Debug, Clone, Default)]
pub struct Iface {
    pub name: String,
    pub rx: f64,
    pub tx: f64,
    pub rx_total: f64,
    pub tx_total: f64,
    pub virtual_: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Net {
    pub rx: f64,
    pub tx: f64,
    pub ifaces: Vec<Iface>,
}

// ---------- disks ----------

fn whole_disk(name: &str) -> bool {
    let re = regex::Regex::new(r"^(sd[a-z]+|vd[a-z]+|xvd[a-z]+|hd[a-z]+|nvme\d+n\d+|mmcblk\d+)$").unwrap();
    re.is_match(name)
}

pub fn parse_diskstats(text: &str) -> Vec<(String, f64, f64)> {
    let mut out = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 10 || !whole_disk(f[2]) {
            continue;
        }
        out.push((f[2].to_string(), num(f[5]) * 512.0, num(f[9]) * 512.0));
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct Device {
    pub name: String,
    pub read: f64,
    pub write: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Mount {
    pub fs: String,
    pub mount: String,
    pub size: f64,
    pub used: f64,
    pub pct: f64,
}

#[derive(Debug, Clone, Default)]
pub struct Disk {
    pub read: f64,
    pub write: f64,
    pub devices: Vec<Device>,
    pub mounts: Vec<Mount>,
}

pub fn parse_df(text: &str) -> Vec<Mount> {
    let pseudo_fs = ["tmpfs", "devtmpfs", "udev", "none", "overlay", "shm", "squashfs", "efivarfs", "cgroup", "cgroup2", "proc", "sysfs", "run", "devpts", "nsfs", "tracefs", "ramfs"];
    // (compiled once: this runs at every look at every machine)
    static PSEUDO: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static LINE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pseudo_mount = PSEUDO.get_or_init(|| regex::Regex::new(r"^/(proc|sys|dev|run|snap)(/|$)|^/var/lib/(docker|containers|kubelet)/").expect("a valid pattern"));
    let re = LINE.get_or_init(|| regex::Regex::new(r"^(\S+)\s+(\d+)\s+(\d+)\s+(\d+)\s+(\d+)%\s+(.+)$").expect("a valid pattern"));
    let mut mounts = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in text.lines().skip(1) {
        let Some(m) = re.captures(line.trim()) else { continue };
        let fs = m[1].to_string();
        let mount = m[6].to_string();
        let size = num(&m[2]);
        if pseudo_fs.contains(&fs.as_str()) || pseudo_mount.is_match(&mount) || size == 0.0 || seen.contains(&fs) {
            continue;
        }
        seen.insert(fs.clone());
        let used = num(&m[3]) * 1024.0;
        let avail = num(&m[4]) * 1024.0;
        // like df: the share of what non-root users can use
        mounts.push(Mount { fs, mount, size: size * 1024.0, used, pct: pct(used, used + avail) });
    }
    mounts
}

// ---------- temperatures ----------

#[derive(Debug, Clone, Default)]
pub struct Sensor {
    pub chip: String,
    pub label: String,
    pub c: f64,
}

pub fn parse_temps(hwmon: &str, zone: &str) -> (Option<f64>, Vec<Sensor>) {
    let mut sensors = Vec::new();
    for line in hwmon.lines() {
        let p: Vec<&str> = line.split('|').collect();
        if p.len() < 3 || p[0].is_empty() || p[2].trim().is_empty() {
            continue;
        }
        let c = num(p[2]) / 1000.0;
        if c <= 0.0 || c > 150.0 {
            continue;
        }
        sensors.push(Sensor { chip: p[0].trim().into(), label: p[1].trim().into(), c: round1(c) });
    }
    if sensors.is_empty() {
        for line in zone.lines() {
            let p: Vec<&str> = line.split('|').collect();
            if p.len() < 2 || p[0].is_empty() || p[1].trim().is_empty() {
                continue;
            }
            let c = num(p[1]) / 1000.0;
            if c > 0.0 && c <= 150.0 {
                sensors.push(Sensor { chip: p[0].trim().into(), label: String::new(), c: round1(c) });
            }
        }
    }
    let cpu_chip = |c: &str| ["coretemp", "k10temp", "zenpower", "cpu_thermal", "cpu-thermal", "soc_thermal", "x86_pkg_temp", "acpitz"].contains(&c);
    let cpu_sensors: Vec<&Sensor> = sensors.iter().filter(|s| cpu_chip(&s.chip)).collect();
    let pkg = cpu_sensors.iter().find(|s| ["package id 0", "tctl", "tdie"].contains(&s.label.to_lowercase().as_str()));
    let cpu = pkg.map(|s| s.c).or_else(|| cpu_sensors.iter().map(|s| s.c).fold(None, |m: Option<f64>, v| Some(m.map_or(v, |m| m.max(v)))));
    sensors.truncate(40);
    (cpu, sensors)
}

// ---------- GPU, Docker ----------

#[derive(Debug, Clone, Default)]
pub struct Gpu {
    pub index: u32,
    pub name: String,
    pub util: Option<f64>,
    pub mem_used: Option<f64>,
    pub mem_total: Option<f64>,
    pub mem_pct: Option<f64>,
    pub temp: Option<f64>,
    pub power: Option<f64>,
    pub power_limit: Option<f64>,
}

pub fn parse_nvidia(text: &str) -> Vec<Gpu> {
    let mut out = Vec::new();
    for line in text.lines() {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        if f.len() < 6 || f[0].is_empty() || !f[0].bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let n = |i: usize| f.get(i).and_then(|v| v.parse::<f64>().ok());
        let mu = n(3);
        let mt = n(4);
        out.push(Gpu {
            index: f[0].parse().unwrap_or(0),
            name: f[1].to_string(),
            util: n(2),
            mem_used: mu.map(|v| v * 1_048_576.0),
            mem_total: mt.map(|v| v * 1_048_576.0),
            mem_pct: match (mu, mt) {
                (Some(u), Some(t)) if t > 0.0 => Some(pct(u, t)),
                _ => None,
            },
            temp: n(5),
            power: n(6),
            power_limit: n(7),
        });
    }
    out
}

pub fn parse_size(text: &str) -> f64 {
    let t = text.trim();
    let split = t.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(t.len());
    let (n, unit) = t.split_at(split);
    let Ok(v) = n.parse::<f64>() else { return 0.0 };
    let mult = match unit.trim().to_lowercase().as_str() {
        "" | "b" => 1.0,
        "kb" => 1e3,
        "mb" => 1e6,
        "gb" => 1e9,
        "tb" => 1e12,
        "kib" => 1024.0,
        "mib" => 1_048_576.0,
        "gib" => 1_073_741_824.0,
        "tib" => 1_099_511_627_776.0,
        _ => 1.0,
    };
    (v * mult).round()
}

#[derive(Debug, Clone, Default)]
pub struct Container {
    pub name: String,
    pub cpu: f64,
    pub mem_pct: f64,
    pub mem_used: f64,
    pub mem_limit: f64,
    pub net_rx: f64,
    pub net_tx: f64,
    pub block_read: f64,
    pub block_write: f64,
    pub pids: f64,
}

/// `docker stats --format '{{json .}}'`: one JSON object per line. Anything else is the reason it did not work.
pub fn parse_docker_stats(text: &str) -> (Vec<Container>, String) {
    let mut cs = Vec::new();
    let mut other = Vec::new();
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let Ok(d) = serde_json::from_str::<serde_json::Value>(line) else {
            other.push(line.trim().to_string());
            continue;
        };
        let s = |k: &str| d[k].as_str().map(String::from).unwrap_or_else(|| d[k].to_string().trim_matches('"').to_string());
        let pair = |k: &str| {
            let v = s(k);
            let mut it = v.split('/');
            (parse_size(it.next().unwrap_or("")), parse_size(it.next().unwrap_or("")))
        };
        let (mu, ml) = pair("MemUsage");
        let (nr, nt) = pair("NetIO");
        let (br, bw) = pair("BlockIO");
        cs.push(Container {
            name: s("Name"),
            cpu: num(&s("CPUPerc").replace('%', "")),
            mem_pct: num(&s("MemPerc").replace('%', "")),
            mem_used: mu,
            mem_limit: ml,
            net_rx: nr,
            net_tx: nt,
            block_read: br,
            block_write: bw,
            pids: num(&s("PIDs")),
        });
    }
    let error = if cs.is_empty() { other.join(" ").chars().take(300).collect() } else { String::new() };
    cs.sort_by(|a, b| b.cpu.partial_cmp(&a.cpu).unwrap_or(std::cmp::Ordering::Equal));
    (cs, error)
}

// ---------- processes ----------

#[derive(Debug, Clone, Default)]
pub struct ProcStat {
    pub pid: i64,
    pub comm: String,
    pub state: String,
    pub ppid: i64,
    pub ticks: f64,
    pub nice: i64,
    pub threads: i64,
    pub rss: f64,
}

/// /proc/<pid>/stat. The command name is in parentheses and may itself hold spaces and parentheses.
pub fn parse_proc_stat(text: &str) -> Vec<ProcStat> {
    let mut out = Vec::new();
    for line in text.lines() {
        let (Some(open), Some(close)) = (line.find('('), line.rfind(')')) else { continue };
        if close < open {
            continue;
        }
        let Ok(pid) = line[..open].trim().parse::<i64>() else { continue };
        let rest = line.get(close + 2..).unwrap_or("");
        let f: Vec<&str> = rest.split(' ').collect();
        let g = |i: usize| f.get(i).copied().unwrap_or("0");
        out.push(ProcStat {
            pid,
            comm: line[open + 1..close].to_string(),
            state: f.first().copied().unwrap_or("").to_string(),
            ppid: num(g(1)) as i64,
            ticks: num(g(11)) + num(g(12)),
            nice: num(g(16)) as i64,
            threads: num(g(17)) as i64,
            rss: num(g(21)),
        });
    }
    out
}

pub fn parse_ps(text: &str) -> HashMap<i64, (String, String)> {
    let mut out = HashMap::new();
    for line in text.lines() {
        let t = line.trim_start();
        let end = t.find(char::is_whitespace).unwrap_or(t.len());
        let Ok(pid) = t[..end].parse::<i64>() else { continue };
        let r = t[end..].trim_start();
        let uend = r.find(char::is_whitespace).unwrap_or(r.len());
        if uend == 0 {
            continue;
        }
        out.insert(pid, (r[..uend].to_string(), r[uend..].trim().to_string()));
    }
    out
}

#[derive(Debug, Clone, Default)]
pub struct Process {
    pub pid: i64,
    pub ppid: i64,
    pub name: String,
    pub user: String,
    pub cmd: String,
    pub state: String,
    pub nice: i64,
    pub threads: i64,
    pub cpu: f64,
    pub rss: f64,
    pub mem: f64,
}

/// CPU % like top (100 = one core busy) from the ticks used since the last look; memory as RSS and % of RAM.
pub fn process_list(prev: Option<&HashMap<i64, f64>>, procs: &[ProcStat], ps: &HashMap<i64, (String, String)>, dt: f64, clk_tck: f64, page_size: f64, mem_total: f64) -> Vec<Process> {
    procs
        .iter()
        .map(|p| {
            let used = match prev.and_then(|m| m.get(&p.pid)) {
                Some(b) if dt > 0.0 => (p.ticks - b).max(0.0),
                _ => 0.0,
            };
            let rss = p.rss * page_size;
            let info = ps.get(&p.pid);
            Process {
                pid: p.pid,
                ppid: p.ppid,
                name: p.comm.clone(),
                user: info.map(|i| i.0.clone()).unwrap_or_default(),
                cmd: info.map(|i| i.1.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| format!("[{}]", p.comm)),
                state: p.state.clone(),
                nice: p.nice,
                threads: p.threads,
                cpu: if dt > 0.0 { round1(used / clk_tck.max(1.0) / dt * 100.0) } else { 0.0 },
                rss,
                mem: if mem_total > 0.0 { round1(rss / mem_total * 100.0) } else { 0.0 },
            }
        })
        .collect()
}

pub fn ticks_of(procs: &[ProcStat]) -> HashMap<i64, f64> {
    procs.iter().map(|p| (p.pid, p.ticks)).collect()
}

// ---------- one fast look, as a sample ----------

#[derive(Debug, Clone, Default)]
pub struct Keep {
    pub at: i64,
    pub cpu: CpuRaw,
    pub net: Vec<(String, f64, f64)>,
    pub disk: Vec<(String, f64, f64)>,
}

#[derive(Debug, Clone, Default)]
pub struct Sample {
    pub at: i64,
    /// rates need two looks: the first one has none
    pub first: bool,
    pub uptime: f64,
    pub load: [f64; 3],
    pub tasks: (f64, f64),
    pub cpu_total: f64,
    pub cores: Vec<f64>,
    pub cpu_temp: Option<f64>,
    pub temps: Vec<Sensor>,
    pub mem: Mem,
    pub swap: Swap,
    pub net: Net,
    pub disk: Disk,
    pub gpus: Vec<Gpu>,
}

impl Sample {
    pub fn fullest_disk(&self) -> Option<f64> {
        self.disk.mounts.iter().map(|m| m.pct).fold(None, |a: Option<f64>, v| Some(a.map_or(v, |a| a.max(v))))
    }
    pub fn gpu_max(&self) -> Option<f64> {
        let v: Vec<f64> = self.gpus.iter().filter_map(|g| g.util).collect();
        (!v.is_empty()).then(|| v.iter().cloned().fold(0.0, f64::max))
    }
}

pub fn build_sample(sec: &HashMap<String, String>, prev: Option<&Keep>, now: i64) -> (Sample, Keep) {
    let g = |k: &str| sec.get(k).map(String::as_str).unwrap_or("");
    let cpu_raw = parse_cpu(g("STAT"));
    let net = parse_net_dev(g("NET"));
    let disk = parse_diskstats(g("DISK"));
    let dt = prev.map(|p| (now - p.at) as f64 / 1000.0).unwrap_or(0.0);
    let (mem, swap) = parse_meminfo(g("MEM"));
    let (load, tasks) = parse_load(g("LOAD"));
    let mounts = parse_df(g("DF"));
    let (cpu_temp, temps) = parse_temps(g("HWMON"), g("ZONE"));
    let gpus = sec.get("GPU").map(|t| parse_nvidia(t)).unwrap_or_default();
    let cpu_total = busy(prev.and_then(|p| p.cpu.total), cpu_raw.total);
    let cores: Vec<f64> = cpu_raw.cores.iter().enumerate().map(|(i, c)| busy(prev.and_then(|p| p.cpu.cores.get(i).copied()), Some(*c))).collect();
    let prev_net: HashMap<&str, (f64, f64)> = prev.map(|p| p.net.iter().map(|(n, r, t)| (n.as_str(), (*r, *t))).collect()).unwrap_or_default();
    let ifaces: Vec<Iface> = net
        .iter()
        .filter(|(n, _, _)| n != "lo")
        .map(|(n, r, t)| {
            let p = prev_net.get(n.as_str());
            Iface { name: n.clone(), rx: rate(p.map(|x| x.0), *r, dt).round(), tx: rate(p.map(|x| x.1), *t, dt).round(), rx_total: *r, tx_total: *t, virtual_: virtual_iface(n) }
        })
        .collect();
    let net_rates = Net { rx: ifaces.iter().filter(|i| !i.virtual_).map(|i| i.rx).sum(), tx: ifaces.iter().filter(|i| !i.virtual_).map(|i| i.tx).sum(), ifaces };
    let prev_disk: HashMap<&str, (f64, f64)> = prev.map(|p| p.disk.iter().map(|(n, r, w)| (n.as_str(), (*r, *w))).collect()).unwrap_or_default();
    let devices: Vec<Device> = disk
        .iter()
        .map(|(n, r, w)| {
            let p = prev_disk.get(n.as_str());
            Device { name: n.clone(), read: rate(p.map(|x| x.0), *r, dt).round(), write: rate(p.map(|x| x.1), *w, dt).round() }
        })
        .collect();
    let sample = Sample {
        at: now,
        first: prev.is_none(),
        uptime: parse_uptime(g("UP")),
        load,
        tasks,
        cpu_total,
        cores,
        cpu_temp,
        temps,
        mem,
        swap,
        net: net_rates,
        disk: Disk { read: devices.iter().map(|d| d.read).sum(), write: devices.iter().map(|d| d.write).sum(), devices, mounts },
        gpus,
    };
    (sample, Keep { at: now, cpu: cpu_raw, net, disk })
}

// ---------- history rows ----------

/// The numbers kept as history (and checked by alerts), one row per sample: the columns of monitor.db.
pub const HISTORY_FIELDS: [&str; 11] = ["cpu", "mem", "swap", "load", "rx", "tx", "dr", "dw", "disk", "temp", "gpu"];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Row {
    pub at: i64,
    pub v: [Option<f64>; 11],
}

impl Row {
    pub fn get(&self, field: &str) -> Option<f64> {
        HISTORY_FIELDS.iter().position(|f| *f == field).and_then(|i| self.v[i])
    }
}

pub fn history_row(s: &Sample) -> Row {
    Row {
        at: s.at,
        v: [Some(s.cpu_total), Some(s.mem.pct), Some(s.swap.pct), Some(s.load[0]), Some(s.net.rx), Some(s.net.tx), Some(s.disk.read), Some(s.disk.write), s.fullest_disk(), s.cpu_temp, s.gpu_max()],
    }
}

/// Rows averaged into buckets of `bucket_ms` (aligned to multiples of it). A missing value doesn't count.
pub fn downsample(rows: &[Row], bucket_ms: i64) -> Vec<Row> {
    let mut buckets: std::collections::BTreeMap<i64, ([f64; 11], [u32; 11])> = std::collections::BTreeMap::new();
    for r in rows {
        let key = r.at.div_euclid(bucket_ms) * bucket_ms;
        let b = buckets.entry(key).or_insert(([0.0; 11], [0; 11]));
        for (i, v) in r.v.iter().enumerate() {
            if let Some(v) = v.filter(|v| v.is_finite()) {
                b.0[i] += v;
                b.1[i] += 1;
            }
        }
    }
    buckets
        .into_iter()
        .map(|(at, (sums, counts))| {
            let mut v = [None; 11];
            for i in 0..11 {
                if counts[i] > 0 {
                    v[i] = Some((sums[i] / counts[i] as f64 * 100.0).round() / 100.0);
                }
            }
            Row { at, v }
        })
        .collect()
}

// ---------- alerts ----------

pub const ALERT_METRICS: &[(&str, &str, &str)] = &[
    ("cpu", "CPU", "%"),
    ("mem", "Memory", "%"),
    ("swap", "Swap", "%"),
    ("disk", "Disk (fullest mount)", "%"),
    ("load", "Load (1 min)", ""),
    ("temp", "CPU temperature", "°C"),
    ("gpu", "GPU", "%"),
    ("offline", "Unreachable", ""),
];

pub fn metric(key: &str) -> (&'static str, &'static str) {
    ALERT_METRICS.iter().find(|m| m.0 == key).map(|m| (m.1, m.2)).unwrap_or(("?", ""))
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RuleState {
    pub since: Option<i64>,
    pub firing: bool,
}

/// One rule against one value. Returns the new state and, when it changed, "fire" or "resolve".
pub fn check_rule(metric: &str, threshold: f64, for_minutes: f64, value: Option<f64>, offline: bool, prev: Option<RuleState>, now: i64) -> (RuleState, Option<&'static str>) {
    let breached = if metric == "offline" { offline } else { value.is_some_and(|v| v > threshold) };
    let s = prev.unwrap_or_default();
    if !breached {
        return (RuleState::default(), if s.firing { Some("resolve") } else { None });
    }
    let since = s.since.unwrap_or(now);
    if !s.firing && (now - since) as f64 >= for_minutes * 60_000.0 {
        return (RuleState { since: Some(since), firing: true }, Some("fire"));
    }
    (RuleState { since: Some(since), firing: s.firing }, None)
}

#[cfg(test)]
mod tests {

    /// What is read here without a process gives the parsers the same as the scripts do (on this machine).
    #[test]
    fn local_reads_match_the_scripts() {
        let sh = |script: &str| String::from_utf8_lossy(&crate::os::process::Command::new("sh").arg("-c").arg(script).output().unwrap().stdout).into_owned();
        // the fast look: the same sections, the same mounts, the same sensors
        let ours = super::split_sections(&super::local_fast(false));
        let theirs = super::split_sections(&sh(&super::fast_script(false)));
        for k in ["STAT", "MEM", "LOAD", "UP", "NET", "DISK", "DF", "HWMON", "ZONE"] {
            assert!(ours.contains_key(k), "no section {k}");
        }
        let mounts = |sec: &std::collections::HashMap<String, String>| -> Vec<(String, String, f64)> { super::parse_df(&sec["DF"]).into_iter().map(|m| (m.fs, m.mount, m.size)).collect() };
        assert_eq!(mounts(&ours), mounts(&theirs));
        let sensors = |sec: &std::collections::HashMap<String, String>| super::parse_temps(&sec["HWMON"], &sec["ZONE"]).1.len();
        assert_eq!(sensors(&ours), sensors(&theirs));
        assert_eq!(super::parse_meminfo(&ours["MEM"]).0.total, super::parse_meminfo(&theirs["MEM"]).0.total);
        // the processes: this test's own process, with its user and its command line, as ps prints it
        let ours = super::split_sections(&super::local_procs());
        let theirs = super::split_sections(&sh(super::PROC_SCRIPT));
        let me = std::process::id() as i64;
        let (a, b) = (super::parse_ps(&ours["PS"]), super::parse_ps(&theirs["PS"]));
        assert_eq!(a.get(&me).map(|p| &p.0), b.get(&me).map(|p| &p.0), "the user");
        assert_eq!(a.get(&me).map(|p| p.1.chars().take(200).collect::<String>()), b.get(&me).map(|p| p.1.chars().take(200).collect::<String>()), "the command");
        assert_eq!(a.get(&1).map(|p| &p.0), b.get(&1).map(|p| &p.0));
        assert!(super::parse_proc_stat(&ours["PSTAT"]).iter().any(|p| p.pid == me));
        // nearly the same set of processes (some start and end between the two looks)
        let common = a.keys().filter(|k| b.contains_key(k)).count();
        assert!(common * 10 >= b.len() * 9, "{common} of {}", b.len());
    }

    use super::*;

    fn read(path: &str) -> String {
        crate::os::fs::read_to_string(path).unwrap_or_default()
    }

    #[test]
    fn this_machine() {
        // /proc of the machine the tests run on
        let mut sec = HashMap::new();
        for (k, p) in [("STAT", "/proc/stat"), ("MEM", "/proc/meminfo"), ("LOAD", "/proc/loadavg"), ("UP", "/proc/uptime"), ("NET", "/proc/net/dev"), ("DISK", "/proc/diskstats")] {
            sec.insert(k.to_string(), read(p));
        }
        let (s1, keep) = build_sample(&sec, None, 1000);
        assert!(s1.first);
        assert!(s1.mem.total > 0.0 && s1.mem.pct > 0.0 && s1.mem.pct <= 100.0);
        assert!(!s1.cores.is_empty());
        assert!(s1.uptime > 0.0);
        let mut sec2 = sec.clone();
        sec2.insert("STAT".into(), read("/proc/stat"));
        let (s2, _) = build_sample(&sec2, Some(&keep), 2000);
        assert!(!s2.first && (0.0..=100.0).contains(&s2.cpu_total));
        let procs = parse_proc_stat(&read("/proc/self/stat"));
        assert_eq!(procs.len(), 1);
        assert_eq!(procs[0].pid as u32, std::process::id());
    }

    #[test]
    fn parsers() {
        let cpu = parse_cpu("cpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0\nintr 1 2\n");
        assert_eq!(cpu.total, Some((800.0, 1000.0)));
        assert_eq!(cpu.cores.len(), 2);
        let cpu2 = parse_cpu("cpu  200 0 200 1400 0 0 0 0\ncpu0 100 0 100 700 0 0 0 0\ncpu1 100 0 100 700 0 0 0 0\n");
        assert_eq!(busy(cpu.total, cpu2.total), 25.0);
        let (mem, swap) = parse_meminfo("MemTotal:       1000 kB\nMemFree:  100 kB\nMemAvailable:   400 kB\nCached: 200 kB\nSwapTotal: 0 kB\nSwapFree: 0 kB\n");
        assert_eq!(mem.pct, 60.0);
        assert_eq!(swap.total, 0.0);
        let net = parse_net_dev("Inter-|   Receive\n face |bytes\n    lo: 10 0 0 0 0 0 0 0 10 0 0 0 0 0 0 0\n  eth0: 1000 5 0 0 0 0 0 0 2000 4 0 0 0 0 0 0\n");
        assert_eq!(net.len(), 2);
        assert_eq!(net[1], ("eth0".into(), 1000.0, 2000.0));
        let df = parse_df("Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 1000 500 500 50% /\ntmpfs 100 0 100 0% /run\n/dev/sdb1 2000 1500 500 75% /mnt/data disk\n");
        assert_eq!(df.len(), 2);
        assert_eq!(df[1].mount, "/mnt/data disk");
        assert_eq!(df[1].pct, 75.0);
        let (t, sensors) = parse_temps("coretemp|Package id 0|54000\ncoretemp|Core 0|50000\nnvme|Composite|40000\n", "");
        assert_eq!(t, Some(54.0));
        assert_eq!(sensors.len(), 3);
        let p = parse_proc_stat("1 (systemd) S 0 1 1 0 -1 4194560 1 1 0 0 10 20 0 0 20 0 1 0 5 100 300 18446744073709551615\n42 (a (b) c) R 1 42 42 0 -1 0 0 0 0 0 5 5 0 0 20 5 3 0 9 200 50 0\n");
        assert_eq!(p.len(), 2);
        assert_eq!(p[1].comm, "a (b) c");
        assert_eq!(p[1].ticks, 10.0);
        assert_eq!(p[1].nice, 5);
        assert_eq!(p[1].threads, 3);
        let ps = parse_ps("    1 root     /sbin/init splash\n   42 me       \n");
        assert_eq!(ps[&1], ("root".into(), "/sbin/init splash".into()));
        let list = process_list(None, &p, &ps, 0.0, 100.0, 4096.0, 1e9);
        assert_eq!(list[1].cmd, "[a (b) c]");
        let (cs, err) = parse_docker_stats("{\"ID\":\"abc\",\"Name\":\"web\",\"CPUPerc\":\"1.5%\",\"MemPerc\":\"2%\",\"MemUsage\":\"10MiB / 1GiB\",\"NetIO\":\"1kB / 2kB\",\"BlockIO\":\"0B / 0B\",\"PIDs\":\"3\"}\n");
        assert_eq!(cs.len(), 1);
        assert_eq!(cs[0].mem_used, 10.0 * 1_048_576.0);
        assert!(err.is_empty());
        let (_, err) = parse_docker_stats("permission denied while trying to connect\n");
        assert!(err.contains("permission denied"));
        let gpus = parse_nvidia("0, NVIDIA GeForce RTX 3080, 12, 1000, 10000, 45, 30.5, 320.0\n");
        assert_eq!(gpus[0].util, Some(12.0));
        assert_eq!(gpus[0].mem_pct, Some(10.0));
        let probe = parse_probe("clk=100\npage=4096\ncores=8\nkernel=6.1\narch=x86_64\nmodel= AMD Ryzen\ndocker=1\n");
        assert_eq!(probe.cores, 8);
        assert!(probe.docker && !probe.gpu);
        let s = split_sections("junk\n@@A@@\n1\n2\n@@B@@\n3");
        assert_eq!(s["A"], "1\n2");
        assert_eq!(s["B"], "3");
    }

    #[test]
    fn rows_and_alerts() {
        let a = Row { at: 1000, v: [Some(10.0), None, None, None, None, None, None, None, None, None, None] };
        let b = Row { at: 5000, v: [Some(20.0), Some(1.0), None, None, None, None, None, None, None, None, None] };
        let d = downsample(&[a, b], 10_000);
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].get("cpu"), Some(15.0));
        assert_eq!(d[0].get("mem"), Some(1.0));
        let (s, c) = check_rule("cpu", 90.0, 5.0, Some(95.0), false, None, 0);
        assert!(c.is_none() && s.since == Some(0));
        let (s, c) = check_rule("cpu", 90.0, 5.0, Some(95.0), false, Some(s), 5 * 60_000);
        assert_eq!(c, Some("fire"));
        let (_, c) = check_rule("cpu", 90.0, 5.0, Some(10.0), false, Some(s), 6 * 60_000);
        assert_eq!(c, Some("resolve"));
        let (_, c) = check_rule("offline", 0.0, 0.0, None, true, None, 0);
        assert_eq!(c, Some("fire"));
    }
}
