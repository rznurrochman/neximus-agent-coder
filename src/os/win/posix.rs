//! The POSIX names of src/os/posix.rs on Windows: libc's and std's unix extensions as far as the shared code uses
//! them, with the Windows meaning where there is one and a harmless value where there is none.
//!
//! - processes: `kill` ends a process (and its children for a negative pid), signal 0 asks whether it runs; a
//!   CommandExt `pre_exec` hook is never run (there is no fork), `process_group(0)` is CREATE_NEW_PROCESS_GROUP.
//! - files: a mode is the read-only flag (0o700 / 0o500 when read back); the files of the user's folders are private
//!   to the user through the ACLs Windows gives them, so 0o600 and the like have nothing more to do.
//! - sockets: `UnixStream` / `UnixListener` are AF_UNIX sockets (Windows 10 1803 and later), `UnixStream::pair` a
//!   connected pair on 127.0.0.1; `poll` is WSAPoll, for sockets only.
//! - users: one user, id `win::UID`; no passwd database (getpwuid gives null, as for an unknown user).

pub mod libc {
    #![allow(non_camel_case_types)]
    pub use ::libc::*;


    pub type pid_t = i32;
    pub type uid_t = u32;
    pub type gid_t = u32;
    pub type id_t = u32;
    pub type nfds_t = u32;
    pub type socklen_t = i32;

    // the signals the code sends, with Linux's numbers (SIGINT and SIGTERM are the C runtime's, the same)
    pub const SIGHUP: c_int = 1;
    pub const SIGKILL: c_int = 9;
    pub const SIGCONT: c_int = 18;
    pub const SIGSTOP: c_int = 19;

    // access(): the C runtime's _access modes
    pub const F_OK: c_int = 0;
    pub const W_OK: c_int = 2;
    pub const R_OK: c_int = 4;

    pub const _SC_CLK_TCK: c_int = 2;
    pub const _SC_PAGESIZE: c_int = 30;
    pub const PR_SET_PDEATHSIG: c_int = 1;

    /// The Linux values the code compares with; sysconf answers with Linux's usual ones (nothing reads /proc here).
    pub unsafe fn sysconf(name: c_int) -> c_long {
        match name {
            _SC_CLK_TCK => 100,
            _SC_PAGESIZE => 4096,
            _ => -1,
        }
    }

    pub unsafe fn kill(pid: pid_t, sig: c_int) -> c_int {
        crate::os::win::signal(pid, sig)
    }

    pub unsafe fn getuid() -> uid_t {
        crate::os::win::UID
    }
    pub unsafe fn geteuid() -> uid_t {
        crate::os::win::UID
    }
    pub unsafe fn getgid() -> gid_t {
        crate::os::win::UID
    }

    /// (only ever called from a `pre_exec` hook, which Windows does not run)
    pub unsafe fn setsid() -> pid_t {
        -1
    }
    /// (only ever called from a `pre_exec` hook, which Windows does not run)
    pub unsafe fn prctl(_option: c_int, _arg: c_int) -> c_int {
        -1
    }

    /// Linux's struct tm: the C runtime's fields, then the offset from UTC and the zone's name (null here) that
    /// localtime_r fills in.
    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct tm {
        pub tm_sec: c_int,
        pub tm_min: c_int,
        pub tm_hour: c_int,
        pub tm_mday: c_int,
        pub tm_mon: c_int,
        pub tm_year: c_int,
        pub tm_wday: c_int,
        pub tm_yday: c_int,
        pub tm_isdst: c_int,
        pub tm_gmtoff: i64,
        pub tm_zone: *const c_char,
    }

    extern "C" {
        #[link_name = "_mktime64"]
        fn crt_mktime(tm: *mut ::libc::tm) -> time_t;
        #[link_name = "_mkgmtime64"]
        fn crt_mkgmtime(tm: *mut ::libc::tm) -> time_t;
    }

