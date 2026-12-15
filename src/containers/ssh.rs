//! A small SSH client for the Docker / Podman menus (ssh2): logs in to a saved server as legacy/server/files.js
//! `connectSsh` does (a ~/.ssh/config alias with its HostName, User, Port, IdentityFile, ProxyCommand and ProxyJump;
//! ssh-agent, key files, the saved password, keyboard-interactive; known_hosts or the host key trusted in the app),
//! then opens channels to the engine: a forwarded unix socket or a command whose stdin / stdout carries the API.
//!
//! The session runs in non-blocking mode after the login, so a log that follows on one channel does not hold up
//! the requests of the others: every channel call that would block waits on the socket and tries again.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::http::{fail, wait_fd, ApiError, R};
use base64::Engine as _;
use serde_json::Value;
use ssh2::{CheckResult, ErrorCode, HashType, KnownHostFileKind, Session};
use std::io::{self, Read, Write};
use std::net::TcpStream;
use crate::os::posix::io::{AsRawFd, RawFd};
use crate::os::posix::net::UnixStream;
use std::path::PathBuf;
use crate::os::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const EAGAIN: i32 = -37;
const DEFAULT_KEYS: &[&str] = &["id_ed25519", "id_ecdsa", "id_rsa"];

/// A saved server of the "servers" collection (the fields this menu needs).
#[derive(Clone, Debug, Default)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub protocol: String,
    pub host: String,
    pub port: Option<u16>,
    pub username: String,
    pub identity_file: String,
    pub password_enc: String,
    pub known_host_key: String,
    pub color: String,
}

impl Server {
    pub fn from_json(v: &Value) -> Server {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        Server {
            id: s("id"),
            name: s("name"),
            protocol: if s("protocol").is_empty() { "ssh".into() } else { s("protocol") },
            host: s("host"),
            port: v.get("port").and_then(|p| p.as_u64().or_else(|| p.as_str().and_then(|t| t.parse().ok()))).map(|p| p as u16).filter(|p| *p > 0),
            username: s("username"),
            identity_file: s("identityFile"),
            password_enc: s("passwordEnc"),
            known_host_key: s("knownHostKey"),
            color: s("color"),
        }
    }

    /// user@host:port as the lists show it.
    pub fn target(&self) -> String {
        format!("{}{}{}", if self.username.is_empty() { String::new() } else { format!("{}@", self.username) }, self.host, self.port.map(|p| format!(":{p}")).unwrap_or_default())
    }
}

fn home() -> PathBuf {
    crate::store::home()
}

#[derive(Default, Clone)]
struct Alias {
    host_name: String,
    user: String,
    port: String,
    identity_file: String,
    proxy_command: String,
    proxy_jump: String,
}

/// The Host blocks of ~/.ssh/config (the first value given for a host wins, as with ssh).
fn ssh_config(alias: &str) -> Option<Alias> {
    let text = crate::os::fs::read_to_string(home().join(".ssh/config")).ok()?;
    let mut found: Option<Alias> = None;
    let mut current = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.find(|c: char| c == '=' || c.is_whitespace()) {
            Some(i) => (line[..i].to_lowercase(), line[i + 1..].trim_start_matches(|c: char| c == '=' || c.is_whitespace()).trim().trim_matches('"').to_string()),
            None => continue,
        };
        if key == "host" {
            current = value.split_whitespace().filter(|a| !a.contains(['*', '?', '!'])).any(|a| a == alias);
            if current && found.is_none() {
                found = Some(Alias::default());
            }
            continue;
        }
        if key == "match" {
            current = false;
            continue;
        }
        if !current {
            continue;
        }
        if let Some(a) = found.as_mut() {
            let slot = match key.as_str() {
                "hostname" => &mut a.host_name,
                "user" => &mut a.user,
                "port" => &mut a.port,
                "identityfile" => &mut a.identity_file,
                "proxycommand" => &mut a.proxy_command,
                "proxyjump" => &mut a.proxy_jump,
                _ => continue,
            };
            if slot.is_empty() {
                *slot = value;
            }
        }
    }
    found
}

fn is_set(v: &str) -> bool {
    !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("none")
}

fn expand(p: &str) -> String {
    if p == "~" || p.starts_with("~/") {
        format!("{}{}", home().display(), &p[1..])
    } else {
        p.to_string()
    }
}

pub struct Target {
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub identity_file: String,
    proxy: Option<(String, Vec<String>, String)>, // program, args, label
}

