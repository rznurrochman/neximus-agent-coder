//! This machine's side of the Files menu (legacy/server/files.js listLocal, localChmod, ..., trashLinux): folders,
//! names, permissions, the desktop's Trash, and the same as root through sudo.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::fs::Entry;
use crate::os::posix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn local_path(p: &str) -> Result<PathBuf, String> {
    let path = Path::new(p);
    if !path.is_absolute() || p.contains('\0') || p.len() > 4096 {
        return Err("Path must be an absolute local path.".into());
    }
    let mut out = PathBuf::from("/");
    for c in path.components() {
        match c {
            std::path::Component::ParentDir => {
                out.pop();
            }
            std::path::Component::Normal(n) => out.push(n),
            _ => {}
        }
    }
    Ok(out)
}

pub fn valid_name(name: &str) -> Result<String, String> {
    let n = name.trim();
    if n.is_empty() || n == "." || n == ".." || n.contains(['/', '\\', '\0']) || n.len() > 255 {
        return Err("Invalid file name.".into());
    }
    Ok(n.to_string())
}

fn entry(name: String, path: &Path) -> Entry {
    let link = crate::os::fs::symlink_metadata(path).map(|m| m.file_type().is_symlink()).unwrap_or(false);
    match crate::os::fs::metadata(path) {
        Ok(m) => {
            let dir = m.nx_is_dir();
            Entry { name, dir, link, size: if dir { None } else { Some(m.len()) }, mtime: Some(m.mtime() * 1000 + m.mtime_nsec() / 1_000_000), mode: Some(m.permissions().mode() & 0o7777) }
        }
        Err(_) => Entry { name, dir: false, link, ..Default::default() },
    }
}

/// (the folder, its parent, its entries)
pub fn list(dir: &str) -> Result<(String, Option<String>, Vec<Entry>), String> {
    let p = local_path(if dir.is_empty() { "/" } else { dir })?;
    let rd = crate::os::fs::read_dir(&p).map_err(|e| format!("Cannot open {}: {}", p.display(), io_reason(&e)))?;
    let mut out = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        out.push(entry(name, &e.path()));
    }
    let parent = p.parent().map(|x| x.to_string_lossy().into_owned());
    Ok((p.to_string_lossy().into_owned(), parent, out))
}

pub fn io_reason(e: &std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::NotFound => "not found".into(),
        std::io::ErrorKind::PermissionDenied => "permission denied".into(),
        _ => e.to_string(),
    }
}

pub fn mkdir(path: &str) -> Result<(), String> {
    let p = local_path(path)?;
    crate::os::fs::create_dir(&p).map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { format!("{} already exists.", base(&p)) } else { io_reason(&e) })
}

pub fn rename(from: &str, to: &str) -> Result<(), String> {
    let (a, b) = (local_path(from)?, local_path(to)?);
    if b.symlink_metadata().is_ok() {
        return Err(format!("{} already exists.", base(&b)));
    }
    crate::os::fs::rename(a, b).map_err(|e| io_reason(&e))
}

pub fn chmod(path: &str, mode: u32) -> Result<(), String> {
    if mode > 0o7777 {
        return Err("Mode must be octal, e.g. 755.".into());
    }
    crate::os::fs::set_permissions(local_path(path)?, crate::os::fs::Permissions::from_mode(mode)).map_err(|e| io_reason(&e))
}

fn base(p: &Path) -> String {
    p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string_lossy().into_owned())
}

pub fn read_text(path: &str) -> Result<(String, u32), String> {
    let p = local_path(path)?;
    let m = crate::os::fs::metadata(&p).map_err(|e| format!("{}: {}", base(&p), io_reason(&e)))?;
    if m.nx_is_dir() {
        return Err(format!("{} is a folder.", base(&p)));
    }
    if m.len() > super::fs::TEXT_LIMIT {
        return Err(format!("{} is too big to edit here (limit 5 MB). Download it instead.", base(&p)));
    }
    let data = crate::os::fs::read(&p).map_err(|e| format!("{}: {}", base(&p), io_reason(&e)))?;
    Ok((super::fs::decode_text(&data, &base(&p))?, m.permissions().mode() & 0o7777))
}

/// Written into the file itself (not replaced), so it keeps its owner, permissions and links.
pub fn write_text(path: &str, data: &[u8]) -> Result<(), String> {
    let p = local_path(path)?;
    if data.len() as u64 > super::fs::TEXT_LIMIT {
        return Err("The text is too big to save here (limit 5 MB).".into());
    }
    crate::os::fs::write(&p, data).map_err(|e| format!("{}: {}", base(&p), io_reason(&e)))
}

// ---------- the desktop's Trash (freedesktop.org Trash specification) ----------

fn stamp() -> String {
    let t = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec)
}

fn encode(p: &str) -> String {
    let mut out = String::new();
    for b in p.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~!*'()".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn home_trash() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| crate::store::home().join(".local/share"));
    base.join("Trash")
}

