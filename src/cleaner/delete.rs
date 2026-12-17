//! Deleting, for good: a folder with everything in it (symlinks are removed, never followed; what cannot be removed
//! is listed and the rest goes on, as bersihkan-build.py's rmtree with onexc), and the log of a run - one file per
//! run under <data>/cleaner/logs with every path deleted and its size, and every partial failure.
use super::{fmt_size, Item};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Removes `path` and what is in it; the errors ("path: why"), empty when all went.
pub fn remove_tree(path: &Path) -> Vec<String> {
    let mut errs = Vec::new();
    remove_inner(path, &mut errs);
    errs
}

fn remove_inner(path: &Path, errs: &mut Vec<String>) {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            errs.push(format!("{}: {e}", path.display()));
            return;
        }
    };
    if !meta.file_type().is_dir() {
        if let Err(e) = std::fs::remove_file(path) {
            errs.push(format!("{}: {e}", path.display()));
        }
        return;
    }
    match std::fs::read_dir(path) {
        Ok(rd) => {
            for e in rd {
                match e {
                    Ok(e) => remove_inner(&e.path(), errs),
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

/// A path the cleaner may delete: absolute, at least three levels deep, not the home folder, a real folder (not a
/// symlink). Checked again right before each deletion.
pub fn deletable(path: &Path, home: &Path) -> Result<(), String> {
    if !path.is_absolute() {
        return Err("not an absolute path".into());
    }
    let depth = path.components().filter(|c| matches!(c, std::path::Component::Normal(_))).count();
    if depth < 3 || path == home || home.starts_with(path) {
        return Err("too high up in the file system".into());
    }
    if path.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err("a path with ..".into());
    }
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_dir() => Ok(()),
        Ok(_) => Err("not a folder any more".into()),
        Err(_) => Err("gone already".into()),
    }
}

/// How the deletion of one folder went.
#[derive(Debug, Clone, PartialEq)]
pub enum Gone {
    /// all of it (its measured size)
    All(u64),
    /// some of it could not be removed: the errors
    Partly(Vec<String>),
    /// not touched: why
    Skipped(String),
    /// it did not work (an engine or a root command said no): why
    Failed(String),
}

/// Deletes one folder item and writes it to the log.
pub fn delete_folder(item: &Item, log: &RunLog, home: &Path) -> Gone {
    let path = Path::new(&item.path);
    if let Err(why) = deletable(path, home) {
        log.line(&format!("SKIPPED  {} ({why})", item.path));
        return Gone::Skipped(why);
    }
    let errs = remove_tree(path);
    if errs.is_empty() {
        log.line(&format!("DELETED  {:>10}  [{}] {}", fmt_size(item.size), item.kind, item.path));
        Gone::All(item.size)
    } else {
        log.line(&format!("PARTIAL  {:>10}  [{}] {}", fmt_size(item.size), item.kind, item.path));
        for e in errs.iter().take(20) {
            log.line(&format!("    {e}"));
        }
        if errs.len() > 20 {
            log.line(&format!("    … and {} more", errs.len() - 20));
        }
        Gone::Partly(errs)
    }
}

/// The log file of one run (written as it goes: a crash still leaves what was deleted).
pub struct RunLog {
    pub path: PathBuf,
    file: std::sync::Mutex<Option<std::fs::File>>,
}

impl RunLog {
    /// A new log in `dir` ("clean-YYYYmmdd-HHMMSS.txt"), with a header.
    pub fn create(dir: &Path, header: &str) -> RunLog {
        let _ = std::fs::create_dir_all(dir);
        let stamp = super::local_stamp(super::now_ms(), true);
        let mut path = dir.join(format!("clean-{stamp}.txt"));
        let mut n = 1;
        while path.exists() {
            n += 1;
            path = dir.join(format!("clean-{stamp}-{n}.txt"));
        }
        let file = std::fs::OpenOptions::new().create(true).append(true).open(&path).ok();
        let log = RunLog { path, file: std::sync::Mutex::new(file) };
        log.line(&format!("Build cleaner · {}", super::local_stamp(super::now_ms(), false)));
        for l in header.lines() {
            log.line(l);
        }
        log
    }
    pub fn line(&self, text: &str) {
        if let Some(f) = self.file.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            let _ = writeln!(f, "{text}");
        }
    }
}

/// The logs folder of the runs.
pub fn logs_dir() -> PathBuf {
    super::data_dir().join("logs")
}

/// The end of a run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Totals {
    pub freed: u64,
    pub deleted: usize,
    pub partly: usize,
    pub failed: usize,
    pub skipped: usize,
    pub not_run: usize,
}

