//! The machine, for code shared by the desktop app and the native Android app (docs/mobile-port.md).
//!
//! On the desktop (and in the web version) everything here is this machine, as before. In the Android app the
//! program runs on the phone and the machine is the paired server: `link` is the connection to it (the server's side
//! is src/server/os_api.rs), `replica` keeps the store a copy of the server's, `bridge` makes the server's sockets
//! local ones, `calls` are functions of this program that the phone has the server run.
use crate::os::posix::libc;
pub mod bridge;
pub mod cache;
pub mod calls;
pub mod db;
pub mod dialog;
pub mod fs;
pub mod link;
pub mod net;
pub mod posix;
pub mod process;
pub mod replica;
#[cfg(windows)]
pub mod win;

/// FNV-1a, 64 bits: a quick hash for change stamps (not for security).
pub struct Fnv(u64);

impl Default for Fnv {
    fn default() -> Self {
        Fnv(0xcbf29ce484222325)
    }
}

impl Fnv {
    pub fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 ^= *b as u64;
            self.0 = self.0.wrapping_mul(0x100000001b3);
        }
    }
    pub fn finish(&self) -> u64 {
        self.0
    }
}

/// What a menu that manages "This machine" with Linux's tools says on Windows until its Windows side is written
/// (docs/windows.md): its SSH servers work as on Linux.
#[cfg(windows)]
pub fn not_on_windows(what: &str) -> String {
    format!("{what} of this machine are not available on Windows yet. Add a Linux server over SSH to manage that one.")
}

/// Random bytes of the system: /dev/urandom; on Windows OpenSSL's generator (seeded by the system's).
pub fn urandom(buf: &mut [u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Read;
        fs::File::open("/dev/urandom")?.read_exact(buf)
    }
    #[cfg(windows)]
    {
        openssl::rand::rand_bytes(buf).map_err(std::io::Error::other)
    }
}

/// Whether the machine is a server reached through `link` (the Android app, once paired).
pub fn remote() -> bool {
    link::get().is_some()
}

/// exists / is_file / is_dir that look at the machine: std's Path methods look at this device, which in the Android
/// app is not where the paths are. The shared code calls `nx_exists()` and the like (on the desktop: std's).
pub trait NxPath {
    fn nx_exists(&self) -> bool;
    fn nx_is_file(&self) -> bool;
    fn nx_is_dir(&self) -> bool;
}

impl NxPath for std::path::Path {
    #[cfg(not(target_os = "android"))]
    fn nx_exists(&self) -> bool {
        self.exists()
    }
    #[cfg(not(target_os = "android"))]
    fn nx_is_file(&self) -> bool {
        self.is_file()
    }
    #[cfg(not(target_os = "android"))]
    fn nx_is_dir(&self) -> bool {
        self.is_dir()
    }
    #[cfg(target_os = "android")]
    fn nx_exists(&self) -> bool {
        fs::metadata(self).is_ok()
    }
    #[cfg(target_os = "android")]
    fn nx_is_file(&self) -> bool {
        fs::metadata(self).map(|m| m.is_file()).unwrap_or(false)
    }
    #[cfg(target_os = "android")]
    fn nx_is_dir(&self) -> bool {
        fs::metadata(self).map(|m| m.is_dir()).unwrap_or(false)
    }
}

/// (the same names on the types that have is_file / is_dir of their own, so that the rewrite reads the same)
macro_rules! nx_kind {
    ($($t:ty),*) => {$(
        impl NxPath for $t {
            fn nx_exists(&self) -> bool {
                true
            }
            fn nx_is_file(&self) -> bool {
                self.is_file()
            }
            fn nx_is_dir(&self) -> bool {
                self.is_dir()
            }
        }
    )*};
}
nx_kind!(std::fs::Metadata, std::fs::FileType, fs::remote::Metadata, fs::remote::FileType, ssh2::FileStat);

/// The program of Neximus on the machine: the AppImage when it is one (on the phone: the server's, src/android.rs).
pub fn exe() -> std::path::PathBuf {
    std::env::var_os("APPIMAGE").filter(|p| !p.is_empty()).map(std::path::PathBuf::from).or_else(|| std::env::current_exe().ok()).unwrap_or_else(|| "neximus".into())
}

