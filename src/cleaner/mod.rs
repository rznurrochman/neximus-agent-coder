//! The Build cleaner (menu "Build cleaner", src/views/cleaner.rs): finds what can be built again - build outputs and
//! caches of projects (scan.rs, a port of the user's bersihkan-build.py with more kinds), global caches of package
//! managers (caches.rs), Docker / Podman images and build cache (docker.rs), old system logs (logs.rs) - measures it
//! (size.rs), and deletes what is ticked, for good, with a log of every path (delete.rs). Saved presets
//! (presets.rs) can run on a schedule as systemd --user timers (schedule.rs).
//!
//! What depends on the platform (running processes, journald) is in platform.rs and logs.rs.
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod caches;
pub mod delete;
pub mod docker;
pub mod logs;
pub mod platform;
pub mod presets;
pub mod scan;
pub mod schedule;
pub mod size;
pub mod temp;

use std::path::PathBuf;

/// The kinds of project output. The first six are bersihkan-build.py's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Rust,
    Dotnet,
    Flutter,
    Js,
    Python,
    Php,
    Go,
    Maven,
    Gradle,
    Cmake,
}

pub const KINDS: [Kind; 10] = [Kind::Rust, Kind::Dotnet, Kind::Flutter, Kind::Js, Kind::Python, Kind::Php, Kind::Go, Kind::Maven, Kind::Gradle, Kind::Cmake];

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Rust => "rust",
            Kind::Dotnet => "dotnet",
            Kind::Flutter => "flutter",
            Kind::Js => "js",
            Kind::Python => "python",
            Kind::Php => "php",
            Kind::Go => "go",
            Kind::Maven => "maven",
            Kind::Gradle => "gradle",
            Kind::Cmake => "cmake",
        }
    }
    pub fn from_key(k: &str) -> Option<Kind> {
        KINDS.iter().copied().find(|x| x.key() == k.trim())
    }
    /// What the user calls it.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Rust => "Rust",
            Kind::Dotnet => ".NET",
            Kind::Flutter => "Flutter",
            Kind::Js => "JavaScript",
            Kind::Python => "Python",
            Kind::Php => "PHP",
            Kind::Go => "Go",
            Kind::Maven => "Maven",
            Kind::Gradle => "Gradle",
            Kind::Cmake => "CMake / C++",
        }
    }
    /// How it is made again.
    pub fn rebuild(self) -> &'static str {
        match self {
            Kind::Rust => "cargo build",
            Kind::Dotnet => "dotnet build",
            Kind::Flutter => "flutter pub get && flutter build …",
            Kind::Js => "npm install (or pnpm / yarn / bun install), then npm run build",
            Kind::Python => "uv sync / pip install -r requirements.txt (the venv is made again)",
            Kind::Php => "composer install",
            Kind::Go => "go mod vendor",
            Kind::Maven => "mvn package",
            Kind::Gradle => "./gradlew build",
            Kind::Cmake => "cmake -B build && cmake --build build",
        }
    }
    /// The kinds of bersihkan-build.py (the others are opt-in per preset).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn original(self) -> bool {
        matches!(self, Kind::Rust | Kind::Dotnet | Kind::Flutter | Kind::Js | Kind::Python | Kind::Php)
    }
}

/// Which part of the menu an item belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    Project,
    Cache,
    Docker,
    Log,
    Temp,
}

impl Section {
    pub fn key(self) -> &'static str {
        match self {
            Section::Project => "project",
            Section::Cache => "cache",
            Section::Docker => "docker",
            Section::Log => "log",
            Section::Temp => "temp",
        }
    }
}

/// One thing that can be deleted. Its id says what it is: "p:<path>" a project folder, "c:<key>" a global cache,
/// "d:<engine>:img:<id>" / "d:<engine>:build" Docker, "l:journal" / "l:f:<path>" system logs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Item {
    pub id: String,
    pub section: Option<Section>,
    /// the Kind's key (projects), the cache key, "docker", "journal" / "logfile"
    pub kind: String,
    /// the folder or file (absolute), or what the engine knows it by
    pub path: String,
    /// what the list shows: the path under the root, the cache's name, the image's tags
    pub label: String,
    /// bersihkan-build.py's note ("target/debug (release kept)"), or how it is made again
    pub note: String,
    /// the top folder under the root (projects)
    pub project: String,
    pub root: String,
    /// allocated bytes (st_blocks); for images the engine's size
    pub size: u64,
    pub files: u64,
}

