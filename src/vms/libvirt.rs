//! libvirt through `virsh` on a host (this machine or a server over SSH): the domains, their actions, snapshots,
//! VNC display and live stats. Every command names the system connection (`URI`), the one virt-manager uses.
//! Callers check that virsh is installed first (`Caps::has("virsh")`) and show `install_hint()` when it is not.
#![allow(dead_code)]
use super::host::Host;
use super::{sh_join, sh_quote};
use std::collections::HashMap;

pub const URI: &str = "qemu:///system";

pub fn install_hint() -> &'static str {
    "sudo pacman -S libvirt (then: sudo systemctl enable --now libvirtd, and add yourself to the libvirt group)"
}

#[derive(Clone, Debug, PartialEq)]
pub struct Domain {
    pub name: String,
    pub uuid: String,
    /// running | paused | shut off | in shutdown | crashed | pmsuspended ...
    pub state: String,
    pub running: bool,
    pub paused: bool,
    pub vcpus: u32,
    pub memory_mib: u64,
    pub autostart: bool,
    pub persistent: bool,
    /// the OS type of the domain (hvm)
    pub os: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub name: String,
    pub created: String,
    pub state: String,
    pub current: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DomStats {
    pub cpu_time_ns: u64,
    pub rss_kib: u64,
    pub mem_kib: u64,
    pub rd_bytes: u64,
    pub wr_bytes: u64,
    pub rx_bytes: u64,
    pub tx_bytes: u64,
    pub vcpus: u32,
}

/// `virsh -c URI ARGS...` as words.
fn virsh(args: &[&str]) -> Vec<String> {
    let mut v = vec!["virsh".to_string(), "-c".into(), URI.into()];
    v.extend(args.iter().map(|s| s.to_string()));
    v
}

/// The same as a shell command line.
fn virsh_sh(args: &[&str]) -> String {
    sh_join(&virsh(args))
}

fn run(host: &Host, args: &[&str]) -> Result<String, String> {
    let o = host.run(&virsh(args))?;
    if o.ok() {
        Ok(o.stdout)
    } else {
        Err(o.error())
    }
}

/// A domain from the text of `virsh dominfo`.
pub fn parse_dominfo(text: &str) -> Domain {
    let mut d = Domain { name: String::new(), uuid: String::new(), state: String::new(), running: false, paused: false, vcpus: 0, memory_mib: 0, autostart: false, persistent: false, os: String::new() };
    let mut max_kib = 0u64;
    let mut used_kib = 0u64;
    for line in text.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim();
        match k.trim() {
            "Name" => d.name = v.to_string(),
            "UUID" => d.uuid = v.to_string(),
            "OS Type" => d.os = v.to_string(),
            "State" => d.state = v.to_string(),
            "CPU(s)" => d.vcpus = v.parse().unwrap_or(0),
            "Max memory" => max_kib = kib(v),
            "Used memory" => used_kib = kib(v),
            "Persistent" => d.persistent = v == "yes",
            "Autostart" => d.autostart = v == "enable" || v == "yes",
            _ => {}
        }
    }
    d.memory_mib = if max_kib > 0 { max_kib } else { used_kib } / 1024;
    d.running = matches!(d.state.as_str(), "running" | "idle" | "in shutdown" | "blocked");
    d.paused = d.state == "paused" || d.state == "pmsuspended";
    d
}

/// "8388608 KiB" → KiB.
fn kib(v: &str) -> u64 {
    let mut it = v.split_whitespace();
    let n: u64 = it.next().and_then(|n| n.parse().ok()).unwrap_or(0);
    match it.next().unwrap_or("KiB") {
        "B" | "bytes" => n / 1024,
        "MiB" => n * 1024,
        "GiB" => n * 1024 * 1024,
        _ => n,
    }
}

const MARK: &str = "@@NEXIMUS-DOMAIN ";

/// Every domain of the system connection, in one round trip.
pub fn list(host: &Host) -> Result<Vec<Domain>, String> {
    let script = format!(
        "names=$({list}) || exit $?\nprintf '%s\\n' \"$names\" | while IFS= read -r n; do [ -n \"$n\" ] || continue; printf '{MARK}%s\\n' \"$n\"; {info} \"$n\" 2>&1; done",
        list = virsh_sh(&["list", "--all", "--name"]),
        info = virsh_sh(&["dominfo"]),
    );
    let o = host.sh(&script)?;
    if !o.ok() {
        return Err(o.error());
    }
    Ok(parse_list(&o.stdout))
}

