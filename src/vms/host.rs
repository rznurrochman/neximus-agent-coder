//! Where VMs run: this machine, or a saved SSH server (the ssh2 client of the Docker menu). Commands, small files
//! and sockets work the same on both: on a server a command runs in an exec channel, and a unix socket (QMP, VNC,
//! serial) or a TCP port (libvirt's VNC) is reached through a forwarded channel (direct-streamlocal / direct-tcpip,
//! or `socat` / `python3` on the server when streamlocal forwarding is off), pumped into a local socket pair so the
//! clients only see a blocking stream.
#![allow(dead_code)] // a library for the VM menu and the Remote Access menu: not all of it is used by both
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::views::docker::containers::ssh::{self as dssh, ConnectError, Server, SshConn};
use std::collections::{HashMap, HashSet};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use crate::os::posix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

const EAGAIN: i32 = -37;

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl Output {
    pub fn ok(&self) -> bool {
        self.code == 0
    }
    /// The error text of a command that failed: its stderr, else its stdout, else its code.
    pub fn error(&self) -> String {
        let e = self.stderr.trim();
        let o = self.stdout.trim();
        let t = if !e.is_empty() { e } else { o };
        if t.is_empty() {
            format!("exit code {}", self.code)
        } else {
            t.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n")
        }
    }
}

/// A byte stream to a socket: local, or the local end of a pumped SSH channel.
pub enum Stream {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Stream {
    /// A TCP connection (the first address that answers within `timeout`), with Nagle off.
    pub fn tcp(host: &str, port: u16, timeout: Duration) -> Result<Stream, String> {
        use std::net::ToSocketAddrs;
        // (the Android app: the screen as the server reaches it, through a bridge)
        if crate::os::remote() {
            let s = crate::os::net::connect(host.trim_start_matches('[').trim_end_matches(']'), port).map_err(|e| format!("{host}:{port}: {e}"))?;
            let _ = s.set_nodelay(true);
            return Ok(Stream::Tcp(s));
        }
        let addrs: Vec<_> = (host.trim_start_matches('[').trim_end_matches(']'), port).to_socket_addrs().map_err(|e| format!("{host}: {e}"))?.collect();
        let mut last = format!("{host}: no address");
        for a in addrs {
            match TcpStream::connect_timeout(&a, timeout) {
                Ok(s) => {
                    let _ = s.set_nodelay(true);
                    return Ok(Stream::Tcp(s));
                }
                Err(e) => last = format!("{host}:{port}: {e}"),
            }
        }
        Err(last)
    }

    /// A local unix socket.
    pub fn unix(path: &str) -> Result<Stream, String> {
        crate::os::net::unix_connect(path).map(Stream::Unix).map_err(|e| format!("{path}: {e}"))
    }

    /// Any transport given as its two halves (a child process's stdout and stdin, e.g. `cloudflared access tcp`):
    /// two threads copy between them and a local socket pair, so the stream can be cloned and read and written at
    /// the same time. The halves are dropped when either side closes.
    pub fn boxed(mut reader: Box<dyn Read + Send>, mut writer: Box<dyn Write + Send>) -> Stream {
        let (ours, theirs) = UnixStream::pair().expect("socketpair");
        let mut down = ours.try_clone().expect("socket clone");
        let mut up = ours;
        std::thread::Builder::new()
            .name("vnc-pipe-in".into())
            .spawn(move || {
                let mut buf = vec![0u8; 65536];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 || down.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
                let _ = down.shutdown(std::net::Shutdown::Both);
            })
            .ok();
        std::thread::Builder::new()
            .name("vnc-pipe-out".into())
            .spawn(move || {
                let mut buf = vec![0u8; 65536];
                while let Ok(n) = up.read(&mut buf) {
                    if n == 0 || writer.write_all(&buf[..n]).is_err() || writer.flush().is_err() {
                        break;
                    }
                }
                let _ = up.shutdown(std::net::Shutdown::Both);
            })
            .ok();
        Stream::Unix(theirs)
    }

    /// An SSH channel of a connection of the Docker menu's client (direct-tcpip, direct-streamlocal, exec...),
    /// pumped without blocking the session for its other channels.
    pub fn ssh_channel(conn: Arc<SshConn>, ch: ssh2::Channel) -> Stream {
        Stream::Unix(pump(conn, ch))
    }

