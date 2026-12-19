//! The scan of project folders: a port of bersihkan-build.py (its rules, guards and order), with four more kinds
//! that are looked for only when they are chosen (Go, Maven, Gradle, CMake).
//!
//! Under each root every top folder is a project. A folder is recognised only next to its project's marker
//! (Cargo.toml, *.csproj, pubspec.yaml, package.json, pyvenv.cfg, composer.json, go.mod, pom.xml, build.gradle*,
//! CMakeLists.txt); Python's caches are the exception, as in the script. A recognised folder is not entered. Then the
//! guards: projects that are a running process's working folder, projects changed in the last N days (with
//! "incremental": a skipped Rust project still loses target/*/incremental), and folders whose content git tracks.
//! Top folders starting with "_" and the worktrees of coding agents are skipped; symlinks are never followed.
use super::platform::{self, Proc};
use super::{Found, Item, Kind, Skipped};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// Folders never entered (bersihkan-build.py's NO_DESCEND).
pub const NO_DESCEND: [&str; 10] = [".git", "node_modules", "target", ".venv", "venv", "vendor", ".dart_tool", ".gradle", "System Volume Information", "$RECYCLE.BIN"];

pub const R_UNDERSCORE: &str = "folder starts with _";
pub const R_WORKTREE: &str = "agent worktree";
pub const R_BUSY: &str = "project in use by a running process";
pub const R_GIT: &str = "content tracked by git";
pub const R_GIT_UNKNOWN: &str = "git status could not be checked";

pub fn r_recent(days: u32) -> String {
    format!("project changed in the last {days} days")
}

fn no_descend(name: &str) -> bool {
    NO_DESCEND.contains(&name)
}

/// What a scan looks for.
#[derive(Clone, Debug)]
pub struct Params {
    pub roots: Vec<PathBuf>,
    /// skip projects with files or build output changed in the last N days (0: none skipped)
    pub days: u32,
    pub kinds: BTreeSet<Kind>,
    /// with `days`: skipped Rust projects still lose target/*/incremental
    pub incremental: bool,
}

impl Params {
    pub fn check(&self) -> Result<(), String> {
        if self.incremental && self.days == 0 {
            return Err("\"Incremental only\" works together with days (more than 0).".into());
        }
        if self.kinds.is_empty() {
            return Err("Choose at least one kind of project.".into());
        }
        Ok(())
    }
}

/// bersihkan-build.py's root check: the real path, not /, not the home folder, at least two levels deep, a folder.
pub fn check_root(root: &Path, home: &Path) -> Result<PathBuf, String> {
    let real = std::fs::canonicalize(root).map_err(|_| format!("Root refused: {} (no such folder)", root.display()))?;
    let home = std::fs::canonicalize(home).unwrap_or_else(|_| home.to_path_buf());
    let depth = real.components().filter(|c| matches!(c, std::path::Component::Normal(_))).count();
    if real == Path::new("/") || real == home || depth < 2 || !real.is_dir() {
        return Err(format!("Root refused: {} (/, the home folder and folders one level deep are never scanned)", real.display()));
    }
    Ok(real)
}

/// The names in a folder: every entry (the "siblings" of a folder in it) and its real folders (not symlinks). An
/// unreadable folder has none (os.walk skips it).
fn list_dir(dir: &Path) -> (HashSet<String>, Vec<String>) {
    let mut names = HashSet::new();
    let mut dirs = Vec::new();
    let Ok(rd) = std::fs::read_dir(dir) else { return (names, dirs) };
    for e in rd.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            dirs.push(n.clone());
        }
        names.insert(n);
    }
    dirs.sort();
    (names, dirs)
}

fn is_link(p: &Path) -> bool {
    std::fs::symlink_metadata(p).map(|m| m.file_type().is_symlink()).unwrap_or(false)
}