    fn to_crt(t: &tm) -> ::libc::tm {
        ::libc::tm { tm_sec: t.tm_sec, tm_min: t.tm_min, tm_hour: t.tm_hour, tm_mday: t.tm_mday, tm_mon: t.tm_mon, tm_year: t.tm_year, tm_wday: t.tm_wday, tm_yday: t.tm_yday, tm_isdst: t.tm_isdst }
    }

    fn of_crt(c: &::libc::tm, gmtoff: i64) -> tm {
        tm { tm_sec: c.tm_sec, tm_min: c.tm_min, tm_hour: c.tm_hour, tm_mday: c.tm_mday, tm_mon: c.tm_mon, tm_year: c.tm_year, tm_wday: c.tm_wday, tm_yday: c.tm_yday, tm_isdst: c.tm_isdst, tm_gmtoff: gmtoff, tm_zone: std::ptr::null() }
    }

    /// The local fields of a moment, with their offset from UTC (the fields read as UTC, minus the moment).
    pub unsafe fn localtime_r(t: *const time_t, out: *mut tm) -> *mut tm {
        let mut c: ::libc::tm = std::mem::zeroed();
        if localtime_s(&mut c, t) != 0 {
            return std::ptr::null_mut();
        }
        let mut copy = c;
        *out = of_crt(&c, crt_mkgmtime(&mut copy) - *t);
        out
    }

    pub unsafe fn gmtime_r(t: *const time_t, out: *mut tm) -> *mut tm {
        let mut c: ::libc::tm = std::mem::zeroed();
        if gmtime_s(&mut c, t) != 0 {
            return std::ptr::null_mut();
        }
        *out = of_crt(&c, 0);
        out
    }

    /// The moment of local fields (normalised in place, as mktime(3) does).
    pub unsafe fn mktime(t: *mut tm) -> time_t {
        let mut c = to_crt(&*t);
        let r = crt_mktime(&mut c);
        if r != -1 {
            let mut copy = c;
            *t = of_crt(&c, crt_mkgmtime(&mut copy) - r);
        }
        r
    }

    /// The user database has no entry on Windows: the code falls back to the environment as for an unknown user.
    #[repr(C)]
    pub struct passwd {
        pub pw_name: *mut c_char,
        pub pw_passwd: *mut c_char,
        pub pw_uid: uid_t,
        pub pw_gid: gid_t,
        pub pw_gecos: *mut c_char,
        pub pw_dir: *mut c_char,
        pub pw_shell: *mut c_char,
    }
    pub unsafe fn getpwuid(_uid: uid_t) -> *mut passwd {
        std::ptr::null_mut()
    }
    pub unsafe fn getpwnam(_name: *const c_char) -> *mut passwd {
        std::ptr::null_mut()
    }

    // poll(): WSAPoll's flags
    pub const POLLIN: c_short = 0x0100 | 0x0200;
    pub const POLLOUT: c_short = 0x0010;
    pub const POLLERR: c_short = 0x0001;
    pub const POLLHUP: c_short = 0x0002;
    pub const POLLNVAL: c_short = 0x0004;

    /// The layout of WSAPOLLFD: a socket (or a pipe's handle, see `poll`), its events, what happened.
    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct pollfd {
        pub fd: super::io::RawFd,
        pub events: c_short,
        pub revents: c_short,
    }

