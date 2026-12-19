//! Everything Neximus can use on this machine: how to find it, what it is for, which menus need it, and the command
//! that installs it on this distro. Detection blocks (it runs programs): call it off the UI thread.
//!
//! The catalog is in catalog.rs; plan.rs turns a selection into ONE bash script (requirements first, sudo asked once);
//! scripts.rs holds the shell parts (installers that resolve the latest LTS / stable at run time, the shell profile
//! block); php.rs maps the PHP extensions per distro; policy.rs says whether a found version is older than the LTS;
//! json.rs is what the desktop and web pages read.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::distro::{Distro, Family, Gpu};
use std::collections::HashMap;
use crate::os::process::{Command, Stdio};
use std::time::{Duration, Instant};

mod catalog;
// json, php and plan are the API of the Dependencies pages (desktop WP-D2, web WP-D3)
#[allow(dead_code)]
mod json;
#[allow(dead_code)]
mod php;
#[allow(dead_code)]
mod plan;
mod policy;
mod scripts;
#[cfg(test)]
mod tests;

pub use catalog::DEPS;
// the API of the Dependencies pages (desktop WP-D2, web WP-D3)
#[allow(unused_imports)]
pub use json::{catalog_json, status_json};
#[allow(unused_imports)]
pub use php::{php_ext_status, PHP_EXT};
#[allow(unused_imports)]
pub use plan::{plan, Plan, Step};
pub use policy::Policy;

/// (key, English, Indonesian), by function.
pub const GROUPS: &[(&str, &str, &str)] = &[
    ("base", "Base", "Dasar"),
    ("agents", "Agent CLIs", "CLI agen"),
    ("editors", "Editors", "Editor"),
    ("langs", "Languages & runtimes", "Bahasa & runtime"),
    ("build", "Build tools", "Alat build"),
    ("mobile", "Mobile", "Mobile"),
    ("lsp", "Language servers & debuggers", "Language server & debugger"),
    ("quality", "Quality & security", "Kualitas & keamanan"),
    ("containers", "Containers & Kubernetes", "Kontainer & Kubernetes"),
    ("virt", "Virtualization", "Virtualisasi"),
    ("remote", "Network & remote", "Jaringan & remote"),
    ("shell", "Shell", "Shell"),
];

/// The bulk-install presets: (key, English, Indonesian). Items name the presets they belong to (`Dep::presets`);
/// "missing" has no fixed items: the caller picks every item its statuses say is missing.
#[allow(dead_code)] // for the Dependencies pages
pub const PRESETS: &[(&str, &str, &str)] = &[
    ("agent-basics", "Agent coding basics", "Dasar coding dengan agen"),
    ("web-php", "Web PHP", "Web PHP"),
    ("android-flutter", "Android + Flutter", "Android + Flutter"),
    ("dotnet", ".NET", ".NET"),
    ("build-tools", "Build tools (C / C++, CMake, Ninja)", "Alat build (C / C++, CMake, Ninja)"),
    ("windows-exe", "Windows .exe from Python (Wine)", "Windows .exe dari Python (Wine)"),
    ("missing", "Everything missing", "Semua yang belum ada"),
];

/// The items of a preset, in catalog order ("missing" and unknown presets: none, see PRESETS).
#[allow(dead_code)] // for the Dependencies pages
pub fn preset_keys(preset: &str) -> Vec<&'static str> {
    DEPS.iter().filter(|d| d.presets.contains(&preset)).map(|d| d.key).collect()
}

pub enum Check {
    /// any of these programs (the first found gives the version); "~/..." is a file in the home folder (runtimes
    /// installed there are found before the shell profile is read again)
    Bin(&'static [&'static str]),
    /// a program, or one of these files (programs kept outside PATH)
    BinOrFile(&'static str, &'static [&'static str]),
    /// any of these files
    Files(&'static [&'static str]),
    /// a Vulkan driver: a .json in the ICD folders
    Icd,
    /// any of these systemd units is active
    Service(&'static [&'static str]),
    /// the user is in this group
    Group(&'static str),
    /// /dev/kvm can be opened for reading and writing
    Kvm,
    /// a font whose family contains "Nerd Font"
    NerdFont,
    /// a terminal program of the desktop
    Terminal,
    /// a Python module importable by python3
    PyModule(&'static str),
    /// a check of its own (the Android SDK, .NET's SDKs...); the programs a login shell should look for
    Custom(&'static [&'static str], fn(&HashMap<String, String>) -> Status),
}

