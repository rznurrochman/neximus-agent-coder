//! Temp files and caches (the "Temp & caches" part of the Build cleaner): old entries of /tmp and /var/tmp, the
//! first-level folders of ~/.cache, the Trash (home and mounted drives), the package caches of pacman / apt / dnf and
//! the caches of developer tools (VS Code and its forks, JetBrains IDEs, the pub cache, the Android SDK downloads,
//! ccache, sccache). Only what programs make again: never documents, settings, keyrings or browser profiles.
//!
//! Safety: symlinks are never followed (a link is removed as a link), deletions never cross into another file system,
//! anything open by a running program (its open files and working folders, read from /proc) is left alone, and
//! every place is checked again right before it is deleted (it must still be one this scan may find). What needs
//! root (other users' temp entries, the package caches) goes through the `sudo_run` given to `delete`.
//!
//! The places are in `Env` (`Env::real()` for this machine); the tests give made-up ones.
use super::delete::{Gone, RunLog};
use super::platform::{self, Proc};
use super::size::{allocated, dir_usage};
use super::{fmt_size, Found, Item, Section, Skipped};
use std::cmp::Ordering as CmpOrd;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// What the user ticked.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TempOptions {
    /// this user's old entries of /tmp and /var/tmp
    pub tmp: bool,
    /// how old (days, by the newest change inside); 0 counts as 1
    pub tmp_days: u32,
    /// also root's and other users' old entries (deleted with sudo)
    pub tmp_root: bool,
    pub app_cache: bool,
    pub trash: bool,
    pub packages: bool,
    pub dev: bool,
}

/// Where everything is.
#[derive(Clone, Debug)]
pub struct Env {
    pub home: PathBuf,
    pub uid: u32,
    pub vars: HashMap<String, String>,
    pub tmp_roots: Vec<PathBuf>,
    /// folders whose subfolders are mounted drives (their .Trash-<uid>)
    pub mount_roots: Vec<PathBuf>,
    pub pacman_dir: PathBuf,
    pub pacman_lock: PathBuf,
    pub apt_dir: PathBuf,
    pub dnf_dirs: Vec<PathBuf>,
    /// where programs are looked for (PATH)
    pub path: Vec<PathBuf>,
    pub proc_root: PathBuf,
    /// seconds since the epoch
    pub now: i64,
}

impl Env {
    /// This machine and this user.
    pub fn real() -> Env {
        let uid = unsafe { libc::geteuid() };
        let user = std::env::var("USER").ok().filter(|u| !u.trim().is_empty()).unwrap_or_else(|| user_name(uid));
        let path = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
        Env {
            home: crate::store::home(),
            uid,
            vars: std::env::vars().collect(),
            tmp_roots: vec![PathBuf::from("/tmp"), PathBuf::from("/var/tmp")],
            mount_roots: vec![PathBuf::from(format!("/run/media/{user}")), PathBuf::from(format!("/media/{user}")), PathBuf::from("/media"), PathBuf::from("/mnt")],
            pacman_dir: PathBuf::from("/var/cache/pacman/pkg"),
            pacman_lock: PathBuf::from("/var/lib/pacman/db.lck"),
            apt_dir: PathBuf::from("/var/cache/apt/archives"),
            dnf_dirs: vec![PathBuf::from("/var/cache/dnf"), PathBuf::from("/var/cache/libdnf5")],
            path,
            proc_root: PathBuf::from("/proc"),
            now: super::now_ms() / 1000,
        }
    }
    /// An environment variable naming a folder (empty or relative: not a place).
    fn var(&self, k: &str) -> Option<PathBuf> {
        self.vars.get(k).map(|v| v.trim()).filter(|v| !v.is_empty()).map(PathBuf::from).filter(|p| p.is_absolute())
    }
    fn cache_home(&self) -> PathBuf {
        self.var("XDG_CACHE_HOME").unwrap_or_else(|| self.home.join(".cache"))
    }
    fn config_home(&self) -> PathBuf {
        self.var("XDG_CONFIG_HOME").unwrap_or_else(|| self.home.join(".config"))
    }
    fn data_home(&self) -> PathBuf {
        self.var("XDG_DATA_HOME").unwrap_or_else(|| self.home.join(".local/share"))
    }
    /// A program on the PATH.
    fn which(&self, name: &str) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        self.path.iter().map(|d| d.join(name)).find(|p| std::fs::metadata(p).map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0).unwrap_or(false))
    }
}

/// The name of a user id (/etc/passwd), else the number.
fn user_name(uid: u32) -> String {
    if let Ok(text) = std::fs::read_to_string("/etc/passwd") {
        for l in text.lines() {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() > 2 && f[2].parse::<u32>().ok() == Some(uid) {
                return f[0].to_string();
            }
        }
    }
    uid.to_string()
}

// ---------------------------------------------------------------------------------------------------------------
// Open files

/// The files and folders running programs hold: their open files and working folders ("name (pid N)").
struct Open {
    paths: Vec<(PathBuf, String)>,
}

impl Open {
    fn read(procs: &[Proc], proc_root: &Path) -> Open {
        let mut paths = Vec::new();
        for p in procs {
            let who = format!("{} (pid {})", p.name, p.pid);
            if let Some(c) = &p.cwd {
                paths.push((c.clone(), who.clone()));
            }
            let Ok(rd) = std::fs::read_dir(proc_root.join(p.pid.to_string()).join("fd")) else { continue };
            for e in rd.flatten() {
                if let Ok(t) = std::fs::read_link(e.path()) {
                    if t.is_absolute() {
                        paths.push((t, who.clone()));
                    }
                }
            }
        }
        Open { paths }
    }
    /// Who holds something at or under `path`.
    fn users(&self, path: &Path) -> Vec<String> {
        let set: BTreeSet<&String> = self.paths.iter().filter(|(p, _)| p.starts_with(path)).map(|(_, w)| w).collect();
        set.into_iter().cloned().collect()
    }
}

/// Who uses `path`: programs holding it open (or working in it) and the running programs named `tools`.
fn busy(open: &Open, procs: &[Proc], path: &Path, tools: &[&str]) -> Vec<String> {
    let mut v = open.users(path);
    for r in platform::running_named(procs, tools) {
        if !v.contains(&r) {
            v.push(r);
        }
    }
    v
}

