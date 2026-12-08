//! The visual health report: one read-only script run over SSH in the background, its KEY=VALUE output read into a
//! report, and the report as cards (green / amber / red) or as Markdown for a note.
use super::Text;

/// The script (POSIX sh, read-only). Pending updates are counted with a time limit (they may need the network).
pub const SCRIPT: &str = r#"echo "host=$(hostname 2>/dev/null)"
. /etc/os-release 2>/dev/null && echo "os=$PRETTY_NAME"
echo "kernel=$(uname -r)"
echo "uptime=$(cut -d. -f1 /proc/uptime 2>/dev/null)"
echo "cores=$(nproc 2>/dev/null || grep -c ^processor /proc/cpuinfo)"
echo "load=$(cut -d' ' -f1-3 /proc/loadavg 2>/dev/null)"
awk '/^(MemTotal|MemAvailable|SwapTotal|SwapFree):/ {gsub(":","",$1); print "mem_" $1 "=" $2}' /proc/meminfo 2>/dev/null
df -P -k -x tmpfs -x devtmpfs -x squashfs -x overlay -x efivarfs 2>/dev/null | awk 'NR>1 {gsub("%","",$5); print "disk=" $6 "|" $5 "|" $2 "|" $3}'
df -P -i -x tmpfs -x devtmpfs -x squashfs -x overlay -x efivarfs 2>/dev/null | awk 'NR>1 && $5 != "-" {gsub("%","",$5); print "inode=" $6 "|" $5}'
if command -v systemctl >/dev/null 2>&1; then
  echo "systemd=1"
  systemctl --failed --no-legend --plain 2>/dev/null | awk '{print "failed=" $1}'
fi
ps -eo pcpu=,pmem=,comm= --sort=-pcpu 2>/dev/null | head -5 | awk '{print "top=" $1 "|" $2 "|" $3}'
if command -v apt-get >/dev/null 2>&1; then
  u=$(timeout 20 apt-get -s -o Debug::NoLocking=1 upgrade 2>/dev/null | grep -c '^Inst ')
  s=$(timeout 20 apt-get -s -o Debug::NoLocking=1 upgrade 2>/dev/null | grep '^Inst ' | grep -ci security)
  echo "updates=$u"; echo "security=$s"
  [ -f /var/run/reboot-required ] && echo reboot=1 || echo reboot=0
elif command -v dnf >/dev/null 2>&1; then
  u=$(timeout 25 dnf -q check-update 2>/dev/null | grep -c '^[a-zA-Z0-9]')
  s=$(timeout 25 dnf -q updateinfo list --security 2>/dev/null | grep -c .)
  echo "updates=$u"; echo "security=$s"
  if command -v needs-restarting >/dev/null 2>&1; then needs-restarting -r >/dev/null 2>&1 && echo reboot=0 || echo reboot=1; fi
fi
true"#;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    pub mount: String,
    pub pct: u32,
    pub size_kb: u64,
    pub used_kb: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Report {
    pub host: String,
    pub os: String,
    pub kernel: String,
    pub uptime_s: u64,
    pub cores: u32,
    pub load: [f64; 3],
    pub mem_total_kb: u64,
    pub mem_avail_kb: u64,
    pub swap_total_kb: u64,
    pub swap_free_kb: u64,
    pub disks: Vec<Disk>,
    pub inodes: Vec<(String, u32)>,
    pub systemd: bool,
    pub failed: Vec<String>,
    pub top: Vec<(f64, f64, String)>,
    pub updates: Option<u32>,
    pub security: Option<u32>,
    pub reboot: Option<bool>,
}