    /// A TCP port seen from an SSH server (an SSH tunnel: direct-tcpip).
    pub fn ssh_tcp(conn: &Arc<SshConn>, host: &str, port: u16) -> Result<Stream, String> {
        let ch = retry(conn, "forward", || conn.sess.channel_direct_tcpip(host, port, None))?;
        Ok(Stream::ssh_channel(conn.clone(), ch))
    }

    pub fn try_clone(&self) -> io::Result<Stream> {
        Ok(match self {
            Stream::Unix(s) => Stream::Unix(s.try_clone()?),
            Stream::Tcp(s) => Stream::Tcp(s.try_clone()?),
        })
    }
    pub fn set_read_timeout(&self, d: Option<Duration>) -> io::Result<()> {
        match self {
            Stream::Unix(s) => s.set_read_timeout(d),
            Stream::Tcp(s) => s.set_read_timeout(d),
        }
    }
    pub fn shutdown(&self) {
        let _ = match self {
            Stream::Unix(s) => s.shutdown(std::net::Shutdown::Both),
            Stream::Tcp(s) => s.shutdown(std::net::Shutdown::Both),
        };
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Unix(s) => s.read(buf),
            Stream::Tcp(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Unix(s) => s.write(buf),
            Stream::Tcp(s) => s.write(buf),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Unix(s) => s.flush(),
            Stream::Tcp(s) => s.flush(),
        }
    }
}

/// A logged-in server and what was learnt of it at the login.
pub struct Remote {
    pub server: Server,
    pub conn: Arc<SshConn>,
    pub home: String,
    pub uid: String,
}

#[derive(Clone)]
pub enum Host {
    Local,
    Remote(Arc<Remote>),
}

impl Host {
    pub fn id(&self) -> String {
        match self {
            Host::Local => String::new(),
            Host::Remote(r) => r.server.id.clone(),
        }
    }

    pub fn is_local(&self) -> bool {
        matches!(self, Host::Local)
    }

    pub fn alive(&self) -> bool {
        match self {
            Host::Local => true,
            Host::Remote(r) => r.conn.alive.load(Ordering::Relaxed),
        }
    }

    /// The folder of a VM's disks and settings.
    pub fn vm_dir(&self, id: &str) -> String {
        match self {
            Host::Local => crate::store::data_dir().join("vms").join(id).to_string_lossy().into_owned(),
            Host::Remote(r) => format!("{}/.local/share/neximus-vms/{id}", r.home.trim_end_matches('/')),
        }
    }

    /// The folder of the downloaded cloud images.
    pub fn images_dir(&self) -> String {
        match self {
            Host::Local => crate::store::data_dir().join("vms").join("images").to_string_lossy().into_owned(),
            Host::Remote(r) => format!("{}/.local/share/neximus-vms/images", r.home.trim_end_matches('/')),
        }
    }

    /// The folder of a running VM's sockets and pidfile: short paths (a unix socket path has 107 bytes at most).
    /// On a server it is in /tmp: /run/user/UID goes away when the last SSH session of the user ends.
    pub fn run_dir(&self, id: &str) -> String {
        match self {
            Host::Local => local_run_root().join(id).to_string_lossy().into_owned(),
            Host::Remote(r) => format!("/tmp/neximus-vms-{}/{id}", r.uid),
        }
    }

    /// Runs a program with its arguments.
    pub fn run(&self, argv: &[String]) -> Result<Output, String> {
        self.run_input(argv, None, Duration::from_secs(120))
    }

    pub fn run_input(&self, argv: &[String], input: Option<&[u8]>, timeout: Duration) -> Result<Output, String> {
        let Some((program, args)) = argv.split_first() else { return Err("no command".into()) };
        match self {
            Host::Local => run_local(program, args, input, timeout),
            Host::Remote(r) => remote_exec(&r.conn, &super::sh_join(argv), input, timeout),
        }
    }

    /// Runs a POSIX shell script (`sh -c`, whatever the login shell of the server is).
    pub fn sh(&self, script: &str) -> Result<Output, String> {
        self.run(&["sh".into(), "-c".into(), script.into()])
    }

    pub fn sh_timeout(&self, script: &str, timeout: Duration) -> Result<Output, String> {
        self.run_input(&["sh".into(), "-c".into(), script.into()], None, timeout)
    }

    pub fn mkdir(&self, path: &str) -> Result<(), String> {
        match self {
            Host::Local => crate::os::fs::create_dir_all(path).map_err(|e| format!("{path}: {e}")),
            Host::Remote(_) => check(self.run(&["mkdir".into(), "-p".into(), path.into()])),
        }
    }