impl Item {
    pub fn project_folder(kind: Kind, path: &std::path::Path, note: &str, project: &str, root: &std::path::Path) -> Item {
        let rel = path.strip_prefix(root).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| path.to_string_lossy().into_owned());
        Item {
            id: format!("p:{}", path.to_string_lossy()),
            section: Some(Section::Project),
            kind: kind.key().into(),
            path: path.to_string_lossy().into_owned(),
            label: rel,
            note: note.into(),
            project: project.into(),
            root: root.to_string_lossy().into_owned(),
            size: 0,
            files: 0,
        }
    }
    pub fn kind_enum(&self) -> Option<Kind> {
        Kind::from_key(&self.kind)
    }
}

/// A folder the scan left alone, and why ("content tracked by git"; the detail: "project changed in the last 7 days"
/// gives the file that changed).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skipped {
    pub path: String,
    pub reason: String,
    pub detail: String,
}

impl Skipped {
    pub fn new(path: &std::path::Path, reason: &str, detail: &str) -> Skipped {
        Skipped { path: path.to_string_lossy().into_owned(), reason: reason.into(), detail: detail.into() }
    }
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn text(&self) -> String {
        if self.detail.is_empty() {
            self.reason.clone()
        } else {
            format!("{} ({})", self.reason, self.detail)
        }
    }
}

/// bersihkan-build.py's `fmt`: "1.5 GB", "312.0 KB", "12 B".
pub fn fmt_size(n: u64) -> String {
    for (unit, size) in [("TB", 1u64 << 40), ("GB", 1 << 30), ("MB", 1 << 20), ("KB", 1 << 10)] {
        if n >= size {
            return format!("{:.1} {unit}", n as f64 / size as f64);
        }
    }
    format!("{n} B")
}