fn real_dir(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.file_type().is_dir()).unwrap_or(false)
}

fn item(kind: &str, key: &str, path: &Path, label: String, note: String) -> Item {
    Item {
        id: format!("t:{kind}:{key}"),
        section: Some(Section::Temp),
        kind: kind.into(),
        path: path.to_string_lossy().into_owned(),
        label,
        note,
        ..Default::default()
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Scan

/// What the ticked options find, measured. Blocking.
pub fn scan(o: &TempOptions, procs: &[Proc], cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> Found {
    scan_in(o, &Env::real(), procs, cancel, progress)
}

pub(crate) fn scan_in(o: &TempOptions, env: &Env, procs: &[Proc], cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> Found {
    let mut found = Found::default();
    let open = Open::read(procs, &env.proc_root);
    if o.tmp || o.tmp_root {
        progress("Looking at the temp folders");
        scan_tmp(o, env, &open, cancel, &mut found);
    }
    if o.app_cache && !cancel.load(Ordering::Relaxed) {
        progress("Looking at the app caches");
        scan_app_cache(env, &open, procs, cancel, &mut found);
    }
    if o.dev && !cancel.load(Ordering::Relaxed) {
        progress("Looking at the developer tools' caches");
        scan_dev(env, &open, procs, cancel, &mut found);
    }
    if o.trash && !cancel.load(Ordering::Relaxed) {
        progress("Looking at the Trash");
        scan_trash(env, cancel, &mut found);
    }
    if o.packages && !cancel.load(Ordering::Relaxed) {
        progress("Looking at the package caches");
        scan_packages(env, procs, &mut found);
    }
    found
}

/// Root needed to delete it: other users' temp entries, the package caches.
pub fn needs_sudo(item: &Item) -> bool {
    item.section == Some(Section::Temp) && matches!(item.kind.as_str(), "tmp-root" | "pkgcache")
}

// --- /tmp, /var/tmp ---------------------------------------------------------------------------------------------

/// Entries of a temp folder that belong to the session or to services, never offered.
fn special_tmp(name: &str) -> bool {
    const EXACT: &[&str] = &["lost+found", "snap-private-tmp", ".X11-unix", ".ICE-unix", ".XIM-unix", ".font-unix", ".Test-unix", "tracker-extract-files", "screens", "uscreens"];
    const PREFIX: &[&str] = &["systemd-private-", "ssh-", "tmux-", "pulse-", "keyring-", "gpg-", "runtime-", "wayland-", "dbus-", "krb5cc", "xdg-", "orbit-", ".X", "sddm", "lightdm", "kde-", "plasma-", "akonadi", "gdm", "mutter", "pipewire", "ksocket", "xauth", "serverauth", "screen-", "vboxguest", "nvidia", "fcitx", "ibus", "emacs", "nvim", "vscode-ipc", "neximus", "nx-"];
    EXACT.contains(&name) || PREFIX.iter().any(|p| name.starts_with(p)) || name.ends_with("-unix") || name.ends_with(".lock") || name.ends_with("-lock") || name.ends_with(".pid") || name.ends_with(".sock")
}

/// The newest change of one entry (files: also read; folders: not their reading, a scan reads them).
fn entry_time(m: &std::fs::Metadata) -> i64 {
    let t = m.mtime().max(m.ctime());
    if m.file_type().is_dir() {
        t
    } else {
        t.max(m.atime())
    }
}

#[derive(Default)]
struct Walk {
    bytes: u64,
    files: u64,
    newest: i64,
    newest_path: PathBuf,
    /// a socket, pipe or device inside
    special: Option<PathBuf>,
    /// a folder of another file system inside
    mount: Option<PathBuf>,
    unreadable: Option<PathBuf>,
}

/// Everything under `top` (not following links, not entering other file systems).
fn walk(top: &Path, m: &std::fs::Metadata, dev: u64, cancel: &AtomicBool) -> Walk {
    let mut w = Walk { newest: entry_time(m), newest_path: top.to_path_buf(), ..Default::default() };
    if !m.file_type().is_dir() {
        w.bytes = allocated(m);
        w.files = 1;
        return w;
    }
    let mut stack = vec![top.to_path_buf()];
    while let Some(d) = stack.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let rd = match std::fs::read_dir(&d) {
            Ok(r) => r,
            Err(_) => {
                w.unreadable.get_or_insert(d.clone());
                continue;
            }
        };
        for e in rd.flatten() {
            let p = e.path();
            let Ok(cm) = std::fs::symlink_metadata(&p) else {
                w.unreadable.get_or_insert(p.clone());
                continue;
            };
            let t = entry_time(&cm);
            if t > w.newest {
                w.newest = t;
                w.newest_path = p.clone();
            }
            let ft = cm.file_type();
            if ft.is_dir() {
                if cm.dev() != dev {
                    w.mount.get_or_insert(p);
                } else {
                    stack.push(p);
                }
                continue;
            }
            if ft.is_socket() || ft.is_fifo() || ft.is_char_device() || ft.is_block_device() {
                w.special.get_or_insert(p.clone());
            }
            w.bytes += allocated(&cm);
            w.files += 1;
        }
    }
    w
}

fn rel_to(p: &Path, base: &Path) -> String {
    p.strip_prefix(base).ok().filter(|r| !r.as_os_str().is_empty()).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

fn scan_tmp(o: &TempOptions, env: &Env, open: &Open, cancel: &AtomicBool, found: &mut Found) {
    let days = o.tmp_days.max(1) as i64;
    let cutoff = env.now - days * 86_400;
    let mut names: HashMap<u32, String> = HashMap::new();
    let mut others_hidden = 0usize;
    for root in &env.tmp_roots {
        let Ok(rm) = std::fs::symlink_metadata(root) else { continue };
        if !rm.file_type().is_dir() {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(root) else {
            found.notes.push(format!("{} cannot be read.", root.display()));
            continue;
        };
        let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        entries.sort();
        for p in entries {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if special_tmp(&name) {
                continue;
            }
            let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
            let ft = m.file_type();
            if !(ft.is_file() || ft.is_dir() || ft.is_symlink()) {
                continue;
            }
            let mine = m.uid() == env.uid;
            if mine && !o.tmp {
                continue;
            }
            if !mine && !o.tmp_root {
                if entry_time(&m) < cutoff {
                    others_hidden += 1;
                }
                continue;
            }
            if ft.is_dir() && m.dev() != rm.dev() {
                found.skipped.push(Skipped::new(&p, "a mount point (another file system)", ""));
                continue;
            }
            let w = walk(&p, &m, rm.dev(), cancel);
            if let Some(u) = &w.unreadable {
                let why = if mine { "parts of it cannot be read: its age is unknown" } else { "cannot be read without root: its age is unknown" };
                found.skipped.push(Skipped::new(&p, why, &rel_to(u, root)));
                continue;
            }
            if let Some(s) = &w.special {
                found.skipped.push(Skipped::new(&p, "holds a socket or pipe: a program may be using it", &rel_to(s, root)));
                continue;
            }
            if let Some(mp) = &w.mount {
                found.skipped.push(Skipped::new(&p, "holds another file system", &rel_to(mp, root)));
                continue;
            }
            if w.newest > cutoff {
                found.skipped.push(Skipped::new(&p, &format!("changed in the last {days} day{}", if days == 1 { "" } else { "s" }), &rel_to(&w.newest_path, root)));
                continue;
            }
            let users = open.users(&p);
            if !users.is_empty() {
                found.skipped.push(Skipped::new(&p, "open by a running program", &users.join(", ")));
                continue;
            }
            let age = ((env.now - w.newest) / 86_400).max(0);
            let what = if ft.is_dir() {
                "temporary folder"
            } else if ft.is_symlink() {
                "temporary link (only the link is removed)"
            } else {
                "temporary file"
            };
            let mut it = if mine {
                item("tmp", &p.to_string_lossy(), &p, p.to_string_lossy().into_owned(), format!("{what}, nothing in it changed for {age} days; the program that made it makes it again if needed"))
            } else {
                let owner = names.entry(m.uid()).or_insert_with(|| user_name(m.uid())).clone();
                let mut it = item(
                    "tmp-root",
                    &p.to_string_lossy(),
                    &p,
                    format!("{} (owner: {owner})", p.to_string_lossy()),
                    format!("{what} of {owner}, nothing in it changed for {age} days; needs sudo (rm -rf --one-file-system). Files open by other users' programs cannot be seen without root: only its age protects it"),
                );
                it.project = owner;
                it
            };
            it.root = root.to_string_lossy().into_owned();
            it.size = w.bytes;
            it.files = w.files;
            found.items.push(it);
        }
    }
    if others_hidden > 0 {
        found.notes.push(format!("{others_hidden} old temp entr{} of root or other users not shown (tick \"also root's and other users'\" to see them).", if others_hidden == 1 { "y" } else { "ies" }));
    }
}

// --- ~/.cache ---------------------------------------------------------------------------------------------------

const BROWSER: &str = "the browser's web cache: pages and pictures are downloaded again (the profile, bookmarks, passwords and logins are elsewhere and kept)";
const SHADERS: &str = "compiled GPU shaders: games and apps compile them again (their first start is slower)";
const AUTO: &str = "made again automatically when needed";

/// Known folders of ~/.cache: (folder, name, programs that use it, note).
const KNOWN: &[(&str, &str, &[&str], &str)] = &[
    ("thumbnails", "Thumbnails (picture previews)", &[], "previews of pictures and videos; file managers make them again when they show a folder"),
    ("mozilla", "Firefox cache", &["firefox", "firefox-bin", "GeckoMain"], BROWSER),
    ("librewolf", "LibreWolf cache", &["librewolf"], BROWSER),
    ("google-chrome", "Google Chrome cache", &["chrome"], BROWSER),
    ("google-chrome-beta", "Google Chrome Beta cache", &["chrome"], BROWSER),
    ("chromium", "Chromium cache", &["chromium", "chrome"], BROWSER),
    ("BraveSoftware", "Brave cache", &["brave", "brave-browser"], BROWSER),
    ("vivaldi", "Vivaldi cache", &["vivaldi-bin", "vivaldi"], BROWSER),
    ("microsoft-edge", "Microsoft Edge cache", &["msedge"], BROWSER),
    ("opera", "Opera cache", &["opera"], BROWSER),
    ("mesa_shader_cache", "Mesa shader cache", &[], SHADERS),
    ("mesa_shader_cache_db", "Mesa shader cache", &[], SHADERS),
    ("nvidia", "NVIDIA shader cache", &[], SHADERS),
    ("fontconfig", "Font cache", &[], "fontconfig makes it again automatically (the first start of apps is a bit slower)"),
    ("typescript", "TypeScript cache (editors' type downloads)", &["tsserver"], "type packages downloaded by editors; downloaded again when needed"),
    ("node-gyp", "node-gyp headers", &[], "Node.js headers for native modules; downloaded again when one is built"),
    ("electron", "Electron downloads", &[], "Electron builds downloaded by npm installs; downloaded again when needed"),
    ("electron-builder", "electron-builder downloads", &[], "packaging tools; downloaded again when needed"),
    ("yay", "yay build files (AUR)", &["yay"], "AUR packages built before; built again when installed or updated"),
    ("paru", "paru build files (AUR)", &["paru"], "AUR packages built before; built again when installed or updated"),
    ("pnpm", "pnpm metadata cache", &["pnpm"], AUTO),
    ("deno", "Deno cache", &["deno"], AUTO),
    ("bazel", "Bazel cache", &["bazel"], AUTO),
    ("ms-playwright", "Playwright browsers", &[], "test browsers; downloaded again with npx playwright install"),
    ("puppeteer", "Puppeteer browsers", &[], "test browsers; downloaded again with npm install / npx puppeteer browsers install"),
    ("huggingface", "Hugging Face models and datasets", &[], "downloaded again when used (can be large)"),
    ("torch", "PyTorch hub models", &[], "downloaded again when used"),
    ("spotify", "Spotify cache", &["spotify"], "songs kept for playing; streamed again"),
    ("composer", "Composer cache", &["composer"], AUTO),
];

/// A folder of the app cache that is the cleaner's own, the user's tools', or another menu's.
fn own_cache(name: &str) -> bool {
    name.starts_with("neximus") || name.starts_with("nx-")
}

/// The folders under the cache home that the dev part or the Global caches cover.
fn covered_elsewhere(env: &Env) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let globals: Vec<PathBuf> = super::caches::locations(&|k| env.vars.get(k).cloned(), &env.home).into_iter().map(|c| c.path).collect();
    let dev: Vec<PathBuf> = dev_places(env).into_iter().map(|d| d.path).chain([env.cache_home().join("JetBrains")]).collect();
    (globals, dev)
}

/// Why a first-level folder of the cache home is not an app cache item (None: it is one).
fn app_cache_excluded(covered: &(Vec<PathBuf>, Vec<PathBuf>), dir: &Path) -> Option<&'static str> {
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if own_cache(&name) {
        return Some("own");
    }
    let (globals, dev) = covered;
    if dev.iter().any(|d| d.starts_with(dir) || dir.starts_with(d)) {
        return Some("dev");
    }
    if globals.iter().any(|g| g.starts_with(dir) || dir.starts_with(g)) {
        return Some("global");
    }
    None
}

fn known(name: &str) -> Option<&'static (&'static str, &'static str, &'static [&'static str], &'static str)> {
    KNOWN.iter().find(|k| k.0 == name)
}

fn scan_app_cache(env: &Env, open: &Open, procs: &[Proc], cancel: &AtomicBool, found: &mut Found) {
    let ch = env.cache_home();
    let Ok(rd) = std::fs::read_dir(&ch) else { return };
    let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| real_dir(p)).collect();
    dirs.sort();
    let covered = covered_elsewhere(env);
    for d in dirs {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match app_cache_excluded(&covered, &d) {
            Some("global") => {
                found.skipped.push(Skipped::new(&d, "listed under Global caches", ""));
                continue;
            }
            Some(_) => continue,
            None => {}
        }
        let k = known(&name);
        let users = busy(open, procs, &d, k.map(|k| k.2).unwrap_or(&[]));
        if !users.is_empty() {
            found.skipped.push(Skipped::new(&d, "in use by a running program", &users.join(", ")));
            continue;
        }
        let (bytes, files) = dir_usage(&d, cancel);
        if files == 0 {
            continue;
        }
        let (label, note) = match k {
            Some(k) => (k.1.to_string(), k.3.to_string()),
            None => (format!("{name} (app cache)"), format!("the cache of {name}; it makes it again when needed")),
        };
        let mut it = item("appcache", &d.to_string_lossy(), &d, label, note);
        it.size = bytes;
        it.files = files;
        found.items.push(it);
    }
}

// --- developer tools --------------------------------------------------------------------------------------------

/// One cache folder of a developer tool.
#[derive(Clone, Debug)]
struct DevPlace {
    path: PathBuf,
    label: String,
    note: String,
    tools: Vec<String>,
    /// the folder whose open files mean the tool runs (the editor's whole config folder)
    guard: PathBuf,
    /// names inside `path` that are kept (Some: the folder is emptied instead of removed)
    keep: Option<&'static [&'static str]>,
    /// the reason when it is busy
    running: String,
}

impl DevPlace {
    fn tool_names(&self) -> Vec<&str> {
        self.tools.iter().map(|s| s.as_str()).collect()
    }
}

/// VS Code and its forks: (config folder, name, process names).
const EDITORS: &[(&str, &str, &[&str])] = &[
    ("Code", "VS Code", &["code"]),
    ("Code - Insiders", "VS Code Insiders", &["code-insiders"]),
    ("Code - OSS", "Code - OSS", &["code-oss"]),
    ("VSCodium", "VSCodium", &["codium", "vscodium"]),
    ("Cursor", "Cursor", &["cursor"]),
];

const EDITOR_SUBS: &[(&str, &str)] = &[
    ("Cache", "web cache of the editor's windows; made again"),
    ("CachedData", "compiled code of the editor; made again on the next start"),
    ("CachedExtensionVSIXs", "downloaded extension packages; downloaded again when an extension is installed or updated"),
    ("Code Cache", "compiled scripts; made again"),
    ("GPUCache", "GPU shader cache; made again"),
    ("logs", "the editor's old logs"),
];

/// JetBrains product folder ("PyCharm2024.3", "IntelliJIdea2025.1") -> its process name ("pycharm", "idea").
fn jetbrains_process(folder: &str) -> String {
    let fam: String = folder.chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>().to_ascii_lowercase();
    match fam.as_str() {
        "intellijidea" | "ideaic" | "ideaiu" => "idea".into(),
        "androidstudio" => "studio".into(),
        _ => fam,
    }
}

/// Every developer-tool cache this user may have (existing real folders).
fn dev_places(env: &Env) -> Vec<DevPlace> {
    let names = |t: &[&str]| t.iter().map(|s| s.to_string()).collect::<Vec<String>>();
    let mut v = Vec::new();
    let cfg = env.config_home();
    for (dir, name, tools) in EDITORS {
        let base = cfg.join(dir);
        for (sub, note) in EDITOR_SUBS {
            v.push(DevPlace { path: base.join(sub), label: format!("{name} · {sub}"), note: (*note).into(), tools: names(tools), guard: base.clone(), keep: None, running: format!("{name} is running") });
        }
    }
    let jb = env.cache_home().join("JetBrains");
    if let Ok(rd) = std::fs::read_dir(&jb) {
        let mut dirs: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| real_dir(p)).collect();
        dirs.sort();
        for d in dirs {
            let name = d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let proc = jetbrains_process(&name);
            let tools = if proc.is_empty() { Vec::new() } else { vec![proc] };
            v.push(DevPlace {
                path: d.clone(),
                label: format!("JetBrains {name} caches"),
                note: "the IDE's indexes, caches and logs: it indexes the projects again on the next start (settings and plugins are elsewhere and kept)".into(),
                tools,
                guard: d.clone(),
                keep: None,
                running: format!("JetBrains {name} is running"),
            });
        }
    }
    let pub_cache = env.var("PUB_CACHE").unwrap_or_else(|| env.home.join(".pub-cache"));
    for (sub, what) in [("hosted", "hosted packages"), ("git", "git packages"), ("_temp", "unfinished downloads")] {
        v.push(DevPlace {
            path: pub_cache.join(sub),
            label: format!("Dart / Flutter pub cache · {what}"),
            note: "packages are downloaded again by flutter pub get / dart pub get; globally activated tools (bin) are kept".into(),
            tools: names(&["dart", "flutter", "pub"]),
            guard: pub_cache.join(sub),
            keep: None,
            running: "Dart or Flutter is running".into(),
        });
    }
    let android = env.var("ANDROID_USER_HOME").unwrap_or_else(|| env.home.join(".android"));
    v.push(DevPlace {
        path: android.join("cache"),
        label: "Android SDK download cache".into(),
        note: "SDK lists and downloads of sdkmanager; fetched again when needed (the emulators in avd are kept)".into(),
        tools: names(&["sdkmanager", "avdmanager"]),
        guard: android.join("cache"),
        keep: None,
        running: "the Android SDK manager is running".into(),
    });
    let ccache = env.var("CCACHE_DIR").unwrap_or_else(|| {
        let old = env.home.join(".ccache");
        if real_dir(&old) {
            old
        } else {
            env.cache_home().join("ccache")
        }
    });
    v.push(DevPlace {
        path: ccache.clone(),
        label: "ccache (C/C++ compiler cache)".into(),
        note: "C/C++ builds are slower until it fills again; its settings (ccache.conf) are kept".into(),
        tools: names(&["ccache"]),
        guard: ccache,
        keep: Some(&["ccache.conf"]),
        running: "ccache is running".into(),
    });
    let sccache = env.var("SCCACHE_DIR").unwrap_or_else(|| env.cache_home().join("sccache"));
    v.push(DevPlace {
        path: sccache.clone(),
        label: "sccache (compiler cache)".into(),
        note: "Rust / C++ builds are slower until it fills again".into(),
        tools: names(&["sccache"]),
        guard: sccache,
        keep: None,
        running: "the sccache server is running (sccache --stop-server stops it)".into(),
    });
    v.retain(|d| real_dir(&d.path));
    v
}

