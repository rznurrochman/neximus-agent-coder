//! The root helper: `pkexec /usr/local/libexec/neximus-guard-helper --guard-helper set-oom PID VALUE`.
//!
//! It does one thing: write VALUE to /proc/PID/oom_score_adj, when the process PID belongs to the user who ran
//! pkexec (PKEXEC_UID) and VALUE is within MIN_VALUE..=MAX_VALUE. No shell, no path, no other command, no other
//! variable of the environment. The process is opened once (/proc/PID as a directory) and both the owner check and
//! the write go through that handle, so a pid used again by another process in between makes the write fail.
//!
//! This file is also the whole of the small `neximus-guard-helper` binary (src/guard/helper_bin.rs): it uses only
//! std and libc.
#[cfg(unix)]
use std::ffi::CString;

pub const MIN_VALUE: i32 = -900;
pub const MAX_VALUE: i32 = 1000;
/// /proc/sys/kernel/pid_max can be at most 2^22
pub const PID_MAX: u32 = 4_194_304;

pub const EXIT_OK: i32 = 0;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_DENIED: i32 = 3;
pub const EXIT_GONE: i32 = 4;
pub const EXIT_FAILED: i32 = 5;

#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub pid: u32,
    pub value: i32,
}

/// A decimal number of the kernel's own form: digits only, no sign, no leading zero, at most `max_len` digits.
fn plain_digits(s: &str, max_len: usize) -> Option<u64> {
    if s.is_empty() || s.len() > max_len || !s.bytes().all(|b| b.is_ascii_digit()) || (s.len() > 1 && s.starts_with('0')) {
        return None;
    }
    s.parse().ok()
}

pub fn parse_pid(s: &str) -> Option<u32> {
    let v = plain_digits(s, 7)?;
    // pid 1 (init) is never the user's
    (2..=PID_MAX as u64).contains(&v).then_some(v as u32)
}

pub fn parse_value(s: &str) -> Option<i32> {
    let (neg, digits) = match s.strip_prefix('-') {
        Some(d) => (true, d),
        None => (false, s),
    };
    let v = plain_digits(digits, 4)? as i32;
    if neg && v == 0 {
        return None; // "-0"
    }
    let v = if neg { -v } else { v };
    (MIN_VALUE..=MAX_VALUE).contains(&v).then_some(v)
}

/// The arguments after the program name: exactly `--guard-helper set-oom PID VALUE`.
pub fn parse_args(args: &[String]) -> Result<Request, &'static str> {
    match args {
        [mode, cmd, pid, value] if mode == "--guard-helper" && cmd == "set-oom" => {
            let pid = parse_pid(pid).ok_or("bad pid")?;
            let value = parse_value(value).ok_or("value out of range")?;
            Ok(Request { pid, value })
        }
        _ => Err("usage: neximus-guard-helper --guard-helper set-oom PID VALUE"),
    }
}

/// The uid of the user who ran pkexec: digits only, not root.
pub fn parse_caller(v: Option<&str>) -> Option<u32> {
    let v = plain_digits(v?, 10)?;
    (v > 0 && v < u32::MAX as u64).then_some(v as u32)
}

/// True when every uid of the status file (real, effective, saved, file system) is the caller's.
pub fn owned_by(status: &str, caller: u32) -> bool {
    let Some(line) = status.lines().find(|l| l.starts_with("Uid:")) else { return false };
    let uids: Vec<&str> = line[4..].split_whitespace().collect();
    uids.len() == 4 && uids.iter().all(|u| plain_digits(u, 10) == Some(caller as u64))
}

#[cfg(unix)]
struct Fd(libc::c_int);
#[cfg(unix)]
impl Drop for Fd {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

#[cfg(unix)]
fn open_at(dir: Option<&Fd>, path: &str, flags: libc::c_int) -> Result<Fd, i32> {
    let c = CString::new(path).map_err(|_| libc::EINVAL)?;
    let fd = unsafe {
        match dir {
            Some(d) => libc::openat(d.0, c.as_ptr(), flags | libc::O_CLOEXEC | libc::O_NOFOLLOW),
            None => libc::open(c.as_ptr(), flags | libc::O_CLOEXEC | libc::O_NOFOLLOW),
        }
    };
    if fd < 0 {
        Err(std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO))
    } else {
        Ok(Fd(fd))
    }
}