/// The script's classify(): what a folder `name` in `parent` is (empty: nothing). `kinds` turns on the extra kinds
/// (the original ones are recognised whatever is chosen, as in the script: a recognised folder is not entered).
/// `in_flutter`: a pubspec.yaml is next to this folder or above it in the project (Gradle builds of a Flutter app).
pub fn classify(parent: &Path, name: &str, siblings: &HashSet<String>, kinds: &BTreeSet<Kind>, in_flutter: bool) -> Vec<(Kind, PathBuf, String)> {
    let p = parent.join(name);
    let has = |n: &str| siblings.contains(n);
    let js_proj = has("package.json");
    let dart_proj = has("pubspec.yaml");
    let gradle_proj = ["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"].iter().any(|n| has(n));
    let net_proj = siblings.iter().any(|f| f.ends_with(".csproj") || f.ends_with(".vbproj") || f.ends_with(".fsproj"));
    let one = |k: Kind, note: &str| vec![(k, p.clone(), note.to_string())];

    if name == "target" {
        let mut out = Vec::new();
        if has("Cargo.toml") || p.join("CACHEDIR.TAG").exists() {
            // target/debug and target/<triple>/debug; release is kept
            let mut entries: Vec<String> = std::fs::read_dir(&p).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
            entries.sort();
            for e in entries {
                let ep = p.join(&e);
                if is_link(&ep) || !ep.is_dir() {
                    continue;
                }
                if e == "debug" {
                    out.push((Kind::Rust, ep, "target/debug (release kept)".to_string()));
                } else if e.contains('-') && ep.join("debug").is_dir() {
                    out.push((Kind::Rust, ep.join("debug"), format!("target/{e}/debug")));
                }
            }
        } else if kinds.contains(&Kind::Maven) && has("pom.xml") {
            return one(Kind::Maven, "target (Maven)");
        }
        return out;
    }

    if (name == "bin" || name == "obj") && net_proj {
        return one(Kind::Dotnet, name);
    }

    if (name == "build" || name == ".dart_tool") && dart_proj {
        return one(Kind::Flutter, name);
    }
    if (name == "build" || name == ".gradle" || name == ".cxx") && gradle_proj {
        if kinds.contains(&Kind::Gradle) && !in_flutter {
            return one(Kind::Gradle, name);
        }
        return one(Kind::Flutter, &format!("{name} (gradle/android)"));
    }

    if name == "node_modules" && js_proj {
        return one(Kind::Js, name);
    }
    if js_proj && ["dist", "build", ".svelte-kit", ".nuxt", ".output", ".next", ".vite", ".turbo", ".parcel-cache", ".angular", ".vercel"].contains(&name) {
        return one(Kind::Js, name);
    }
    if name == "out" && ["next.config.js", "next.config.mjs", "next.config.ts"].iter().any(|n| has(n)) {
        return one(Kind::Js, "out (next export)");
    }

    if [".venv", "venv", "env"].contains(&name) && p.join("pyvenv.cfg").is_file() {
        return one(Kind::Python, name);
    }
    if ["__pycache__", ".pytest_cache", ".ruff_cache", ".mypy_cache"].contains(&name) {
        return one(Kind::Python, name);
    }

    if name == "vendor" && has("composer.json") && p.join("autoload.php").is_file() {
        return one(Kind::Php, name);
    }
    if name == "vendor" && kinds.contains(&Kind::Go) && has("go.mod") && p.join("modules.txt").is_file() {
        return one(Kind::Go, "vendor (go mod vendor)");
    }
    if kinds.contains(&Kind::Cmake) && has("CMakeLists.txt") && (name.starts_with("cmake-build-") || p.join("CMakeCache.txt").is_file()) {
        return one(Kind::Cmake, name);
    }
    Vec::new()
}

/// A folder found, before the guards: (kind, path, note, top folder).
type Cand = (Kind, PathBuf, String, String);

/// Walks one root (the script's first loop): the candidates and the folders skipped on the way.
fn walk_root(root: &Path, kinds: &BTreeSet<Kind>, cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> (Vec<Cand>, Vec<Skipped>) {
    let mut cands = Vec::new();
    let mut skipped = Vec::new();
    let mut tops: Vec<String> = std::fs::read_dir(root).map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
    tops.sort();
    for top in tops {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let tp = root.join(&top);
        if !tp.is_dir() || is_link(&tp) || no_descend(&top) {
            continue;
        }
        if top.starts_with('_') {
            skipped.push(Skipped::new(&tp, R_UNDERSCORE, ""));
            continue;
        }
        progress(&top);
        // (folder, a pubspec.yaml next to it or above it in the project)
        let mut stack: Vec<(PathBuf, bool)> = vec![(tp.clone(), false)];
        while let Some((dp, flutter_above)) = stack.pop() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let (siblings, dirs) = list_dir(&dp);
            let in_flutter = flutter_above || siblings.contains("pubspec.yaml");
            let mut keep = Vec::new();
            for d in dirs {
                let full = dp.join(&d);
                if d == "worktrees" && dp.file_name().is_some_and(|n| n == ".claude") {
                    skipped.push(Skipped::new(&full, R_WORKTREE, ""));
                    continue;
                }
                let found = classify(&dp, &d, &siblings, kinds, in_flutter);
                if !found.is_empty() {
                    for (k, p, note) in found {
                        if kinds.contains(&k) {
                            cands.push((k, p, note, top.clone()));
                        }
                    }
                    continue; // never into a build folder
                }
                if no_descend(&d) {
                    continue;
                }
                keep.push(full);
            }
            // (depth first, in name order: as os.walk lists them)
            for k in keep.into_iter().rev() {
                stack.push((k, in_flutter));
            }
        }
    }
    (cands, skipped)
}

fn mtime(m: &std::fs::Metadata) -> f64 {
    m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// The first file of the project changed after `cutoff` (build folders and the candidates not entered).
pub fn recent_in_project(project: &Path, cutoff: f64, skip: &HashSet<PathBuf>) -> Option<PathBuf> {
    let mut stack = vec![project.to_path_buf()];
    while let Some(dp) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dp) else { continue };
        let mut entries: Vec<std::fs::DirEntry> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        let mut subdirs = Vec::new();
        for e in entries {
            let name = e.file_name().to_string_lossy().into_owned();
            let path = e.path();
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                if !no_descend(&name) && !["__pycache__", "bin", "obj", "build", "dist"].contains(&name.as_str()) && !skip.contains(&path) {
                    subdirs.push(path);
                }
                continue;
            }
            // a symlink to a folder is a folder for os.walk (and not followed)
            if ft.is_symlink() && path.is_dir() {
                continue;
            }
            if let Ok(m) = std::fs::symlink_metadata(&path) {
                if mtime(&m) > cutoff {
                    return Some(path);
                }
            }
        }
        for s in subdirs.into_iter().rev() {
            stack.push(s);
        }
    }
    None
}