/// The processes of this user on the machine (the server's user in the Android app): (pid, raw command line, its
/// arguments separated by NUL). Read in one call on the phone.
pub fn own_processes() -> Vec<(u32, Vec<u8>)> {
    if remote() {
        return calls::call("procs.own", serde_json::json!({})).ok().and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    }
    own_processes_here()
}

pub fn own_processes_here() -> Vec<(u32, Vec<u8>)> {
    use crate::os::posix::fs::MetadataExt;
    let me = unsafe { libc::getuid() };
    let Ok(rd) = std::fs::read_dir("/proc") else { return Vec::new() };
    rd.flatten()
        .filter_map(|e| {
            let pid = e.file_name().to_str()?.parse::<u32>().ok()?;
            if e.metadata().ok()?.uid() != me {
                return None;
            }
            Some((pid, std::fs::read(e.path().join("cmdline")).ok()?))
        })
        .collect()
}

/// `libc::kill`, on the machine: in the Android app the pid is the server's (its processes, its children started by
/// `process::Command`), so the signal is sent there. 0 / -1 (every process) are refused there.
///
/// # Safety
/// As libc::kill.
pub unsafe fn kill(pid: libc::pid_t, sig: libc::c_int) -> libc::c_int {
    if !remote() {
        return libc::kill(pid, sig);
    }
    match calls::call("os.kill", serde_json::json!({ "pid": pid, "sig": sig })) {
        Ok(v) => v.as_i64().unwrap_or(-1) as libc::c_int,
        Err(_) => -1,
    }
}

/// The user's id on the machine (the server's user in the Android app).
pub fn uid() -> u32 {
    if let Some(v) = link::get().filter(|_| remote()).and_then(|l| l.info().ok()).and_then(|i| i["uid"].as_u64()) {
        return v as u32;
    }
    unsafe { libc::getuid() }
}

/// The user's group id on the machine (the server's in the Android app).
pub fn gid() -> u32 {
    if let Some(v) = link::get().filter(|_| remote()).and_then(|l| l.info().ok()).and_then(|i| i["gid"].as_u64()) {
        return v as u32;
    }
    unsafe { libc::getgid() }
}

/// The first of `candidates` that is a file (executable too, with `exec`): a program looked for along PATH. On the
/// phone one question to the server for all of them (a stat each was a round trip each).
pub fn first_file(candidates: &[std::path::PathBuf], exec: bool) -> Option<std::path::PathBuf> {
    if link::get().is_some() {
        match calls::call("fs.first_file", serde_json::json!({ "paths": candidates, "exec": exec })) {
            Ok(v) => return v.as_str().map(std::path::PathBuf::from),
            // (a server older than the call: a stat each)
            Err(e) if e.contains("has no function") => {
                use crate::os::posix::fs::PermissionsExt;
                return candidates.iter().find(|p| fs::metadata(p).is_ok_and(|m| m.is_file() && (!exec || m.permissions().mode() & 0o111 != 0))).cloned();
            }
            Err(_) => return None,
        }
    }
    first_file_here(candidates, exec)
}

pub fn first_file_here(candidates: &[std::path::PathBuf], exec: bool) -> Option<std::path::PathBuf> {
    use crate::os::posix::fs::PermissionsExt;
    candidates.iter().find(|p| std::fs::metadata(p).is_ok_and(|m| m.is_file() && (!exec || m.permissions().mode() & 0o111 != 0))).cloned()
}

/// The first of `candidates` that exists (a file, a folder): e.g. the `.git` of the folders upwards. One question to
/// the server on the phone.
pub fn first_existing(candidates: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    if link::get().is_some() {
        match calls::call("fs.first_file", serde_json::json!({ "paths": candidates, "any": true })) {
            Ok(v) => return v.as_str().map(std::path::PathBuf::from),
            Err(e) if e.contains("has no function") => return candidates.iter().find(|p| fs::metadata(p).is_ok()).cloned(),
            Err(_) => return None,
        }
    }
    first_existing_here(candidates)
}

pub fn first_existing_here(candidates: &[std::path::PathBuf]) -> Option<std::path::PathBuf> {
    candidates.iter().find(|p| std::fs::metadata(p).is_ok()).cloned()
}