pub fn parse(out: &str) -> Report {
    let mut r = Report::default();
    for line in out.lines() {
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        let num = |s: &str| s.trim().parse::<u64>().unwrap_or(0);
        match k.trim() {
            "host" => r.host = v.into(),
            "os" => r.os = v.trim_matches('"').into(),
            "kernel" => r.kernel = v.into(),
            "uptime" => r.uptime_s = num(v),
            "cores" => r.cores = num(v) as u32,
            "load" => {
                for (i, x) in v.split_whitespace().take(3).enumerate() {
                    r.load[i] = x.parse().unwrap_or(0.0);
                }
            }
            "mem_MemTotal" => r.mem_total_kb = num(v),
            "mem_MemAvailable" => r.mem_avail_kb = num(v),
            "mem_SwapTotal" => r.swap_total_kb = num(v),
            "mem_SwapFree" => r.swap_free_kb = num(v),
            "disk" => {
                let p: Vec<&str> = v.split('|').collect();
                if p.len() == 4 && !r.disks.iter().any(|d| d.mount == p[0]) {
                    let d = Disk { mount: p[0].into(), pct: num(p[1]) as u32, size_kb: num(p[2]), used_kb: num(p[3]) };
                    // one file system mounted several times (btrfs subvolumes, bind mounts): the shortest path stays
                    match r.disks.iter_mut().find(|x| x.size_kb == d.size_kb && x.used_kb == d.used_kb) {
                        Some(x) if d.mount.len() < x.mount.len() => *x = d,
                        Some(_) => {}
                        None => r.disks.push(d),
                    }
                }
            }
            "inode" => {
                if let Some((m, p)) = v.split_once('|') {
                    if !r.inodes.iter().any(|x| x.0 == m) {
                        r.inodes.push((m.into(), num(p) as u32));
                    }
                }
            }
            "systemd" => r.systemd = true,
            "failed" if !v.is_empty() => r.failed.push(v.into()),
            "top" => {
                let p: Vec<&str> = v.splitn(3, '|').collect();
                if p.len() == 3 {
                    r.top.push((p[0].parse().unwrap_or(0.0), p[1].parse().unwrap_or(0.0), p[2].into()));
                }
            }
            "updates" => r.updates = v.parse().ok(),
            "security" => r.security = v.parse().ok(),
            "reboot" => r.reboot = Some(v == "1"),
            _ => {}
        }
    }
    r
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Ok,
    Warn,
    Bad,
    /// not measured
    Unknown,
}

impl Level {
    /// The theme class of the value.
    pub fn class(self) -> &'static str {
        match self {
            Level::Ok => "good",
            Level::Warn => "warn",
            Level::Bad => "bad",
            Level::Unknown => "muted",
        }
    }
}

pub struct Card {
    pub icon: &'static str,
    pub title: Text,
    pub value: String,
    pub detail: String,
    pub level: Level,
}

fn tx(en: &str, id: &str) -> Text {
    Text { en: en.into(), id: id.into() }
}

fn gb(kb: u64) -> String {
    let g = kb as f64 / 1024.0 / 1024.0;
    if g >= 100.0 {
        format!("{g:.0} GB")
    } else if g >= 1.0 {
        format!("{g:.1} GB")
    } else {
        format!("{:.0} MB", kb as f64 / 1024.0)
    }
}

fn by(pct: f64, warn: f64, bad: f64) -> Level {
    if pct >= bad {
        Level::Bad
    } else if pct >= warn {
        Level::Warn
    } else {
        Level::Ok
    }
}

pub fn uptime_text(s: u64, lang: &str) -> String {
    let (d, h, m) = (s / 86_400, s % 86_400 / 3600, s % 3600 / 60);
    let (dd, hh, mm) = if lang == "id" { ("h", "j", "m") } else { ("d", "h", "m") };
    if d > 0 {
        format!("{d}{dd} {h}{hh}")
    } else if h > 0 {
        format!("{h}{hh} {m}{mm}")
    } else {
        format!("{m}{mm}")
    }
}