fn scan_dev(env: &Env, open: &Open, procs: &[Proc], cancel: &AtomicBool, found: &mut Found) {
    for d in dev_places(env) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let users = busy(open, procs, &d.guard, &d.tool_names());
        if !users.is_empty() {
            found.skipped.push(Skipped::new(&d.path, &d.running, &users.join(", ")));
            continue;
        }
        let (bytes, files) = usage_without(&d.path, d.keep.unwrap_or(&[]), cancel);
        if files == 0 {
            continue;
        }
        let mut it = item("devcache", &d.path.to_string_lossy(), &d.path, d.label.clone(), d.note.clone());
        it.size = bytes;
        it.files = files;
        found.items.push(it);
    }
}

/// dir_usage of a folder without the entries named in `keep` (first level).
fn usage_without(dir: &Path, keep: &[&str], cancel: &AtomicBool) -> (u64, u64) {
    if keep.is_empty() {
        return dir_usage(dir, cancel);
    }
    let (mut b, mut f) = dir_usage(dir, cancel);
    for k in keep {
        let p = dir.join(k);
        if let Ok(m) = std::fs::symlink_metadata(&p) {
            if m.file_type().is_dir() {
                let (kb, kf) = dir_usage(&p, cancel);
                b = b.saturating_sub(kb);
                f = f.saturating_sub(kf);
            } else {
                b = b.saturating_sub(allocated(&m));
                f = f.saturating_sub(1);
            }
        }
    }
    (b, f)
}