    /// WSAPoll for sockets. With a pipe among them (the output of a program), each is looked at every 10 ms
    /// instead: a pipe is readable when it holds bytes (PeekNamedPipe) or its writer is gone (POLLHUP), a file always.
    pub unsafe fn poll(fds: *mut pollfd, n: nfds_t, timeout: c_int) -> c_int {
        use windows_sys::Win32::Networking::WinSock::{WSAGetLastError, WSAPoll, WSAENOTSOCK, WSAPOLLFD};
        if n == 0 {
            std::thread::sleep(std::time::Duration::from_millis(timeout.max(0) as u64));
            return 0;
        }
        let r = WSAPoll(fds as *mut WSAPOLLFD, n, timeout);
        if r >= 0 || WSAGetLastError() != WSAENOTSOCK {
            return r;
        }
        let list = std::slice::from_raw_parts_mut(fds, n as usize);
        let deadline = (timeout >= 0).then(|| std::time::Instant::now() + std::time::Duration::from_millis(timeout as u64));
        loop {
            let mut ready = 0;
            for p in list.iter_mut() {
                p.revents = ready_now(p);
                if p.revents != 0 {
                    ready += 1;
                }
            }
            if ready > 0 || deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                return ready;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    unsafe fn ready_now(p: &pollfd) -> c_short {
        use windows_sys::Win32::Networking::WinSock::{WSAPoll, WSAPOLLFD};
        use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_DISK};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let mut one = WSAPOLLFD { fd: p.fd as usize, events: p.events, revents: 0 };
        if WSAPoll(&mut one, 1, 0) >= 0 {
            return one.revents;
        }
        let handle = p.fd as usize as windows_sys::Win32::Foundation::HANDLE;
        if GetFileType(handle) == FILE_TYPE_DISK {
            return p.events & (POLLIN | POLLOUT);
        }
        let mut avail = 0u32;
        let mut rev = 0;
        if PeekNamedPipe(handle, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut avail, std::ptr::null_mut()) == 0 {
            rev |= POLLHUP;
        } else if avail > 0 {
            rev |= p.events & POLLIN;
        }
        rev | (p.events & POLLOUT)
    }
}

pub mod io {
    use std::os::windows::io::AsRawSocket;

    /// A socket or a handle (what poll and AsRawFd deal in on Windows).
    pub type RawFd = std::os::windows::io::RawSocket;

    pub trait AsRawFd {
        fn as_raw_fd(&self) -> RawFd;
    }

    macro_rules! sockets {
        ($($t:ty),*) => {$(
            impl AsRawFd for $t {
                fn as_raw_fd(&self) -> RawFd {
                    self.as_raw_socket()
                }
            }
        )*};
    }
    sockets!(std::net::TcpStream, std::net::TcpListener, std::net::UdpSocket, super::net::UnixStream, super::net::UnixListener);

    // (pipes and files: their handle, which `libc::poll` tells from a socket)
    macro_rules! handles {
        ($($t:ty),*) => {$(
            impl AsRawFd for $t {
                fn as_raw_fd(&self) -> RawFd {
                    std::os::windows::io::AsRawHandle::as_raw_handle(self) as usize as RawFd
                }
            }
        )*};
    }
    handles!(std::process::ChildStdout, std::process::ChildStderr, std::process::ChildStdin, std::fs::File);
}

pub mod fd {
    pub use super::io::{AsRawFd, RawFd};
}

pub mod ffi {
    use std::ffi::{OsStr, OsString};

    pub trait OsStrExt {
        fn as_bytes(&self) -> &[u8];
    }
    impl OsStrExt for OsStr {
        /// (WTF-8: the UTF-8 of the name for every name that is valid Unicode)
        fn as_bytes(&self) -> &[u8] {
            self.as_encoded_bytes()
        }
    }

    pub trait OsStringExt {
        fn from_vec(vec: Vec<u8>) -> Self;
        fn into_vec(self) -> Vec<u8>;
    }
    impl OsStringExt for OsString {
        /// (bytes that are not UTF-8 have no Windows name: they become U+FFFD)
        fn from_vec(vec: Vec<u8>) -> OsString {
            OsString::from(String::from_utf8_lossy(&vec).into_owned())
        }
        fn into_vec(self) -> Vec<u8> {
            self.into_encoded_bytes()
        }
    }
}

pub mod fs {
    use std::io;
    use std::path::Path;
    use std::time::UNIX_EPOCH;

    const S_IFDIR: u32 = 0o040000;
    const S_IFREG: u32 = 0o100000;
    const S_IFLNK: u32 = 0o120000;

    pub trait PermissionsExt {
        fn mode(&self) -> u32;
        fn set_mode(&mut self, mode: u32);
        fn from_mode(mode: u32) -> Self;
    }