/// Reserves a name in the trash by making its .trashinfo first (exclusively).
fn reserve(trash: &Path, name: &str, original: &str) -> Result<String, String> {
    use crate::os::posix::fs::DirBuilderExt;
    for sub in ["files", "info"] {
        crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(trash.join(sub)).map_err(|e| e.to_string())?;
    }
    let (stem, ext) = match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    };
    for i in 0..10000 {
        let unique = if i == 0 { name.to_string() } else { format!("{stem}.{i}{ext}") };
        let info = trash.join("info").join(format!("{unique}.trashinfo"));
        match crate::os::fs::OpenOptions::new().write(true).create_new(true).open(&info) {
            Ok(mut f) => {
                use std::io::Write;
                let _ = write!(f, "[Trash Info]\nPath={}\nDeletionDate={}\n", encode(original), stamp());
                return Ok(unique);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("The trash is full of that name.".into())
}

fn move_to(trash: &Path, p: &Path, original: &str, copy: bool) -> Result<(), std::io::Error> {
    let unique = reserve(trash, &base(p), original).map_err(std::io::Error::other)?;
    let dest = trash.join("files").join(&unique);
    let r = if copy {
        copy_tree(p, &dest).and_then(|_| if p.nx_is_dir() && !p.is_symlink() { crate::os::fs::remove_dir_all(p) } else { crate::os::fs::remove_file(p) })
    } else {
        crate::os::fs::rename(p, &dest)
    };
    if r.is_err() {
        let _ = crate::os::fs::remove_file(trash.join("info").join(format!("{unique}.trashinfo")));
        if copy {
            let _ = crate::os::fs::remove_dir_all(&dest);
            let _ = crate::os::fs::remove_file(&dest);
        }
    }
    r
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let m = crate::os::fs::symlink_metadata(from)?;
    if m.file_type().is_symlink() {
        crate::os::posix::fs::symlink(crate::os::fs::read_link(from)?, to)
    } else if m.nx_is_dir() {
        crate::os::fs::create_dir_all(to)?;
        for e in crate::os::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        crate::os::fs::copy(from, to).map(|_| ())
    }
}

/// The mount point a path lives on: the highest folder still on the same device.
fn mount_of(p: &Path) -> Option<PathBuf> {
    let dev = crate::os::fs::symlink_metadata(p).ok()?.dev();
    let mut dir = p.parent()?.to_path_buf();
    while let Some(up) = dir.parent() {
        if crate::os::fs::metadata(up).ok()?.dev() != dev {
            break;
        }
        dir = up.to_path_buf();
    }
    Some(dir)
}

/// Moves items to the desktop's Trash: the home trash, or the .Trash-<uid> of another file system, or copied into
/// the home trash when neither works.
pub fn trash(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() {
        return Err("Nothing to delete.".into());
    }
    let uid = crate::os::uid();
    let home = home_trash();
    for raw in paths {
        let p = local_path(raw)?;
        if p.parent().is_none() {
            return Err("The root folder cannot be deleted.".into());
        }
        let ps = p.to_string_lossy().into_owned();
        match move_to(&home, &p, &ps, false) {
            Ok(()) => {}
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                let ok = mount_of(&p).map(|top| {
                    let rel = p.strip_prefix(&top).map(|r| r.to_string_lossy().into_owned()).unwrap_or(ps.clone());
                    move_to(&top.join(format!(".Trash-{uid}")), &p, &rel, false).is_ok()
                });
                if ok != Some(true) {
                    move_to(&home, &p, &ps, true).map_err(|e| format!("Could not delete {}: {e}", base(&p)))?;
                }
            }
            Err(e) => return Err(format!("Could not delete {}: {}", base(&p), io_reason(&e))),
        }
    }
    Ok(())
}

// ---------- as root (through sudo) ----------

/// What a root command returned, or that the sudo password is needed.
pub enum RootError {
    NeedsPassword(String),
    Failed(String),
}

impl From<crate::sudo::SudoError> for RootError {
    fn from(e: crate::sudo::SudoError) -> Self {
        match e {
            crate::sudo::SudoError::NeedsPassword(m) => RootError::NeedsPassword(m),
            crate::sudo::SudoError::Failed(m) => RootError::Failed(m),
        }
    }
}

impl std::fmt::Display for RootError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RootError::NeedsPassword(m) | RootError::Failed(m) => f.write_str(m),
        }
    }
}

fn root(program: &str, args: &[&str], stdin: Option<&str>) -> Result<String, RootError> {
    let out = crate::sudo::run(program, args, stdin, None)?;
    if out.code != 0 {
        let msg = out.stderr.trim().lines().last().unwrap_or("").to_string();
        return Err(RootError::Failed(if msg.is_empty() { format!("{program} failed ({})", out.code) } else { msg }));
    }
    Ok(out.stdout)
}