// --- Trash ------------------------------------------------------------------------------------------------------

/// The trash folders of this user: (folder, where it is: None for the home Trash, the drive's name otherwise).
fn trash_places(env: &Env) -> Vec<(PathBuf, Option<String>)> {
    let mut v = vec![(env.data_home().join("Trash"), None)];
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    for root in &env.mount_roots {
        let mut mounts = vec![root.clone()];
        if let Ok(rd) = std::fs::read_dir(root) {
            let mut sub: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| real_dir(p)).collect();
            sub.sort();
            mounts.extend(sub);
        }
        for m in mounts {
            let name = m.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| m.to_string_lossy().into_owned());
            for t in [m.join(format!(".Trash-{}", env.uid)), m.join(".Trash").join(env.uid.to_string())] {
                if real_dir(&t) && seen.insert(t.clone()) {
                    v.push((t, Some(name.clone())));
                }
            }
        }
    }
    v.retain(|(p, _)| real_dir(p));
    v
}

fn scan_trash(env: &Env, cancel: &AtomicBool, found: &mut Found) {
    for (t, drive) in trash_places(env) {
        if cancel.load(Ordering::Relaxed) {
            return;
        }
        let count = std::fs::read_dir(t.join("files")).map(|rd| rd.flatten().count()).unwrap_or(0) as u64;
        let (bytes, files) = dir_usage(&t, cancel);
        if count == 0 && files == 0 {
            continue;
        }
        let n = format!("{count} item{}", if count == 1 { "" } else { "s" });
        let label = match &drive {
            None => format!("Trash ({n})"),
            Some(d) => format!("Trash on {d} ({n})"),
        };
        let mut it = item("trash", &t.to_string_lossy(), &t, label, "deleted files waiting in the Trash: emptying it removes them for good".into());
        it.size = bytes;
        it.files = files;
        found.items.push(it);
    }
}