#[cfg(unix)]
fn read_fd(fd: &Fd) -> Option<String> {
    let mut buf = vec![0u8; 8192];
    let mut len = 0;
    loop {
        if len == buf.len() {
            break;
        }
        let n = unsafe { libc::read(fd.0, buf[len..].as_mut_ptr() as *mut libc::c_void, buf.len() - len) };
        if n < 0 {
            return None;
        }
        if n == 0 {
            break;
        }
        len += n as usize;
    }
    buf.truncate(len);
    String::from_utf8(buf).ok()
}

/// Does the request: checks the owner through the opened process, writes the value. Returns an exit code.
#[cfg(unix)]
pub fn apply(req: &Request, caller: u32) -> i32 {
    let gone = |e: i32| if e == libc::ENOENT || e == libc::ESRCH { EXIT_GONE } else { EXIT_FAILED };
    let dir = match open_at(None, &format!("/proc/{}", req.pid), libc::O_RDONLY | libc::O_DIRECTORY) {
        Ok(d) => d,
        Err(e) => return gone(e),
    };
    // the owner of the directory and of every uid in status
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dir.0, &mut st) } != 0 || st.st_uid != caller {
        return EXIT_DENIED;
    }
    let status = match open_at(Some(&dir), "status", libc::O_RDONLY) {
        Ok(f) => f,
        Err(e) => return gone(e),
    };
    match read_fd(&status) {
        Some(text) if owned_by(&text, caller) => {}
        Some(_) => return EXIT_DENIED,
        None => return EXIT_GONE,
    }
    let file = match open_at(Some(&dir), "oom_score_adj", libc::O_WRONLY) {
        Ok(f) => f,
        Err(e) => return gone(e),
    };
    let text = req.value.to_string();
    let n = unsafe { libc::write(file.0, text.as_ptr() as *const libc::c_void, text.len()) };
    if n == text.len() as isize {
        EXIT_OK
    } else {
        let e = std::io::Error::last_os_error().raw_os_error().unwrap_or(libc::EIO);
        gone(e)
    }
}

/// Windows has no pkexec and no oom_score_adj: the helper refuses.
#[cfg(windows)]
pub fn apply(_req: &Request, _caller: u32) -> i32 {
    EXIT_FAILED
}

/// The helper as a program: root (through pkexec) only, the exact arguments only.
pub fn main_with(args: &[String], pkexec_uid: Option<&str>, euid: u32) -> i32 {
    if euid != 0 {
        eprintln!("neximus-guard-helper: run through pkexec");
        return EXIT_DENIED;
    }
    let Some(caller) = parse_caller(pkexec_uid) else {
        eprintln!("neximus-guard-helper: PKEXEC_UID is missing or not a user");
        return EXIT_DENIED;
    };
    let req = match parse_args(args) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("neximus-guard-helper: {e}");
            return EXIT_USAGE;
        }
    };
    apply(&req, caller)
}

