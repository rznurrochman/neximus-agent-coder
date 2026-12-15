//! Processes, for the shared code: `crate::os::process` in place of `std::process`.
//!
//! On the desktop this is std::process itself. In the Android app (`remote`) a command runs on the paired server:
//! `output()` / `status()` as one request, `spawn()` over a socket of its own (src/server/os_api.rs `/ws/os/spawn`)
//! with its pipes; before the app is paired it runs on the phone. The types have std's names and the methods the
//! code uses, so `Command::new("git").args(...).output()` reads the same in both.

#[cfg(not(target_os = "android"))]
pub use crate::os::posix::process::CommandExt;
#[cfg(not(target_os = "android"))]
pub use std::process::*;

#[cfg(target_os = "android")]
pub use remote::*;
#[cfg(target_os = "android")]
pub use std::process::{abort, exit, id, ExitStatus, Output};

/// The remote implementation (compiled everywhere, so that the desktop's tests run it against a real server).
#[allow(dead_code)]
pub mod remote {
    use crate::os::posix::libc;
    use crate::os::link;
    #[cfg(unix)]
    use crate::os::link::Socket;
    use base64::Engine;
    use parking_lot::{Condvar, Mutex};
    use serde_json::{json, Value};
    use std::ffi::{OsStr, OsString};
    use std::io::{self, Read, Write};
    use crate::os::posix::process::ExitStatusExt;
    use std::path::{Path, PathBuf};
    use std::process::{ExitStatus, Output};
    use std::sync::mpsc;
    use std::sync::Arc;

    fn b64() -> base64::engine::GeneralPurpose {
        base64::engine::general_purpose::STANDARD
    }

    fn other(e: impl ToString) -> io::Error {
        let msg = e.to_string();
        let kind = if msg.contains("No such file") || msg.contains("not found") { io::ErrorKind::NotFound } else { io::ErrorKind::Other };
        io::Error::new(kind, msg)
    }

    /// Ignored on the server's side (the hooks of std's CommandExt run in the child, which is not here).
    pub trait CommandExt {
        /// # Safety
        /// Never called: kept for the code written for std.
        unsafe fn pre_exec<F>(&mut self, _f: F) -> &mut Self
        where
            F: FnMut() -> io::Result<()> + Send + Sync + 'static;
        fn process_group(&mut self, _pgroup: i32) -> &mut Self;
        fn uid(&mut self, _id: u32) -> &mut Self;
        fn gid(&mut self, _id: u32) -> &mut Self;
        fn arg0<S: AsRef<OsStr>>(&mut self, _arg: S) -> &mut Self;
    }