/// What a family of distros installs: packages, `aur:pkg` (Arch only), `$ command` (a whole command), or "" (not
/// packaged there: `other` is used).
pub struct Pkgs {
    pub arch: &'static str,
    pub debian: &'static str,
    pub fedora: &'static str,
    pub suse: &'static str,
    /// the command anywhere else (or where the family has nothing); "" = none
    pub other: &'static str,
}

pub enum Install {
    Pkg(Pkgs),
    /// the same command everywhere
    Cmd(&'static str),
    /// npm packages (installed with npm -g, into ~/.local when npm's global folder is not writable)
    Npm(&'static str),
    /// an agent CLI of Settings > Agent CLIs (its own installer)
    Agent(&'static str),
    VulkanDriver,
    Terminal,
    /// an installer of scripts.rs: (what to show, the body that runs with the helpers of scripts::PRELUDE), given
    /// the distro and the selected options; None where it cannot install
    Script(fn(&Distro, &[String]) -> Option<(String, String)>),
}

/// A checklist of choices for an item (the PHP extensions): items are (key, English label, ticked by default).
#[allow(dead_code)] // key and label: for the Dependencies pages
pub struct Options {
    pub key: &'static str,
    /// English, Indonesian
    pub label: [&'static str; 2],
    pub items: &'static [(&'static str, &'static str, bool)],
}

impl Options {
    pub fn defaults(&self) -> Vec<String> {
        self.items.iter().filter(|i| i.2).map(|i| i.0.to_string()).collect()
    }
}

#[allow(dead_code)] // requires, presets, lts: read by plan() and the Dependencies pages
pub struct Dep {
    pub key: &'static str,
    pub group: &'static str,
    pub label: &'static str,
    pub check: Check,
    /// the arguments that print the version (empty: none asked)
    pub version: &'static [&'static str],
    /// what Neximus uses it for: English, Indonesian
    pub uses: [&'static str; 2],
    /// the menus that need it (keys of crate::VIEWS)
    pub menus: &'static [&'static str],
    pub install: Install,
    /// what to do after installing: English, Indonesian ("" = nothing)
    pub post: [&'static str; 2],
    /// keys that must be installed first (plan() adds the missing ones and orders by them)
    pub requires: &'static [&'static str],
    /// the PRESETS it belongs to
    pub presets: &'static [&'static str],
    pub options: Option<&'static Options>,
    /// the version policy in one line, English, Indonesian ("" = the distro's package)
    pub lts: [&'static str; 2],
}

pub fn dep(key: &str) -> Option<&'static Dep> {
    DEPS.iter().find(|d| d.key == key)
}

/// A command to show (and copy) and the script the installer runs (they differ for npm).
#[derive(Clone, Debug, PartialEq)]
pub struct Cmd {
    pub shown: String,
    pub script: String,
}

impl Cmd {
    fn same(s: String) -> Cmd {
        Cmd { shown: s.clone(), script: s }
    }
}

fn pkg_cmd(family: Family, pkgs: &str, aur_helper: Option<&str>) -> String {
    match family {
        Family::Arch => match pkgs.strip_prefix("aur:") {
            Some(aur) => match aur_helper {
                Some(h) => format!("{h} -S --needed {aur}"),
                None => {
                    let first = aur.split_whitespace().next().unwrap_or(aur);
                    format!("git clone https://aur.archlinux.org/{first}.git /tmp/{first} && cd /tmp/{first} && makepkg -si")
                }
            },
            None => format!("sudo pacman -S --needed {pkgs}"),
        },
        Family::Debian => format!("sudo apt update && sudo apt install {pkgs}"),
        Family::Fedora => format!("sudo dnf install {pkgs}"),
        Family::Suse => format!("sudo zypper install {pkgs}"),
        Family::Unknown => String::new(),
    }
}

fn npm_script(pkgs: &str) -> String {
    format!(
        "command -v npm >/dev/null || {{ echo \"npm was not found: install Node.js first (Help > Dependencies > Node.js).\"; exit 1; }}\nprefix=$(npm config get prefix)\nif [ -w \"$prefix\" ]; then npm install -g {pkgs}; else echo \"npm's global folder ($prefix) is not writable: installing into ~/.local instead.\"; npm install -g --prefix \"$HOME/.local\" {pkgs}; fi"
    )
}

fn terminal_pkg(desktop: &str) -> &'static str {
    if desktop.contains("kde") {
        "konsole"
    } else if desktop.contains("gnome") {
        "gnome-terminal"
    } else if desktop.contains("xfce") {
        "xfce4-terminal"
    } else {
        "kitty"
    }
}

fn vulkan_pkgs(family: Family, gpus: &[Gpu]) -> String {
    let gpus: Vec<Gpu> = if gpus.is_empty() { vec![Gpu::Amd, Gpu::Intel] } else { gpus.to_vec() };
    let mut v: Vec<&str> = Vec::new();
    for g in gpus {
        let names: &[&str] = match (family, g) {
            (Family::Arch, Gpu::Amd) => &["vulkan-radeon"],
            (Family::Arch, Gpu::Intel) => &["vulkan-intel"],
            (Family::Arch, Gpu::Nvidia) => &["nvidia-utils"],
            (Family::Suse, Gpu::Amd) => &["libvulkan_radeon"],
            (Family::Suse, Gpu::Intel) => &["libvulkan_intel"],
            // NVIDIA on Debian / Fedora / openSUSE: Mesa's NVK, or the proprietary driver (see the steps after)
            (Family::Suse, Gpu::Nvidia) => &["libvulkan_nouveau"],
            (Family::Debian | Family::Fedora, _) => &["mesa-vulkan-drivers"],
            (Family::Unknown, _) => &[],
        };
        for n in names {
            if !v.contains(n) {
                v.push(n);
            }
        }
    }
    v.join(" ")
}

/// The command that installs `d` on `distro`, or None when there is none for it (unknown distro, nothing packaged).
pub fn install_cmd(d: &Dep, distro: &Distro) -> Option<Cmd> {
    let fam = distro.family;
    let helper = distro.aur_helper.as_deref();
    match &d.install {
        Install::Cmd(c) => Some(Cmd::same(c.to_string())),
        Install::Npm(pkgs) => Some(Cmd { shown: format!("npm install -g {pkgs}"), script: npm_script(pkgs) }),
        Install::Agent(key) => {
            let cli = crate::views::settings::local::clis::agent_cli(key)?;
            Some(Cmd { shown: cli.shown(), script: cli.script() })
        }
        Install::VulkanDriver => {
            let pkgs = vulkan_pkgs(fam, &distro.gpus);
            (!pkgs.is_empty()).then(|| Cmd::same(pkg_cmd(fam, &pkgs, helper)))
        }
        Install::Terminal => (fam != Family::Unknown).then(|| Cmd::same(pkg_cmd(fam, terminal_pkg(&distro.desktop), helper))),
        Install::Script(f) => {
            let opts = d.options.map(Options::defaults).unwrap_or_default();
            let (shown, body) = f(distro, &opts)?;
            Some(Cmd { shown, script: scripts::standalone(&body) })
        }
        Install::Pkg(p) => {
            let s = match fam {
                Family::Arch => p.arch,
                Family::Debian => p.debian,
                Family::Fedora => p.fedora,
                Family::Suse => p.suse,
                Family::Unknown => "",
            };
            if let Some(cmd) = s.strip_prefix("$ ") {
                return Some(Cmd::same(cmd.to_string()));
            }
            if !s.is_empty() {
                return Some(Cmd::same(pkg_cmd(fam, s, helper)));
            }
            (!p.other.is_empty()).then(|| Cmd::same(p.other.to_string()))
        }
    }
}

/// The package names per family, for a distro without a command ("Arch: x · Debian / Ubuntu: y ...").
pub fn package_names(d: &Dep) -> String {
    let Install::Pkg(p) = &d.install else { return String::new() };
    let mut parts = Vec::new();
    for (fam, s) in [(Family::Arch, p.arch), (Family::Debian, p.debian), (Family::Fedora, p.fedora), (Family::Suse, p.suse)] {
        if !s.is_empty() && !s.starts_with("$ ") {
            parts.push(format!("{}: {}", fam.label(), s.trim_start_matches("aur:")));
        }
    }
    parts.join(" · ")
}

// ---------- detection ----------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Unknown,
    Ok,
    /// there, but something is still to do (log out and in...)
    Warn,
    Missing,
}

