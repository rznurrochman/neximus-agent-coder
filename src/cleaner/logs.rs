//! Old system logs: the systemd journal (vacuumed to a size or an age with journalctl) and the rotated files of
//! /var/log (*.gz, *.1, *.old, *.2.log…). Both need root: the commands run through crate::sudo (the app's password
//! dialog; a scheduled run has no password and only works where sudo needs none). The commands are built and their
//! output read by the small pure functions here (tested with made-up output); nothing here asks for a password.
use super::{Item, Section};
use std::path::{Path, PathBuf};

/// Where rotated log files are looked for.
pub const LOG_DIR: &str = "/var/log";

/// "1.2G", "56.0M", "8.0K", "512B", "4.0 GiB" -> bytes.
pub fn parse_size(s: &str) -> Option<u64> {
    let s = s.trim().trim_end_matches('.');
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    let n: f64 = num.parse().ok()?;
    let mult: f64 = match unit.trim().trim_end_matches("iB").trim_end_matches('B').to_ascii_uppercase().as_str() {
        "" => 1.0,
        "K" => 1024.0,
        "M" => 1024.0 * 1024.0,
        "G" => 1024.0 * 1024.0 * 1024.0,
        "T" => 1024.0f64.powi(4),
        _ => return None,
    };
    Some((n * mult) as u64)
}

/// The size in `journalctl --disk-usage`'s answer ("Archived and active journals take up 1.2G in the file system.").
pub fn parse_disk_usage(out: &str) -> Option<u64> {
    let at = out.find("take up ")? + "take up ".len();
    let word = out[at..].split_whitespace().next()?;
    parse_size(word)
}

/// What `journalctl --vacuum-…` freed: the sum of its "freed X" (one line per journal folder).
pub fn parse_freed(out: &str) -> u64 {
    let mut total = 0;
    let mut rest = out;
    while let Some(i) = rest.find("freed ") {
        rest = &rest[i + 6..];
        if let Some(w) = rest.split_whitespace().next() {
            total += parse_size(w).unwrap_or(0);
        }
    }
    total
}

/// The arguments of the vacuum: keep `value` as a size ("500M") or an age ("2weeks", "30d"). Anything else is
/// refused (the value goes to a root command).
pub fn vacuum_args(mode: &str, value: &str) -> Result<Vec<String>, String> {
    let v = value.trim();
    let digits = v.chars().take_while(|c| c.is_ascii_digit()).count();
    if digits == 0 {
        return Err("Type how much journal to keep: a number and a unit (500M, 1G / 2weeks, 30d).".into());
    }
    let unit = &v[digits..];
    match mode {
        "size" if ["", "K", "M", "G", "T"].contains(&unit) => Ok(vec![format!("--vacuum-size={v}")]),
        "time" if ["s", "min", "h", "d", "day", "days", "w", "week", "weeks", "month", "months", "y", "year", "years"].contains(&unit) => Ok(vec![format!("--vacuum-time={v}")]),
        "size" => Err("The size to keep: a number with K, M, G or T (e.g. 500M).".into()),
        "time" => Err("The age to keep: a number with h, d, weeks, months or years (e.g. 2weeks).".into()),
        _ => Err("Keep the journal by size or by age.".into()),
    }
}

/// What a vacuum to `mode` / `value` may free of `usage` (the size mode knows; the age mode: up to all of it).
pub fn vacuum_estimate(mode: &str, value: &str, usage: u64) -> u64 {
    if mode == "size" {
        let keep = parse_size(&format!("{}B", value.trim())).or_else(|| parse_size(value)).unwrap_or(usage);
        usage.saturating_sub(keep)
    } else {
        usage
    }
}

/// A rotated (old) log file: compressed, numbered or ".old".
pub fn is_rotated(name: &str) -> bool {
    if [".gz", ".xz", ".zst", ".bz2", ".old"].iter().any(|s| name.ends_with(s)) {
        return true;
    }
    let parts: Vec<&str> = name.split('.').collect();
    if parts.len() >= 2 {
        let last = parts[parts.len() - 1];
        if !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
        // name.2.log (not Xorg.0.log: the live log of display :0; its old one is Xorg.0.log.old)
        if parts.len() >= 3 && last == "log" && !name.starts_with("Xorg.") {
            let n = parts[parts.len() - 2];
            return !n.is_empty() && n.chars().all(|c| c.is_ascii_digit());
        }
    }
    false
}