    impl CommandExt for Command {
        unsafe fn pre_exec<F>(&mut self, _f: F) -> &mut Self
        where
            F: FnMut() -> io::Result<()> + Send + Sync + 'static,
        {
            self
        }
        fn process_group(&mut self, _pgroup: i32) -> &mut Self {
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

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Kind {
        Null,
        Piped,
        Inherit,
    }

    #[derive(Debug)]
    pub struct Stdio(Kind);

    impl Stdio {
        pub fn null() -> Stdio {
            Stdio(Kind::Null)
        }
        pub fn piped() -> Stdio {
            Stdio(Kind::Piped)
        }
        pub fn inherit() -> Stdio {
            Stdio(Kind::Inherit)
        }
        fn std(&self) -> std::process::Stdio {
            match self.0 {
                Kind::Null => std::process::Stdio::null(),
                Kind::Piped => std::process::Stdio::piped(),
                Kind::Inherit => std::process::Stdio::inherit(),
            }
        }
    }

    // (a file or a descriptor of the phone as a pipe of a process on the server: nothing)
    impl From<std::fs::File> for Stdio {
        fn from(_: std::fs::File) -> Stdio {
            Stdio::null()
        }
    }
    impl From<crate::os::fs::remote::File> for Stdio {
        fn from(_: crate::os::fs::remote::File) -> Stdio {
            Stdio::null()
        }
    }
    #[cfg(unix)]
    impl From<crate::os::posix::fd::OwnedFd> for Stdio {
        fn from(_: crate::os::posix::fd::OwnedFd) -> Stdio {
            Stdio::null()
        }
    }

    #[derive(Debug, Default)]
    pub struct Command {
        program: OsString,
        args: Vec<OsString>,
        cwd: Option<PathBuf>,
        env: Vec<(OsString, Option<OsString>)>,
        clear: bool,
        stdin: Option<Kind>,
        stdout: Option<Kind>,
        stderr: Option<Kind>,
    }

    impl Command {
        pub fn new<S: AsRef<OsStr>>(program: S) -> Command {
            Command { program: program.as_ref().to_os_string(), ..Default::default() }
        }
        pub fn arg<S: AsRef<OsStr>>(&mut self, a: S) -> &mut Self {
            self.args.push(a.as_ref().to_os_string());
            self
        }
        pub fn args<I, S>(&mut self, args: I) -> &mut Self
        where
            I: IntoIterator<Item = S>,
            S: AsRef<OsStr>,
        {
            for a in args {
                self.args.push(a.as_ref().to_os_string());
            }
            self
        }
        pub fn env<K: AsRef<OsStr>, V: AsRef<OsStr>>(&mut self, k: K, v: V) -> &mut Self {
            self.env.push((k.as_ref().to_os_string(), Some(v.as_ref().to_os_string())));
            self
        }
        pub fn envs<I, K, V>(&mut self, vars: I) -> &mut Self
        where
            I: IntoIterator<Item = (K, V)>,
            K: AsRef<OsStr>,
            V: AsRef<OsStr>,
        {
            for (k, v) in vars {
                self.env(k, v);
            }
            self
        }
        pub fn env_remove<K: AsRef<OsStr>>(&mut self, k: K) -> &mut Self {
            self.env.push((k.as_ref().to_os_string(), None));
            self
        }
        pub fn env_clear(&mut self) -> &mut Self {
            self.clear = true;
            self.env.clear();
            self
        }
        pub fn current_dir<P: AsRef<Path>>(&mut self, dir: P) -> &mut Self {
            self.cwd = Some(dir.as_ref().to_path_buf());
            self
        }
        pub fn stdin<T: Into<Stdio>>(&mut self, cfg: T) -> &mut Self {
            self.stdin = Some(cfg.into().0);
            self
        }
        pub fn stdout<T: Into<Stdio>>(&mut self, cfg: T) -> &mut Self {
            self.stdout = Some(cfg.into().0);
            self
        }
        pub fn stderr<T: Into<Stdio>>(&mut self, cfg: T) -> &mut Self {
            self.stderr = Some(cfg.into().0);
            self
        }
        pub fn get_program(&self) -> &OsStr {
            &self.program
        }
        pub fn get_args(&self) -> impl Iterator<Item = &OsStr> {
            self.args.iter().map(|a| a.as_os_str())
        }
        pub fn get_current_dir(&self) -> Option<&Path> {
            self.cwd.as_deref()
        }

        /// The same command for this device (before the app is paired).
        fn local(&self) -> std::process::Command {
            let mut c = std::process::Command::new(&self.program);
            c.args(&self.args);
            if let Some(d) = &self.cwd {
                c.current_dir(d);
            }
            if self.clear {
                c.env_clear();
            }
            for (k, v) in &self.env {
                match v {
                    Some(v) => c.env(k, v),
                    None => c.env_remove(k),
                };
            }
            for (kind, set) in [(self.stdin, 0), (self.stdout, 1), (self.stderr, 2)] {
                if let Some(k) = kind {
                    let s = Stdio(k).std();
                    match set {
                        0 => c.stdin(s),
                        1 => c.stdout(s),
                        _ => c.stderr(s),
                    };
                }
            }
            c
        }

        fn spec(&self) -> Value {
            let env: serde_json::Map<String, Value> =
                self.env.iter().map(|(k, v)| (k.to_string_lossy().into_owned(), v.as_ref().map(|v| json!(v.to_string_lossy())).unwrap_or(Value::Null))).collect();
            json!({
                "program": self.program.to_string_lossy(),
                "args": self.args.iter().map(|a| a.to_string_lossy()).collect::<Vec<_>>(),
                "cwd": self.cwd.as_ref().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default(),
                "env": env,
                "clearEnv": self.clear,
            })
        }

        pub fn output(&mut self) -> io::Result<Output> {
            let Some(link) = link::get() else { return self.local().output() };
            let r = link.request({
                let mut s = self.spec();
                s["op"] = json!("exec");
                s
            });
            let r = r.map_err(other)?;
            Ok(Output {
                status: status_of(&r),
                stdout: b64().decode(r["stdout"].as_str().unwrap_or("")).unwrap_or_default(),
                stderr: b64().decode(r["stderr"].as_str().unwrap_or("")).unwrap_or_default(),
            })
        }

        pub fn status(&mut self) -> io::Result<ExitStatus> {
            if link::get().is_none() {
                return self.local().status();
            }
            self.output().map(|o| o.status)
        }

        pub fn spawn(&mut self) -> io::Result<Child> {
            let Some(link) = link::get() else {
                let mut c = self.local().spawn()?;
                return Ok(Child {
                    stdin: c.stdin.take().map(|s| ChildStdin(In::Local(s))),
                    stdout: c.stdout.take().map(|s| ChildStdout(Out::Local(s))),
                    stderr: c.stderr.take().map(|s| ChildStderr(Out::Local(s))),
                    inner: Inner::Local(c),
                });
            };
            self.spawn_remote(&link)
        }

        /// (the phone's processes on its server: Windows is never the phone)
        #[cfg(windows)]
        fn spawn_remote(&mut self, _link: &link::Link) -> io::Result<Child> {
            Err(io::Error::new(io::ErrorKind::Unsupported, "processes on a linked server are not available on Windows"))
        }

        #[cfg(unix)]
        fn spawn_remote(&mut self, link: &link::Link) -> io::Result<Child> {
            let mut ws = link.open("/ws/os/spawn").map_err(other)?;
            ws.send(tungstenite::Message::text(self.spec().to_string())).map_err(other)?;
            // the first answer: the pid, or why it could not start
            let first = loop {
                match ws.read().map_err(other)? {
                    tungstenite::Message::Text(t) => break serde_json::from_str::<Value>(&t).unwrap_or(Value::Null),
                    tungstenite::Message::Close(_) => return Err(other("the server closed the process")),
                    _ => {}
                }
            };
            if let Some(e) = first["error"].as_str() {
                return Err(other(e));
            }
            let pid = first["pid"].as_u64().unwrap_or(0) as u32;
            let shared = Arc::new(Shared::default());
            let (out_tx, out_rx) = mpsc::channel::<Vec<u8>>();
            let (err_tx, err_rx) = mpsc::channel::<Vec<u8>>();
            let (ctl_tx, ctl_rx) = mpsc::channel::<Ctl>();
            let mut pipe = [0i32; 2];
            if unsafe { libc::pipe2(pipe.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) } != 0 {
                return Err(io::Error::last_os_error());
            }
            let ctl = Arc::new(CtlSender { tx: Mutex::new(ctl_tx), wake: pipe[1] });
            let s2 = shared.clone();
            let keep_out = self.stdout == Some(Kind::Piped);
            let keep_err = self.stderr == Some(Kind::Piped);
            std::thread::Builder::new()
                .name("nx-spawn".into())
                .spawn(move || run(ws, pipe[0], ctl_rx, out_tx, err_tx, keep_out, keep_err, s2))
                .map_err(other)?;
            Ok(Child {
                stdin: (self.stdin == Some(Kind::Piped)).then(|| ChildStdin(In::Remote(ctl.clone()))),
                stdout: keep_out.then(|| ChildStdout(Out::Remote(Mutex::new(out_rx), Vec::new()))),
                stderr: keep_err.then(|| ChildStderr(Out::Remote(Mutex::new(err_rx), Vec::new()))),
                inner: Inner::Remote { pid, shared, ctl },
            })
        }
    }

    fn status_of(v: &Value) -> ExitStatus {
        match (v["code"].as_i64(), v["signal"].as_i64()) {
            (Some(c), _) => ExitStatus::from_raw(((c as i32) & 0xff) << 8),
            (None, Some(s)) => ExitStatus::from_raw(s as i32 & 0x7f),
            _ => ExitStatus::from_raw(1 << 8),
        }
    }

    enum Ctl {
        Data(Vec<u8>),
        CloseStdin,
        Kill,
    }

    struct CtlSender {
        tx: Mutex<mpsc::Sender<Ctl>>,
        wake: i32,
    }

    impl CtlSender {
        fn send(&self, c: Ctl) -> io::Result<()> {
            self.tx.lock().send(c).map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the process ended"))?;
            let b = [1u8];
            unsafe { libc::write(self.wake, b.as_ptr() as *const libc::c_void, 1) };
            Ok(())
        }
    }

    impl Drop for CtlSender {
        fn drop(&mut self) {
            unsafe { libc::close(self.wake) };
        }
    }

    #[derive(Default)]
    struct Shared {
        status: Mutex<Option<ExitStatus>>,
        done: Condvar,
    }

    /// The process's socket, owned by one thread that sleeps in poll(2) between events.
    #[allow(clippy::too_many_arguments)]
    #[cfg(unix)]
    fn run(mut ws: Socket, wake: i32, ctl: mpsc::Receiver<Ctl>, out: mpsc::Sender<Vec<u8>>, err: mpsc::Sender<Vec<u8>>, keep_out: bool, keep_err: bool, shared: Arc<Shared>) {
        let fd = ws.get_ref().raw_fd();
        let _ = ws.get_ref().set_nonblocking(true);
        let mut want_write = false;
        let mut status: Option<ExitStatus> = None;
        'run: loop {
            let mut fds = [
                libc::pollfd { fd, events: libc::POLLIN | if want_write { libc::POLLOUT } else { 0 }, revents: 0 },
                libc::pollfd { fd: wake, events: libc::POLLIN, revents: 0 },
            ];
            if unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) } < 0 {
                break;
            }
            if fds[1].revents != 0 {
                let mut buf = [0u8; 64];
                while unsafe { libc::read(wake, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) } > 0 {}
                while let Ok(c) = ctl.try_recv() {
                    let m = match c {
                        Ctl::Data(d) => tungstenite::Message::Binary(d.into()),
                        Ctl::CloseStdin => tungstenite::Message::Binary(Vec::new().into()),
                        Ctl::Kill => tungstenite::Message::text("{\"kill\":true}"),
                    };
                    match ws.send(m) {
                        Ok(()) => {}
                        Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => want_write = true,
                        Err(_) => break 'run,
                    }
                }
            }
            if want_write && fds[0].revents & libc::POLLOUT != 0 {
                match ws.flush() {
                    Ok(()) => want_write = false,
                    Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
            if fds[0].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                loop {
                    match ws.read() {
                        Ok(tungstenite::Message::Binary(b)) if !b.is_empty() => {
                            let data = b[1..].to_vec();
                            match b[0] {
                                1 if keep_out => {
                                    let _ = out.send(data);
                                }
                                2 if keep_err => {
                                    let _ = err.send(data);
                                }
                                _ => {}
                            }
                        }
                        Ok(tungstenite::Message::Text(t)) => {
                            let v: Value = serde_json::from_str(&t).unwrap_or(Value::Null);
                            if v.get("exit").is_some() || v.get("signal").is_some() {
                                let code = json!({ "code": v["exit"], "signal": v["signal"] });
                                status = Some(status_of(&code));
                                break 'run;
                            }
                        }
                        Ok(tungstenite::Message::Close(_)) => break 'run,
                        Ok(_) => {}
                        Err(tungstenite::Error::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(_) => break 'run,
                    }
                }
            }
        }
        drop(out);
        drop(err);
        unsafe { libc::close(wake) };
        let _ = ws.close(None);
        let _ = ws.flush();
        *shared.status.lock() = Some(status.unwrap_or_else(|| ExitStatus::from_raw(9)));
        shared.done.notify_all();
    }