#[derive(Clone, Debug)]
pub struct Status {
    pub state: State,
    pub version: String,
    /// where it was found, or why it is not right
    pub note: String,
    /// the found version is older than the version policy (see Dep::lts), when cheaply known
    pub policy: Option<Policy>,
}

impl Default for Status {
    fn default() -> Self {
        Status { state: State::Unknown, version: String::new(), note: String::new(), policy: None }
    }
}

#[allow(dead_code)] // for plan() and the Dependencies pages
impl State {
    /// Installed: nothing for plan() to do (Warn = done, a log out and in is still to come).
    pub fn installed(self) -> bool {
        matches!(self, State::Ok | State::Warn)
    }
    pub fn key(self) -> &'static str {
        match self {
            State::Unknown => "unknown",
            State::Ok => "ok",
            State::Warn => "warn",
            State::Missing => "missing",
        }
    }
}

fn ok(version: String, note: String) -> Status {
    Status { state: State::Ok, version, note, policy: None }
}
fn missing(note: &str) -> Status {
    Status { state: State::Missing, version: String::new(), note: note.to_string(), policy: None }
}

/// Standard output and error of a command, or None when it does not start or takes longer than `secs`.
pub fn run(program: &str, args: &[&str], secs: u64) -> Option<String> {
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).env("NO_COLOR", "1");
    crate::views::settings::local::env::clean_command(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() >= Duration::from_secs(secs) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(25)),
            Err(_) => return None,
        }
    }
    let out = child.wait_with_output().ok()?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    Some(s)
}