/// The rotated files under `dir` (not the journal's folder, no symlinks) with their sizes, and how many folders could
/// not be read (they need root to list).
pub fn scan_rotated(dir: &Path) -> (Vec<(PathBuf, u64)>, usize) {
    let mut out = Vec::new();
    let mut unreadable = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            unreadable += 1;
            continue;
        };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name().to_string_lossy().into_owned();
            if ft.is_dir() {
                if !(d == dir && name == "journal") {
                    stack.push(e.path());
                }
            } else if ft.is_file() && is_rotated(&name) {
                let size = std::fs::symlink_metadata(e.path()).map(|m| super::size::allocated(&m)).unwrap_or(0);
                out.push((e.path(), size));
            }
        }
    }
    out.sort();
    (out, unreadable)
}

/// The arguments of `rm` for rotated files: each must be a rotated file under `base`, without "..".
pub fn rm_args(paths: &[PathBuf], base: &Path) -> Result<Vec<String>, String> {
    let mut args = vec!["-f".to_string(), "--".to_string()];
    for p in paths {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let ok = p.is_absolute() && p.starts_with(base) && p != base && !p.components().any(|c| matches!(c, std::path::Component::ParentDir)) && is_rotated(&name);
        if !ok {
            return Err(format!("Not a rotated log file of {}: {}", base.display(), p.display()));
        }
        args.push(p.to_string_lossy().into_owned());
    }
    Ok(args)
}

/// Runs a program as root: (exit code, stdout + stderr) or why it could not run.
pub type RootRun<'a> = &'a dyn Fn(&str, &[String]) -> Result<(i32, String), String>;

/// Through the app's sudo (the password typed in its dialog; none typed: `sudo -n`).
pub fn sudo_run(program: &str, args: &[String]) -> Result<(i32, String), String> {
    let a: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    match crate::sudo::run(program, &a, None, None) {
        Ok(o) => Ok((o.code, format!("{}{}", o.stdout, o.stderr))),
        Err(crate::sudo::SudoError::NeedsPassword(m)) => Err(format!("{m} (system logs need root)")),
        Err(crate::sudo::SudoError::Failed(m)) => Err(m),
    }
}

/// Vacuums the journal: what it freed.
pub fn vacuum(mode: &str, value: &str, run: RootRun) -> Result<u64, String> {
    let args = vacuum_args(mode, value)?;
    let (code, out) = run("journalctl", &args)?;
    if code != 0 {
        return Err(format!("journalctl failed: {}", out.trim()));
    }
    Ok(parse_freed(&out))
}

/// Deletes rotated files (one root command).
pub fn delete_files(paths: &[PathBuf], run: RootRun) -> Result<(), String> {
    let args = rm_args(paths, Path::new(LOG_DIR))?;
    let (code, out) = run("rm", &args)?;
    if code != 0 {
        return Err(format!("rm failed: {}", out.trim()));
    }
    Ok(())
}

/// The journal's size now (as this user may see it).
pub fn journal_usage() -> Option<u64> {
    crate::agents::which("journalctl")?;
    let out = crate::os::process::Command::new("journalctl").arg("--disk-usage").stdin(std::process::Stdio::null()).output().ok()?;
    parse_disk_usage(&format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr)))
}