pub fn target(server: &Server) -> Target {
    let alias = ssh_config(&server.host).unwrap_or_default();
    let host = if alias.host_name.is_empty() { server.host.clone() } else { alias.host_name.clone() };
    let port = server.port.or_else(|| alias.port.parse().ok()).unwrap_or(22);
    let username = if !server.username.is_empty() { server.username.clone() } else if !alias.user.is_empty() { alias.user.clone() } else { crate::sudo::user() };
    let identity_file = if !server.identity_file.is_empty() { server.identity_file.clone() } else { expand(&alias.identity_file) };
    let mut t = Target { alias: server.host.clone(), host, port, username, identity_file, proxy: None };
    if is_set(&alias.proxy_command) {
        let cmd = alias.proxy_command.trim().replace("%%", "\u{0}").replace("%h", &t.host).replace("%p", &t.port.to_string()).replace("%r", &t.username).replace("%n", &t.alias).replace('\u{0}', "%");
        t.proxy = Some(("sh".into(), vec!["-c".into(), cmd.clone()], cmd));
    } else if is_set(&alias.proxy_jump) {
        let mut hops: Vec<String> = alias.proxy_jump.split(',').map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
        let last = hops.pop().unwrap_or_default();
        let mut args = vec!["-o".to_string(), "BatchMode=yes".to_string()];
        if !hops.is_empty() {
            args.push("-J".into());
            args.push(hops.join(","));
        }
        args.push("-W".into());
        args.push(format!("[{}]:{}", t.host, t.port));
        args.push(last);
        t.proxy = Some(("ssh".into(), args, format!("ssh -W through {}", alias.proxy_jump.trim())));
    }
    t
}

/// Why a login did not happen.
pub enum ConnectError {
    /// an unknown or changed host key: the user may trust it (fingerprint) and connect again
    HostKey { fingerprint: String, key_type: String, host: String, port: u16, changed: bool },
    Failed(ApiError),
}

impl From<ApiError> for ConnectError {
    fn from(e: ApiError) -> Self {
        ConnectError::Failed(e)
    }
}

/// One logged-in SSH connection.
pub struct SshConn {
    pub sess: Session,
    fd: RawFd,
    proxy: Mutex<Option<Child>>,
    pub alive: Arc<AtomicBool>,
}

impl Drop for SshConn {
    fn drop(&mut self) {
        self.close();
    }
}

struct Kbd(String);
impl ssh2::KeyboardInteractivePrompt for Kbd {
    fn prompt<'a>(&mut self, _u: &str, _i: &str, prompts: &[ssh2::Prompt<'a>]) -> Vec<String> {
        prompts.iter().map(|_| self.0.clone()).collect()
    }
}

fn key_type(blob: &[u8]) -> String {
    if blob.len() < 4 {
        return "unknown".into();
    }
    let n = u32::from_be_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    blob.get(4..4 + n).map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_else(|| "unknown".into())
}

