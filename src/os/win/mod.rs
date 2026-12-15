//! Windows: what the platform layer (src/os) does with Win32 calls where std has no portable form. docs/windows.md
//! has the whole picture (folders, processes, sockets, what is not there yet).
pub mod posix;

use std::path::PathBuf;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, STILL_ACTIVE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE};

/// The id the code's "user id" questions get (a file's owner, the user of a process): Windows has SIDs, and every
/// file and process this program sees in the user's folders is the user's. Not 0, which the code reads as root.
pub const UID: u32 = 1000;

/// %APPDATA%\neximus (roaming): the settings that follow the user to another machine of the domain.
pub fn config_dir() -> PathBuf {
    known("APPDATA", "AppData\\Roaming").join("neximus")
}

/// %LOCALAPPDATA%\neximus: the data (neximus.db), caches, logs and sockets of this machine.
pub fn data_dir() -> PathBuf {
    known("LOCALAPPDATA", "AppData\\Local").join("neximus")
}

fn known(var: &str, under_home: &str) -> PathBuf {
    std::env::var_os(var).filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(|| home().join(under_home))
}

/// %USERPROFILE% (HOME only when it is a Windows path: Git Bash and MSYS set it to /c/Users/...).
pub fn home() -> PathBuf {
    let ok = |v: &std::ffi::OsStr| !v.is_empty() && PathBuf::from(v).is_absolute();
    std::env::var_os("USERPROFILE")
        .filter(|v| ok(v))
        .or_else(|| std::env::var_os("HOME").filter(|v| ok(v)))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"))
}

struct Handle(HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn open(pid: u32, access: u32) -> Option<Handle> {
    let h = unsafe { OpenProcess(access, 0, pid) };
    (!h.is_null()).then_some(Handle(h))
}

/// Whether the process runs.
pub fn alive(pid: u32) -> bool {
    let Some(h) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION) else { return false };
    let mut code = 0u32;
    unsafe { GetExitCodeProcess(h.0, &mut code) != 0 && code == STILL_ACTIVE as u32 }
}

/// (pid, parent pid, program name) of every process.
pub fn processes() -> Vec<(u32, u32, String)> {
    let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snap == INVALID_HANDLE_VALUE || snap.is_null() {
        return Vec::new();
    }
    let snap = Handle(snap);
    let mut out = Vec::new();
    let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut ok = unsafe { Process32FirstW(snap.0, &mut e) } != 0;
    while ok {
        let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
        out.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len])));
        ok = unsafe { Process32NextW(snap.0, &mut e) } != 0;
    }
    out
}

/// The children of a process, and theirs (deepest first).
fn descendants(pid: u32) -> Vec<u32> {
    let all = processes();
    let mut out = Vec::new();
    let mut todo = vec![pid];
    while let Some(p) = todo.pop() {
        for (child, parent, _) in &all {
            // (a pid is used again on Windows: a "child" older than its parent's pid is not checked here, the
            // snapshot is taken once and the tree is ended right after)
            if *parent == p && *child != p && *child != 0 && !out.contains(child) {
                out.push(*child);
                todo.push(*child);
            }
        }
    }
    out.reverse();
    out
}

/// Ends a process (TerminateProcess: Windows has no signal that asks a program to stop), with its children and
/// theirs when `tree` (as a hang-up to a process group ends a terminal's programs on Linux).
pub fn terminate(pid: u32, tree: bool) -> bool {
    if pid == 0 || pid == std::process::id() {
        return false;
    }
    if tree {
        for child in descendants(pid) {
            if let Some(h) = open(child, PROCESS_TERMINATE) {
                unsafe { TerminateProcess(h.0, 1) };
            }
        }
    }
    match open(pid, PROCESS_TERMINATE) {
        Some(h) => unsafe { TerminateProcess(h.0, 1) != 0 },
        None => false,
    }
}

/// kill(2) for the code written for it: signal 0 asks whether the process runs; SIGTERM, SIGKILL, SIGHUP and SIGINT
/// end it (a negative pid, a process group there: the process and its children); SIGSTOP and SIGCONT are not
/// supported. 0 when done, -1 otherwise.
pub fn signal(pid: i32, sig: i32) -> i32 {
    use posix::libc::{SIGHUP, SIGINT, SIGKILL, SIGTERM};
    let (target, tree) = (pid.unsigned_abs(), pid < 0);
    if target == 0 {
        return -1;
    }
    let ok = match sig {
        0 => alive(target),
        SIGTERM | SIGKILL | SIGHUP | SIGINT => terminate(target, tree),
        _ => false,
    };
    if ok {
        0
    } else {
        -1
    }
}

