//! The sockets that listen on this machine: /proc/net/{tcp,tcp6,udp,udp6} for the ports, /proc/<pid>/fd for the
//! processes that hold them, /proc/<pid>/{cmdline,cwd,stat,status} for what they are.
#[allow(unused_imports)]
use crate::os::NxPath;
use std::collections::HashMap;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Socket {
    /// "tcp", "tcp6", "udp" or "udp6"
    pub proto: String,
    pub addr: String,
    pub port: u16,
    pub uid: u32,
    pub inode: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct Process {
    pub pid: u32,
    pub ppid: u32,
    pub name: String,
    pub cmdline: String,
    pub cwd: String,
    pub exe: String,
    pub uid: u32,
}

/// A listening port and who holds it (None when the process belongs to another user and /proc hides it).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Listen {
    pub socket: Socket,
    pub process: Option<Process>,
}

impl Listen {
    pub fn is_tcp(&self) -> bool {
        self.socket.proto.starts_with("tcp")
    }
    /// Inside `folder` (its working directory is the folder or below it).
    pub fn in_folder(&self, folder: &str) -> bool {
        self.process.as_ref().is_some_and(|p| inside(&p.cwd, folder))
    }
}

pub fn inside(path: &str, folder: &str) -> bool {
    let folder = folder.trim_end_matches('/');
    if folder.is_empty() || path.is_empty() {
        return false;
    }
    path == folder || path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/'))
}

/// An address of /proc/net: "0100007F:1F90" (IPv4, little endian) or 32 hex digits (IPv6, four little-endian words).
pub fn parse_addr(hex: &str) -> Option<(String, u16)> {
    let (ip, port) = hex.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let ip = match ip.len() {
        8 => {
            let v = u32::from_str_radix(ip, 16).ok()?;
            std::net::Ipv4Addr::from(v.swap_bytes()).to_string()
        }
        32 => {
            let mut bytes = [0u8; 16];
            for w in 0..4 {
                let word = u32::from_str_radix(&ip[w * 8..w * 8 + 8], 16).ok()?;
                bytes[w * 4..w * 4 + 4].copy_from_slice(&word.to_le_bytes());
            }
            let v6 = std::net::Ipv6Addr::from(bytes);
            match v6.to_ipv4_mapped() {
                Some(v4) => v4.to_string(),
                None => v6.to_string(),
            }
        }
        _ => return None,
    };
    Some((ip, port))
}

/// The listening sockets of one /proc/net file: TCP in state LISTEN (0A), UDP bound and unconnected (07).
pub fn parse_net(text: &str, proto: &str) -> Vec<Socket> {
    let mut out = Vec::new();
    for line in text.lines().skip(1) {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 10 {
            continue;
        }
        let state = f[3];
        let listening = if proto.starts_with("tcp") { state == "0A" } else { state == "07" };
        if !listening {
            continue;
        }
        // UDP: only sockets with no peer (servers), not the connected ones of clients
        if !proto.starts_with("tcp") && !f[2].ends_with(":0000") {
            continue;
        }
        let Some((addr, port)) = parse_addr(f[1]) else { continue };
        if port == 0 {
            continue;
        }
        out.push(Socket { proto: proto.to_string(), addr, port, uid: f[7].parse().unwrap_or(0), inode: f[9].parse().unwrap_or(0) });
    }
    out
}

/// "socket:[12345]" → 12345
pub fn socket_inode(link: &str) -> Option<u64> {
    link.strip_prefix("socket:[")?.strip_suffix(']')?.parse().ok()
}

/// The ppid and the name of /proc/<pid>/stat ("12 (my prog) S 1 ..."; the name may hold spaces and parentheses).
pub fn parse_stat(text: &str) -> Option<(String, u32)> {
    let open = text.find('(')?;
    let close = text.rfind(')')?;
    let name = text[open + 1..close].to_string();
    let rest: Vec<&str> = text[close + 1..].split_whitespace().collect();
    Some((name, rest.get(1)?.parse().ok()?))
}

fn read_link(p: &Path) -> String {
    crate::os::fs::read_link(p).map(|l| l.to_string_lossy().into_owned()).unwrap_or_default()
}