    impl PermissionsExt for std::fs::Permissions {
        /// The user's bits only (the folders of the user are the user's), executable: Windows runs a file by its
        /// extension, not by a bit.
        fn mode(&self) -> u32 {
            if self.readonly() {
                0o500
            } else {
                0o700
            }
        }
        fn set_mode(&mut self, mode: u32) {
            self.set_readonly(mode & 0o200 == 0);
        }
        fn from_mode(mode: u32) -> std::fs::Permissions {
            // (std has no constructor for them on Windows: those of this program's file, which is a plain file)
            let mut p = std::env::current_exe().and_then(std::fs::metadata).or_else(|_| std::fs::metadata(std::env::temp_dir())).map(|m| m.permissions()).expect("the permissions of a file");
            p.set_readonly(mode & 0o200 == 0);
            p
        }
    }

    pub trait MetadataExt {
        fn mode(&self) -> u32;
        fn uid(&self) -> u32;
        fn gid(&self) -> u32;
        fn ino(&self) -> u64;
        fn dev(&self) -> u64;
        fn nlink(&self) -> u64;
        fn size(&self) -> u64;
        fn mtime(&self) -> i64;
        fn mtime_nsec(&self) -> i64;
        fn atime(&self) -> i64;
        fn ctime(&self) -> i64;
        fn blocks(&self) -> u64;
        fn blksize(&self) -> u64;
    }

    fn secs(t: io::Result<std::time::SystemTime>) -> (i64, i64) {
        match t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()) {
            Some(d) => (d.as_secs() as i64, d.subsec_nanos() as i64),
            None => (0, 0),
        }
    }

    impl MetadataExt for std::fs::Metadata {
        fn mode(&self) -> u32 {
            let kind = if self.file_type().is_symlink() {
                S_IFLNK
            } else if self.is_dir() {
                S_IFDIR
            } else {
                S_IFREG
            };
            kind | PermissionsExt::mode(&self.permissions())
        }
        fn uid(&self) -> u32 {
            crate::os::win::UID
        }
        fn gid(&self) -> u32 {
            crate::os::win::UID
        }
        fn ino(&self) -> u64 {
            0
        }
        fn dev(&self) -> u64 {
            0
        }
        fn nlink(&self) -> u64 {
            1
        }
        fn size(&self) -> u64 {
            self.len()
        }
        fn mtime(&self) -> i64 {
            secs(self.modified()).0
        }
        fn mtime_nsec(&self) -> i64 {
            secs(self.modified()).1
        }
        fn atime(&self) -> i64 {
            secs(self.accessed()).0
        }
        fn ctime(&self) -> i64 {
            secs(self.created().or_else(|_| self.modified())).0
        }
        fn blocks(&self) -> u64 {
            self.len().div_ceil(512)
        }
        fn blksize(&self) -> u64 {
            4096
        }
    }

    pub trait OpenOptionsExt {
        fn mode(&mut self, mode: u32) -> &mut Self;
        fn custom_flags(&mut self, flags: i32) -> &mut Self;
    }
    impl OpenOptionsExt for std::fs::OpenOptions {
        fn mode(&mut self, _mode: u32) -> &mut Self {
            self
        }
        /// (O_NOFOLLOW and the like: nothing on Windows)
        fn custom_flags(&mut self, _flags: i32) -> &mut Self {
            self
        }
    }

    pub trait DirBuilderExt {
        fn mode(&mut self, mode: u32) -> &mut Self;
    }
    impl DirBuilderExt for std::fs::DirBuilder {
        fn mode(&mut self, _mode: u32) -> &mut Self {
            self
        }
    }

    /// A symbolic link (Windows tells a folder's from a file's; making one needs Developer Mode or an elevated
    /// program, else the error says so).
    pub fn symlink<P: AsRef<Path>, Q: AsRef<Path>>(original: P, link: Q) -> io::Result<()> {
        let (original, link) = (original.as_ref(), link.as_ref());
        let target = if original.is_absolute() { original.to_path_buf() } else { link.parent().unwrap_or(Path::new(".")).join(original) };
        if target.is_dir() {
            std::os::windows::fs::symlink_dir(original, link)
        } else {
            std::os::windows::fs::symlink_file(original, link)
        }
    }
}

pub mod process {
    use std::ffi::OsStr;
    use std::io;
    use std::os::windows::process::CommandExt as _;