/// The first meaningful line of a version output, without colours, at most 70 characters.
pub fn version_line(out: &str) -> String {
    let re = regex::Regex::new("\x1b\\[[0-9;?]*[A-Za-z]").unwrap();
    let clean = re.replace_all(out, "");
    let line = clean.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("WARNING") && !l.starts_with("Warning")).unwrap_or("");
    line.chars().take(70).collect()
}

fn icd_files() -> Vec<String> {
    let mut v = Vec::new();
    for dir in ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d", "/usr/local/share/vulkan/icd.d"] {
        if let Ok(rd) = crate::os::fs::read_dir(dir) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.ends_with(".json") {
                    v.push(n.trim_end_matches(".json").to_string());
                }
            }
        }
    }
    v.sort();
    v.dedup();
    v
}

fn user() -> String {
    std::env::var("USER").ok().filter(|u| !u.is_empty()).or_else(|| run("id", &["-un"], 3).map(|s| s.trim().to_string())).unwrap_or_default()
}

/// The status of one dependency. `paths` are the programs a login shell found (name → path).
pub fn check(d: &Dep, paths: &HashMap<String, String>) -> Status {
    let find = |name: &str| match name.strip_prefix("~/") {
        Some(rest) => Some(crate::store::home().join(rest)).filter(|f| f.nx_is_file()).map(|f| f.to_string_lossy().into_owned()),
        None => paths.get(name).cloned().or_else(|| crate::agents::which(name)),
    };
    let with_version = |path: String| {
        let version = if d.version.is_empty() { String::new() } else { run(&path, d.version, 6).map(|o| version_line(&o)).unwrap_or_default() };
        let mut s = ok(version, path);
        s.policy = policy::policy(d.key, &s.version);
        s
    };
    match &d.check {
        Check::Bin(names) => names.iter().find_map(|n| find(n)).map(with_version).unwrap_or_else(|| missing("")),
        Check::BinOrFile(name, files) => find(name).or_else(|| files.iter().find(|f| std::path::Path::new(f).nx_is_file()).map(|f| f.to_string())).map(with_version).unwrap_or_else(|| missing("")),
        Check::Files(files) => files.iter().find(|f| std::path::Path::new(f).nx_exists()).map(|f| ok(String::new(), f.to_string())).unwrap_or_else(|| missing("")),
        Check::Icd => {
            let icds = icd_files();
            if icds.is_empty() {
                missing("/usr/share/vulkan/icd.d")
            } else {
                ok(icds.join(", "), "/usr/share/vulkan/icd.d".into())
            }
        }
        Check::Service(units) => {
            let Some(sc) = find("systemctl") else { return missing("systemctl") };
            for u in units.iter() {
                if run(&sc, &["is-active", u], 5).is_some_and(|o| o.trim() == "active") {
                    return ok("active".into(), u.to_string());
                }
            }
            missing(units[0])
        }
        Check::Group(g) => {
            let now = run("id", &["-nG"], 3).unwrap_or_default();
            if now.split_whitespace().any(|x| x == *g) {
                return ok(String::new(), String::new());
            }
            let u = user();
            let db = if u.is_empty() { String::new() } else { run("id", &["-nG", &u], 3).unwrap_or_default() };
            if db.split_whitespace().any(|x| x == *g) {
                Status { state: State::Warn, version: String::new(), note: "relogin".into(), policy: None }
            } else {
                missing("")
            }
        }
        Check::Kvm => {
            let p = std::ffi::CString::new("/dev/kvm").unwrap();
            if !std::path::Path::new("/dev/kvm").nx_exists() {
                return missing("nokvm");
            }
            if unsafe { libc::access(p.as_ptr(), libc::R_OK | libc::W_OK) } == 0 {
                ok(String::new(), "/dev/kvm".into())
            } else {
                missing("/dev/kvm")
            }
        }
        Check::NerdFont => {
            let Some(fc) = find("fc-list") else { return missing("") };
            let out = run(&fc, &[":", "family"], 8).unwrap_or_default();
            match out.lines().find(|l| l.contains("Nerd Font")) {
                Some(f) => ok(f.split(',').next().unwrap_or(f).trim().chars().take(60).collect(), String::new()),
                None => missing(""),
            }
        }
        Check::Terminal => match crate::desktop::auto_terminal() {
            Some((_, label, path)) => ok(label.to_string(), path),
            None => missing(""),
        },
        Check::PyModule(m) => {
            let Some(py) = find("python3") else { return missing("python3") };
            let code = format!("import {m}; print(getattr({m}, '__version__', ''))");
            match run(&py, &["-c", &code], 8) {
                Some(o) if !o.contains("Error") => ok(version_line(&o), py),
                _ => missing(""),
            }
        }
        Check::Custom(_, f) => f(paths),
    }
}

/// The program names a login shell should look for (the agent CLIs and npm tools live in ~/.local/bin, nvm...).
pub fn program_names(deps: &[&Dep]) -> Vec<&'static str> {
    let mut v = vec!["systemctl", "python3", "fc-list"];
    for d in deps {
        match &d.check {
            Check::Bin(names) => v.extend(names.iter().copied().filter(|n| !n.starts_with("~/"))),
            Check::BinOrFile(n, _) => v.push(n),
            Check::Custom(names, _) => v.extend(names.iter().copied()),
            _ => {}
        }
    }
    v.sort();
    v.dedup();
    v
}

/// Checks the dependencies (in parallel). Blocks: call it off the UI thread.
pub fn check_all(deps: &[&'static Dep]) -> HashMap<String, Status> {
    let names = program_names(deps);
    let paths = crate::views::settings::local::clis::login_shell_paths(&names);
    let paths = std::sync::Arc::new(paths);
    let handles: Vec<_> = deps
        .iter()
        .map(|d| {
            let d: &'static Dep = d;
            let paths = paths.clone();
            std::thread::spawn(move || (d.key.to_string(), check(d, &paths)))
        })
        .collect();
    handles.into_iter().filter_map(|h| h.join().ok()).collect()
}