/// Connects and logs in (blocking: call it off the UI thread). `trust`: a fingerprint the user confirmed.
/// Returns the connection and the fingerprint to remember when `trust` was used.
pub fn connect(server: &Server, password: &str, trust: Option<&str>) -> Result<(Arc<SshConn>, Option<String>), ConnectError> {
    let t = target(server);
    let mut sess = Session::new().map_err(|e| ApiError::new(500, e.to_string()))?;
    let mut proxy_child = None;
    let why_proxy = Arc::new(Mutex::new(String::new()));
    let fd;
    if let Some((program, args, _label)) = &t.proxy {
        let mut child = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| ApiError::new(400, format!("Could not start the proxy command: {e}")))?;
        let (ours, theirs) = UnixStream::pair().map_err(|e| ApiError::new(500, e.to_string()))?;
        let mut out = child.stdout.take().unwrap();
        let mut inp = child.stdin.take().unwrap();
        let mut err = child.stderr.take().unwrap();
        let mut t1 = theirs.try_clone().map_err(|e| ApiError::new(500, e.to_string()))?;
        let mut t2 = theirs;
        std::thread::spawn(move || {
            let _ = io::copy(&mut out, &mut t1);
            let _ = t1.shutdown(std::net::Shutdown::Write);
        });
        std::thread::spawn(move || {
            let _ = io::copy(&mut t2, &mut inp);
        });
        let w = why_proxy.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut s) = w.lock() {
                    s.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if s.len() > 2000 {
                        let cut = s.len() - 2000;
                        s.replace_range(..cut, "");
                    }
                }
            }
        });
        fd = ours.as_raw_fd();
        sess.set_tcp_stream(ours);
        proxy_child = Some(child);
    } else {
        use std::net::ToSocketAddrs;
        let addrs: Vec<_> = (t.host.as_str(), t.port).to_socket_addrs().map_err(|e| ApiError::new(502, format!("Cannot connect to {}:{}: {e}", t.host, t.port)))?.collect();
        let mut last = None;
        let mut stream = None;
        for a in addrs {
            match crate::os::net::connect_timeout(&a, Duration::from_secs(20)) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = Some(e),
            }
        }
        let stream = stream.ok_or_else(|| ApiError::new(502, format!("Cannot connect to {}:{}: {}", t.host, t.port, last.map(|e| e.to_string()).unwrap_or_else(|| "no address".into()))))?;
        let _ = stream.set_nodelay(true);
        fd = stream.as_raw_fd();
        sess.set_tcp_stream(stream);
    }
    let proxied = t.proxy.is_some();
    let why = || {
        let text = why_proxy.lock().map(|s| s.trim().lines().filter(|l| !l.is_empty()).collect::<Vec<_>>().iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        match &t.proxy {
            None => String::new(),
            Some((_, _, label)) if !text.is_empty() => format!(" [{label}: {text}]"),
            Some((_, _, label)) => format!(" [through {label}]"),
        }
    };
    // a proxy such as cloudflared may first open the browser for a Cloudflare Access login
    sess.set_timeout(if proxied { 120_000 } else { 20_000 });
    if let Err(e) = sess.handshake() {
        return Err(ApiError::new(502, format!("Cannot connect to {}:{}: {}{}", t.host, t.port, e.message(), why())).into());
    }
    // the host key
    let (blob, _) = sess.host_key().ok_or_else(|| ApiError::new(502, "The server sent no host key."))?;
    let blob = blob.to_vec();
    let hash = sess.host_key_hash(HashType::Sha256).map(|h| h.to_vec()).unwrap_or_default();
    let fingerprint = format!("SHA256:{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(&hash));
    let status = (|| {
        let mut kh = sess.known_hosts().ok()?;
        kh.read_file(&home().join(".ssh/known_hosts"), KnownHostFileKind::OpenSSH).ok()?;
        Some(kh.check_port(&t.host, t.port, &blob))
    })()
    .unwrap_or(CheckResult::NotFound);
    let mut trusted = None;
    let known = matches!(status, CheckResult::Match) || (matches!(status, CheckResult::NotFound | CheckResult::Failure) && fingerprint == server.known_host_key);
    if !known {
        if trust == Some(fingerprint.as_str()) {
            trusted = Some(fingerprint.clone());
        } else {
            let changed = matches!(status, CheckResult::Mismatch) || (!server.known_host_key.is_empty() && server.known_host_key != fingerprint);
            if let Some(mut c) = proxy_child {
                let _ = c.kill();
            }
            return Err(ConnectError::HostKey { fingerprint, key_type: key_type(&blob), host: t.host.clone(), port: t.port, changed });
        }
    }
    // the login: ssh-agent, key files, the password
    let user = t.username.clone();
    let mut tried = false;
    if std::env::var_os("SSH_AUTH_SOCK").is_some() {
        tried = true;
        let _ = sess.userauth_agent(&user);
    }
    if !sess.authenticated() {
        let files: Vec<PathBuf> = if !t.identity_file.is_empty() { vec![PathBuf::from(&t.identity_file)] } else { DEFAULT_KEYS.iter().map(|k| home().join(".ssh").join(k)).collect() };
        for f in files {
            if !f.nx_exists() || sess.authenticated() {
                continue;
            }
            tried = true;
            if sess.userauth_pubkey_file(&user, None, &f, None).is_err() && !password.is_empty() {
                let _ = sess.userauth_pubkey_file(&user, None, &f, Some(password));
            }
        }
    }
    if !sess.authenticated() && !password.is_empty() {
        tried = true;
        if sess.userauth_password(&user, password).is_err() && !sess.authenticated() {
            let _ = sess.userauth_keyboard_interactive(&user, &mut Kbd(password.to_string()));
        }
    }
    if !sess.authenticated() {
        if let Some(mut c) = proxy_child {
            let _ = c.kill();
        }
        if !tried {
            return Err(ApiError::new(400, "No way to log in: save a password, set a key file, or load a key into ssh-agent.").into());
        }
        return Err(ApiError::new(401, format!("Login failed for {}@{}: wrong password or key not accepted.", user, t.host)).into());
    }
    sess.set_timeout(0);
    sess.set_keepalive(true, 15);
    sess.set_blocking(false);
    let conn = Arc::new(SshConn {
        sess,
        fd,
        proxy: Mutex::new(proxy_child),
        alive: Arc::new(AtomicBool::new(true)),
    });
    // keepalives, and the end of a connection that went away
    let weak = Arc::downgrade(&conn);
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        let Some(c) = weak.upgrade() else { return };
        if !c.alive.load(Ordering::Relaxed) {
            return;
        }
        if let Err(e) = c.sess.keepalive_send() {
            if e.code() != ErrorCode::Session(EAGAIN) {
                c.alive.store(false, Ordering::Relaxed);
                return;
            }
        }
    });
    Ok((conn, trusted))
}