// --- package caches ---------------------------------------------------------------------------------------------

const PKG_MANAGERS: &[&str] = &["pacman", "paru", "yay", "pamac", "pamac-daemon", "apt", "apt-get", "aptitude", "dpkg", "unattended-upgr", "dnf", "dnf5", "yum", "rpm", "packagekitd"];

/// "foo-bar-1.2-3-x86_64.pkg.tar.zst" -> ("foo-bar", "1.2-3", "x86_64").
fn pacman_parts(file: &str) -> Option<(String, String, String)> {
    let at = file.find(".pkg.tar")?;
    let mut it = file[..at].rsplitn(4, '-');
    let arch = it.next()?;
    let rel = it.next()?;
    let ver = it.next()?;
    let name = it.next()?;
    if name.is_empty() || ver.is_empty() || rel.is_empty() {
        return None;
    }
    Some((name.into(), format!("{ver}-{rel}"), arch.into()))
}

/// pacman's version order (alpm_pkg_vercmp: epoch, version, release; rpmvercmp segments).
pub(crate) fn vercmp(a: &str, b: &str) -> CmpOrd {
    fn split(v: &str) -> (u64, &str, &str) {
        let (epoch, rest) = match v.split_once(':') {
            Some((e, r)) if e.chars().all(|c| c.is_ascii_digit()) => (e.parse().unwrap_or(0), r),
            _ => (0, v),
        };
        match rest.rsplit_once('-') {
            Some((ver, rel)) => (epoch, ver, rel),
            None => (epoch, rest, ""),
        }
    }
    let (ea, va, ra) = split(a);
    let (eb, vb, rb) = split(b);
    ea.cmp(&eb).then_with(|| rpmvercmp(va, vb)).then_with(|| if ra.is_empty() || rb.is_empty() { CmpOrd::Equal } else { rpmvercmp(ra, rb) })
}