pub fn process(pid: u32) -> Option<Process> {
    let dir = Path::new("/proc").join(pid.to_string());
    let stat = crate::os::fs::read_to_string(dir.join("stat")).ok()?;
    let (name, ppid) = parse_stat(&stat)?;
    let cmdline = crate::os::fs::read(dir.join("cmdline")).map(|b| {
        let parts: Vec<String> = b.split(|c| *c == 0).filter(|s| !s.is_empty()).map(|s| String::from_utf8_lossy(s).into_owned()).collect();
        parts.join(" ")
    }).unwrap_or_default();
    let uid = crate::os::fs::read_to_string(dir.join("status")).ok().and_then(|s| {
        s.lines().find(|l| l.starts_with("Uid:")).and_then(|l| l.split_whitespace().nth(1)).and_then(|u| u.parse().ok())
    }).unwrap_or(u32::MAX);
    Some(Process { pid, ppid, name, cmdline, cwd: read_link(&dir.join("cwd")), exe: read_link(&dir.join("exe")), uid })
}

fn pids() -> Vec<u32> {
    crate::os::fs::read_dir("/proc").map(|d| d.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect()).unwrap_or_default()
}

/// inode → pid, for the processes whose fds can be read (ours).
fn socket_owners() -> HashMap<u64, u32> {
    let mut map = HashMap::new();
    for pid in pids() {
        let Ok(rd) = crate::os::fs::read_dir(format!("/proc/{pid}/fd")) else { continue };
        for e in rd.flatten() {
            if let Some(inode) = socket_inode(&read_link(&e.path())) {
                map.entry(inode).or_insert(pid);
            }
        }
    }
    map
}

/// Every listening socket of the machine, with its process when it can be seen; one row per (proto family, port,
/// process): a server on 0.0.0.0 and :: shows once.
pub fn scan() -> Vec<Listen> {
    // (the Android app: the server's /proc, read there in one call)
    if crate::os::remote() {
        return crate::os::calls::call("ports.scan", serde_json::json!({})).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    }
    let mut sockets = Vec::new();
    for proto in ["tcp", "tcp6", "udp", "udp6"] {
        if let Ok(text) = crate::os::fs::read_to_string(format!("/proc/net/{proto}")) {
            sockets.extend(parse_net(&text, proto));
        }
    }
    let owners = socket_owners();
    let mut cache: HashMap<u32, Option<Process>> = HashMap::new();
    let mut out: Vec<Listen> = Vec::new();
    for s in sockets {
        let process = owners.get(&s.inode).and_then(|pid| cache.entry(*pid).or_insert_with(|| process(*pid)).clone());
        let family = &s.proto[..3];
        let pid = process.as_ref().map(|p| p.pid);
        if let Some(prev) = out.iter_mut().find(|l| l.socket.port == s.port && &l.socket.proto[..3] == family && l.process.as_ref().map(|p| p.pid) == pid) {
            if !prev.socket.addr.contains(&s.addr) {
                prev.socket.addr = format!("{}, {}", prev.socket.addr, s.addr);
            }
            continue;
        }
        out.push(Listen { socket: s, process });
    }
    out.sort_by(|a, b| a.socket.port.cmp(&b.socket.port).then_with(|| a.socket.proto.cmp(&b.socket.proto)));
    out
}

/// The user name of a uid (/etc/passwd).
pub fn user_name(uid: u32) -> String {
    crate::os::fs::read_to_string("/etc/passwd").ok().and_then(|t| {
        t.lines().find_map(|l| {
            let f: Vec<&str> = l.split(':').collect();
            (f.len() > 2 && f[2].parse::<u32>().ok() == Some(uid)).then(|| f[0].to_string())
        })
    }).unwrap_or_else(|| uid.to_string())
}

/// The process, its parents up to init, and its children, as indented text.
pub fn tree(pid: u32) -> String {
    let all: Vec<Process> = pids().into_iter().filter_map(process).collect();
    let by_pid: HashMap<u32, &Process> = all.iter().map(|p| (p.pid, p)).collect();
    let mut chain = Vec::new();
    let mut cur = by_pid.get(&pid).map(|p| p.ppid);
    while let Some(pp) = cur {
        if pp == 0 || chain.len() > 64 {
            break;
        }
        match by_pid.get(&pp) {
            Some(p) => {
                chain.push(*p);
                cur = Some(p.ppid);
            }
            None => break,
        }
    }
    chain.reverse();
    let line = |p: &Process| format!("{} {}  {}", p.pid, p.name, short(&p.cmdline, 160));
    let mut out = String::new();
    for (depth, p) in chain.iter().enumerate() {
        out.push_str(&format!("{}{}\n", "  ".repeat(depth), line(p)));
    }
    let depth = chain.len();
    if let Some(p) = by_pid.get(&pid) {
        out.push_str(&format!("{}▶ {}\n", "  ".repeat(depth), line(p)));
    }
    fn children(all: &[Process], pid: u32, depth: usize, out: &mut String, line: &dyn Fn(&Process) -> String) {
        for c in all.iter().filter(|c| c.ppid == pid) {
            out.push_str(&format!("{}{}\n", "  ".repeat(depth), line(c)));
            if depth < 40 {
                children(all, c.pid, depth + 1, out, line);
            }
        }
    }
    children(&all, pid, depth + 1, &mut out, &line);
    out
}

