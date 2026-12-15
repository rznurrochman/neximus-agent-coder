//! SSH tunnels of the SQL menu (legacy openTunnel in server/sql/index.js and connectSsh in server/files.js): a local
//! port on 127.0.0.1 that forwards every connection through a saved SSH server (a direct-tcpip channel per
//! connection) to the database. The SSH login follows ~/.ssh/config (HostName, User, Port, IdentityFile,
//! ProxyCommand, ProxyJump), tries ssh-agent, the key files and the saved password, and checks the host key
//! against ~/.ssh/known_hosts and the key the user trusted before. A saved jump server (the connection's
//! sshJumpServerId) is reached first: the second SSH session runs over a direct-tcpip channel of the first, bridged
//! to a local socket pair. A tunnel whose SSH connection is lost logs in again on its next use (auto-reconnect),
//! on the same local port, so the database clients do not notice more than a dropped connection.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{HostKey, Res, SqlError};
use base64::Engine;
use ssh2::{CheckResult, HashType, KnownHostFileKind, Session};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use crate::os::posix::fd::AsRawFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A saved SSH server (the "servers" collection), its password decrypted.
#[derive(Debug, Clone, Default)]
pub struct SshServer {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub username: String,
    pub identity_file: String,
    pub password: String,
    pub known_host_key: String,
    /// the server to go through first (a saved jump host), its password decrypted
    pub jump: Option<Box<SshServer>>,
}

impl SshServer {
    pub fn from_json(v: &serde_json::Value, password: String) -> SshServer {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        SshServer {
            id: s("id"),
            name: s("name"),
            host: s("host"),
            port: v["port"].as_u64().map(|p| p as u16).filter(|p| *p > 0),
            username: s("username"),
            identity_file: s("identityFile"),
            password,
            known_host_key: s("knownHostKey"),
            jump: None,
        }
    }

    /// The same server (and jump server) with the host keys the user just trusted.
    pub fn with_trusted(&self, trusted: &[(String, String)]) -> SshServer {
        let mut s = self.clone();
        if let Some((_, fp)) = trusted.iter().find(|(id, _)| *id == s.id) {
            s.known_host_key = fp.clone();
        }
        s.jump = s.jump.map(|j| Box::new(j.with_trusted(trusted)));
        s
    }

    /// "name" or "name via jump".
    pub fn label(&self) -> String {
        match &self.jump {
            Some(j) => format!("{} via {}", self.name, j.name),
            None => self.name.clone(),
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

#[derive(Debug, Clone, Default)]
struct HostCfg {
    alias: String,
    host_name: String,
    user: String,
    port: String,
    identity_file: String,
    proxy_command: String,
    proxy_jump: String,
}

/// The Host blocks of ~/.ssh/config (without patterns); the first value given for a host wins, as in ssh.
fn ssh_config_hosts() -> Vec<HostCfg> {
    crate::os::fs::read_to_string(home().join(".ssh/config")).map(|t| parse_ssh_config(&t)).unwrap_or_default()
}

fn parse_ssh_config(text: &str) -> Vec<HostCfg> {
    let mut hosts: Vec<HostCfg> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.find(|c: char| c == '=' || c.is_whitespace()) {
            Some(i) => (line[..i].to_lowercase(), line[i + 1..].trim_start_matches(|c: char| c == '=' || c.is_whitespace()).trim()),
            None => continue,
        };
        let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value).to_string();
        match key.as_str() {
            "host" => {
                current.clear();
                for alias in value.split_whitespace().filter(|a| !a.contains(['*', '?', '!'])) {
                    hosts.push(HostCfg { alias: alias.to_string(), ..Default::default() });
                    current.push(hosts.len() - 1);
                }
            }
            "match" => current.clear(),
            _ => {
                for &i in &current {
                    let h = &mut hosts[i];
                    let field = match key.as_str() {
                        "hostname" => &mut h.host_name,
                        "user" => &mut h.user,
                        "port" => &mut h.port,
                        "identityfile" => &mut h.identity_file,
                        "proxycommand" => &mut h.proxy_command,
                        "proxyjump" => &mut h.proxy_jump,
                        _ => continue,
                    };
                    if field.is_empty() {
                        *field = value.clone();
                    }
                }
            }
        }
    }
    hosts
}

struct Target {
    host: String,
    port: u16,
    username: String,
    identity_file: String,
    /// a command whose stdin / stdout carries the connection (ProxyCommand, or ssh -W for ProxyJump)
    proxy: Option<(String, Vec<String>, String)>,
}

fn expand(p: &str) -> String {
    match p.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => format!("{}{rest}", home().display()),
        _ => p.to_string(),
    }
}