    /// A private folder (0700): the run folder of the sockets.
    pub fn mkdir_private(&self, path: &str) -> Result<(), String> {
        match self {
            Host::Local => {
                use crate::os::posix::fs::PermissionsExt;
                if let Some(parent) = Path::new(path).parent() {
                    crate::os::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
                    let _ = crate::os::fs::set_permissions(parent, crate::os::fs::Permissions::from_mode(0o700));
                }
                crate::os::fs::create_dir_all(path).map_err(|e| format!("{path}: {e}"))?;
                crate::os::fs::set_permissions(path, crate::os::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())
            }
            Host::Remote(_) => {
                let parent = Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
                check(self.sh(&format!("mkdir -p {p} {d} && chmod 700 {p} {d}", p = super::sh_quote(&parent), d = super::sh_quote(path))))
            }
        }
    }

    pub fn exists(&self, path: &str) -> bool {
        match self {
            Host::Local => Path::new(path).nx_exists(),
            Host::Remote(_) => self.run(&["test".into(), "-e".into(), path.into()]).map(|o| o.ok()).unwrap_or(false),
        }
    }

    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, String> {
        match self {
            Host::Local => crate::os::fs::read(path).map_err(|e| format!("{path}: {e}")),
            Host::Remote(r) => {
                let (code, out, err) = remote_exec_bytes(&r.conn, &super::sh_join(&["cat".into(), path.into()]), None, Duration::from_secs(60))?;
                if code != 0 {
                    return Err(String::from_utf8_lossy(&err).trim().to_string());
                }
                Ok(out)
            }
        }
    }

    pub fn write_file(&self, path: &str, data: &[u8]) -> Result<(), String> {
        match self {
            Host::Local => crate::os::fs::write(path, data).map_err(|e| format!("{path}: {e}")),
            Host::Remote(_) => check(self.run_input(&["sh".into(), "-c".into(), format!("cat > {}", super::sh_quote(path))], Some(data), Duration::from_secs(120))),
        }
    }

    pub fn remove(&self, path: &str) {
        match self {
            Host::Local => {
                let _ = crate::os::fs::remove_file(path);
            }
            Host::Remote(_) => {
                let _ = self.run(&["rm".into(), "-f".into(), path.into()]);
            }
        }
    }

    pub fn remove_all(&self, path: &str) -> Result<(), String> {
        if path.len() < 8 || path == "/" {
            return Err(format!("Refusing to remove {path}"));
        }
        match self {
            Host::Local => match crate::os::fs::remove_dir_all(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("{path}: {e}")),
            },
            Host::Remote(_) => check(self.run(&["rm".into(), "-rf".into(), path.into()])),
        }
    }

    /// The size of a file, in bytes.
    pub fn file_size(&self, path: &str) -> Option<u64> {
        match self {
            Host::Local => crate::os::fs::metadata(path).ok().map(|m| m.len()),
            Host::Remote(_) => self.run(&["stat".into(), "-c".into(), "%s".into(), path.into()]).ok().filter(|o| o.ok()).and_then(|o| o.stdout.trim().parse().ok()),
        }
    }

    /// A unix socket of the host.
    pub fn connect_unix(&self, path: &str) -> Result<Stream, String> {
        match self {
            Host::Local => crate::os::net::unix_connect(path).map(Stream::Unix).map_err(|e| format!("{path}: {e}")),
            Host::Remote(r) => remote_unix(&r.conn, path),
        }
    }

    /// A TCP port seen from the host (libvirt's VNC on 127.0.0.1:5900).
    pub fn connect_tcp(&self, host: &str, port: u16) -> Result<Stream, String> {
        match self {
            Host::Local => Stream::tcp(host, port, Duration::from_secs(5)),
            Host::Remote(r) => Stream::ssh_tcp(&r.conn, host, port),
        }
    }
}

fn check(r: Result<Output, String>) -> Result<(), String> {
    let o = r?;
    if o.ok() {
        Ok(())
    } else {
        Err(o.error())
    }
}

pub fn local_run_root() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|p| p.nx_is_dir()) {
        Some(d) => d.join("neximus-vms"),
        None => std::env::temp_dir().join(format!("neximus-vms-{}", crate::os::uid())),
    }
}