fn rpmvercmp(a: &str, b: &str) -> CmpOrd {
    if a == b {
        return CmpOrd::Equal;
    }
    let (mut x, mut y) = (a.as_bytes(), b.as_bytes());
    loop {
        while !x.is_empty() && !x[0].is_ascii_alphanumeric() {
            x = &x[1..];
        }
        while !y.is_empty() && !y[0].is_ascii_alphanumeric() {
            y = &y[1..];
        }
        if x.is_empty() || y.is_empty() {
            break;
        }
        let num = x[0].is_ascii_digit();
        let take = |s: &[u8]| s.iter().take_while(|c| if num { c.is_ascii_digit() } else { c.is_ascii_alphabetic() }).count();
        let (nx, ny) = (take(x), take(y));
        if ny == 0 {
            // a number is newer than letters
            return if num { CmpOrd::Greater } else { CmpOrd::Less };
        }
        let (sx, sy) = (&x[..nx], &y[..ny]);
        let c = if num {
            let tx = std::str::from_utf8(sx).unwrap_or("").trim_start_matches('0');
            let ty = std::str::from_utf8(sy).unwrap_or("").trim_start_matches('0');
            tx.len().cmp(&ty.len()).then_with(|| tx.cmp(ty))
        } else {
            sx.cmp(sy)
        };
        if c != CmpOrd::Equal {
            return c;
        }
        x = &x[nx..];
        y = &y[ny..];
    }
    match (x.is_empty(), y.is_empty()) {
        (true, true) => CmpOrd::Equal,
        // what is left wins, unless it is letters ("1.0" > "1.0rc")
        (true, false) => {
            if y[0].is_ascii_alphabetic() {
                CmpOrd::Greater
            } else {
                CmpOrd::Less
            }
        }
        (false, true) => {
            if x[0].is_ascii_alphabetic() {
                CmpOrd::Less
            } else {
                CmpOrd::Greater
            }
        }
        (false, false) => CmpOrd::Equal,
    }
}

/// The package files of `dir` older than the 2 newest versions of each package (with their signatures).
fn pacman_old(dir: &Path) -> Vec<PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut groups: BTreeMap<(String, String), Vec<(String, PathBuf)>> = BTreeMap::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".sig") || !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        if let Some((n, v, a)) = pacman_parts(&name) {
            groups.entry((n, a)).or_default().push((v, e.path()));
        }
    }
    let mut out = Vec::new();
    for (_, mut list) in groups {
        list.sort_by(|a, b| vercmp(&b.0, &a.0));
        for (_, p) in list.into_iter().skip(2) {
            let sig = PathBuf::from(format!("{}.sig", p.to_string_lossy()));
            out.push(p);
            if std::fs::symlink_metadata(&sig).map(|m| m.is_file()).unwrap_or(false) {
                out.push(sig);
            }
        }
    }
    out.sort();
    out
}

/// What `paccache -dk2` would remove (its dry run, full paths), None when it cannot be asked.
fn paccache_dry(env: &Env, dir: &Path) -> Option<Vec<PathBuf>> {
    let pc = env.which("paccache")?;
    let out = std::process::Command::new(pc)
        .args(["-d", "-vv", "-z", "--nocolor", "-k2", "-c"])
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut v: Vec<PathBuf> = text
        .split(['\0', '\n'])
        .map(|s| s.trim())
        .filter(|s| s.starts_with('/') && s.contains(".pkg.tar"))
        .map(PathBuf::from)
        .filter(|p| p.parent() == Some(dir))
        .collect();
    v.sort();
    v.dedup();
    Some(v)
}

fn files_size(files: &[PathBuf]) -> u64 {
    files.iter().filter_map(|p| std::fs::symlink_metadata(p).ok()).map(|m| allocated(&m)).sum()
}

/// The files of `dir` (any depth) ending with `ext`.
fn files_with(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() && e.file_name().to_string_lossy().ends_with(ext) {
                out.push(e.path());
            }
        }
    }
    out.sort();
    out
}

fn pkg_busy(env: &Env, procs: &[Proc], kind: &str) -> Option<String> {
    if kind == "pacman" && env.pacman_lock.exists() {
        return Some(format!("pacman is running (its lock file {} exists)", env.pacman_lock.display()));
    }
    let running = platform::running_named(procs, PKG_MANAGERS);
    if running.is_empty() {
        None
    } else {
        Some(running.join(", "))
    }
}