fn is_set(v: &str) -> bool {
    !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("none")
}

fn target(server: &SshServer) -> Target {
    target_from(server, &ssh_config_hosts())
}

/// Where to connect for a server, following its Host block. A saved jump server replaces ProxyCommand / ProxyJump.
fn target_from(server: &SshServer, hosts: &[HostCfg]) -> Target {
    let alias = hosts.iter().find(|h| h.alias == server.host).cloned().unwrap_or_default();
    let host = if alias.host_name.is_empty() { server.host.clone() } else { alias.host_name.clone() };
    let port = server.port.or_else(|| alias.port.parse().ok()).unwrap_or(22);
    let username = if !server.username.is_empty() {
        server.username.clone()
    } else if !alias.user.is_empty() {
        alias.user.clone()
    } else {
        std::env::var("USER").unwrap_or_else(|_| "root".into())
    };
    let identity_file = if !server.identity_file.is_empty() { expand(&server.identity_file) } else { expand(&alias.identity_file) };
    let proxy = if server.jump.is_some() {
        None
    } else if is_set(&alias.proxy_command) {
        let cmd = alias.proxy_command.trim().replace("%%", "\u{1}").replace("%h", &host).replace("%p", &port.to_string()).replace("%r", &username).replace("%n", &server.host).replace('\u{1}', "%");
        Some(("sh".to_string(), vec!["-c".to_string(), cmd.clone()], cmd))
    } else if is_set(&alias.proxy_jump) {
        let mut hops: Vec<String> = alias.proxy_jump.split(',').map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
        let last = hops.pop().unwrap_or_default();
        let mut args = vec!["-o".to_string(), "BatchMode=yes".to_string()];
        if !hops.is_empty() {
            args.push("-J".into());
            args.push(hops.join(","));
        }
        args.push("-W".into());
        args.push(format!("[{host}]:{port}"));
        args.push(last);
        Some(("ssh".to_string(), args, format!("ssh -W through {}", alias.proxy_jump.trim())))
    } else {
        None
    };
    Target { host, port, username, identity_file, proxy }
}

/// A socket carried by a proxy command: one end of a socket pair, pumped to the command's stdin / stdout.
fn proxy_socket(program: &str, args: &[String], stderr: Arc<Mutex<String>>) -> std::io::Result<crate::os::posix::net::UnixStream> {
    use crate::os::posix::net::UnixStream;
    use crate::os::process::{Command, Stdio};
    let (ours, theirs) = UnixStream::pair()?;
    let mut child = Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let mut stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("no stdin"))?;
    let mut stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("no stdout"))?;
    let mut err = child.stderr.take().ok_or_else(|| std::io::Error::other("no stderr"))?;
    let mut a = theirs.try_clone()?;
    let mut b = theirs;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut a, &mut stdin);
    });
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut stdout, &mut b);
        let _ = b.shutdown(std::net::Shutdown::Both);
        let _ = child.kill();
        let _ = child.wait();
    });
    std::thread::spawn(move || {
        let mut buf = [0u8; 1024];
        while let Ok(n) = err.read(&mut buf) {
            if n == 0 {
                break;
            }
            if let Ok(mut s) = stderr.lock() {
                s.push_str(&String::from_utf8_lossy(&buf[..n]));
                if s.len() > 2000 {
                    let cut = s.len() - 2000;
                    s.drain(..cut);
                }
            }
        }
    });
    Ok(ours)
}