pub fn parse_list(text: &str) -> Vec<Domain> {
    let mut out = Vec::new();
    for block in text.split(MARK).skip(1) {
        let (name, rest) = block.split_once('\n').unwrap_or((block, ""));
        let mut d = parse_dominfo(rest);
        if d.name.is_empty() {
            d.name = name.trim().to_string();
        }
        if d.state.is_empty() {
            d.state = "unknown".into();
        }
        out.push(d);
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// start | shutdown | destroy | suspend | resume | reboot | reset | undefine | undefine-storage | autostart-on |
/// autostart-off.
pub fn action(host: &Host, name: &str, act: &str) -> Result<(), String> {
    match act {
        "start" | "shutdown" | "destroy" | "suspend" | "resume" | "reboot" | "reset" => run(host, &[act, name]).map(|_| ()),
        "undefine" => match run(host, &["undefine", "--nvram", name]) {
            Ok(_) => Ok(()),
            // a BIOS domain, or an old libvirt: without --nvram
            Err(first) => run(host, &["undefine", name]).map(|_| ()).map_err(|e| if e.contains("nvram") { first } else { e }),
        },
        "undefine-storage" => run(host, &["undefine", "--nvram", "--remove-all-storage", name]).map(|_| ()),
        "autostart-on" => run(host, &["autostart", name]).map(|_| ()),
        "autostart-off" => run(host, &["autostart", "--disable", name]).map(|_| ()),
        other => Err(format!("Unknown libvirt action {other}")),
    }
}

/// The snapshots of a domain, the current one marked.
pub fn snapshots(host: &Host, name: &str) -> Result<Vec<Snapshot>, String> {
    let script = format!("{} || exit $?\necho @@CURRENT\n{} 2>/dev/null; true", virsh_sh(&["snapshot-list", name]), virsh_sh(&["snapshot-current", "--name", name]));
    let o = host.sh(&script)?;
    if !o.ok() {
        return Err(o.error());
    }
    let (table, current) = o.stdout.split_once("@@CURRENT").unwrap_or((&o.stdout, ""));
    let mut list = parse_snapshot_list(table);
    let current = current.trim();
    for s in &mut list {
        s.current = !current.is_empty() && s.name == current;
    }
    Ok(list)
}

/// The table of `virsh snapshot-list`.
pub fn parse_snapshot_list(text: &str) -> Vec<Snapshot> {
    let re = regex::Regex::new(r"^\s*(.+?)\s+(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d(?: [+-]\d{4})?)\s+(\S+)\s*$").unwrap();
    text.lines()
        .filter_map(|l| {
            let c = re.captures(l)?;
            Some(Snapshot { name: c[1].to_string(), created: c[2].to_string(), state: c[3].to_string(), current: false })
        })
        .collect()
}

/// create | revert | delete a snapshot.
pub fn snapshot(host: &Host, name: &str, op: &str, snap: &str) -> Result<(), String> {
    if snap.trim().is_empty() {
        return Err("A snapshot needs a name.".into());
    }
    let args: Vec<&str> = match op {
        "create" => vec!["snapshot-create-as", name, snap],
        "revert" => vec!["snapshot-revert", name, snap],
        "delete" => vec!["snapshot-delete", name, snap],
        other => return Err(format!("Unknown snapshot operation {other}")),
    };
    run(host, &args).map(|_| ())
}

/// The VNC server of a running domain: (address seen from its host, TCP port).
pub fn display(host: &Host, name: &str) -> Result<(String, u16), String> {
    let script = format!(
        "{} 2>/dev/null; echo @@; {} 2>/dev/null; echo @@; {} 2>&1; echo @@; {} 2>/dev/null",
        virsh_sh(&["domdisplay", "--type", "vnc", name]),
        virsh_sh(&["vncdisplay", name]),
        virsh_sh(&["domdisplay", name]),
        virsh_sh(&["domstate", name]),
    );
    let o = host.sh(&script)?;
    let parts: Vec<&str> = o.stdout.split("@@").collect();
    for p in parts.iter().take(2) {
        if let Some(v) = parse_display(p) {
            return Ok(v);
        }
    }
    let state = parts.get(3).map(|s| s.trim()).unwrap_or("");
    if !state.is_empty() && state != "running" && state != "paused" {
        return Err(format!("The VM is {state}: start it to see its screen."));
    }
    let any = parts.get(2).map(|s| s.trim()).unwrap_or("");
    if any.starts_with("spice://") {
        return Err("This VM has a SPICE display only: add a VNC graphics device in virt-manager, or use virt-viewer.".into());
    }
    Err(if any.is_empty() || any.contains("error") { "This VM has no VNC display.".to_string() } else { format!("No VNC display: {any}") })
}

/// "vnc://127.0.0.1:0", ":3", "127.0.0.1:1", "[::1]:1": (address, port). The number is a display (port 5900 + N);
/// a number of 5900 or more is taken as a port. An address that listens everywhere is reached as 127.0.0.1.
pub fn parse_display(text: &str) -> Option<(String, u16)> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let rest = match line.split_once("://") {
        Some((scheme, r)) => {
            if scheme != "vnc" {
                return None;
            }
            r
        }
        None => line,
    };
    let rest = rest.split(['/', '?']).next().unwrap_or("");
    let (addr, num) = rest.rsplit_once(':')?;
    let n: u32 = num.trim().parse().ok()?;
    let port = if n >= 5900 { n } else { 5900 + n };
    let port = u16::try_from(port).ok()?;
    let addr = addr.trim().trim_start_matches('[').trim_end_matches(']');
    let addr = if addr.is_empty() || addr == "0.0.0.0" || addr == "::" { "127.0.0.1" } else { addr };
    Some((addr.to_string(), port))
}

/// The live stats of every running domain, in one command.
pub fn stats(host: &Host) -> HashMap<String, DomStats> {
    let args = ["domstats", "--raw", "--cpu-total", "--balloon", "--block", "--interface", "--vcpu", "--state"];
    match host.sh(&format!("{} 2>/dev/null", virsh_sh(&args))) {
        Ok(o) => parse_domstats(&o.stdout),
        Err(_) => HashMap::new(),
    }
}

/// The text of `virsh domstats --raw`: block and interface counters summed over the devices.
pub fn parse_domstats(text: &str) -> HashMap<String, DomStats> {
    let mut out = HashMap::new();
    let mut cur: Option<(String, DomStats)> = None;
    for line in text.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("Domain:") {
            if let Some((n, s)) = cur.take() {
                out.insert(n, s);
            }
            let name = rest.trim().trim_matches('\'').trim_matches('"').to_string();
            cur = Some((name, DomStats::default()));
            continue;
        }
        let Some((_, s)) = cur.as_mut() else { continue };
        let Some((k, v)) = l.split_once('=') else { continue };
        let n: u64 = v.trim().parse().unwrap_or(0);
        let parts: Vec<&str> = k.split('.').collect();
        match parts.as_slice() {
            ["cpu", "time"] => s.cpu_time_ns = n,
            ["balloon", "rss"] => s.rss_kib = n,
            ["balloon", "current"] => s.mem_kib = n,
            ["vcpu", "current"] => s.vcpus = n as u32,
            ["block", i, "rd", "bytes"] if i.parse::<u32>().is_ok() => s.rd_bytes += n,
            ["block", i, "wr", "bytes"] if i.parse::<u32>().is_ok() => s.wr_bytes += n,
            ["net", i, "rx", "bytes"] if i.parse::<u32>().is_ok() => s.rx_bytes += n,
            ["net", i, "tx", "bytes"] if i.parse::<u32>().is_ok() => s.tx_bytes += n,
            _ => {}
        }
    }
    if let Some((n, s)) = cur {
        out.insert(n, s);
    }
    out
}