/// The log items: the journal (when journalctl is there) and the rotated files of `dir`, with a note on folders
/// that need root to be listed.
pub fn scan(mode: &str, value: &str, usage: Option<u64>, dir: &Path) -> (Vec<Item>, Vec<String>) {
    let mut items = Vec::new();
    let mut notes = Vec::new();
    if let Some(u) = usage {
        let keep = if mode == "size" { format!("keep the newest {}", value.trim()) } else { format!("keep the last {}", value.trim()) };
        items.push(Item {
            id: "l:journal".into(),
            section: Some(Section::Log),
            kind: "journal".into(),
            path: "journalctl".into(),
            label: format!("systemd journal ({} now)", super::fmt_size(u)),
            note: format!("vacuum: {keep}"),
            size: vacuum_estimate(mode, value, u),
            ..Default::default()
        });
    }
    let (files, unreadable) = scan_rotated(dir);
    for (p, size) in files {
        items.push(Item {
            id: format!("l:f:{}", p.to_string_lossy()),
            section: Some(Section::Log),
            kind: "logfile".into(),
            path: p.to_string_lossy().into_owned(),
            label: p.strip_prefix(dir).map(|r| r.to_string_lossy().into_owned()).unwrap_or_default(),
            note: "rotated log file".into(),
            size,
            files: 1,
            ..Default::default()
        });
    }
    if unreadable > 0 {
        notes.push(format!("{unreadable} folder(s) of {} can only be listed by root: their old logs are not shown.", dir.display()));
    }
    (items, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn cleaner_logs_parse_journalctl() {
        assert_eq!(parse_size("1.5G"), Some(1610612736));
        assert_eq!(parse_size("56.0M"), Some(58720256));
        assert_eq!(parse_size("8.0K"), Some(8192));
        assert_eq!(parse_size("512B"), Some(512));
        assert_eq!(parse_size("4.0GiB"), Some(4294967296));
        assert_eq!(parse_size("lots"), None);
        assert_eq!(parse_disk_usage("Archived and active journals take up 1.2G in the file system.\n"), Some(1288490188));
        assert_eq!(parse_disk_usage("No journal files were found.\n"), None);
        let out = "Vacuuming done, freed 1.0G of archived journals from /var/log/journal/abc.\nVacuuming done, freed 0B of archived journals from /run/log/journal.\nDeleted archived journal /var/log/journal/abc/system@x.journal (8.0M).\nVacuuming done, freed 512.0M of archived journals from /var/log/journal.\n";
        assert_eq!(parse_freed(out), (1u64 << 30) + 512 * 1024 * 1024);
    }

    #[test]
    fn cleaner_logs_vacuum_commands() {
        assert_eq!(vacuum_args("size", "500M").unwrap(), vec!["--vacuum-size=500M"]);
        assert_eq!(vacuum_args("time", "2weeks").unwrap(), vec!["--vacuum-time=2weeks"]);
        assert_eq!(vacuum_args("time", "30d").unwrap(), vec!["--vacuum-time=30d"]);
        assert!(vacuum_args("size", "500M; rm -rf /").is_err());
        assert!(vacuum_args("size", "lots").is_err());
        assert!(vacuum_args("time", "2 weeks").is_err());
        assert!(vacuum_args("other", "1G").is_err());
        assert_eq!(vacuum_estimate("size", "500M", 2 << 30), (2u64 << 30) - 500 * 1024 * 1024);
        assert_eq!(vacuum_estimate("size", "5G", 1 << 30), 0);
        // the fake root runner: the commands it is given, made-up answers
        let calls: RefCell<Vec<String>> = RefCell::new(Vec::new());
        let run = |p: &str, a: &[String]| -> Result<(i32, String), String> {
            calls.borrow_mut().push(format!("{p} {}", a.join(" ")));
            Ok((0, "Vacuuming done, freed 96.0M of archived journals from /var/log/journal/x.\n".into()))
        };
        assert_eq!(vacuum("size", "1G", &run).unwrap(), 96 * 1024 * 1024);
        let files = vec![PathBuf::from("/var/log/syslog.2.gz"), PathBuf::from("/var/log/nginx/access.log.1")];
        delete_files(&files, &run).unwrap();
        assert_eq!(*calls.borrow(), vec!["journalctl --vacuum-size=1G".to_string(), "rm -f -- /var/log/syslog.2.gz /var/log/nginx/access.log.1".to_string()]);
        // never a live log, never outside /var/log, never ..
        for bad in ["/var/log/syslog", "/etc/passwd.1", "/var/log/../etc/x.gz", "var/log/x.gz"] {
            assert!(delete_files(&[PathBuf::from(bad)], &run).is_err(), "{bad}");
        }
        assert_eq!(calls.borrow().len(), 2);
        let fail = |_: &str, _: &[String]| -> Result<(i32, String), String> { Err("This needs the sudo password of me.".into()) };
        assert!(vacuum("size", "1G", &fail).is_err());
    }

    #[test]
    fn cleaner_logs_rotated_files() {
        for n in ["syslog.1", "syslog.2.gz", "kern.log.old", "Xorg.0.log.old", "dpkg.3.log", "auth.log.4", "x.xz", "y.zst"] {
            assert!(is_rotated(n), "{n}");
        }
        for n in ["syslog", "kern.log", "Xorg.0.log", "lastlog", "wtmp", "pacman.log", "README"] {
            assert!(!is_rotated(n), "{n}");
        }
        let d = std::env::temp_dir().join(format!("nx-clean-logs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("nginx")).unwrap();
        std::fs::create_dir_all(d.join("journal/abc")).unwrap();
        for f in ["syslog", "syslog.1", "nginx/access.log", "nginx/access.log.2.gz", "journal/abc/system@1.journal.1"] {
            std::fs::write(d.join(f), b"x").unwrap();
        }
        std::os::unix::fs::symlink(d.join("syslog"), d.join("link.1")).unwrap();
        let (items, notes) = scan("size", "500M", Some(2 << 30), &d);
        let labels: Vec<&str> = items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels[0], "systemd journal (2.0 GB now)");
        assert_eq!(&labels[1..], &["nginx/access.log.2.gz", "syslog.1"]);
        assert!(notes.is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