/// 1234567 -> "1,234,567"
pub fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The folder of the cleaner's files: logs of the runs, reports of the scheduled runs.
pub fn data_dir() -> PathBuf {
    crate::store::data_dir().join("cleaner")
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// The local time as "YYYYmmdd-HHMMSS" (file names) or "YYYY-mm-dd HH:MM:SS" (texts).
pub fn local_stamp(ms: i64, for_file: bool) -> String {
    let secs = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    let (y, mo, d, h, mi, s) = (tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec);
    if for_file {
        format!("{y:04}{mo:02}{d:02}-{h:02}{mi:02}{s:02}")
    } else {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
    }
}

/// Everything a scan found, with what it left alone.
#[derive(Clone, Debug, Default)]
pub struct Found {
    pub items: Vec<Item>,
    pub skipped: Vec<Skipped>,
    /// notes for the user (a root refused, Docker not reachable...)
    pub notes: Vec<String>,
}

/// What a preset finds: its project folders, and the extras it ticks (global caches, Docker / Podman, system logs),
/// all measured. `progress` gets what is being looked at. Blocking: a thread, or the headless scheduled run.
pub fn collect(p: &presets::Preset, cancel: &std::sync::atomic::AtomicBool, progress: &mut dyn FnMut(&str)) -> Found {
    let params = p.params();
    let mut found = if params.roots.is_empty() || params.kinds.is_empty() {
        Found::default()
    } else {
        scan::scan(&params, cancel, &mut |top| progress(&format!("Scanning {top}")))
    };
    let procs = platform::processes();
    if p.caches {
        progress("Looking at the global caches");
        let (items, skipped) = caches::scan(&caches::here(), &procs);
        found.items.extend(items);
        found.skipped.extend(skipped);
    }
    let n = found.items.len();
    size::measure_all(&mut found.items, cancel, &mut |i, _| {
        if i % 8 == 0 || i == n {
            progress(&format!("Measuring {i} / {n}"));
        }
    });
    if p.temp_on() {
        progress("Looking at temp files and caches");
        let t = temp::scan(&p.temp, &procs, cancel, progress);
        found.items.extend(t.items);
        found.skipped.extend(t.skipped);
        found.notes.extend(t.notes);
    }
    if p.docker {
        for key in docker::ENGINES {
            progress(&format!("Asking {}", crate::views::docker::containers::engine::engine(key).name));
            match docker::connect_local(key) {
                docker::Reach::Host(h) => match docker::scan_host(&h, p.docker_unused) {
                    Ok(items) => found.items.extend(items),
                    Err(e) => found.notes.push(format!("{}: {e}", h.engine.name)),
                },
                docker::Reach::NeedsSudo(m) => found.notes.push(format!("sudo:{m}")),
                docker::Reach::Failed(m) => found.notes.push(m),
                docker::Reach::Absent => {}
            }
        }
    }
    if p.logs {
        progress("Looking at the system logs");
        let (items, notes) = logs::scan(&p.journal_mode, &p.journal_value, logs::journal_usage(), std::path::Path::new(logs::LOG_DIR));
        found.items.extend(items);
        found.notes.extend(notes);
    }
    found
}

/// Deletes one item of any kind and writes it to `log`: a folder (projects, caches), an image or the build cache
/// (through the engine the scan connected), the journal (vacuum) or a rotated log file (both as root).
pub fn delete_item(item: &Item, p: &presets::Preset, log: &delete::RunLog) -> delete::Gone {
    use delete::Gone;
    let g = match item.section {
        Some(Section::Project) | Some(Section::Cache) => return delete::delete_folder(item, log, &crate::store::home()),
        Some(Section::Temp) => return temp::delete(item, log, &sudo_argv),
        Some(Section::Docker) => match docker::engine_of(item).and_then(docker::kept) {
            Some(h) => match docker::delete(&h, item) {
                Ok(n) => Gone::All(n),
                Err(e) => Gone::Failed(e),
            },
            None => Gone::Failed("the engine is not connected any more: scan again".into()),
        },
        Some(Section::Log) if item.kind == "journal" => match logs::vacuum(&p.journal_mode, &p.journal_value, &logs::sudo_run) {
            Ok(n) => Gone::All(n),
            Err(e) => Gone::Failed(e),
        },
        Some(Section::Log) => match logs::delete_files(&[PathBuf::from(&item.path)], &logs::sudo_run) {
            Ok(()) => Gone::All(item.size),
            Err(e) => Gone::Failed(e),
        },
        None => Gone::Skipped("unknown item".into()),
    };
    match &g {
        Gone::All(n) => log.line(&format!("DELETED  {:>10}  [{}] {} {}", fmt_size(*n), item.kind, item.label, item.path)),
        Gone::Failed(e) => log.line(&format!("FAILED   [{}] {} {} ({e})", item.kind, item.label, item.path)),
        Gone::Skipped(e) => log.line(&format!("SKIPPED  {} ({e})", item.path)),
        Gone::Partly(_) => {}
    }
    g
}

/// A root command for temp.rs: argv[0] is the program; its output, or why it failed (sudo through the app's typed
/// password; none typed: `sudo -n`).
pub fn sudo_argv(argv: &[&str]) -> Result<String, String> {
    let (prog, rest) = argv.split_first().ok_or("no command")?;
    let args: Vec<String> = rest.iter().map(|a| a.to_string()).collect();
    match logs::sudo_run(prog, &args)? {
        (0, out) => Ok(out),
        (code, out) => Err(format!("{prog} failed ({code}): {}", out.trim())),
    }
}

/// The text report of a scan: by project (largest first), by kind with how to build it again, the total, the
/// skipped folders by reason - the output of bersihkan-build.py, in English. Used by `neximus --clean-preview` and
/// the reports of scheduled runs.
pub fn report(found: &Found) -> String {
    use std::collections::BTreeMap;
    let mut out = String::new();
    let projects: Vec<&Item> = found.items.iter().filter(|i| i.section == Some(Section::Project)).collect();
    out.push_str("=== TO DELETE ===\n");
    let mut per: BTreeMap<(String, String), Vec<&Item>> = BTreeMap::new();
    for i in &projects {
        per.entry((i.root.clone(), i.project.clone())).or_default().push(i);
    }
    let mut groups: Vec<_> = per.into_iter().collect();
    groups.sort_by_key(|(_, v)| std::cmp::Reverse(v.iter().map(|i| i.size).sum::<u64>()));
    for ((_, top), mut list) in groups {
        let tot: u64 = list.iter().map(|i| i.size).sum();
        if tot < 1 << 20 && list.iter().all(|i| i.kind == "python") {
            out.push_str(&format!("{:>10}  {:<40} ({} small python caches)\n", fmt_size(tot), top, list.len()));
            continue;
        }
        out.push_str(&format!("{:>10}  {}\n", fmt_size(tot), top));
        list.sort_by_key(|i| std::cmp::Reverse(i.size));
        for i in list {
            if i.size >= 1 << 20 {
                out.push_str(&format!("{:>14}    [{}] {}\n", fmt_size(i.size), i.kind, i.label));
            }
        }
    }
    out.push_str("\nBy kind:\n");
    for k in KINDS {
        let sel: Vec<&&Item> = projects.iter().filter(|i| i.kind == k.key()).collect();
        if !sel.is_empty() {
            out.push_str(&format!("  {:<8} {:>4} folders  {:>10}   -> rebuild: {}\n", k.key(), sel.len(), fmt_size(sel.iter().map(|i| i.size).sum()), k.rebuild()));
        }
    }
    for (sec, title) in [(Section::Cache, "Global caches"), (Section::Temp, "Temp files & caches"), (Section::Docker, "Docker"), (Section::Log, "System logs")] {
        let sel: Vec<&Item> = found.items.iter().filter(|i| i.section == Some(sec)).collect();
        if !sel.is_empty() {
            out.push_str(&format!("\n{title}:\n"));
            for i in sel {
                out.push_str(&format!("{:>14}    {}  {}\n", fmt_size(i.size), i.label, i.path));
            }
        }
    }
    let total: u64 = found.items.iter().map(|i| i.size).sum();
    let files: u64 = found.items.iter().map(|i| i.files).sum();
    out.push_str(&format!("\nTOTAL: {} items, {}, {} files\n", found.items.len(), fmt_size(total), fmt_count(files)));
    if !found.skipped.is_empty() {
        out.push_str("\n=== SKIPPED ===\n");
        let mut reasons: BTreeMap<&str, Vec<&Skipped>> = BTreeMap::new();
        for s in &found.skipped {
            reasons.entry(s.reason.as_str()).or_default().push(s);
        }
        for (why, list) in reasons {
            out.push_str(&format!("  {why}: {}\n", list.len()));
            for s in list.iter().take(12) {
                let extra = if s.detail.is_empty() { String::new() } else { format!(" ({})", s.detail) };
                out.push_str(&format!("      {}{extra}\n", s.path));
            }
            if list.len() > 12 {
                out.push_str(&format!("      ... and {} more\n", list.len() - 12));
            }
        }
    }
    for n in &found.notes {
        out.push_str(&format!("\nNote: {}\n", n.trim_start_matches("sudo:")));
    }
    out
}

/// `neximus --clean-preview ROOT [ROOT…] [--days N] [--kinds a,b] [--incremental]`: the scan and its report,
/// never a deletion (bersihkan-build.py --dry-run). Returns the exit code.
pub fn preview_cli(args: &[String]) -> i32 {
    let mut roots = Vec::new();
    let mut days = 0u32;
    let mut kinds: Option<Vec<Kind>> = None;
    let mut incremental = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--days" => days = it.next().and_then(|v| v.parse().ok()).unwrap_or(0),
            "--kinds" => {
                let list = it.next().cloned().unwrap_or_default();
                let mut v = Vec::new();
                for k in list.split(',').filter(|k| !k.trim().is_empty()) {
                    match Kind::from_key(k) {
                        Some(k) => v.push(k),
                        None => {
                            eprintln!("Unknown kind: {k}");
                            return 2;
                        }
                    }
                }
                kinds = Some(v);
            }
            "--incremental" => incremental = true,
            r => roots.push(PathBuf::from(r)),
        }
    }
    if roots.is_empty() {
        eprintln!("neximus --clean-preview ROOT [ROOT…] [--days N] [--kinds rust,js,…] [--incremental]");
        return 2;
    }
    let params = scan::Params { roots, days, kinds: kinds.unwrap_or_else(|| KINDS.to_vec()).into_iter().collect(), incremental };
    if let Err(e) = params.check() {
        eprintln!("{e}");
        return 2;
    }
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let mut found = scan::scan(&params, &cancel, &mut |_| {});
    size::measure_all(&mut found.items, &cancel, &mut |_, _| {});
    print!("{}", report(&found));
    println!("\nPreview only: nothing was deleted.");
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaner_sizes_and_kinds() {
        assert_eq!(fmt_size(12), "12 B");
        assert_eq!(fmt_size(1536), "1.5 KB");
        assert_eq!(fmt_size(3 << 30), "3.0 GB");
        assert_eq!(fmt_count(1234567), "1,234,567");
        assert_eq!(fmt_count(12), "12");
        for k in KINDS {
            assert_eq!(Kind::from_key(k.key()), Some(k));
        }
        assert_eq!(KINDS.iter().filter(|k| k.original()).count(), 6);
        assert_eq!(Kind::from_key("cobol"), None);
        let s = Skipped::new(std::path::Path::new("/r/a"), "changed in the last 7 days", "a/src/x.rs");
        assert_eq!(s.text(), "changed in the last 7 days (a/src/x.rs)");
    }
}