/// The entry of `neximus --guard-helper ...` and of the small binary: the arguments after the program name.
pub fn run() -> i32 {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let uid = std::env::var("PKEXEC_UID").ok();
    #[cfg(unix)]
    let euid = unsafe { libc::geteuid() };
    // (Windows: never root, so the helper says it must run through pkexec)
    #[cfg(windows)]
    let euid = 1;
    main_with(&args, uid.as_deref(), euid)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn accepts_only_the_one_command() {
        assert_eq!(parse_args(&a(&["--guard-helper", "set-oom", "1234", "-900"])), Ok(Request { pid: 1234, value: -900 }));
        assert_eq!(parse_args(&a(&["--guard-helper", "set-oom", "1234", "0"])), Ok(Request { pid: 1234, value: 0 }));
        assert_eq!(parse_args(&a(&["--guard-helper", "set-oom", "4194304", "1000"])), Ok(Request { pid: 4_194_304, value: 1000 }));
        for bad in [
            &["--guard-helper", "set-oom", "1234"][..],
            &["--guard-helper", "set-oom", "1234", "-900", "extra"],
            &["--guard-helper", "set-nice", "1234", "5"],
            &["set-oom", "1234", "-900"],
            &["--guard-helper", "SET-OOM", "1234", "-900"],
            &["--other", "set-oom", "1234", "-900"],
            &[],
        ] {
            assert!(parse_args(&a(bad)).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn pids() {
        for bad in ["", "0", "1", "01", "+5", "-5", " 5", "5 ", "5\n", "12345678", "4194305", "0x10", "1e3", "١٢", "../1", "/proc/1", "self", "5;rm"] {
            assert_eq!(parse_pid(bad), None, "{bad:?}");
        }
        assert_eq!(parse_pid("2"), Some(2));
        assert_eq!(parse_pid("999999"), Some(999_999));
    }

    #[test]
    fn values() {
        assert_eq!(parse_value("-900"), Some(-900));
        assert_eq!(parse_value("1000"), Some(1000));
        assert_eq!(parse_value("0"), Some(0));
        assert_eq!(parse_value("-1"), Some(-1));
        for bad in ["-901", "-1000", "1001", "", "-", "-0", "+5", "05", "-05", "--9", "9 ", "1e2", "-900\n", "99999"] {
            assert_eq!(parse_value(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn callers() {
        assert_eq!(parse_caller(Some("1000")), Some(1000));
        for bad in [None, Some(""), Some("0"), Some("-1"), Some("1000x"), Some(" 1000"), Some("4294967295"), Some("99999999999")] {
            assert_eq!(parse_caller(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn owner_check() {
        let mine = "Name:\tkitty\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n";
        assert!(owned_by(mine, 1000));
        assert!(!owned_by(mine, 1001));
        // a setuid program the user started: effective uid root
        assert!(!owned_by("Uid:\t1000\t0\t0\t0\n", 1000));
        assert!(!owned_by("Uid:\t1000\t1000\t1000\n", 1000));
        assert!(!owned_by("Name:\tx\n", 1000));
        assert!(!owned_by("Uid:\t01000\t1000\t1000\t1000\n", 1000));
    }

    #[test]
    fn refuses_without_root_or_caller() {
        let args = a(&["--guard-helper", "set-oom", "1234", "-900"]);
        assert_eq!(main_with(&args, Some("1000"), 1000), EXIT_DENIED);
        assert_eq!(main_with(&args, None, 0), EXIT_DENIED);
        assert_eq!(main_with(&args, Some("0"), 0), EXIT_DENIED);
        assert_eq!(main_with(&a(&["--guard-helper", "sh", "-c", "id"]), Some("1000"), 0), EXIT_USAGE);
    }

    #[test]
    #[cfg(unix)]
    fn apply_checks_the_owner_of_a_real_process() {
        // as an ordinary user: our own process passes the owner check and the write of our own value works (raising
        // is allowed without root); pid 1 (root's) is refused before anything is written
        let me = unsafe { libc::getuid() };
        if me == 0 {
            return;
        }
        let mut child = std::process::Command::new("sleep").arg("5").spawn().unwrap();
        let pid = child.id();
        assert_eq!(apply(&Request { pid, value: 1000 }, me), EXIT_OK);
        assert_eq!(std::fs::read_to_string(format!("/proc/{pid}/oom_score_adj")).unwrap().trim(), "1000");
        assert_eq!(apply(&Request { pid, value: 500 }, me + 1), EXIT_DENIED);
        assert_eq!(apply(&Request { pid: 1, value: 500 }, me), EXIT_DENIED);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(apply(&Request { pid, value: 500 }, me), EXIT_GONE);
    }
}
