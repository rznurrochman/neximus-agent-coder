//! What the guard does to a process of the user: lower its CPU and IO priority, put it first in line for the OOM
//! killer, stop and continue it. Each takes the process's start too: a pid used again by another process is left
//! alone (signals go through a pidfd opened before the check).
#[cfg(unix)]
use crate::os::posix::libc;
use super::procfs;

/// The process named by (pid, start) still runs and is the user's.
pub fn same(pid: u32, start: u64) -> bool {
    procfs::start_of(pid) == Some(start) && owner(pid) == Some(procfs::uid())
}

pub fn owner(pid: u32) -> Option<u32> {
    use crate::os::posix::fs::MetadataExt;
    crate::os::fs::metadata(format!("/proc/{pid}")).ok().map(|m| m.uid())
}

/// Sends `sig` to exactly that process. False when it is gone or another one has its pid now.
#[cfg(windows)]
pub fn signal(pid: u32, start: u64, sig: i32) -> bool {
    pid > 1 && same(pid, start) && unsafe { crate::os::kill(pid as i32, sig) } == 0
}

/// Sends `sig` to exactly that process. False when it is gone or another one has its pid now.
#[cfg(unix)]
pub fn signal(pid: u32, start: u64, sig: i32) -> bool {
    if pid <= 1 {
        return false;
    }
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::c_long, 0 as libc::c_long) } as i32;
    if fd < 0 {
        // kernels before 5.3: check, then signal
        return same(pid, start) && unsafe { crate::os::kill(pid as i32, sig) } == 0;
    }
    let ok = same(pid, start) && unsafe { libc::syscall(libc::SYS_pidfd_send_signal, fd as libc::c_long, sig as libc::c_long, std::ptr::null::<libc::c_void>(), 0 as libc::c_long) } == 0;
    unsafe { libc::close(fd) };
    ok
}

/// The threads of a process (nice and ionice are per thread on Linux).
#[cfg(unix)]
fn threads(pid: u32) -> Vec<i32> {
    crate::os::fs::read_dir(format!("/proc/{pid}/task")).map(|d| d.flatten().filter_map(|e| e.file_name().to_str().and_then(|n| n.parse().ok())).collect()).unwrap_or_else(|_| vec![pid as i32])
}

/// nice 19 on every thread (Linux only: the guard has no Windows side yet).
#[cfg(windows)]
pub fn renice(_pid: u32, _start: u64, _nice: i32) -> bool {
    false
}

/// nice 19 on every thread.
#[cfg(unix)]
pub fn renice(pid: u32, start: u64, nice: i32) -> bool {
    if !same(pid, start) {
        return false;
    }
    let mut ok = true;
    for tid in threads(pid) {
        let r = unsafe { libc::setpriority(libc::PRIO_PROCESS, tid as libc::id_t, nice) };
        ok &= r == 0;
    }
    ok
}

#[cfg(unix)]
const IOPRIO_WHO_PROCESS: i64 = 1;
#[cfg(unix)]
const IOPRIO_CLASS_IDLE: i64 = 3;

/// ionice idle (Linux only).
#[cfg(windows)]
pub fn ionice_idle(_pid: u32, _start: u64) -> bool {
    false
}

/// ionice idle (class 3) on every thread.
#[cfg(unix)]
pub fn ionice_idle(pid: u32, start: u64) -> bool {
    if !same(pid, start) {
        return false;
    }
    let prio = IOPRIO_CLASS_IDLE << 13;
    let mut ok = true;
    for tid in threads(pid) {
        let r = unsafe { libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, tid as i64, prio) };
        ok &= r == 0;
    }
    ok
}

/// Raises oom_score_adj (a user may raise their own; lowering needs the root helper).
pub fn raise_oom(pid: u32, start: u64, value: i32) -> bool {
    if !same(pid, start) {
        return false;
    }
    if procfs::oom_score_adj(pid).is_some_and(|v| v >= value) {
        return true;
    }
    crate::os::fs::write(format!("/proc/{pid}/oom_score_adj"), value.to_string()).is_ok()
}

// (Linux: /proc, nice, ionice)
#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// Live, on throwaway processes this test starts itself only.
    #[test]
    fn on_our_own_sleep() {
        let mut child = crate::os::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id();
        std::thread::sleep(std::time::Duration::from_millis(50));
        let start = procfs::start_of(pid).unwrap();
        assert!(same(pid, start));
        assert!(!same(pid, start + 1));
        assert!(renice(pid, start, 19));
        assert_eq!(procfs::pid_stat(pid).unwrap().nice, 19);
        assert!(ionice_idle(pid, start));
        let prio = unsafe { libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, pid as i64) };
        assert_eq!(prio >> 13, IOPRIO_CLASS_IDLE);
        assert!(raise_oom(pid, start, 1000));
        assert_eq!(procfs::oom_score_adj(pid), Some(1000));
        // a wrong start: nothing is sent
        assert!(!signal(pid, start + 1, libc::SIGSTOP));
        assert!(signal(pid, start, libc::SIGSTOP));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(procfs::pid_stat(pid).unwrap().state, 'T');
        assert!(signal(pid, start, libc::SIGCONT));
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(procfs::pid_stat(pid).unwrap().state, 'S');
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!signal(pid, start, libc::SIGCONT));
        assert!(!renice(pid, start, 19));
    }
}