pub fn short(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(n).collect::<String>())
    }
}

pub fn alive(pid: u32) -> bool {
    Path::new(&format!("/proc/{pid}")).nx_exists() && unsafe { crate::os::kill(pid as i32, 0) } == 0
}

/// Sends a signal; Err with the reason (not ours, gone).
pub fn signal(pid: u32, sig: i32) -> Result<(), String> {
    if pid <= 1 {
        return Err("Refusing to signal this process.".into());
    }
    if unsafe { crate::os::kill(pid as i32, sig) } == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TCP: &str = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:0BB8 00000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 123456 1 0000000000000000 100 0 0 10 0
   1: 0100007F:A1B2 0100007F:0BB8 01 00000000:00000000 00:00000000 00000000  1000        0 223344 1 0000000000000000 20 4 30 10 -1
   2: 00000000:1538 00000000:0000 0A 00000000:00000000 00:00000000 00000000     0        0 9999 1 0000000000000000 100 0 0 10 0
";
    const TCP6: &str = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 00000000000000000000000001000000:1F40 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 777 1 0000000000000000 100 0 0 10 0
   1: 0000000000000000FFFF00000100007F:1435 00000000000000000000000000000000:0000 0A 00000000:00000000 00:00000000 00000000  1000        0 778 1 0000000000000000 100 0 0 10 0
";
    const UDP: &str = "   sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode ref pointer drops
  100: 00000000:14E9 00000000:0000 07 00000000:00000000 00:00000000 00000000   999        0 4242 2 0000000000000000 0
  101: 0100007F:D431 0100007F:0035 01 00000000:00000000 00:00000000 00000000  1000        0 4343 2 0000000000000000 0
";

    #[test]
    fn tcp_lines() {
        let s = parse_net(TCP, "tcp");
        assert_eq!(s.len(), 2, "the established connection is not a listener");
        assert_eq!((s[0].addr.as_str(), s[0].port, s[0].uid, s[0].inode), ("127.0.0.1", 3000, 1000, 123456));
        assert_eq!((s[1].addr.as_str(), s[1].port), ("0.0.0.0", 5432));
    }

    #[test]
    fn tcp6_lines() {
        let s = parse_net(TCP6, "tcp6");
        assert_eq!((s[0].addr.as_str(), s[0].port), ("::1", 8000));
        assert_eq!((s[1].addr.as_str(), s[1].port), ("127.0.0.1", 5173), "v4-mapped addresses read as IPv4");
    }

    #[test]
    fn udp_lines() {
        let s = parse_net(UDP, "udp");
        assert_eq!(s.len(), 1, "a connected client socket is not a server");
        assert_eq!((s[0].port, s[0].uid), (5353, 999));
    }

    #[test]
    fn stat_and_links() {
        assert_eq!(parse_stat("4321 (node (dev) x) S 77 4321 4321 0 -1"), Some(("node (dev) x".into(), 77)));
        assert_eq!(socket_inode("socket:[98765]"), Some(98765));
        assert_eq!(socket_inode("pipe:[1]"), None);
        assert!(inside("/home/a/proj/web", "/home/a/proj"));
        assert!(inside("/home/a/proj", "/home/a/proj/"));
        assert!(!inside("/home/a/project2", "/home/a/proj"));
    }

    #[test]
    fn finds_our_own_listener() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let found = scan().into_iter().find(|x| x.socket.port == port && x.is_tcp()).expect("listener listed");
        let p = found.process.expect("our own process is visible");
        assert_eq!(p.pid, std::process::id());
        assert!(!p.cwd.is_empty());
        assert!(tree(p.pid).contains('▶'));
    }
}