/// The report as cards, in the order shown.
pub fn cards(r: &Report, lang: &str) -> Vec<Card> {
    let id = lang == "id";
    let mut out = Vec::new();
    // load per core
    let cores = r.cores.max(1) as f64;
    let per = r.load[0] / cores;
    out.push(Card {
        icon: "\u{f0e4}",
        title: tx("CPU load", "Beban CPU"),
        value: format!("{:.2} / {}", r.load[0], r.cores.max(1)),
        detail: format!("{} {:.2} · {:.2} · {:.2} ({})", if id { "1/5/15 mnt:" } else { "1/5/15 min:" }, r.load[0], r.load[1], r.load[2], if id { format!("{:.0}% dari core", per * 100.0) } else { format!("{:.0}% of the cores", per * 100.0) }),
        level: if r.cores == 0 { Level::Unknown } else { by(per * 100.0, 70.0, 100.0) },
    });
    let mem_pct = if r.mem_total_kb > 0 { 100.0 - r.mem_avail_kb as f64 * 100.0 / r.mem_total_kb as f64 } else { 0.0 };
    out.push(Card {
        icon: "\u{f2db}",
        title: tx("Memory", "Memori"),
        value: format!("{mem_pct:.0}%"),
        detail: format!("{} / {} {}", gb(r.mem_total_kb.saturating_sub(r.mem_avail_kb)), gb(r.mem_total_kb), if id { "terpakai" } else { "used" }),
        level: if r.mem_total_kb == 0 { Level::Unknown } else { by(mem_pct, 80.0, 90.0) },
    });
    let swap_used = r.swap_total_kb.saturating_sub(r.swap_free_kb);
    let swap_pct = if r.swap_total_kb > 0 { swap_used as f64 * 100.0 / r.swap_total_kb as f64 } else { 0.0 };
    out.push(Card {
        icon: "\u{f0ec}",
        title: tx("Swap", "Swap"),
        value: if r.swap_total_kb == 0 { if id { "tidak ada".into() } else { "none".into() } } else { format!("{swap_pct:.0}%") },
        detail: if r.swap_total_kb == 0 { if id { "Server tanpa swap".into() } else { "No swap on this server".into() } } else { format!("{} / {}", gb(swap_used), gb(r.swap_total_kb)) },
        level: if r.swap_total_kb == 0 { Level::Ok } else { by(swap_pct, 25.0, 60.0) },
    });
    // the fullest disk, the others in the detail
    let mut disks = r.disks.clone();
    disks.sort_by(|a, b| b.pct.cmp(&a.pct));
    out.push(Card {
        icon: "\u{f0a0}",
        title: tx("Disk", "Disk"),
        value: disks.first().map(|d| format!("{}% {}", d.pct, d.mount)).unwrap_or_else(|| "?".into()),
        detail: disks.iter().take(4).map(|d| format!("{} {}% ({} / {})", d.mount, d.pct, gb(d.used_kb), gb(d.size_kb))).collect::<Vec<_>>().join(" · "),
        level: disks.first().map(|d| by(d.pct as f64, 80.0, 90.0)).unwrap_or(Level::Unknown),
    });
    let max_inode = r.inodes.iter().max_by_key(|x| x.1);
    out.push(Card {
        icon: "\u{f15b}",
        title: tx("Inodes", "Inode"),
        value: max_inode.map(|x| format!("{}% {}", x.1, x.0)).unwrap_or_else(|| "?".into()),
        detail: if id { "Kalau penuh, file baru tidak bisa dibuat walau disk masih kosong".into() } else { "When full, no new file can be made even with free space".into() },
        level: max_inode.map(|x| by(x.1 as f64, 80.0, 90.0)).unwrap_or(Level::Unknown),
    });
    out.push(Card {
        icon: "\u{f013}",
        title: tx("Failed services", "Service gagal"),
        value: if r.systemd { r.failed.len().to_string() } else { "?".into() },
        detail: if !r.systemd { if id { "Tanpa systemd".into() } else { "No systemd".into() } } else if r.failed.is_empty() { if id { "Semua unit berjalan normal".into() } else { "Every unit is fine".into() } } else { r.failed.join(", ") },
        level: if !r.systemd { Level::Unknown } else if r.failed.is_empty() { Level::Ok } else { Level::Bad },
    });
    let upd_level = match (r.updates, r.security) {
        (_, Some(s)) if s > 0 => Level::Bad,
        (Some(u), _) if u > 0 => Level::Warn,
        (Some(_), _) => Level::Ok,
        _ => Level::Unknown,
    };
    out.push(Card {
        icon: "\u{f187}",
        title: tx("Updates", "Update"),
        value: r.updates.map(|u| u.to_string()).unwrap_or_else(|| "?".into()),
        detail: match (r.updates, r.security) {
            (Some(_), Some(s)) => if id { format!("{s} update keamanan") } else { format!("{s} security update(s)") },
            (Some(_), None) => String::new(),
            _ => if id { "Tidak bisa dihitung (apt / dnf tidak ada atau timeout)".into() } else { "Could not be counted (no apt / dnf, or timed out)".into() },
        },
        level: upd_level,
    });
    out.push(Card {
        icon: "\u{f021}",
        title: tx("Reboot", "Reboot"),
        value: match r.reboot {
            Some(true) => if id { "perlu".into() } else { "needed".into() },
            Some(false) => if id { "tidak perlu".into() } else { "not needed".into() },
            None => "?".into(),
        },
        detail: format!("{} {}", if id { "Uptime" } else { "Up" }, uptime_text(r.uptime_s, lang)),
        level: match r.reboot { Some(true) => Level::Warn, Some(false) => Level::Ok, None => Level::Unknown },
    });
    out
}

