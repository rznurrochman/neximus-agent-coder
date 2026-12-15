//! Files, for the shared code: `crate::os::fs` in place of `std::fs`.
//!
//! On the desktop this is std::fs itself. In the Android app (`remote`) a path is the server's (its home, projects,
//! /proc, /etc...), except the app's own folder on the phone (NEXIMUS_LOCAL_ROOT: its data, UI files, temp files),
//! which stays local, as does everything before the app is paired. Remote files are read whole when opened and written
//! whole when flushed: right for the configuration and project files the menus open; the Files menu moves big files
//! with its own transfers.

#[cfg(not(target_os = "android"))]
pub use std::fs::*;

#[cfg(target_os = "android")]
pub use remote::*;
#[cfg(target_os = "android")]
pub use std::fs::Permissions;

#[allow(dead_code)]
pub mod remote {
    use crate::os::link;
    use base64::Engine;
    use serde_json::{json, Value};
    use std::ffi::OsString;
    use std::io::{self, Read, Seek, SeekFrom, Write};
    use crate::os::posix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, SystemTime, UNIX_EPOCH};

    pub use std::fs::Permissions;

    fn b64() -> base64::engine::GeneralPurpose {
        base64::engine::general_purpose::STANDARD
    }

    /// Whether a path is on this device (the app's own folder, relative paths, or no server yet).
    pub fn is_local(p: &Path) -> bool {
        if link::get().is_none() || p.is_relative() {
            return true;
        }
        match std::env::var_os("NEXIMUS_LOCAL_ROOT") {
            Some(root) => p.starts_with(root),
            None => false,
        }
    }

    fn err(msg: String) -> io::Error {
        let kind = if msg.contains("No such file") || msg.contains("not found") {
            io::ErrorKind::NotFound
        } else if msg.contains("Permission denied") {
            io::ErrorKind::PermissionDenied
        } else if msg.contains("File exists") {
            io::ErrorKind::AlreadyExists
        } else if msg.contains("Directory not empty") {
            io::ErrorKind::DirectoryNotEmpty
        } else if msg.contains("Is a directory") {
            io::ErrorKind::IsADirectory
        } else if msg.contains("Not a directory") {
            io::ErrorKind::NotADirectory
        } else {
            io::ErrorKind::Other
        };
        io::Error::new(kind, msg)
    }

    fn req(mut v: Value, path: &Path) -> io::Result<Value> {
        let link = link::get().ok_or_else(|| err("no server".into()))?;
        v["path"] = json!(path.to_string_lossy());
        link.request(v).map_err(err)
    }

    // ---------- whole files ----------

    pub fn read<P: AsRef<Path>>(p: P) -> io::Result<Vec<u8>> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::read(p);
        }
        let v = req(json!({ "op": "fs.read" }), p)?;
        b64().decode(v.as_str().unwrap_or("")).map_err(|e| err(e.to_string()))
    }

    pub fn read_to_string<P: AsRef<Path>>(p: P) -> io::Result<String> {
        let bytes = read(p)?;
        String::from_utf8(bytes).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "stream did not contain valid UTF-8"))
    }

    pub fn write<P: AsRef<Path>, C: AsRef<[u8]>>(p: P, data: C) -> io::Result<()> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::write(p, data);
        }
        req(json!({ "op": "fs.write", "data": b64().encode(data.as_ref()) }), p).map(|_| ())
    }

    // ---------- folders and names ----------

    pub fn create_dir_all<P: AsRef<Path>>(p: P) -> io::Result<()> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::create_dir_all(p);
        }
        req(json!({ "op": "fs.mkdir", "all": true }), p).map(|_| ())
    }

    pub fn create_dir<P: AsRef<Path>>(p: P) -> io::Result<()> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::create_dir(p);
        }
        req(json!({ "op": "fs.mkdir", "all": false }), p).map(|_| ())
    }

    pub fn remove_dir_all<P: AsRef<Path>>(p: P) -> io::Result<()> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::remove_dir_all(p);
        }
        req(json!({ "op": "fs.remove", "all": true }), p).map(|_| ())
    }

    pub fn remove_dir<P: AsRef<Path>>(p: P) -> io::Result<()> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::remove_dir(p);
        }
        req(json!({ "op": "fs.remove", "all": false }), p).map(|_| ())
    }

    pub fn remove_file<P: AsRef<Path>>(p: P) -> io::Result<()> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::remove_file(p);
        }
        req(json!({ "op": "fs.remove" }), p).map(|_| ())
    }

    pub fn rename<P: AsRef<Path>, Q: AsRef<Path>>(from: P, to: Q) -> io::Result<()> {
        let (from, to) = (from.as_ref(), to.as_ref());
        if is_local(from) && is_local(to) {
            return std::fs::rename(from, to);
        }
        req(json!({ "op": "fs.rename", "to": to.to_string_lossy() }), from).map(|_| ())
    }

    pub fn copy<P: AsRef<Path>, Q: AsRef<Path>>(from: P, to: Q) -> io::Result<u64> {
        let (from, to) = (from.as_ref(), to.as_ref());
        match (is_local(from), is_local(to)) {
            (true, true) => std::fs::copy(from, to),
            (false, false) => req(json!({ "op": "fs.copy", "to": to.to_string_lossy() }), from).map(|v| v.as_u64().unwrap_or(0)),
            // between the phone and the server: through memory
            _ => {
                let data = read(from)?;
                write(to, &data)?;
                Ok(data.len() as u64)
            }
        }
    }

    pub fn canonicalize<P: AsRef<Path>>(p: P) -> io::Result<PathBuf> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::canonicalize(p);
        }
        req(json!({ "op": "fs.canonical" }), p).map(|v| PathBuf::from(v.as_str().unwrap_or("")))
    }

    pub fn read_link<P: AsRef<Path>>(p: P) -> io::Result<PathBuf> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::read_link(p);
        }
        req(json!({ "op": "fs.readlink" }), p).map(|v| PathBuf::from(v.as_str().unwrap_or("")))
    }

    pub fn set_permissions<P: AsRef<Path>>(p: P, perm: Permissions) -> io::Result<()> {
        let p = p.as_ref();
        if is_local(p) {
            return std::fs::set_permissions(p, perm);
        }
        req(json!({ "op": "fs.chmod", "mode": perm.mode() }), p).map(|_| ())
    }

    // ---------- metadata ----------

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct FileType {
        dir: bool,
        file: bool,
        link: bool,
    }

    impl FileType {
        pub fn is_dir(&self) -> bool {
            self.dir
        }
        pub fn is_file(&self) -> bool {
            self.file
        }
        pub fn is_symlink(&self) -> bool {
            self.link
        }
    }

    #[derive(Clone, Debug)]
    pub struct Metadata {
        ft: FileType,
        len: u64,
        mode: u32,
        uid: u32,
        gid: u32,
        mtime: f64,
        atime: f64,
        ctime: i64,
        ino: u64,
        dev: u64,
        nlink: u64,
    }

    fn time(secs: f64) -> io::Result<SystemTime> {
        if secs <= 0.0 {
            return Err(io::Error::other("no time"));
        }
        Ok(UNIX_EPOCH + Duration::from_secs_f64(secs))
    }

    impl Metadata {
        fn of_std(m: &std::fs::Metadata) -> Metadata {
            use crate::os::posix::fs::MetadataExt;
            let secs = |t: io::Result<SystemTime>| t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs_f64()).unwrap_or(0.0);
            Metadata {
                ft: FileType { dir: m.is_dir(), file: m.is_file(), link: m.file_type().is_symlink() },
                len: m.len(),
                mode: m.mode(),
                uid: m.uid(),
                gid: m.gid(),
                mtime: secs(m.modified()),
                atime: secs(m.accessed()),
                ctime: m.ctime(),
                ino: m.ino(),
                dev: m.dev(),
                nlink: m.nlink(),
            }
        }
        fn of_json(v: &Value) -> Metadata {
            let u = |k: &str| v[k].as_u64().unwrap_or(0);
            Metadata {
                ft: FileType { dir: v["dir"].as_bool() == Some(true), file: v["file"].as_bool() == Some(true), link: v["link"].as_bool() == Some(true) },
                len: u("len"),
                mode: u("mode") as u32,
                uid: u("uid") as u32,
                gid: u("gid") as u32,
                mtime: v["mtime"].as_f64().unwrap_or(0.0),
                atime: v["atime"].as_f64().unwrap_or(0.0),
                ctime: v["ctime"].as_i64().unwrap_or(0),
                ino: u("ino"),
                dev: u("dev"),
                nlink: u("nlink"),
            }
        }
        pub fn len(&self) -> u64 {
            self.len
        }
        pub fn is_empty(&self) -> bool {
            self.len == 0
        }
        pub fn is_dir(&self) -> bool {
            self.ft.dir
        }
        pub fn is_file(&self) -> bool {
            self.ft.file
        }
        pub fn is_symlink(&self) -> bool {
            self.ft.link
        }
        pub fn file_type(&self) -> FileType {
            self.ft
        }
        pub fn modified(&self) -> io::Result<SystemTime> {
            time(self.mtime)
        }
        pub fn accessed(&self) -> io::Result<SystemTime> {
            time(self.atime)
        }
        pub fn created(&self) -> io::Result<SystemTime> {
            time(self.ctime as f64)
        }
        pub fn permissions(&self) -> Permissions {
            Permissions::from_mode(self.mode)
        }
        // (std's MetadataExt, as plain methods)
        pub fn mode(&self) -> u32 {
            self.mode
        }
        pub fn uid(&self) -> u32 {
            self.uid
        }
        pub fn gid(&self) -> u32 {
            self.gid
        }
        pub fn size(&self) -> u64 {
            self.len
        }
        pub fn mtime(&self) -> i64 {
            self.mtime as i64
        }
        pub fn atime(&self) -> i64 {
            self.atime as i64
        }
        pub fn ctime(&self) -> i64 {
            self.ctime
        }
        pub fn ino(&self) -> u64 {
            self.ino
        }
        pub fn dev(&self) -> u64 {
            self.dev
        }
        pub fn nlink(&self) -> u64 {
            self.nlink
        }
        pub fn mtime_nsec(&self) -> i64 {
            ((self.mtime.fract()) * 1e9) as i64
        }
        pub fn blocks(&self) -> u64 {
            self.len.div_ceil(512)
        }
        pub fn blksize(&self) -> u64 {
            4096
        }
    }

    fn stat(p: &Path, follow: bool) -> io::Result<Metadata> {
        if is_local(p) {
            let m = if follow { std::fs::metadata(p) } else { std::fs::symlink_metadata(p) }?;
            return Ok(Metadata::of_std(&m));
        }
        let v = req(json!({ "op": "fs.stat", "follow": follow }), p)?;
        if v.is_null() {
            return Err(io::Error::new(io::ErrorKind::NotFound, format!("{}: No such file or directory", p.display())));
        }
        Ok(Metadata::of_json(&v))
    }

    pub fn metadata<P: AsRef<Path>>(p: P) -> io::Result<Metadata> {
        stat(p.as_ref(), true)
    }

    pub fn symlink_metadata<P: AsRef<Path>>(p: P) -> io::Result<Metadata> {
        stat(p.as_ref(), false)
    }

    /// Whether a path exists (in place of Path::exists, which looks on this device).
    pub fn exists<P: AsRef<Path>>(p: P) -> bool {
        metadata(p).is_ok()
    }

    // ---------- folders ----------

    pub struct DirEntry {
        dir: PathBuf,
        name: OsString,
        meta: Option<Metadata>,
        link: bool,
    }

    impl DirEntry {
        pub fn path(&self) -> PathBuf {
            self.dir.join(&self.name)
        }
        pub fn file_name(&self) -> OsString {
            self.name.clone()
        }
        pub fn metadata(&self) -> io::Result<Metadata> {
            if self.link {
                // (as std: the entry's own metadata, not the target's)
                return symlink_metadata(self.path());
            }
            self.meta.clone().ok_or_else(|| io::Error::other("no metadata"))
        }
        pub fn file_type(&self) -> io::Result<FileType> {
            if self.link {
                return Ok(FileType { dir: false, file: false, link: true });
            }
            self.meta.as_ref().map(|m| m.ft).ok_or_else(|| io::Error::other("no metadata"))
        }
    }

    pub struct ReadDir(std::vec::IntoIter<io::Result<DirEntry>>);

    impl Iterator for ReadDir {
        type Item = io::Result<DirEntry>;
        fn next(&mut self) -> Option<Self::Item> {
            self.0.next()
        }
    }

    pub fn read_dir<P: AsRef<Path>>(p: P) -> io::Result<ReadDir> {
        let p = p.as_ref();
        let mut out = Vec::new();
        if is_local(p) {
            for e in std::fs::read_dir(p)? {
                out.push(e.map(|e| {
                    let link = e.file_type().map(|t| t.is_symlink()).unwrap_or(false);
                    DirEntry { dir: p.to_path_buf(), name: e.file_name(), meta: e.metadata().ok().map(|m| Metadata::of_std(&m)), link }
                }));
            }
        } else {
            let v = req(json!({ "op": "fs.list" }), p)?;
            for e in v.as_array().cloned().unwrap_or_default() {
                let meta = (!e["meta"].is_null()).then(|| Metadata::of_json(&e["meta"]));
                out.push(Ok(DirEntry { dir: p.to_path_buf(), name: OsString::from(e["name"].as_str().unwrap_or("")), meta, link: e["link"].as_bool() == Some(true) }));
            }
        }
        Ok(ReadDir(out.into_iter()))
    }

    pub struct DirBuilder {
        recursive: bool,
        mode: Option<u32>,
    }

    impl Default for DirBuilder {
        fn default() -> Self {
            Self::new()
        }
    }

    impl DirBuilder {
        pub fn new() -> DirBuilder {
            DirBuilder { recursive: false, mode: None }
        }
        pub fn recursive(&mut self, on: bool) -> &mut Self {
            self.recursive = on;
            self
        }
        pub fn mode(&mut self, mode: u32) -> &mut Self {
            self.mode = Some(mode);
            self
        }
        pub fn create<P: AsRef<Path>>(&self, p: P) -> io::Result<()> {
            let p = p.as_ref();
            if is_local(p) {
                let mut b = std::fs::DirBuilder::new();
                b.recursive(self.recursive);
                if let Some(m) = self.mode {
                    use crate::os::posix::fs::DirBuilderExt;
                    b.mode(m);
                }
                return b.create(p);
            }
            if self.recursive { create_dir_all(p) } else { create_dir(p) }?;
            if let Some(m) = self.mode {
                set_permissions(p, Permissions::from_mode(m))?;
            }
            Ok(())
        }
    }

    // ---------- open files ----------

    #[derive(Clone, Debug, Default)]
    pub struct OpenOptions {
        read: bool,
        write: bool,
        append: bool,
        truncate: bool,
        create: bool,
        create_new: bool,
        mode: Option<u32>,
    }

    impl OpenOptions {
        pub fn new() -> OpenOptions {
            OpenOptions::default()
        }
        pub fn read(&mut self, v: bool) -> &mut Self {
            self.read = v;
            self
        }
        pub fn write(&mut self, v: bool) -> &mut Self {
            self.write = v;
            self
        }
        pub fn append(&mut self, v: bool) -> &mut Self {
            self.append = v;
            self
        }
        pub fn truncate(&mut self, v: bool) -> &mut Self {
            self.truncate = v;
            self
        }
        pub fn create(&mut self, v: bool) -> &mut Self {
            self.create = v;
            self
        }
        pub fn create_new(&mut self, v: bool) -> &mut Self {
            self.create_new = v;
            self
        }
        /// std's OpenOptionsExt::mode
        pub fn mode(&mut self, m: u32) -> &mut Self {
            self.mode = Some(m);
            self
        }
        pub fn custom_flags(&mut self, _flags: i32) -> &mut Self {
            self
        }
        pub fn open<P: AsRef<Path>>(&self, p: P) -> io::Result<File> {
            let p = p.as_ref();
            if is_local(p) {
                let mut o = std::fs::OpenOptions::new();
                o.read(self.read).write(self.write).append(self.append).truncate(self.truncate).create(self.create).create_new(self.create_new);
                if let Some(m) = self.mode {
                    use crate::os::posix::fs::OpenOptionsExt;
                    o.mode(m);
                }
                return o.open(p).map(File::Local);
            }
            let exists = metadata(p).is_ok();
            if self.create_new && exists {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("{}: File exists", p.display())));
            }
            if !exists && !(self.create || self.create_new) {
                return Err(io::Error::new(io::ErrorKind::NotFound, format!("{}: No such file or directory", p.display())));
            }
            let data = if exists && !self.truncate && !self.append { read(p)? } else { Vec::new() };
            let writes = self.write || self.append;
            if !exists || self.truncate {
                if writes {
                    write(p, b"")?;
                }
            }
            if let Some(m) = self.mode.filter(|_| !exists) {
                set_permissions(p, Permissions::from_mode(m))?;
            }
            Ok(File::Remote(RemoteFile { path: p.to_path_buf(), append: self.append, writes, inner: parking_lot::Mutex::new(Inner { data, pos: 0, dirty: false }) }))
        }
    }

    struct Inner {
        data: Vec<u8>,
        pos: usize,
        dirty: bool,
    }

    pub struct RemoteFile {
        path: PathBuf,
        /// appended data goes out as an append (data holds only what was written since)
        append: bool,
        writes: bool,
        inner: parking_lot::Mutex<Inner>,
    }

    impl RemoteFile {
        fn read(&self, buf: &mut [u8]) -> io::Result<usize> {
            let mut i = self.inner.lock();
            let n = buf.len().min(i.data.len().saturating_sub(i.pos));
            let pos = i.pos;
            buf[..n].copy_from_slice(&i.data[pos..pos + n]);
            i.pos += n;
            Ok(n)
        }
        fn write(&self, buf: &[u8]) -> io::Result<usize> {
            if !self.writes {
                return Err(io::Error::new(io::ErrorKind::PermissionDenied, "opened for reading"));
            }
            let mut i = self.inner.lock();
            if self.append {
                i.data.extend_from_slice(buf);
            } else {
                let end = i.pos + buf.len();
                if end > i.data.len() {
                    i.data.resize(end, 0);
                }
                let pos = i.pos;
                i.data[pos..end].copy_from_slice(buf);
                i.pos = end;
            }
            i.dirty = true;
            Ok(buf.len())
        }
        fn flush(&self) -> io::Result<()> {
            let mut i = self.inner.lock();
            if !i.dirty {
                return Ok(());
            }
            let data = b64().encode(&i.data);
            req(json!({ "op": "fs.write", "data": data, "append": self.append }), &self.path)?;
            if self.append {
                i.data.clear();
            }
            i.dirty = false;
            Ok(())
        }
        fn seek(&self, to: SeekFrom) -> io::Result<u64> {
            let mut i = self.inner.lock();
            let len = i.data.len() as i64;
            let p = match to {
                SeekFrom::Start(n) => n as i64,
                SeekFrom::End(d) => len + d,
                SeekFrom::Current(d) => i.pos as i64 + d,
            };
            if p < 0 {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, "seek before the start"));
            }
            i.pos = p as usize;
            Ok(p as u64)
        }
    }

    pub enum File {
        Local(std::fs::File),
        Remote(RemoteFile),
    }

    impl File {
        pub fn open<P: AsRef<Path>>(p: P) -> io::Result<File> {
            OpenOptions::new().read(true).open(p)
        }
        pub fn create<P: AsRef<Path>>(p: P) -> io::Result<File> {
            OpenOptions::new().write(true).create(true).truncate(true).open(p)
        }
        pub fn create_new<P: AsRef<Path>>(p: P) -> io::Result<File> {
            OpenOptions::new().write(true).create_new(true).open(p)
        }
        pub fn options() -> OpenOptions {
            OpenOptions::new()
        }
        pub fn metadata(&self) -> io::Result<Metadata> {
            match self {
                File::Local(f) => f.metadata().map(|m| Metadata::of_std(&m)),
                File::Remote(r) => {
                    let mut m = metadata(&r.path)?;
                    if !r.append {
                        m.len = r.inner.lock().data.len() as u64;
                    }
                    Ok(m)
                }
            }
        }
        pub fn set_len(&self, size: u64) -> io::Result<()> {
            match self {
                File::Local(f) => f.set_len(size),
                File::Remote(r) => {
                    let mut i = r.inner.lock();
                    i.data.resize(size as usize, 0);
                    i.dirty = true;
                    Ok(())
                }
            }
        }
        pub fn sync_all(&self) -> io::Result<()> {
            match self {
                File::Local(f) => f.sync_all(),
                File::Remote(r) => r.flush(),
            }
        }
        pub fn sync_data(&self) -> io::Result<()> {
            self.sync_all()
        }
        pub fn set_permissions(&self, perm: Permissions) -> io::Result<()> {
            match self {
                File::Local(f) => f.set_permissions(perm),
                File::Remote(r) => set_permissions(&r.path, perm),
            }
        }
        pub fn set_modified(&self, t: SystemTime) -> io::Result<()> {
            match self {
                File::Local(f) => f.set_modified(t),
                File::Remote(r) => {
                    r.flush()?;
                    let secs = t.duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
                    crate::os::process::remote::Command::new("touch").arg("-m").arg("-d").arg(format!("@{secs}")).arg(&r.path).status().map(|_| ())
                }
            }
        }
        pub fn try_clone(&self) -> io::Result<File> {
            match self {
                File::Local(f) => f.try_clone().map(File::Local),
                File::Remote(_) => Err(io::Error::other("a file of the server cannot be cloned")),
            }
        }
    }

    impl Read for &File {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            match *self {
                File::Local(f) => (&*f).read(buf),
                File::Remote(r) => r.read(buf),
            }
        }
    }

    impl Read for File {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            (&*self).read(buf)
        }
    }

    impl Write for &File {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            match *self {
                File::Local(f) => (&*f).write(buf),
                File::Remote(r) => r.write(buf),
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            match *self {
                File::Local(f) => (&*f).flush(),
                File::Remote(r) => r.flush(),
            }
        }
    }

    impl Write for File {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&*self).write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            (&*self).flush()
        }
    }

    impl Seek for &File {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            match *self {
                File::Local(f) => (&*f).seek(to),
                File::Remote(r) => r.seek(to),
            }
        }
    }

    impl Seek for File {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            (&*self).seek(to)
        }
    }

    impl Drop for File {
        fn drop(&mut self) {
            if let File::Remote(r) = self {
                let _ = r.flush();
            }
        }
    }

    impl crate::os::posix::fd::AsRawFd for File {
        fn as_raw_fd(&self) -> crate::os::posix::fd::RawFd {
            match self {
                File::Local(f) => f.as_raw_fd(),
                File::Remote(_) => -1i64 as _,
            }
        }
    }
}