    pub trait CommandExt {
        /// Never run on Windows (there is no fork): what the hooks do there (a session of its own, a signal when the
        /// parent dies) has other means, see docs/windows.md.
        ///
        /// # Safety
        /// As std's.
        unsafe fn pre_exec<F>(&mut self, f: F) -> &mut Self
        where
            F: FnMut() -> io::Result<()> + Send + Sync + 'static;
        /// A group of its own (0): CREATE_NEW_PROCESS_GROUP; another group cannot be joined.
        fn process_group(&mut self, pgroup: i32) -> &mut Self;
        fn uid(&mut self, id: u32) -> &mut Self;
        fn gid(&mut self, id: u32) -> &mut Self;
        fn arg0<S: AsRef<OsStr>>(&mut self, arg: S) -> &mut Self;
    }

    impl CommandExt for std::process::Command {
        unsafe fn pre_exec<F>(&mut self, _f: F) -> &mut Self
        where
            F: FnMut() -> io::Result<()> + Send + Sync + 'static,
        {
            self
        }
        fn process_group(&mut self, pgroup: i32) -> &mut Self {
            if pgroup == 0 {
                self.creation_flags(windows_sys::Win32::System::Threading::CREATE_NEW_PROCESS_GROUP);
            }
            self
        }
        fn uid(&mut self, _id: u32) -> &mut Self {
            self
        }
        fn gid(&mut self, _id: u32) -> &mut Self {
            self
        }
        fn arg0<S: AsRef<OsStr>>(&mut self, _arg: S) -> &mut Self {
            self
        }
    }

    pub trait ExitStatusExt {
        fn from_raw(raw: i32) -> Self;
        /// A program on Windows ends with a code, never by a signal.
        fn signal(&self) -> Option<i32>;
    }

    impl ExitStatusExt for std::process::ExitStatus {
        fn from_raw(raw: i32) -> std::process::ExitStatus {
            // (a wait status of Linux holds the code in its second byte)
            std::os::windows::process::ExitStatusExt::from_raw(((raw >> 8) & 0xff) as u32)
        }
        fn signal(&self) -> Option<i32> {
            None
        }
    }
}

pub mod net {
    //! AF_UNIX sockets of Windows (10 1803 and later). The socket is a winsock SOCKET like a TCP one, so std's
    //! TcpStream reads, writes, clones and closes it; only connect, bind and accept need calls of their own (std
    //! would want an IP address).
    use std::io::{self, Read, Write};
    use std::net::{Shutdown, TcpListener, TcpStream};
    use std::os::windows::io::{AsRawSocket, FromRawSocket, RawSocket};
    use std::path::Path;
    use std::time::Duration;
    use windows_sys::Win32::Networking::WinSock as ws;