fn scan_packages(env: &Env, procs: &[Proc], found: &mut Found) {
    // pacman
    if real_dir(&env.pacman_dir) {
        let dir = &env.pacman_dir;
        if let Some(why) = pkg_busy(env, procs, "pacman") {
            found.skipped.push(Skipped::new(dir, "the package manager is running", &why));
        } else {
            let (files, by) = match paccache_dry(env, dir) {
                Some(v) => (v, "paccache -rk2"),
                None => (pacman_old(dir), "removing the older files"),
            };
            if !files.is_empty() {
                let pkgs = files.iter().filter(|p| !p.to_string_lossy().ends_with(".sig")).count();
                let mut it = item(
                    "pkgcache",
                    "pacman",
                    dir,
                    "pacman package cache (keeps the 2 newest versions)".into(),
                    format!("{pkgs} older package file{} ({by}); only needed to go back to an old version. Needs sudo", if pkgs == 1 { "" } else { "s" }),
                );
                it.size = files_size(&files);
                it.files = files.len() as u64;
                found.items.push(it);
            }
        }
    }
    // apt
    if real_dir(&env.apt_dir) && env.which("apt-get").is_some() {
        let debs = files_with(&env.apt_dir, ".deb");
        if !debs.is_empty() {
            if let Some(why) = pkg_busy(env, procs, "apt") {
                found.skipped.push(Skipped::new(&env.apt_dir, "the package manager is running", &why));
            } else {
                let mut it = item("pkgcache", "apt", &env.apt_dir, "apt package cache (downloaded .deb files)".into(), format!("{} downloaded package{} (apt-get clean); downloaded again when installed. Needs sudo", debs.len(), if debs.len() == 1 { "" } else { "s" }));
                it.size = files_size(&debs);
                it.files = debs.len() as u64;
                found.items.push(it);
            }
        }
    }
    // dnf
    if env.which("dnf").is_some() {
        for d in env.dnf_dirs.iter().filter(|d| real_dir(d)) {
            let rpms = files_with(d, ".rpm");
            if rpms.is_empty() {
                continue;
            }
            if let Some(why) = pkg_busy(env, procs, "dnf") {
                found.skipped.push(Skipped::new(d, "the package manager is running", &why));
                continue;
            }
            let mut it = item("pkgcache", &format!("dnf:{}", d.to_string_lossy()), d, "dnf package cache (downloaded .rpm files)".into(), format!("{} downloaded package{} (dnf clean packages); downloaded again when installed. Needs sudo", rpms.len(), if rpms.len() == 1 { "" } else { "s" }));
            it.size = files_size(&rpms);
            it.files = rpms.len() as u64;
            found.items.push(it);
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Delete

/// Deletes one item of this part (checked again first) and writes it to `log`. `sudo_run` runs a command as root:
/// its first word is the program ("rm", "paccache", "apt-get", "dnf"); Ok is its output (exit code 0).
pub fn delete(item: &Item, log: &RunLog, sudo_run: &dyn Fn(&[&str]) -> Result<String, String>) -> Gone {
    delete_in(item, log, sudo_run, &Env::real(), &platform::processes())
}

pub(crate) fn delete_in(item: &Item, log: &RunLog, sudo_run: &dyn Fn(&[&str]) -> Result<String, String>, env: &Env, procs: &[Proc]) -> Gone {
    let path = PathBuf::from(&item.path);
    let g = if !path.is_absolute() || path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        Gone::Skipped("not a clean absolute path".into())
    } else {
        match item.kind.as_str() {
            "tmp" => delete_tmp(&path, env, procs),
            "tmp-root" => delete_tmp_root(&path, env, sudo_run),
            "appcache" => delete_app_cache(&path, env, procs),
            "devcache" => delete_dev(&path, env, procs),
            "trash" => delete_trash(&path, env),
            "pkgcache" => delete_packages(item, &path, env, procs, sudo_run),
            _ => Gone::Skipped("not a temp or cache item".into()),
        }
    };
    let g = match g {
        Gone::All(_) => Gone::All(item.size),
        g => g,
    };
    match &g {
        Gone::All(n) => log.line(&format!("DELETED  {:>10}  [{}] {} {}", fmt_size(*n), item.kind, item.label, item.path)),
        Gone::Partly(errs) => {
            log.line(&format!("PARTIAL  {:>10}  [{}] {} {}", fmt_size(item.size), item.kind, item.label, item.path));
            for e in errs.iter().take(20) {
                log.line(&format!("    {e}"));
            }
            if errs.len() > 20 {
                log.line(&format!("    … and {} more", errs.len() - 20));
            }
        }
        Gone::Failed(e) => log.line(&format!("FAILED   [{}] {} {} ({e})", item.kind, item.label, item.path)),
        Gone::Skipped(e) => log.line(&format!("SKIPPED  {} ({e})", item.path)),
    }
    g
}

/// Removes `path` (a file, a link or a folder with everything in it), never following links and never entering
/// another file system. With `keep` the folder itself stays, emptied but for the names in it (first level).
fn remove_one_fs(path: &Path, keep: Option<&[&str]>) -> Vec<String> {
    let mut errs = Vec::new();
    let m = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => return vec![format!("{}: {e}", path.display())],
    };
    if !m.file_type().is_dir() {
        if let Err(e) = std::fs::remove_file(path) {
            errs.push(format!("{}: {e}", path.display()));
        }
        return errs;
    }
    let dev = m.dev();
    let Some(keep) = keep else {
        remove_inner(path, dev, &mut errs);
        return errs;
    };
    {
        match std::fs::read_dir(path) {
            Ok(rd) => {
                for e in rd.flatten() {
                    if !keep.iter().any(|k| e.file_name().to_string_lossy() == *k) {
                        remove_inner(&e.path(), dev, &mut errs);
                    }
                }
            }
            Err(e) => errs.push(format!("{}: {e}", path.display())),
        }
    }
    errs
}

fn remove_inner(path: &Path, dev: u64, errs: &mut Vec<String>) {
    let m = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            errs.push(format!("{}: {e}", path.display()));
            return;
        }
    };
    if !m.file_type().is_dir() {
        if let Err(e) = std::fs::remove_file(path) {
            errs.push(format!("{}: {e}", path.display()));
        }
        return;
    }
    if m.dev() != dev {
        errs.push(format!("{}: another file system, left alone", path.display()));
        return;
    }
    match std::fs::read_dir(path) {
        Ok(rd) => {
            for e in rd {
                match e {
                    Ok(e) => remove_inner(&e.path(), dev, errs),
                    Err(e) => errs.push(format!("{}: {e}", path.display())),
                }
            }
        }
        Err(e) => errs.push(format!("{}: {e}", path.display())),
    }
    if let Err(e) = std::fs::remove_dir(path) {
        errs.push(format!("{}: {e}", path.display()));
    }
}

fn gone(errs: Vec<String>) -> Gone {
    if errs.is_empty() {
        Gone::All(0)
    } else {
        Gone::Partly(errs)
    }
}