fn key_type(t: ssh2::HostKeyType) -> &'static str {
    match t {
        ssh2::HostKeyType::Rsa => "ssh-rsa",
        ssh2::HostKeyType::Dss => "ssh-dss",
        ssh2::HostKeyType::Ecdsa256 => "ecdsa-sha2-nistp256",
        ssh2::HostKeyType::Ecdsa384 => "ecdsa-sha2-nistp384",
        ssh2::HostKeyType::Ecdsa521 => "ecdsa-sha2-nistp521",
        ssh2::HostKeyType::Ed25519 => "ssh-ed25519",
        ssh2::HostKeyType::Unknown => "unknown",
    }
}

struct Prompt(String);
impl ssh2::KeyboardInteractivePrompt for Prompt {
    fn prompt<'a>(&mut self, _u: &str, _i: &str, prompts: &[ssh2::Prompt<'a>]) -> Vec<String> {
        prompts.iter().map(|_| self.0.clone()).collect()
    }
}

/// An SSH session to the server, logged in. trust: the fingerprint the user confirmed. Returns the session and
/// the fingerprint to remember when the user trusted a new one.
pub fn connect(server: &SshServer, trust: Option<&str>) -> Res<(Session, Option<String>)> {
    let trust: Vec<String> = trust.map(String::from).into_iter().collect();
    let (sess, trusted) = connect_hops(server, &trust)?;
    Ok((sess, trusted.into_iter().map(|(_, fp)| fp).next()))
}

/// An SSH session to the server, through its jump server when it has one. trust: fingerprints the user confirmed
/// (for either hop). Returns the session and the (server id, fingerprint) pairs to remember.
pub fn connect_hops(server: &SshServer, trust: &[String]) -> Res<(Session, Vec<(String, String)>)> {
    let mut trusted = Vec::new();
    let via = match &server.jump {
        Some(jump) => {
            let t = target(server);
            let (jsess, jt) = connect_hops(jump, trust).map_err(|mut e| {
                e.message = format!("{} [jump server {}]", e.message, jump.name);
                e
            })?;
            trusted.extend(jt);
            let ch = jsess.channel_direct_tcpip(&t.host, t.port, None).map_err(|e| SqlError::new(502, format!("The jump server {} cannot reach {}:{}: {e}", jump.name, t.host, t.port)))?;
            let sock = bridge(jsess, ch).map_err(|e| SqlError::new(500, format!("Cannot bridge the jump server: {e}")))?;
            Some(sock)
        }
        None => None,
    };
    let (sess, fp) = login(server, trust, via)?;
    if let Some(fp) = fp {
        trusted.push((server.id.clone(), fp));
    }
    Ok((sess, trusted))
}