    fn startup() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| unsafe {
            let mut data: ws::WSADATA = std::mem::zeroed();
            ws::WSAStartup(0x202, &mut data);
        });
    }

    fn last() -> io::Error {
        io::Error::from_raw_os_error(unsafe { ws::WSAGetLastError() })
    }

    fn socket() -> io::Result<ws::SOCKET> {
        startup();
        let s = unsafe { ws::WSASocketW(ws::AF_UNIX as i32, ws::SOCK_STREAM, 0, std::ptr::null(), 0, ws::WSA_FLAG_OVERLAPPED | ws::WSA_FLAG_NO_HANDLE_INHERIT) };
        if s == ws::INVALID_SOCKET {
            return Err(last());
        }
        Ok(s)
    }

    fn address(path: &Path) -> io::Result<(ws::SOCKADDR_UN, i32)> {
        let mut addr = ws::SOCKADDR_UN { sun_family: ws::AF_UNIX, ..Default::default() };
        let bytes = path.to_str().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "the socket path is not valid Unicode"))?.as_bytes();
        if bytes.len() >= addr.sun_path.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "the socket path is too long"));
        }
        for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
            *d = *s as i8;
        }
        Ok((addr, std::mem::size_of::<ws::SOCKADDR_UN>() as i32))
    }

    fn close(s: ws::SOCKET) {
        unsafe { ws::closesocket(s) };
    }

    #[derive(Debug)]
    pub struct UnixStream(TcpStream);

    impl UnixStream {
        pub fn connect<P: AsRef<Path>>(path: P) -> io::Result<UnixStream> {
            let (addr, len) = address(path.as_ref())?;
            let s = socket()?;
            if unsafe { ws::connect(s, &addr as *const _ as *const ws::SOCKADDR, len) } != 0 {
                let e = last();
                close(s);
                return Err(e);
            }
            Ok(UnixStream(unsafe { TcpStream::from_raw_socket(s as RawSocket) }))
        }

        /// Two connected ends, over 127.0.0.1 (Windows has no socketpair): the accepted end is checked to be the
        /// one connected here.
        pub fn pair() -> io::Result<(UnixStream, UnixStream)> {
            let listener = TcpListener::bind("127.0.0.1:0")?;
            let a = TcpStream::connect(listener.local_addr()?)?;
            loop {
                let (b, peer) = listener.accept()?;
                if peer == a.local_addr()? {
                    let _ = a.set_nodelay(true);
                    let _ = b.set_nodelay(true);
                    return Ok((UnixStream(a), UnixStream(b)));
                }
            }
        }

        pub fn try_clone(&self) -> io::Result<UnixStream> {
            self.0.try_clone().map(UnixStream)
        }
        pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
            self.0.set_nonblocking(on)
        }
        pub fn set_read_timeout(&self, d: Option<Duration>) -> io::Result<()> {
            self.0.set_read_timeout(d)
        }
        pub fn set_write_timeout(&self, d: Option<Duration>) -> io::Result<()> {
            self.0.set_write_timeout(d)
        }
        pub fn shutdown(&self, how: Shutdown) -> io::Result<()> {
            self.0.shutdown(how)
        }
        pub fn take_error(&self) -> io::Result<Option<io::Error>> {
            self.0.take_error()
        }
    }

    impl Read for UnixStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Read for &UnixStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            (&self.0).read(buf)
        }
    }
    impl Write for UnixStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }
    impl Write for &UnixStream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            (&self.0).write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            (&self.0).flush()
        }
    }
    impl AsRawSocket for UnixStream {
        fn as_raw_socket(&self) -> RawSocket {
            self.0.as_raw_socket()
        }
    }

    #[derive(Debug)]
    pub struct UnixListener(ws::SOCKET);

    impl UnixListener {
        pub fn bind<P: AsRef<Path>>(path: P) -> io::Result<UnixListener> {
            let (addr, len) = address(path.as_ref())?;
            let s = socket()?;
            if unsafe { ws::bind(s, &addr as *const _ as *const ws::SOCKADDR, len) } != 0 || unsafe { ws::listen(s, 128) } != 0 {
                let e = last();
                close(s);
                return Err(e);
            }
            Ok(UnixListener(s))
        }

        pub fn accept(&self) -> io::Result<(UnixStream, ())> {
            let s = unsafe { ws::accept(self.0, std::ptr::null_mut(), std::ptr::null_mut()) };
            if s == ws::INVALID_SOCKET {
                return Err(last());
            }
            Ok((UnixStream(unsafe { TcpStream::from_raw_socket(s as RawSocket) }), ()))
        }

        pub fn incoming(&self) -> impl Iterator<Item = io::Result<UnixStream>> + '_ {
            std::iter::from_fn(move || Some(self.accept().map(|(s, _)| s)))
        }

        pub fn set_nonblocking(&self, on: bool) -> io::Result<()> {
            let mut mode: u32 = on as u32;
            if unsafe { ws::ioctlsocket(self.0, ws::FIONBIO, &mut mode) } != 0 {
                return Err(last());
            }
            Ok(())
        }
    }

    impl AsRawSocket for UnixListener {
        fn as_raw_socket(&self) -> RawSocket {
            self.0 as RawSocket
        }
    }

    impl Drop for UnixListener {
        fn drop(&mut self) {
            close(self.0);
        }
    }
}