/// The build folder or one of its own folders changed after `cutoff` (cheap: not the whole tree).
pub fn recent_build(path: &Path, cutoff: f64) -> Option<PathBuf> {
    let m = std::fs::symlink_metadata(path).ok()?;
    if mtime(&m) > cutoff {
        return Some(path.to_path_buf());
    }
    for e in std::fs::read_dir(path).ok()?.flatten() {
        if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
            if let Ok(m) = std::fs::symlink_metadata(e.path()) {
                if mtime(&m) > cutoff {
                    return Some(e.path());
                }
            }
        }
    }
    None
}

/// Some(true) when git tracks a file in `path`, Some(false) when not (or not in a repository), None when git could
/// not tell.
pub fn git_tracked(path: &Path) -> Option<bool> {
    let parent = path.parent()?;
    let name = path.file_name()?;
    let out = crate::os::process::Command::new("git")
        .arg("-C")
        .arg(parent)
        .args(["ls-files", "-z", "--"])
        .arg(name)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return if err.contains("not a git repository") { Some(false) } else { None };
    }
    Some(!String::from_utf8_lossy(&out.stdout).trim_matches('\0').is_empty())
}

/// The guards for the candidates of one root (the script's second loop).
fn guard(root: &Path, cands: Vec<Cand>, params: &Params, procs: &[Proc], now: f64, cancel: &AtomicBool) -> (Vec<Item>, Vec<Skipped>) {
    let busy = platform::busy_projects(root, procs);
    let cutoff = now - params.days as f64 * 86400.0;
    let mut by_project: BTreeMap<String, Vec<Cand>> = BTreeMap::new();
    for c in cands {
        by_project.entry(c.3.clone()).or_default().push(c);
    }
    let mut items = Vec::new();
    let mut skipped = Vec::new();
    for (top, list) in by_project {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Some(names) = busy.get(&top) {
            let who = names.iter().cloned().collect::<Vec<_>>().join(", ");
            for c in &list {
                skipped.push(Skipped::new(&c.1, R_BUSY, &who));
            }
            continue;
        }
        if params.days > 0 {
            let skip: HashSet<PathBuf> = list.iter().map(|c| c.1.clone()).collect();
            let mut hit = recent_in_project(&root.join(&top), cutoff, &skip);
            if hit.is_none() {
                hit = list.iter().find_map(|c| recent_build(&c.1, cutoff));
            }
            if let Some(hit) = hit {
                let rel = hit.strip_prefix(root).unwrap_or(&hit).to_string_lossy().into_owned();
                for c in &list {
                    if params.incremental && c.0 == Kind::Rust {
                        let inc = c.1.join("incremental");
                        if inc.is_dir() && !is_link(&inc) {
                            items.push(Item::project_folder(Kind::Rust, &inc, "incremental (active project)", &top, root));
                            continue;
                        }
                    }
                    skipped.push(Skipped::new(&c.1, &r_recent(params.days), &rel));
                }
                continue;
            }
        }
        for c in &list {
            match git_tracked(&c.1) {
                None => skipped.push(Skipped::new(&c.1, R_GIT_UNKNOWN, "")),
                Some(true) => skipped.push(Skipped::new(&c.1, R_GIT, "")),
                Some(false) => items.push(Item::project_folder(c.0, &c.1, &c.2, &top, root)),
            }
        }
    }
    (items, skipped)
}

/// Scans every root (sizes are measured afterwards: size::measure_all). A refused root is a note.
pub fn scan(params: &Params, cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> Found {
    scan_with(params, &platform::processes(), now_secs(), &crate::store::home(), cancel, progress)
}

pub fn now_secs() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

/// `scan` with the processes, the time and the home folder given (tests).
pub fn scan_with(params: &Params, procs: &[Proc], now: f64, home: &Path, cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> Found {
    let mut found = Found::default();
    let mut seen = HashSet::new();
    for r in &params.roots {
        let root = match check_root(r, home) {
            Ok(x) => x,
            Err(e) => {
                found.notes.push(e);
                continue;
            }
        };
        if !seen.insert(root.clone()) {
            continue;
        }
        let (cands, mut skipped) = walk_root(&root, &params.kinds, cancel, progress);
        let (items, more) = guard(&root, cands, params, procs, now, cancel);
        found.items.extend(items);
        skipped.extend(more);
        found.skipped.extend(skipped);
    }
    // a folder inside another root's folder (roots that overlap) is listed once
    let mut ids = HashSet::new();
    found.items.retain(|i| ids.insert(i.id.clone()));
    found
}

#[cfg(test)]
mod tests;