/// The temp folder `path` is directly in (None: not an entry of a temp folder, or a special one).
fn tmp_root_of<'a>(path: &Path, env: &'a Env) -> Option<&'a PathBuf> {
    let name = path.file_name()?.to_string_lossy().into_owned();
    if special_tmp(&name) {
        return None;
    }
    env.tmp_roots.iter().find(|r| path.parent() == Some(r.as_path()))
}

fn delete_tmp(path: &Path, env: &Env, procs: &[Proc]) -> Gone {
    let Some(root) = tmp_root_of(path, env) else { return Gone::Skipped("not an entry of a temp folder".into()) };
    let (Ok(rm), Ok(m)) = (std::fs::symlink_metadata(root), std::fs::symlink_metadata(path)) else { return Gone::Skipped("gone already".into()) };
    if m.uid() != env.uid {
        return Gone::Skipped("not yours any more".into());
    }
    let ft = m.file_type();
    if !(ft.is_file() || ft.is_dir() || ft.is_symlink()) {
        return Gone::Skipped("a socket or pipe".into());
    }
    if ft.is_dir() && m.dev() != rm.dev() {
        return Gone::Skipped("a mount point".into());
    }
    let w = walk(path, &m, rm.dev(), &AtomicBool::new(false));
    if w.special.is_some() {
        return Gone::Skipped("holds a socket or pipe now".into());
    }
    if w.mount.is_some() {
        return Gone::Skipped("holds another file system".into());
    }
    let users = Open::read(procs, &env.proc_root).users(path);
    if !users.is_empty() {
        return Gone::Skipped(format!("open by {}", users.join(", ")));
    }
    gone(remove_one_fs(path, None))
}

fn delete_tmp_root(path: &Path, env: &Env, sudo_run: &dyn Fn(&[&str]) -> Result<String, String>) -> Gone {
    if tmp_root_of(path, env).is_none() {
        return Gone::Skipped("not an entry of a temp folder".into());
    }
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_file() || m.file_type().is_dir() || m.file_type().is_symlink() => {}
        Ok(_) => return Gone::Skipped("a socket or pipe".into()),
        Err(_) => return Gone::Skipped("gone already".into()),
    }
    let p = path.to_string_lossy().into_owned();
    match sudo_run(&["rm", "-rf", "--one-file-system", "--", &p]) {
        Ok(_) => Gone::All(0),
        Err(e) => Gone::Failed(e),
    }
}

fn delete_app_cache(path: &Path, env: &Env, procs: &[Proc]) -> Gone {
    if path.parent() != Some(env.cache_home().as_path()) || !real_dir(path) {
        return Gone::Skipped("not a folder of the app cache".into());
    }
    if app_cache_excluded(&covered_elsewhere(env), path).is_some() {
        return Gone::Skipped("not an app cache folder this part deletes".into());
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let users = busy(&Open::read(procs, &env.proc_root), procs, path, known(&name).map(|k| k.2).unwrap_or(&[]));
    if !users.is_empty() {
        return Gone::Skipped(format!("in use by {}", users.join(", ")));
    }
    gone(remove_one_fs(path, None))
}

fn delete_dev(path: &Path, env: &Env, procs: &[Proc]) -> Gone {
    let Some(d) = dev_places(env).into_iter().find(|d| d.path == path) else { return Gone::Skipped("not a developer cache this part knows".into()) };
    let users = busy(&Open::read(procs, &env.proc_root), procs, &d.guard, &d.tool_names());
    if !users.is_empty() {
        return Gone::Skipped(format!("{}: {}", d.running, users.join(", ")));
    }
    gone(remove_one_fs(path, d.keep))
}

fn delete_trash(path: &Path, env: &Env) -> Gone {
    if !trash_places(env).iter().any(|(t, _)| t == path) {
        return Gone::Skipped("not a Trash folder of yours".into());
    }
    let mut errs = Vec::new();
    for sub in ["files", "info", "expunged"] {
        let d = path.join(sub);
        if real_dir(&d) {
            errs.extend(remove_one_fs(&d, Some(&[])));
        }
    }
    let ds = path.join("directorysizes");
    if std::fs::symlink_metadata(&ds).map(|m| m.is_file()).unwrap_or(false) {
        if let Err(e) = std::fs::remove_file(&ds) {
            errs.push(format!("{}: {e}", ds.display()));
        }
    }
    gone(errs)
}

fn delete_packages(item: &Item, path: &Path, env: &Env, procs: &[Proc], sudo_run: &dyn Fn(&[&str]) -> Result<String, String>) -> Gone {
    let which = item.id.trim_start_matches("t:pkgcache:");
    let kind = which.split(':').next().unwrap_or("");
    if let Some(why) = pkg_busy(env, procs, kind) {
        return Gone::Skipped(format!("the package manager is running: {why}"));
    }
    let run = |args: &[&str]| match sudo_run(args) {
        Ok(_) => Gone::All(0),
        Err(e) => Gone::Failed(e),
    };
    match kind {
        "pacman" if path == env.pacman_dir && real_dir(path) => {
            let dir = path.to_string_lossy().into_owned();
            if env.which("paccache").is_some() {
                return run(&["paccache", "-r", "-k2", "-c", &dir]);
            }
            let files = pacman_old(path);
            if files.is_empty() {
                return Gone::Skipped("no old package versions any more".into());
            }
            let names: Vec<String> = files.iter().map(|p| p.to_string_lossy().into_owned()).collect();
            if names.iter().any(|n| !n.contains(".pkg.tar") || Path::new(n).parent() != Some(path)) {
                return Gone::Skipped("unexpected file in the package list".into());
            }
            let mut args: Vec<&str> = vec!["rm", "-f", "--"];
            args.extend(names.iter().map(|s| s.as_str()));
            run(&args)
        }
        "apt" if path == env.apt_dir && real_dir(path) => run(&["apt-get", "clean"]),
        "dnf" if env.dnf_dirs.iter().any(|d| d == path) && real_dir(path) => run(&["dnf", "clean", "packages"]),
        _ => Gone::Skipped("not a package cache this part knows".into()),
    }
}

#[cfg(test)]
#[path = "temp/tests.rs"]
mod tests;