/// The worst level of the cards.
pub fn overall(cards: &[Card]) -> Level {
    cards.iter().map(|c| c.level).filter(|l| *l != Level::Unknown).max().unwrap_or(Level::Unknown)
}

/// The report as Markdown, for a note.
pub fn markdown(r: &Report, server: &str, when: &str, lang: &str) -> String {
    let id = lang == "id";
    let mut s = format!("# {} {server}\n\n{when} · {} · {} · kernel {}\n\n", if id { "Kesehatan" } else { "Health of" }, if r.host.is_empty() { server } else { &r.host }, r.os, r.kernel);
    s.push_str(if id { "| Bagian | Nilai | Rincian |\n|---|---|---|\n" } else { "| Part | Value | Details |\n|---|---|---|\n" });
    for c in cards(r, lang) {
        let mark = match c.level { Level::Ok => "🟢", Level::Warn => "🟡", Level::Bad => "🔴", Level::Unknown => "⚪" };
        s.push_str(&format!("| {mark} {} | {} | {} |\n", c.title.get(lang), c.value, c.detail.replace('|', "/")));
    }
    if !r.top.is_empty() {
        s.push_str(if id { "\n## Proses teratas (CPU)\n\n" } else { "\n## Top processes (CPU)\n\n" });
        for (cpu, mem, cmd) in &r.top {
            s.push_str(&format!("- `{cmd}` CPU {cpu:.1}% · RAM {mem:.1}%\n"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUT: &str = "host=web-01\nos=Ubuntu 24.04 LTS\nkernel=6.8.0\nuptime=200000\ncores=4\nload=3.20 2.00 1.00\nmem_MemTotal=8000000\nmem_MemAvailable=1000000\nmem_SwapTotal=0\nmem_SwapFree=0\ndisk=/|91|50000000|45500000\ndisk=/boot|40|1000000|400000\ndisk=/home|91|50000000|45500000\ninode=/|12\nsystemd=1\nfailed=nginx.service\ntop=88.0|3.1|php-fpm\nupdates=12\nsecurity=0\nreboot=1\n";

    #[test]
    fn reads_and_rates() {
        let r = parse(OUT);
        assert_eq!(r.host, "web-01");
        assert_eq!(r.cores, 4);
        assert_eq!(r.load, [3.2, 2.0, 1.0]);
        assert_eq!(r.disks.len(), 2, "the subvolume /home of / is the same file system");
        assert_eq!(r.failed, vec!["nginx.service"]);
        assert_eq!(r.top[0].2, "php-fpm");
        let c = cards(&r, "en");
        let level = |t: &str| c.iter().find(|x| x.title.en == t).unwrap().level;
        assert_eq!(level("CPU load"), Level::Warn); // 0.8 per core
        assert_eq!(level("Memory"), Level::Warn); // 87.5 % used: 80 warn, 90 bad
        assert_eq!(level("Disk"), Level::Bad);
        assert_eq!(level("Failed services"), Level::Bad);
        assert_eq!(level("Updates"), Level::Warn);
        assert_eq!(level("Reboot"), Level::Warn);
        assert_eq!(level("Swap"), Level::Ok);
        assert_eq!(overall(&c), Level::Bad);
        let md = markdown(&r, "web", "2026-11-17 10:00", "id");
        assert!(md.contains("Service gagal") && md.contains("php-fpm"));
        assert_eq!(uptime_text(200000, "en"), "2d 7h");
    }

    #[test]
    fn empty_output() {
        let c = cards(&parse(""), "id");
        assert_eq!(overall(&c), Level::Ok); // only swap "none" is known
        assert!(c.iter().any(|x| x.level == Level::Unknown));
    }
}