    enum Inner {
        Local(std::process::Child),
        Remote { pid: u32, shared: Arc<Shared>, ctl: Arc<CtlSender> },
    }

    pub struct Child {
        pub stdin: Option<ChildStdin>,
        pub stdout: Option<ChildStdout>,
        pub stderr: Option<ChildStderr>,
        inner: Inner,
    }

    impl Child {
        /// The process id (on the server for a remote one).
        pub fn id(&self) -> u32 {
            match &self.inner {
                Inner::Local(c) => c.id(),
                Inner::Remote { pid, .. } => *pid,
            }
        }
        pub fn kill(&mut self) -> io::Result<()> {
            match &mut self.inner {
                Inner::Local(c) => c.kill(),
                Inner::Remote { ctl, shared, .. } => {
                    if shared.status.lock().is_some() {
                        return Ok(());
                    }
                    ctl.send(Ctl::Kill)
                }
            }
        }
        pub fn wait(&mut self) -> io::Result<ExitStatus> {
            // (as std: stdin closes first, so that a process reading it can end)
            if let Some(i) = self.stdin.take() {
                drop(i);
            }
            match &mut self.inner {
                Inner::Local(c) => c.wait(),
                Inner::Remote { shared, .. } => {
                    let mut st = shared.status.lock();
                    while st.is_none() {
                        shared.done.wait(&mut st);
                    }
                    Ok(st.unwrap())
                }
            }
        }
        pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
            match &mut self.inner {
                Inner::Local(c) => c.try_wait(),
                Inner::Remote { shared, .. } => Ok(*shared.status.lock()),
            }
        }
        pub fn wait_with_output(mut self) -> io::Result<Output> {
            drop(self.stdin.take());
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let e = self.stderr.take().map(|mut s| {
                std::thread::spawn(move || {
                    let mut v = Vec::new();
                    let _ = s.read_to_end(&mut v);
                    v
                })
            });
            if let Some(mut s) = self.stdout.take() {
                s.read_to_end(&mut out)?;
            }
            if let Some(h) = e {
                err = h.join().unwrap_or_default();
            }
            let status = self.wait()?;
            Ok(Output { status, stdout: out, stderr: err })
        }
    }