/// Pumps bytes between a channel of `sess` and one end of a socket pair; the other end is returned (an SSH session
/// runs over it). Ends when either side closes.
fn bridge(sess: Session, ch: ssh2::Channel) -> std::io::Result<crate::os::posix::net::UnixStream> {
    use crate::os::posix::net::UnixStream;
    let (ours, theirs) = UnixStream::pair()?;
    theirs.set_nonblocking(true)?;
    std::thread::Builder::new().name("sql-jump".into()).spawn(move || {
        let mut sock = theirs;
        let mut ch = ch;
        sess.set_blocking(false);
        let (mut up, mut down): (Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new());
        let mut buf = vec![0u8; 32 * 1024];
        let mut next_keepalive = Instant::now() + Duration::from_secs(15);
        sess.set_keepalive(true, 15);
        loop {
            let mut busy = false;
            if up.len() < 256 * 1024 {
                match sock.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        up.extend_from_slice(&buf[..n]);
                        busy = true;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
            if !up.is_empty() {
                match ch.write(&up) {
                    Ok(n) if n > 0 => {
                        up.drain(..n);
                        busy = true;
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
            if down.len() < 256 * 1024 {
                match ch.read(&mut buf) {
                    Ok(0) => {
                        if ch.eof() {
                            break;
                        }
                    }
                    Ok(n) => {
                        down.extend_from_slice(&buf[..n]);
                        busy = true;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
            if !down.is_empty() {
                match sock.write(&down) {
                    Ok(n) if n > 0 => {
                        down.drain(..n);
                        busy = true;
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
            if Instant::now() >= next_keepalive {
                match sess.keepalive_send() {
                    Ok(secs) => next_keepalive = Instant::now() + Duration::from_secs(secs.clamp(1, 15) as u64),
                    Err(e) if again(&e) => next_keepalive = Instant::now() + Duration::from_secs(1),
                    Err(_) => break,
                }
            }
            if !busy {
                let mut fds = [libc::pollfd { fd: sock.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
                unsafe { libc::poll(fds.as_mut_ptr(), 1, 10) };
            }
        }
        let _ = ch.close();
        let _ = sock.shutdown(std::net::Shutdown::Both);
        let _ = sess.disconnect(None, "bye", None);
    })?;
    Ok(ours)
}

/// One SSH login: over `via` (the bridge of a jump server) or a TCP connection / proxy command.
fn login(server: &SshServer, trust: &[String], via: Option<crate::os::posix::net::UnixStream>) -> Res<(Session, Option<String>)> {
    let t = target(server);
    let stderr = Arc::new(Mutex::new(String::new()));
    let why = |label: &Option<(String, Vec<String>, String)>| match label {
        None => String::new(),
        Some((_, _, l)) => {
            let e = stderr.lock().map(|s| s.trim().lines().rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ")).unwrap_or_default();
            if e.is_empty() { format!(" [through {l}]") } else { format!(" [{l}: {e}]") }
        }
    };
    let mut sess = Session::new().map_err(|e| SqlError::new(500, format!("SSH: {e}")))?;
    match (via, &t.proxy) {
        (Some(sock), _) => {
            sess.set_tcp_stream(sock);
            sess.set_timeout(30_000);
        }
        (None, Some((program, args, _))) => {
            let sock = proxy_socket(program, args, stderr.clone()).map_err(|e| SqlError::new(502, format!("Cannot start the proxy command of {}: {e}", server.host)))?;
            sess.set_tcp_stream(sock);
            sess.set_timeout(120_000);
        }
        (None, None) => {
            let addr = (t.host.as_str(), t.port).to_socket_addrs().map_err(|e| SqlError::new(502, format!("Cannot connect to {}:{}: {e}", t.host, t.port)))?.next().ok_or_else(|| SqlError::new(502, format!("Cannot connect to {}:{}: unknown host", t.host, t.port)))?;
            let tcp = crate::os::net::connect_timeout(&addr, Duration::from_secs(20)).map_err(|e| SqlError::new(502, format!("Cannot connect to {}:{}: {e}", t.host, t.port)))?;
            sess.set_tcp_stream(tcp);
            sess.set_timeout(20_000);
        }
    }
    sess.handshake().map_err(|e| SqlError::new(502, format!("Cannot connect to {}:{}: {e}{}", t.host, t.port, why(&t.proxy))))?;

    // the host key: known_hosts, the key trusted for this server before, or the one the user just confirmed
    let (key, kind) = sess.host_key().map(|(k, ty)| (k.to_vec(), ty)).ok_or_else(|| SqlError::new(502, "The SSH server sent no host key."))?;
    let fingerprint = format!("SHA256:{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(sess.host_key_hash(HashType::Sha256).unwrap_or_default()));
    let status = sess
        .known_hosts()
        .ok()
        .and_then(|mut kh| {
            kh.read_file(&home().join(".ssh/known_hosts"), KnownHostFileKind::OpenSSH).ok()?;
            Some(kh.check_port(&t.host, t.port, &key))
        })
        .unwrap_or(CheckResult::NotFound);
    let mut trusted = None;
    let known = matches!(status, CheckResult::Match) || (matches!(status, CheckResult::NotFound | CheckResult::Failure) && fingerprint == server.known_host_key);
    if !known {
        if trust.iter().any(|t| *t == fingerprint) {
            trusted = Some(fingerprint.clone());
        } else {
            let changed = matches!(status, CheckResult::Mismatch) || (!server.known_host_key.is_empty() && server.known_host_key != fingerprint);
            let mut e = SqlError::new(409, if changed { format!("The host key of {} has changed.", t.host) } else { format!("{} is not a known host yet.", t.host) });
            e.host_key = Some(HostKey { fingerprint, key_type: key_type(kind).into(), host: t.host.clone(), port: t.port, changed });
            return Err(e);
        }
    }

    // the login: ssh-agent, the key files, the password
    let user = t.username.clone();
    let _ = sess.userauth_agent(&user);
    let key_files: Vec<PathBuf> = if !t.identity_file.is_empty() { vec![PathBuf::from(&t.identity_file)] } else { ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|k| home().join(".ssh").join(k)).collect() };
    for file in key_files.iter().filter(|f| f.nx_exists()) {
        if sess.authenticated() {
            break;
        }
        if sess.userauth_pubkey_file(&user, None, file, None).is_err() && !server.password.is_empty() {
            let _ = sess.userauth_pubkey_file(&user, None, file, Some(&server.password));
        }
    }
    if !sess.authenticated() && !server.password.is_empty() {
        if sess.userauth_password(&user, &server.password).is_err() && !sess.authenticated() {
            let _ = sess.userauth_keyboard_interactive(&user, &mut Prompt(server.password.clone()));
        }
    }
    if !sess.authenticated() {
        let no_way = server.password.is_empty() && !key_files.iter().any(|f| f.nx_exists()) && std::env::var_os("SSH_AUTH_SOCK").is_none();
        let e = SqlError::new(401, if no_way { "No way to log in: save a password, set a key file, or load a key into ssh-agent.".to_string() } else { format!("Login failed for {user}@{}: wrong password or key not accepted.", t.host) });
        return Err(e);
    }
    sess.set_timeout(0);
    Ok((sess, trusted))
}

/// An open tunnel: connect to 127.0.0.1:`port` to reach the database.
pub struct Tunnel {
    pub port: u16,
    pub server_name: String,
    /// the server (with the host keys trusted when it opened), for tools run over SSH
    pub server: SshServer,
    stop: Arc<AtomicBool>,
    closed: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
}

impl Tunnel {
    pub fn close(&self) {
        self.stop.store(true, Ordering::SeqCst);
    }
    /// The SSH connection ended (the server went away).
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|e| e.clone())
    }
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.close();
    }
}

const EAGAIN: i32 = -37;

fn again(e: &ssh2::Error) -> bool {
    matches!(e.code(), ssh2::ErrorCode::Session(EAGAIN))
}

struct Pair {
    sock: TcpStream,
    ch: ssh2::Channel,
    up: Vec<u8>,
    down: Vec<u8>,
    sock_eof: bool,
    ch_eof: bool,
    eof_sent: bool,
}

/// Called by a tunnel (on its own thread) after it logged in again.
pub type OnReconnect = Arc<dyn Fn() + Send + Sync>;

/// Opens the tunnel to `host:port` as the SSH server sees it. trust: fingerprints the user just confirmed.
/// reconnect: (allowed, done): when the SSH connection is lost and `allowed` is on, log in again on the next use
/// and call `done`.
/// Returns the tunnel and the (server id, fingerprint) pairs to remember.
/// The phase-1 form, still used outside the SQL menu (src/access): one fingerprint the user confirmed, no reconnect.
/// Returns the tunnel and the fingerprint to remember for the server (or its jump host).
pub fn open(server: &SshServer, host: &str, port: u16, trust: Option<&str>) -> Res<(Tunnel, Option<String>)> {
    let trust: Vec<String> = trust.map(|t| vec![t.to_string()]).unwrap_or_default();
    let (t, trusted) = open_hops(server, host, port, &trust, None)?;
    Ok((t, trusted.into_iter().next().map(|(_, fp)| fp)))
}

pub fn open_hops(server: &SshServer, host: &str, port: u16, trust: &[String], reconnect: Option<(Arc<AtomicBool>, OnReconnect)>) -> Res<(Tunnel, Vec<(String, String)>)> {
    let (sess, trusted) = connect_hops(server, trust)?;
    let server = server.with_trusted(&trusted);
    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| SqlError::new(500, format!("Could not open a local port for the tunnel: {e}")))?;
    let local = listener.local_addr().map(|a| a.port()).unwrap_or(0);
    listener.set_nonblocking(true).map_err(|e| SqlError::new(500, format!("Could not open a local port for the tunnel: {e}")))?;
    let stop = Arc::new(AtomicBool::new(false));
    let closed = Arc::new(AtomicBool::new(false));
    let last_error = Arc::new(Mutex::new(None));
    let (stop2, closed2, last2) = (stop.clone(), closed.clone(), last_error.clone());
    let host = host.to_string();
    let srv = server.clone();
    std::thread::Builder::new()
        .name("sql-tunnel".into())
        .spawn(move || {
            let mut sess = sess;
            let mut pending: Vec<(TcpStream, Instant)> = Vec::new();
            loop {
                forward(&sess, &listener, &mut pending, &host, port, local, &stop2, &last2);
                if stop2.load(Ordering::SeqCst) {
                    break;
                }
                let Some((allowed, again)) = &reconnect else { break };
                if !allowed.load(Ordering::SeqCst) {
                    break;
                }
                // the SSH connection is gone: log in again when the next database connection comes
                match relogin(&srv, &listener, &mut pending, &stop2, &last2) {
                    Some(s) => {
                        sess = s;
                        again();
                    }
                    None => break,
                }
            }
            closed2.store(true, Ordering::SeqCst);
        })
        .map_err(|e| SqlError::new(500, format!("Cannot start a thread: {e}")))?;
    Ok((Tunnel { port: local, server_name: server.label(), server, stop, closed, last_error }, trusted))
}

/// Waits for a local connection, then logs in again (local connections that come while it cannot are refused,
/// and it tries again at most every 3 s). None when the tunnel was closed meanwhile.
fn relogin(server: &SshServer, listener: &TcpListener, pending: &mut Vec<(TcpStream, Instant)>, stop: &AtomicBool, last_error: &Mutex<Option<String>>) -> Option<Session> {
    let mut last_try: Option<Instant> = None;
    while !stop.load(Ordering::SeqCst) {
        if pending.is_empty() {
            let mut fds = [libc::pollfd { fd: listener.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
            unsafe { libc::poll(fds.as_mut_ptr(), 1, 200) };
            if fds[0].revents & libc::POLLIN == 0 {
                continue;
            }
        }
        if last_try.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            // refused: the client sees a dropped connection right away
            pending.clear();
            while let Ok((sock, _)) = listener.accept() {
                drop(sock);
            }
            continue;
        }
        last_try = Some(Instant::now());
        match connect_hops(server, &[]) {
            Ok((s, _)) => {
                if let Ok(mut l) = last_error.lock() {
                    *l = None;
                }
                return Some(s);
            }
            Err(e) => {
                if let Ok(mut l) = last_error.lock() {
                    *l = Some(e.message);
                }
                pending.clear();
                while let Ok((sock, _)) = listener.accept() {
                    drop(sock);
                }
            }
        }
    }
    None
}

/// The tunnel's loop: accepts local connections, opens a channel for each, and copies both ways. Returns when the
/// tunnel is closed or the SSH connection is lost.
fn forward(sess: &Session, listener: &TcpListener, pending: &mut Vec<(TcpStream, Instant)>, host: &str, port: u16, local: u16, stop: &AtomicBool, last_error: &Mutex<Option<String>>) {
    sess.set_blocking(false);
    sess.set_keepalive(true, 15);
    let mut pairs: Vec<Pair> = Vec::new();
    let mut next_keepalive = Instant::now() + Duration::from_secs(15);
    let fd = listener.as_raw_fd();
    let mut buf = vec![0u8; 32 * 1024];
    while !stop.load(Ordering::SeqCst) {
        let mut busy = false;
        while let Ok((sock, _)) = listener.accept() {
            let _ = sock.set_nonblocking(true);
            let _ = sock.set_nodelay(true);
            pending.push((sock, Instant::now()));
        }
        // a channel for each new local connection
        let mut i = 0;
        while i < pending.len() {
            match sess.channel_direct_tcpip(host, port, Some(("127.0.0.1", local))) {
                Ok(ch) => {
                    let (sock, _) = pending.remove(i);
                    pairs.push(Pair { sock, ch, up: Vec::new(), down: Vec::new(), sock_eof: false, ch_eof: false, eof_sent: false });
                    busy = true;
                }
                Err(e) if again(&e) && pending[i].1.elapsed() < Duration::from_secs(30) => i += 1,
                Err(e) => {
                    if let Ok(mut l) = last_error.lock() {
                        *l = Some(e.message().to_string());
                    }
                    // the SSH connection itself is gone: this local connection waits for the next login
                    if matches!(sess.keepalive_send(), Err(k) if !again(&k)) {
                        return;
                    }
                    pending.remove(i);
                }
            }
        }
        // copy both ways
        pairs.retain_mut(|p| {
            if !p.sock_eof && p.up.len() < 256 * 1024 {
                match p.sock.read(&mut buf) {
                    Ok(0) => p.sock_eof = true,
                    Ok(n) => {
                        p.up.extend_from_slice(&buf[..n]);
                        busy = true;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => p.sock_eof = true,
                }
            }
            while !p.up.is_empty() {
                match p.ch.write(&p.up) {
                    Ok(0) => break,
                    Ok(n) => {
                        p.up.drain(..n);
                        busy = true;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => return false,
                }
            }
            if p.sock_eof && p.up.is_empty() && !p.eof_sent {
                p.eof_sent = p.ch.send_eof().is_ok();
            }
            if !p.ch_eof && p.down.len() < 256 * 1024 {
                match p.ch.read(&mut buf) {
                    Ok(0) => {
                        if p.ch.eof() {
                            p.ch_eof = true;
                        }
                    }
                    Ok(n) => {
                        p.down.extend_from_slice(&buf[..n]);
                        busy = true;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => {}
                    Err(_) => p.ch_eof = true,
                }
            }
            while !p.down.is_empty() {
                match p.sock.write(&p.down) {
                    Ok(0) => break,
                    Ok(n) => {
                        p.down.drain(..n);
                        busy = true;
                    }
                    Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                    Err(_) => {
                        let _ = p.ch.close();
                        return false;
                    }
                }
            }
            if p.ch_eof && p.down.is_empty() {
                let _ = p.sock.shutdown(std::net::Shutdown::Write);
                if p.sock_eof {
                    let _ = p.ch.close();
                    return false;
                }
            }
            true
        });
        if Instant::now() >= next_keepalive {
            match sess.keepalive_send() {
                Ok(secs) => next_keepalive = Instant::now() + Duration::from_secs(secs.clamp(1, 15) as u64),
                Err(e) if again(&e) => next_keepalive = Instant::now() + Duration::from_secs(1),
                Err(e) => {
                    if let Ok(mut l) = last_error.lock() {
                        *l = Some(e.message().to_string());
                    }
                    break; // the SSH connection is gone
                }
            }
        }
        if !busy {
            // wait for the next byte on any socket (or 15 ms)
            let mut fds: Vec<libc::pollfd> = vec![libc::pollfd { fd, events: libc::POLLIN, revents: 0 }];
            for p in &pairs {
                fds.push(libc::pollfd { fd: p.sock.as_raw_fd(), events: libc::POLLIN, revents: 0 });
            }
            unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 15) };
        }
    }
    for p in pairs.iter_mut() {
        let _ = p.ch.close();
    }
    if stop.load(Ordering::SeqCst) {
        let _ = sess.disconnect(None, "bye", None);
    }
}

/// Runs a command on the server over an SSH connection of its own: `stdin` is written first (a password line),
/// what the command prints goes to `out` as it comes. abort: ends the command. Returns its exit code.
pub fn exec(server: &SshServer, command: &str, stdin: &str, abort: &AtomicBool, out: &mut dyn FnMut(&str)) -> Res<i32> {
    let (sess, _) = connect(server, None)?;
    let mut ch = sess.channel_session().map_err(|e| SqlError::new(502, format!("SSH: {e}")))?;
    ch.exec(command).map_err(|e| SqlError::new(502, format!("SSH: {e}")))?;
    let _ = ch.write_all(stdin.as_bytes());
    let _ = ch.send_eof();
    sess.set_blocking(false);
    let mut buf = [0u8; 8192];
    loop {
        if abort.load(Ordering::SeqCst) {
            let _ = ch.close();
            return Err(SqlError::new(499, "Cancelled."));
        }
        let mut got = false;
        match ch.read(&mut buf) {
            Ok(n) if n > 0 => {
                out(&String::from_utf8_lossy(&buf[..n]));
                got = true;
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
        match ch.stderr().read(&mut buf) {
            Ok(n) if n > 0 => {
                out(&String::from_utf8_lossy(&buf[..n]));
                got = true;
            }
            _ => {}
        }
        if ch.eof() && !got {
            break;
        }
        if !got {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    sess.set_blocking(true);
    let _ = ch.wait_close();
    Ok(ch.exit_status().unwrap_or(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_tunnel_ssh_config_and_jump() {
        let cfg = parse_ssh_config("Host bastion\n  HostName 10.0.0.1\n  User ops\n\nHost db-box db2\n  HostName db.internal\n  Port 2222\n  ProxyJump hop1, bastion\nHost *\n  User nobody\n");
        assert_eq!(cfg.len(), 3);
        let server = SshServer { host: "db-box".into(), username: "me".into(), ..Default::default() };
        let t = target_from(&server, &cfg);
        assert_eq!((t.host.as_str(), t.port, t.username.as_str()), ("db.internal", 2222, "me"));
        let (program, args, label) = t.proxy.expect("ProxyJump gives ssh -W");
        assert_eq!(program, "ssh");
        assert_eq!(args, vec!["-o", "BatchMode=yes", "-J", "hop1", "-W", "[db.internal]:2222", "bastion"]);
        assert!(label.contains("hop1, bastion"));
        // a saved jump server replaces ProxyJump of the config
        let jumped = SshServer { jump: Some(Box::new(SshServer { id: "j".into(), name: "bastion".into(), host: "bastion".into(), ..Default::default() })), ..server.clone() };
        assert!(target_from(&jumped, &cfg).proxy.is_none());
        let b = target_from(jumped.jump.as_ref().unwrap(), &cfg);
        assert_eq!((b.host.as_str(), b.port, b.username.as_str()), ("10.0.0.1", 22, "ops"));
        // host keys trusted on the way are kept for both hops
        let trusted = jumped.with_trusted(&[("j".into(), "SHA256:x".into())]);
        assert_eq!(trusted.jump.unwrap().known_host_key, "SHA256:x");
        assert_eq!(SshServer { name: "a".into(), jump: Some(Box::new(SshServer { name: "b".into(), ..Default::default() })), ..Default::default() }.label(), "a via b");
    }
}