fn run_local(program: &str, args: &[String], input: Option<&[u8]>, timeout: Duration) -> Result<Output, String> {
    use crate::os::process::{Command, Stdio};
    let mut cmd = Command::new(program);
    cmd.args(args).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| if e.kind() == io::ErrorKind::NotFound { format!("{program} is not installed") } else { format!("{program}: {e}") })?;
    if let (Some(data), Some(mut stdin)) = (input, child.stdin.take()) {
        let data = data.to_vec();
        std::thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t_out = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = out.read_to_end(&mut v);
        v
    });
    let t_err = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = err.read_to_end(&mut v);
        v
    });
    let until = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() > until => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program}: no answer after {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.to_string()),
        }
    };
    let stdout = String::from_utf8_lossy(&t_out.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&t_err.join().unwrap_or_default()).into_owned();
    Ok(Output { code: status.code().unwrap_or(-1), stdout, stderr })
}

fn retry<T>(conn: &SshConn, what: &str, mut f: impl FnMut() -> Result<T, ssh2::Error>) -> Result<T, String> {
    let until = Instant::now() + Duration::from_secs(30);
    loop {
        if !conn.alive.load(Ordering::Relaxed) {
            return Err("The SSH connection was closed.".into());
        }
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if e.code() == ssh2::ErrorCode::Session(EAGAIN) => {
                if Instant::now() > until {
                    return Err(format!("{what}: no answer from the server."));
                }
                conn.wait(50);
            }
            Err(e) => return Err(format!("{what}: {}", e.message())),
        }
    }
}

/// Runs a command in an exec channel: (exit code, stdout, stderr).
fn remote_exec_bytes(conn: &Arc<SshConn>, command: &str, input: Option<&[u8]>, timeout: Duration) -> Result<(i32, Vec<u8>, Vec<u8>), String> {
    let mut ch = retry(conn, "open", || conn.sess.channel_session())?;
    retry(conn, "exec", || ch.exec(command))?;
    if let Some(data) = input {
        let mut off = 0;
        let until = Instant::now() + timeout;
        while off < data.len() {
            match ch.write(&data[off..]) {
                Ok(n) => off += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => conn.wait(50),
                Err(e) => return Err(e.to_string()),
            }
            if Instant::now() > until {
                return Err("timed out writing to the server".into());
            }
        }
        let _ = retry(conn, "eof", || ch.send_eof());
    }
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut buf = [0u8; 32768];
    let until = Instant::now() + timeout;
    loop {
        let mut progress = false;
        match ch.read(&mut buf) {
            Ok(n) if n > 0 => {
                out.extend_from_slice(&buf[..n]);
                progress = true;
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e.to_string()),
        }
        match ch.stderr().read(&mut buf) {
            Ok(n) if n > 0 => {
                err.extend_from_slice(&buf[..n]);
                progress = true;
            }
            _ => {}
        }
        if !progress {
            if ch.eof() {
                break;
            }
            if Instant::now() > until {
                let _ = ch.close();
                return Err(format!("no answer after {} s", timeout.as_secs()));
            }
            if !conn.alive.load(Ordering::Relaxed) {
                return Err("The SSH connection was closed.".into());
            }
            conn.wait(50);
        }
    }
    let _ = retry(conn, "close", || ch.close());
    let _ = retry(conn, "close", || ch.wait_close());
    let code = ch.exit_status().unwrap_or(-1);
    Ok((code, out, err))
}

fn remote_exec(conn: &Arc<SshConn>, command: &str, input: Option<&[u8]>, timeout: Duration) -> Result<Output, String> {
    let (code, out, err) = remote_exec_bytes(conn, command, input, timeout)?;
    Ok(Output { code, stdout: String::from_utf8_lossy(&out).into_owned(), stderr: String::from_utf8_lossy(&err).into_owned() })
}

const PY_BRIDGE: &str = "import socket,sys,os,threading\ns=socket.socket(socket.AF_UNIX);s.connect(sys.argv[1])\ndef r():\n  while True:\n    d=s.recv(65536)\n    if not d: os._exit(0)\n    os.write(1,d)\nthreading.Thread(target=r,daemon=True).start()\nwhile True:\n  d=os.read(0,65536)\n  if not d: break\n  s.sendall(d)\n";