/// (total, free, free for this user) bytes of the disk that holds `path`.
pub fn disk_space(path: &std::path::Path) -> Option<(u64, u64, u64)> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut avail, &mut total, &mut free) };
    (ok != 0).then_some((total, free, avail))
}

#[cfg(test)]
mod tests {
    use super::posix::{libc, net};
    use std::io::{BufRead, BufReader, Read, Write};

    #[test]
    fn folders() {
        assert!(super::home().is_absolute());
        assert!(super::data_dir().ends_with("neximus"));
        assert!(super::config_dir().ends_with("neximus"));
    }

    /// The local fields and their offset agree with UTC (and mktime takes them back).
    #[test]
    fn local_time() {
        let t: libc::time_t = 1_765_000_000;
        let mut tm: libc::tm = unsafe { std::mem::zeroed() };
        assert!(!unsafe { libc::localtime_r(&t, &mut tm) }.is_null());
        let mut utc: libc::tm = unsafe { std::mem::zeroed() };
        assert!(!unsafe { libc::gmtime_r(&t, &mut utc) }.is_null());
        let local_secs = (tm.tm_hour * 3600 + tm.tm_min * 60 + tm.tm_sec) as i64;
        let utc_secs = (utc.tm_hour * 3600 + utc.tm_min * 60 + utc.tm_sec) as i64;
        assert_eq!((local_secs - utc_secs - tm.tm_gmtoff).rem_euclid(86_400), 0);
        assert_eq!(unsafe { libc::mktime(&mut tm) }, t);
    }

    /// An AF_UNIX listener and a client, both ways, and a pair.
    #[test]
    fn unix_sockets() {
        let path = std::env::temp_dir().join(format!("nx-af-unix-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = net::UnixListener::bind(&path).expect("bind an AF_UNIX socket");
        let server = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(s.try_clone().unwrap()).read_line(&mut line).unwrap();
            let mut w = s;
            w.write_all(format!("got {line}").as_bytes()).unwrap();
        });
        let mut c = net::UnixStream::connect(&path).expect("connect");
        c.write_all(b"hello\n").unwrap();
        let mut answer = String::new();
        c.read_to_string(&mut answer).unwrap();
        server.join().unwrap();
        assert_eq!(answer, "got hello\n");
        let _ = std::fs::remove_file(&path);

        let (mut a, mut b) = net::UnixStream::pair().unwrap();
        a.write_all(b"x").unwrap();
        let mut one = [0u8; 1];
        b.read_exact(&mut one).unwrap();
        assert_eq!(&one, b"x");
    }

    /// poll on a socket and on a program's pipe.
    #[test]
    fn poll_sockets_and_pipes() {
        use super::posix::io::AsRawFd;
        let (mut a, b) = net::UnixStream::pair().unwrap();
        let mut fds = [libc::pollfd { fd: b.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        assert_eq!(unsafe { libc::poll(fds.as_mut_ptr(), 1, 50) }, 0);
        a.write_all(b"x").unwrap();
        assert_eq!(unsafe { libc::poll(fds.as_mut_ptr(), 1, 2000) }, 1);
        assert!(fds[0].revents & libc::POLLIN != 0);

        let mut child = std::process::Command::new("cmd").args(["/C", "echo hi"]).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let out = child.stdout.take().unwrap();
        let mut fds = [libc::pollfd { fd: out.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
        assert_eq!(unsafe { libc::poll(fds.as_mut_ptr(), 1, 5000) }, 1);
        let _ = child.wait();
    }

    /// kill: 0 asks, SIGTERM ends (with the children for a negative pid).
    #[test]
    fn kill_ends_a_process() {
        let mut child = std::process::Command::new("ping").args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        let pid = child.id() as i32;
        assert_eq!(unsafe { libc::kill(pid, 0) }, 0);
        assert_eq!(unsafe { libc::kill(-pid, libc::SIGTERM) }, 0);
        let status = child.wait().unwrap();
        assert!(!status.success());
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
    }

    /// which() finds the programs of PATH by PATHEXT.
    #[test]
    fn which_follows_pathext() {
        let cmd = crate::agents::which("cmd").expect("cmd.exe");
        assert!(cmd.to_ascii_lowercase().ends_with("cmd.exe"), "{cmd}");
        assert!(crate::agents::which("powershell").is_some());
        assert!(crate::agents::which("no-such-program-nx").is_none());
    }
}