    enum In {
        Local(std::process::ChildStdin),
        Remote(Arc<CtlSender>),
    }

    pub struct ChildStdin(In);

    impl Write for ChildStdin {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            match &mut self.0 {
                In::Local(s) => s.write(buf),
                In::Remote(c) => {
                    if !buf.is_empty() {
                        c.send(Ctl::Data(buf.to_vec()))?;
                    }
                    Ok(buf.len())
                }
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            match &mut self.0 {
                In::Local(s) => s.flush(),
                In::Remote(_) => Ok(()),
            }
        }
    }

    impl Drop for ChildStdin {
        fn drop(&mut self) {
            if let In::Remote(c) = &self.0 {
                let _ = c.send(Ctl::CloseStdin);
            }
        }
    }

    enum Out<S> {
        Local(S),
        Remote(Mutex<mpsc::Receiver<Vec<u8>>>, Vec<u8>),
    }

    fn read_out<S: Read>(o: &mut Out<S>, buf: &mut [u8]) -> io::Result<usize> {
        match o {
            Out::Local(s) => s.read(buf),
            Out::Remote(rx, left) => {
                if left.is_empty() {
                    match rx.lock().recv() {
                        Ok(d) => *left = d,
                        Err(_) => return Ok(0),
                    }
                }
                let n = buf.len().min(left.len());
                buf[..n].copy_from_slice(&left[..n]);
                left.drain(..n);
                Ok(n)
            }
        }
    }

    pub struct ChildStdout(Out<std::process::ChildStdout>);
    pub struct ChildStderr(Out<std::process::ChildStderr>);

    impl Read for ChildStdout {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            read_out(&mut self.0, buf)
        }
    }

    impl crate::os::posix::fd::AsRawFd for ChildStdout {
        fn as_raw_fd(&self) -> crate::os::posix::fd::RawFd {
            match &self.0 {
                Out::Local(s) => s.as_raw_fd(),
                Out::Remote(..) => -1i64 as _,
            }
        }
    }

    impl crate::os::posix::fd::AsRawFd for ChildStderr {
        fn as_raw_fd(&self) -> crate::os::posix::fd::RawFd {
            match &self.0 {
                Out::Local(s) => s.as_raw_fd(),
                Out::Remote(..) => -1i64 as _,
            }
        }
    }

    impl Read for ChildStderr {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            read_out(&mut self.0, buf)
        }
    }
}