impl Totals {
    pub fn add(&mut self, g: &Gone) {
        match g {
            Gone::All(n) => {
                self.freed += n;
                self.deleted += 1;
            }
            Gone::Partly(_) => self.partly += 1,
            Gone::Skipped(_) => self.skipped += 1,
            Gone::Failed(_) => self.failed += 1,
        }
    }
    pub fn text(&self) -> String {
        let mut s = format!("Freed {} from {} item{}", fmt_size(self.freed), self.deleted, if self.deleted == 1 { "" } else { "s" });
        if self.partly > 0 {
            s.push_str(&format!(", {} deleted only partly", self.partly));
        }
        if self.failed > 0 {
            s.push_str(&format!(", {} failed", self.failed));
        }
        if self.skipped > 0 {
            s.push_str(&format!(", {} skipped", self.skipped));
        }
        if self.not_run > 0 {
            s.push_str(&format!(", {} not run (cancelled)", self.not_run));
        }
        s.push('.');
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaner_remove_tree_never_follows_links_and_reports_partial() {
        let d = std::env::temp_dir().canonicalize().unwrap().join(format!("nx-clean-del-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let keep = d.join("keep");
        std::fs::create_dir_all(&keep).unwrap();
        std::fs::write(keep.join("precious"), b"x").unwrap();
        let victim = d.join("proj/node_modules");
        std::fs::create_dir_all(victim.join("a/b")).unwrap();
        std::fs::write(victim.join("a/b/f"), b"y").unwrap();
        std::os::unix::fs::symlink(&keep, victim.join("link-to-keep")).unwrap();
        let home = Path::new("/nonexistent-home");
        let log = RunLog::create(&d.join("logs"), "root: test");
        let item = Item { path: victim.to_string_lossy().into(), kind: "js".into(), size: 4096, ..Default::default() };
        assert_eq!(delete_folder(&item, &log, home), Gone::All(4096));
        assert!(!victim.exists());
        assert!(keep.join("precious").exists(), "a symlink is removed, not followed");
        // gone already: skipped
        assert!(matches!(delete_folder(&item, &log, home), Gone::Skipped(_)));
        // a folder that cannot be emptied (no write permission on a subfolder): partial, the rest goes
        let v2 = d.join("proj/dist");
        std::fs::create_dir_all(v2.join("locked")).unwrap();
        std::fs::write(v2.join("locked/f"), b"z").unwrap();
        std::fs::write(v2.join("free"), b"z").unwrap();
        let mut perm = std::fs::metadata(v2.join("locked")).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o500);
        std::fs::set_permissions(v2.join("locked"), perm.clone()).unwrap();
        let item2 = Item { path: v2.to_string_lossy().into(), kind: "js".into(), size: 10, ..Default::default() };
        let r = delete_folder(&item2, &log, home);
        let root_user = unsafe { libc::geteuid() } == 0;
        if !root_user {
            assert!(matches!(r, Gone::Partly(ref e) if !e.is_empty()), "{r:?}");
            assert!(!v2.join("free").exists());
            assert!(v2.join("locked/f").exists());
        }
        std::os::unix::fs::PermissionsExt::set_mode(&mut perm, 0o700);
        let _ = std::fs::set_permissions(v2.join("locked"), perm);
        let text = std::fs::read_to_string(&log.path).unwrap();
        assert!(text.contains("root: test"));
        assert!(text.contains("DELETED") && text.contains("[js]") && text.contains("node_modules"));
        assert!(root_user || text.contains("PARTIAL"));
        assert!(text.contains("SKIPPED"));
        // never too high up
        assert!(deletable(Path::new("/usr"), home).is_err());
        assert!(deletable(Path::new("/home/x"), home).is_err());
        assert!(deletable(Path::new("relative/a/b"), home).is_err());
        assert!(deletable(Path::new("/a/b/../c"), home).is_err());
        let _ = std::fs::remove_dir_all(&d);
        let t = Totals { freed: 3 << 30, deleted: 2, partly: 1, ..Default::default() };
        assert_eq!(t.text(), "Freed 3.0 GB from 2 items, 1 deleted only partly.");
    }
}