impl SshConn {
    pub fn close(&self) {
        if self.alive.swap(false, Ordering::Relaxed) {
            let _ = self.sess.disconnect(None, "bye", None);
        }
        if let Ok(mut p) = self.proxy.lock() {
            if let Some(mut c) = p.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    /// Waits on the socket in the direction libssh2 wants.
    pub fn wait(&self, ms: i32) {
        let write = matches!(self.sess.block_directions(), ssh2::BlockDirections::Outbound);
        wait_fd(self.fd, write, ms);
    }

    fn retry<T>(&self, what: &str, mut f: impl FnMut() -> Result<T, ssh2::Error>) -> R<T> {
        let until = Instant::now() + Duration::from_secs(30);
        loop {
            if !self.alive.load(Ordering::Relaxed) {
                return fail(502, "The SSH connection was closed.");
            }
            match f() {
                Ok(v) => return Ok(v),
                Err(e) if e.code() == ErrorCode::Session(EAGAIN) => {
                    if Instant::now() > until {
                        return fail(504, format!("{what}: no answer from the server."));
                    }
                    self.wait(100);
                }
                Err(e) => return fail(502, e.message().to_string()),
            }
        }
    }

    /// A unix socket of the server, forwarded (needs AllowStreamLocalForwarding).
    pub fn streamlocal(self: &Arc<Self>, path: &str) -> R<Chan> {
        let chan = self.retry("forward", || self.sess.channel_direct_streamlocal(path, None))?;
        Ok(Chan { chan, conn: self.clone(), stderr: Arc::new(Mutex::new(String::new())), exec: false })
    }

    /// A command whose stdin / stdout is the channel.
    pub fn exec(self: &Arc<Self>, command: &str) -> R<Chan> {
        let mut chan = self.retry("open", || self.sess.channel_session())?;
        self.retry("exec", || chan.exec(command))?;
        Ok(Chan { chan, conn: self.clone(), stderr: Arc::new(Mutex::new(String::new())), exec: true })
    }

    /// Runs a command and collects its stdout (at most `timeout`).
    pub fn exec_text(self: &Arc<Self>, command: &str, timeout: Duration) -> R<String> {
        let mut c = self.exec(command)?;
        let until = Instant::now() + timeout;
        let mut out = Vec::new();
        let mut buf = [0u8; 8192];
        while Instant::now() < until {
            match c.try_read(&mut buf).map_err(|e| ApiError::new(502, e.to_string()))? {
                Some(0) => break,
                Some(n) => out.extend_from_slice(&buf[..n]),
                None => c.wait(100),
            }
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

/// One channel: what the HTTP client reads and writes.
pub struct Chan {
    chan: ssh2::Channel,
    conn: Arc<SshConn>,
    stderr: Arc<Mutex<String>>,
    exec: bool,
}

impl Chan {
    pub fn stderr(&self) -> String {
        self.stderr.lock().map(|s| s.trim().to_string()).unwrap_or_default()
    }

    fn drain_stderr(&mut self) {
        if !self.exec {
            return;
        }
        let mut buf = [0u8; 4096];
        let mut s = self.chan.stderr();
        while let Ok(n) = s.read(&mut buf) {
            if n == 0 {
                break;
            }
            if let Ok(mut e) = self.stderr.lock() {
                e.push_str(&String::from_utf8_lossy(&buf[..n]));
                if e.len() > 2000 {
                    let cut = e.len() - 2000;
                    e.replace_range(..cut, "");
                }
            }
        }
    }

    /// Some(n) read (0 at the end), None when nothing is there yet.
    pub fn try_read(&mut self, buf: &mut [u8]) -> io::Result<Option<usize>> {
        if !self.conn.alive.load(Ordering::Relaxed) {
            return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "The SSH connection was closed."));
        }
        match self.chan.read(buf) {
            Ok(0) => {
                self.drain_stderr();
                if self.chan.eof() {
                    Ok(Some(0))
                } else {
                    Ok(None)
                }
            }
            Ok(n) => Ok(Some(n)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                self.drain_stderr();
                if self.chan.eof() {
                    return Ok(Some(0));
                }
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    pub fn wait(&self, ms: i32) {
        self.conn.wait(ms);
    }

    pub fn write_some(&mut self, data: &[u8]) -> io::Result<usize> {
        loop {
            if !self.conn.alive.load(Ordering::Relaxed) {
                return Err(io::Error::new(io::ErrorKind::ConnectionAborted, "The SSH connection was closed."));
            }
            match self.chan.write(data) {
                Ok(0) if !data.is_empty() => self.conn.wait(100),
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.conn.wait(100),
                Err(e) => return Err(e),
            }
        }
    }

    pub fn flush_all(&mut self) -> io::Result<()> {
        loop {
            match self.chan.flush() {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => self.conn.wait(100),
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for Chan {
    fn drop(&mut self) {
        let _ = self.chan.close();
    }
}