fn remote_unix(conn: &Arc<SshConn>, path: &str) -> Result<Stream, String> {
    match retry(conn, "forward", || conn.sess.channel_direct_streamlocal(path, None)) {
        Ok(ch) => Ok(Stream::Unix(pump(conn.clone(), ch))),
        Err(first) => {
            // the server does not forward unix sockets (AllowStreamLocalForwarding no): a bridge program there
            let q = super::sh_quote(path);
            let cmd = format!(
                "if command -v socat >/dev/null 2>&1; then exec socat - UNIX-CONNECT:{q}; elif command -v python3 >/dev/null 2>&1; then exec python3 -c {} {q}; else echo 'neither socat nor python3 on the server' >&2; exit 127; fi",
                super::sh_quote(PY_BRIDGE)
            );
            let mut ch = retry(conn, "open", || conn.sess.channel_session())?;
            retry(conn, "exec", || ch.exec(&super::sh_join(&["sh".into(), "-c".into(), cmd.clone()]))).map_err(|e| format!("{first}; {e}"))?;
            Ok(Stream::Unix(pump(conn.clone(), ch)))
        }
    }
}

/// Copies between an SSH channel and a local socket pair until either side closes; returns the other end.
fn pump(conn: Arc<SshConn>, mut ch: ssh2::Channel) -> UnixStream {
    let (ours, theirs) = UnixStream::pair().expect("socketpair");
    std::thread::Builder::new()
        .name("vm-ssh-pump".into())
        .spawn(move || {
            let local = ours;
            let _ = local.set_nonblocking(true);
            let mut buf = vec![0u8; 65536];
            let mut up: Vec<u8> = Vec::new();
            let mut down: Vec<u8> = Vec::new();
            let (mut remote_done, mut local_done) = (false, false);
            let mut idle = 0u32;
            loop {
                if !conn.alive.load(Ordering::Relaxed) {
                    break;
                }
                let mut progress = false;
                if !remote_done && down.len() < (4 << 20) {
                    match ch.read(&mut buf) {
                        Ok(0) => {
                            if ch.eof() {
                                remote_done = true;
                            }
                        }
                        Ok(n) => {
                            down.extend_from_slice(&buf[..n]);
                            progress = true;
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            if ch.eof() {
                                remote_done = true;
                            }
                        }
                        Err(_) => remote_done = true,
                    }
                }
                if !down.is_empty() {
                    match (&local).write(&down) {
                        Ok(n) => {
                            down.drain(..n);
                            progress = true;
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => break,
                    }
                }
                if remote_done && down.is_empty() {
                    break;
                }
                if !local_done && up.len() < (1 << 20) {
                    match (&local).read(&mut buf) {
                        Ok(0) => local_done = true,
                        Ok(n) => {
                            up.extend_from_slice(&buf[..n]);
                            progress = true;
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => local_done = true,
                    }
                }
                if !up.is_empty() {
                    match ch.write(&up) {
                        Ok(n) => {
                            up.drain(..n);
                            progress = n > 0 || progress;
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                        Err(_) => break,
                    }
                }
                if local_done && up.is_empty() {
                    break;
                }
                if progress {
                    idle = 0;
                } else {
                    idle += 1;
                    conn.wait(if idle > 100 { 20 } else { 3 });
                }
            }
            let _ = ch.close();
            let _ = local.shutdown(std::net::Shutdown::Both);
        })
        .ok();
    theirs
}

// ---------- logging in to a server ----------

pub enum LoginError {
    HostKey { fingerprint: String, key_type: String, host: String, port: u16, changed: bool },
    Failed(String),
}

/// Logs in to a server (blocking) and learns its home and uid. `trust`: a host key fingerprint the user confirmed.
/// Returns the host and the fingerprint to remember when `trust` was used.
pub fn login(server: &Server, password: &str, trust: Option<&str>) -> Result<(Host, Option<String>), LoginError> {
    let (conn, trusted) = match dssh::connect(server, password, trust) {
        Ok(v) => v,
        Err(ConnectError::HostKey { fingerprint, key_type, host, port, changed }) => return Err(LoginError::HostKey { fingerprint, key_type, host, port, changed }),
        Err(ConnectError::Failed(e)) => return Err(LoginError::Failed(e.message)),
    };
    let out = remote_exec(&conn, "sh -c 'echo \"$HOME\"; id -u'", None, Duration::from_secs(20)).map_err(LoginError::Failed)?;
    let mut lines = out.stdout.lines();
    let home = lines.next().unwrap_or("").trim().to_string();
    let uid = lines.next().unwrap_or("").trim().to_string();
    if home.is_empty() || uid.is_empty() {
        return Err(LoginError::Failed(format!("Could not read the home folder on {}: {}", server.name, out.error())));
    }
    Ok((Host::Remote(Arc::new(Remote { server: server.clone(), conn, home, uid })), trusted))
}

/// The saved SSH servers ("servers", protocol ssh), by name (natural order, as the lists of saved things).
pub fn servers(store: &crate::store::Store) -> Vec<Server> {
    let mut v: Vec<Server> = store.items("servers").iter().map(Server::from_json).filter(|s| s.protocol == "ssh").collect();
    v.sort_by(|a, b| crate::views::sort::natural_cmp(&a.name, &b.name));
    v
}

// ---------- what a host has installed ----------

/// The tools of a host, found once per connection.
#[derive(Clone, Debug, Default)]
pub struct Caps {
    pub bins: HashMap<String, String>,
    pub kvm: bool,
    /// UEFI firmware: (code, vars template, secure boot)
    pub ovmf: Vec<(String, String, bool)>,
    pub devices: HashSet<String>,
    pub vdagent: bool,
    pub arch: String,
    pub cpus: u32,
    pub mem_mib: u64,
    pub detected: bool,
}

pub const CAPS_SCRIPT: &str = r#"for p in qemu-system-x86_64 qemu-system-aarch64 qemu-img virsh swtpm xorriso genisoimage mkisofs curl wget socat python3 ssh lsusb virtiofsd; do c=$(command -v $p 2>/dev/null) && printf 'bin %s %s\n' "$p" "$c"; done
for p in /usr/lib/virtiofsd /usr/libexec/virtiofsd /usr/lib/qemu/virtiofsd; do [ -x "$p" ] && printf 'bin virtiofsd %s\n' "$p"; done
[ -r /dev/kvm ] && [ -w /dev/kvm ] && echo 'kvm yes'
for d in /usr/share/edk2/x64 /usr/share/edk2-ovmf/x64 /usr/share/edk2-ovmf /usr/share/OVMF /usr/share/edk2/ovmf /usr/share/ovmf/x64 /usr/share/qemu; do for f in "$d"/OVMF*CODE*.fd "$d"/OVMF*VARS*.fd; do [ -r "$f" ] && echo "ovmf $f"; done; done
q=$(command -v qemu-system-x86_64) && { "$q" -device help 2>/dev/null | sed -n 's/^name "\([^"]*\)".*/dev \1/p'; "$q" -chardev help 2>/dev/null | grep -q qemu-vdagent && echo 'vdagent yes'; }
echo "arch $(uname -m)"
echo "cpus $(nproc 2>/dev/null || echo 1)"
awk '/^MemTotal:/ {print "mem", int($2/1024)}' /proc/meminfo 2>/dev/null
"#;

impl Caps {
    pub fn parse(text: &str) -> Caps {
        let mut c = Caps { detected: true, ..Default::default() };
        let mut ovmf_files: Vec<String> = Vec::new();
        for line in text.lines() {
            let (k, v) = line.split_once(' ').unwrap_or((line, ""));
            let v = v.trim();
            match k {
                "bin" => {
                    if let Some((name, path)) = v.split_once(' ') {
                        c.bins.entry(name.to_string()).or_insert_with(|| path.trim().to_string());
                    }
                }
                "kvm" => c.kvm = true,
                "ovmf" => {
                    if !ovmf_files.contains(&v.to_string()) {
                        ovmf_files.push(v.to_string());
                    }
                }
                "dev" => {
                    c.devices.insert(v.to_string());
                }
                "vdagent" => c.vdagent = true,
                "arch" => c.arch = v.to_string(),
                "cpus" => c.cpus = v.parse().unwrap_or(1),
                "mem" => c.mem_mib = v.parse().unwrap_or(0),
                _ => {}
            }
        }
        c.ovmf = pair_ovmf(&ovmf_files);
        c
    }

    pub fn bin(&self, name: &str) -> Option<&str> {
        self.bins.get(name).map(|s| s.as_str())
    }

    pub fn has(&self, name: &str) -> bool {
        self.bins.contains_key(name)
    }

    pub fn device(&self, name: &str) -> bool {
        self.devices.contains(name)
    }

    /// The UEFI firmware: (code, vars template).
    pub fn firmware(&self, secure: bool) -> Option<(String, String)> {
        self.ovmf.iter().find(|f| f.2 == secure).or_else(|| if secure { None } else { self.ovmf.first() }).map(|f| (f.0.clone(), f.1.clone()))
    }

    pub fn iso_tool(&self) -> Option<&str> {
        ["xorriso", "genisoimage", "mkisofs"].into_iter().find(|t| self.has(t))
    }
}

/// OVMF code files with the vars template of the same folder and size: (code, vars, secure boot), 4 MiB builds first.
pub fn pair_ovmf(files: &[String]) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    let codes: Vec<&String> = files.iter().filter(|f| file_name(f).contains("CODE")).collect();
    for code in codes {
        let name = file_name(code);
        let dir = &code[..code.len() - name.len()];
        let secure = name.to_lowercase().contains("secboot") || name.contains(".ms.") || name.contains("_ms");
        let four = name.contains("4M") || name.contains("4m");
        let vars = files
            .iter()
            .filter(|f| f.starts_with(dir) && !f[dir.len()..].contains('/') && file_name(f).contains("VARS"))
            .filter(|f| {
                let n = file_name(f);
                (n.contains("4M") || n.contains("4m")) == four
            })
            .min_by_key(|f| {
                let n = file_name(f).to_lowercase();
                // the plain template; a secure-boot one for secure code
                let ms = n.contains(".ms.") || n.contains("secboot");
                (ms != secure) as u8
            });
        if let Some(v) = vars {
            out.push((code.clone(), v.clone(), secure));
        }
    }
    out.sort_by_key(|(c, _, _)| !(c.contains("4M") || c.contains("4m")));
    out
}

fn file_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// The tools of a host, detected now (blocking).
pub fn detect(host: &Host) -> Caps {
    match host.sh_timeout(CAPS_SCRIPT, Duration::from_secs(30)) {
        Ok(o) => Caps::parse(&o.stdout),
        Err(_) => Caps { detected: true, ..Default::default() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_parse() {
        let text = "bin qemu-system-x86_64 /usr/bin/qemu-system-x86_64\nbin virtiofsd /usr/lib/virtiofsd\nkvm yes\n\
ovmf /usr/share/edk2/x64/OVMF_CODE.4m.fd\novmf /usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd\novmf /usr/share/edk2/x64/OVMF_VARS.4m.fd\n\
ovmf /usr/share/OVMF/OVMF_CODE_4M.fd\novmf /usr/share/OVMF/OVMF_VARS_4M.fd\ndev usb-tablet\ndev virtio-9p-pci\nvdagent yes\narch x86_64\ncpus 16\nmem 31000\n";
        let c = Caps::parse(text);
        assert!(c.kvm && c.vdagent);
        assert_eq!(c.bin("qemu-system-x86_64"), Some("/usr/bin/qemu-system-x86_64"));
        assert!(!c.has("qemu-img"));
        assert!(c.device("usb-tablet"));
        assert_eq!(c.cpus, 16);
        assert_eq!(c.firmware(false), Some(("/usr/share/edk2/x64/OVMF_CODE.4m.fd".into(), "/usr/share/edk2/x64/OVMF_VARS.4m.fd".into())));
        assert_eq!(c.firmware(true), Some(("/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd".into(), "/usr/share/edk2/x64/OVMF_VARS.4m.fd".into())));
        assert_eq!(c.ovmf.len(), 3);
        assert_eq!(c.iso_tool(), None);
    }

    #[test]
    fn boxed_stream() {
        // `cat` as the transport: what is written comes back
        let mut child = crate::os::process::Command::new("cat").stdin(crate::os::process::Stdio::piped()).stdout(crate::os::process::Stdio::piped()).spawn().unwrap();
        let mut s = Stream::boxed(Box::new(child.stdout.take().unwrap()), Box::new(child.stdin.take().unwrap()));
        s.write_all(b"ping").unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"ping");
        assert!(Stream::tcp("127.0.0.1", 1, Duration::from_millis(300)).is_err());
        let _ = child.kill();
    }

    #[test]
    fn local_commands() {
        let h = Host::Local;
        let o = h.sh("echo hi; echo err >&2; exit 3").unwrap();
        assert_eq!(o.code, 3);
        assert_eq!(o.stdout.trim(), "hi");
        assert_eq!(o.error(), "err");
        let o = h.run_input(&["cat".into()], Some(b"abc"), Duration::from_secs(5)).unwrap();
        assert_eq!(o.stdout, "abc");
        assert!(h.run(&["/nonexistent-neximus".into()]).is_err());
    }
}