/// A folder as root: find prints name, type, size, mtime and mode of each entry.
pub fn root_list(dir: &str) -> Result<(String, Option<String>, Vec<Entry>), RootError> {
    let p = local_path(if dir.is_empty() { "/" } else { dir }).map_err(RootError::Failed)?;
    let ps = p.to_string_lossy().into_owned();
    let out = root("find", &[&ps, "-mindepth", "1", "-maxdepth", "1", "-printf", "%f\\0%y\\0%Y\\0%s\\0%T@\\0%m\\0"], None)?;
    let mut parts = out.split('\0');
    let mut entries = Vec::new();
    while let (Some(name), Some(kind), Some(target), Some(size), Some(mtime), Some(mode)) = (parts.next(), parts.next(), parts.next(), parts.next(), parts.next(), parts.next()) {
        if name.is_empty() {
            break;
        }
        let link = kind == "l";
        let dir = kind == "d" || (link && target == "d");
        entries.push(Entry {
            name: name.to_string(),
            dir,
            link,
            size: if dir { None } else { size.parse().ok() },
            mtime: mtime.parse::<f64>().ok().map(|t| (t * 1000.0) as i64),
            mode: u32::from_str_radix(mode, 8).ok(),
        });
    }
    Ok((ps, p.parent().map(|x| x.to_string_lossy().into_owned()), entries))
}

pub fn root_mkdir(path: &str) -> Result<(), RootError> {
    let p = local_path(path).map_err(RootError::Failed)?;
    root("mkdir", &["--", &p.to_string_lossy()], None).map(|_| ())
}

pub fn root_rename(from: &str, to: &str) -> Result<(), RootError> {
    let (a, b) = (local_path(from).map_err(RootError::Failed)?, local_path(to).map_err(RootError::Failed)?);
    root("mv", &["-n", "-T", "--", &a.to_string_lossy(), &b.to_string_lossy()], None).map(|_| ())
}

pub fn root_chmod(path: &str, mode: u32) -> Result<(), RootError> {
    let p = local_path(path).map_err(RootError::Failed)?;
    root("chmod", &[&format!("{mode:o}"), "--", &p.to_string_lossy()], None).map(|_| ())
}

/// As root nothing goes to the Trash: deleted for good.
pub fn root_delete(paths: &[String]) -> Result<(), RootError> {
    let mut args: Vec<String> = vec!["-rf".into(), "--".into()];
    for p in paths {
        let lp = local_path(p).map_err(RootError::Failed)?;
        if lp.parent().is_none() {
            return Err(RootError::Failed("The root folder cannot be deleted.".into()));
        }
        args.push(lp.to_string_lossy().into_owned());
    }
    let a: Vec<&str> = args.iter().map(String::as_str).collect();
    root("rm", &a, None).map(|_| ())
}

pub fn root_read_text(path: &str) -> Result<(String, String), RootError> {
    let p = local_path(path).map_err(RootError::Failed)?;
    let ps = p.to_string_lossy().into_owned();
    let info = root("stat", &["-c", "%s %a %u:%g %F", "--", &ps], None)?;
    let mut it = info.split_whitespace();
    let size: u64 = it.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let mode = it.next().unwrap_or("").to_string();
    let owner = it.next().unwrap_or("").to_string();
    if info.contains("directory") {
        return Err(RootError::Failed(format!("{} is a folder.", base(&p))));
    }
    if size > super::fs::TEXT_LIMIT {
        return Err(RootError::Failed(format!("{} is too big to edit here (limit 5 MB). Download it instead.", base(&p))));
    }
    let text = root("cat", &["--", &ps], None)?;
    Ok((text, format!("{owner} · {mode}")))
}

/// Written into the file itself as root (tee), so it keeps its owner and permissions.
pub fn root_write_text(path: &str, text: &str) -> Result<(), RootError> {
    let p = local_path(path).map_err(RootError::Failed)?;
    root("tee", &["--", &p.to_string_lossy()], Some(text)).map(|_| ())
}

/// A copy of root's file (or folder) where this user can read it, for an upload.
pub fn root_copy_out(path: &str, into: &Path) -> Result<PathBuf, RootError> {
    let p = local_path(path).map_err(RootError::Failed)?;
    let dest = into.join(base(&p));
    let me = format!("{}:{}", crate::os::uid(), crate::os::gid());
    root("cp", &["-a", "--", &p.to_string_lossy(), &dest.to_string_lossy()], None)?;
    root("chown", &["-R", &me, "--", &dest.to_string_lossy()], None)?;
    Ok(dest)
}

/// Moves a downloaded file (or folder) into place as root.
pub fn root_move_in(from: &Path, to: &str) -> Result<(), RootError> {
    let t = local_path(to).map_err(RootError::Failed)?;
    root("cp", &["-rT", "--", &from.to_string_lossy(), &t.to_string_lossy()], None).map(|_| ())
}

/// Local time "YYYY-MM-DD HH:MM" of a time in milliseconds.
pub fn format_date(ms: Option<i64>) -> String {
    let Some(ms) = ms.filter(|m| *m > 0) else { return String::new() };
    let t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
}

pub fn format_bytes(n: Option<u64>) -> String {
    let Some(n) = n else { return String::new() };
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", units[i])
    } else {
        format!("{v:.1} {}", units[i])
    }
}

pub fn format_rate(bytes_per_second: f64) -> String {
    format!("{}/s", format_bytes(Some(bytes_per_second.max(0.0).round() as u64)))
}