/// The command line of a domain action, as shown to the user (for a "copy command" or an error).
pub fn command_text(args: &[&str]) -> String {
    virsh(args).iter().map(|w| sh_quote(w)).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const DOMINFO: &str = "Id:             3\nName:           win11\nUUID:           5b2c7a8e-1f0e-4c43-9a1f-2f4d0a6f1b11\nOS Type:        hvm\nState:          running\nCPU(s):         4\nCPU time:       31.2s\nMax memory:     8388608 KiB\nUsed memory:    8388608 KiB\nPersistent:     yes\nAutostart:      disable\nManaged save:   no\nSecurity model: none\nSecurity DOI:   0\n";

    #[test]
    fn dominfo_and_list() {
        let d = parse_dominfo(DOMINFO);
        assert_eq!(d.name, "win11");
        assert_eq!(d.uuid, "5b2c7a8e-1f0e-4c43-9a1f-2f4d0a6f1b11");
        assert!(d.running && !d.paused && d.persistent && !d.autostart);
        assert_eq!((d.vcpus, d.memory_mib, d.os.as_str()), (4, 8192, "hvm"));
        let text = format!("{MARK}win11\n{DOMINFO}{MARK}debian vm\nId:             -\nName:           debian vm\nState:          shut off\nCPU(s):         2\nMax memory:     2097152 KiB\nPersistent:     yes\nAutostart:      enable\n");
        let l = parse_list(&text);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].name, "debian vm");
        assert_eq!(l[0].state, "shut off");
        assert!(!l[0].running && l[0].autostart);
        assert_eq!(l[0].memory_mib, 2048);
        assert!(parse_list("").is_empty());
    }

    #[test]
    fn snapshot_table() {
        let t = " Name            Creation Time               State\n---------------------------------------------------------\n clean           2024-01-10 12:00:00 +0100   shutoff\n before update   2024-02-01 08:30:12 +0100   running\n\n";
        let s = parse_snapshot_list(t);
        assert_eq!(s.len(), 2);
        assert_eq!(s[0], Snapshot { name: "clean".into(), created: "2024-01-10 12:00:00 +0100".into(), state: "shutoff".into(), current: false });
        assert_eq!(s[1].name, "before update");
        assert_eq!(s[1].state, "running");
    }

    #[test]
    fn displays() {
        assert_eq!(parse_display("vnc://127.0.0.1:0\n"), Some(("127.0.0.1".into(), 5900)));
        assert_eq!(parse_display("vnc://localhost:5901"), Some(("localhost".into(), 5901)));
        assert_eq!(parse_display(":3\n\n"), Some(("127.0.0.1".into(), 5903)));
        assert_eq!(parse_display("127.0.0.1:1"), Some(("127.0.0.1".into(), 5901)));
        assert_eq!(parse_display("[::1]:1"), Some(("::1".into(), 5901)));
        assert_eq!(parse_display("vnc://0.0.0.0:2"), Some(("127.0.0.1".into(), 5902)));
        assert_eq!(parse_display("spice://127.0.0.1:5900"), None);
        assert_eq!(parse_display(""), None);
        assert_eq!(parse_display("error: no graphics"), None);
    }

    #[test]
    fn domstats() {
        let t = "Domain: 'win11'\n  state.state=1\n  state.reason=1\n  cpu.time=123456789000\n  cpu.user=1000\n  balloon.current=8388608\n  balloon.maximum=8388608\n  balloon.rss=2097152\n  vcpu.current=4\n  vcpu.maximum=4\n  vcpu.0.state=1\n  net.count=1\n  net.0.name=vnet0\n  net.0.rx.bytes=1000\n  net.0.tx.bytes=2000\n  block.count=2\n  block.0.name=sda\n  block.0.rd.bytes=10\n  block.0.wr.bytes=20\n  block.1.name=sdb\n  block.1.rd.bytes=5\n  block.1.wr.bytes=0\n  block.1.allocation=99\n\nDomain: 'off'\n  state.state=5\n\n";
        let m = parse_domstats(t);
        assert_eq!(m.len(), 2);
        let w = &m["win11"];
        assert_eq!(w.cpu_time_ns, 123456789000);
        assert_eq!((w.rss_kib, w.mem_kib, w.vcpus), (2097152, 8388608, 4));
        assert_eq!((w.rd_bytes, w.wr_bytes, w.rx_bytes, w.tx_bytes), (15, 20, 1000, 2000));
        assert_eq!(m["off"], DomStats::default());
    }

    #[test]
    fn commands() {
        assert_eq!(command_text(&["start", "my vm"]), "virsh -c qemu:///system start 'my vm'");
    }
}
