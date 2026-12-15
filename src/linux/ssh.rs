//! A small SSH client for the Linux menus (connectSsh of legacy/server/files.js): ~/.ssh/config aliases (HostName,
//! User, Port, IdentityFile, ProxyCommand, ProxyJump), ssh-agent, key files, password and keyboard-interactive
//! logins, the host key checked against ~/.ssh/known_hosts or the fingerprint saved with the server. One session runs
//! many commands at once: it is non-blocking after the login, so a long command does not hold the others up.
#[allow(unused_imports)]
use crate::os::NxPath;
use parking_lot::Mutex;
use ssh2::{CheckResult, HashType, KnownHostFileKind, Session};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// A saved server of the SSH menu, as these menus need it.
#[derive(Debug, Clone, Default)]
pub struct Server {
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub username: String,
    pub identity_file: String,
    pub password: String,
    pub known_host_key: String,
}

impl Server {
    /// From the JSON of the "servers" collection; the password decrypted (a damaged one is left out).
    pub fn from_json(v: &serde_json::Value) -> Server {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let password = v["passwordEnc"].as_str().filter(|p| !p.is_empty()).and_then(|p| crate::secrets::unprotect(p).ok()).unwrap_or_default();
        Server {
            name: s("name"),
            host: s("host"),
            port: v["port"].as_u64().filter(|p| *p > 0 && *p < 65536).map(|p| p as u16),
            username: s("username"),
            identity_file: s("identityFile"),
            password,
            known_host_key: s("knownHostKey"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct HostKey {
    pub fingerprint: String,
    pub kind: String,
    pub host: String,
    pub port: u16,
    pub changed: bool,
}

#[derive(Debug, Clone)]
pub enum ConnectError {
    HostKey(HostKey),
    Failed(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectError::HostKey(k) => f.write_str(if k.changed { "The server host key has CHANGED." } else { "Unknown host key." }),
            ConnectError::Failed(m) => f.write_str(m),
        }
    }
}

// ---------- ~/.ssh/config ----------

#[derive(Debug, Clone, Default)]
struct Alias {
    alias: String,
    host_name: String,
    user: String,
    port: String,
    identity_file: String,
    proxy_command: String,
    proxy_jump: String,
}

fn ssh_dir() -> PathBuf {
    crate::store::home().join(".ssh")
}

fn read_config(file: &Path) -> Vec<Alias> {
    let Ok(text) = crate::os::fs::read_to_string(file) else { return Vec::new() };
    let mut hosts: Vec<Alias> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let split = line.find(|c: char| c.is_whitespace() || c == '=').unwrap_or(line.len());
        let key = line[..split].to_lowercase();
        let value = line[split..].trim_start_matches(|c: char| c.is_whitespace() || c == '=').trim();
        let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value).to_string();
        if value.is_empty() {
            continue;
        }
        match key.as_str() {
            "host" => {
                current.clear();
                for a in value.split_whitespace().filter(|a| !a.contains(['*', '?', '!'])) {
                    hosts.push(Alias { alias: a.to_string(), ..Default::default() });
                    current.push(hosts.len() - 1);
                }
            }
            "match" => current.clear(),
            _ => {
                for &i in &current {
                    let h = &mut hosts[i];
                    // like ssh itself, the first value given for a host wins
                    let slot = match key.as_str() {
                        "hostname" => &mut h.host_name,
                        "user" => &mut h.user,
                        "port" => &mut h.port,
                        "identityfile" => &mut h.identity_file,
                        "proxycommand" => &mut h.proxy_command,
                        "proxyjump" => &mut h.proxy_jump,
                        _ => continue,
                    };
                    if slot.is_empty() {
                        *slot = value.clone();
                    }
                }
            }
        }
    }
    hosts
}

fn expand(p: &str) -> String {
    if p == "~" || p.starts_with("~/") {
        format!("{}{}", crate::store::home().display(), &p[1..])
    } else {
        p.to_string()
    }
}

struct Target {
    alias: String,
    host: String,
    port: u16,
    username: String,
    identity_file: String,
    /// (label, program, args, through sh)
    proxy: Option<(String, String, Vec<String>, bool)>,
}

fn set(v: &str) -> bool {
    !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("none")
}

fn target(server: &Server) -> Result<Target, String> {
    let alias = read_config(&ssh_dir().join("config")).into_iter().find(|h| h.alias == server.host);
    let a = alias.unwrap_or_default();
    let host = if a.host_name.is_empty() { server.host.clone() } else { a.host_name.clone() };
    let port = server.port.or_else(|| a.port.parse().ok()).unwrap_or(22);
    let username = if !server.username.is_empty() { server.username.clone() } else if !a.user.is_empty() { a.user.clone() } else { crate::sudo::user() };
    let identity_file = if !server.identity_file.is_empty() { server.identity_file.clone() } else { expand(&a.identity_file) };
    let proxy = if set(&a.proxy_command) {
        let mut cmd = String::new();
        let mut chars = a.proxy_command.trim().chars().peekable();
        while let Some(c) = chars.next() {
            if c == '%' {
                match chars.peek().copied() {
                    Some('%') => cmd.push('%'),
                    Some('h') => cmd.push_str(&host),
                    Some('p') => cmd.push_str(&port.to_string()),
                    Some('r') => cmd.push_str(&username),
                    Some('n') => cmd.push_str(&server.host),
                    _ => {
                        cmd.push('%');
                        continue;
                    }
                }
                chars.next();
            } else {
                cmd.push(c);
            }
        }
        Some((cmd.clone(), cmd, Vec::new(), true))
    } else if set(&a.proxy_jump) {
        let exe = crate::agents::which("ssh").ok_or_else(|| format!("{} uses ProxyJump. No SSH client found. Install it with your package manager (e.g. sudo apt install openssh-client).", server.host))?;
        let mut hops: Vec<String> = a.proxy_jump.split(',').map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
        let last = hops.pop().unwrap_or_default();
        let mut args = vec!["-o".to_string(), "BatchMode=yes".to_string()];
        if !hops.is_empty() {
            args.push("-J".into());
            args.push(hops.join(","));
        }
        args.push("-W".into());
        args.push(format!("[{host}]:{port}"));
        args.push(last);
        Some((format!("ssh -W through {}", a.proxy_jump.trim()), exe, args, false))
    } else {
        None
    };
    Ok(Target { alias: server.host.clone(), host, port, username, identity_file, proxy })
}

// ---------- the connection ----------

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

pub struct Conn {
    sess: Session,
    open: Mutex<()>,
    alive: Arc<AtomicBool>,
    proxy: Mutex<Option<crate::os::process::Child>>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.sess.disconnect(None, "bye", None);
        if let Some(mut c) = self.proxy.lock().take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

const EAGAIN: i32 = -37;

fn again(e: &ssh2::Error) -> bool {
    matches!(e.code(), ssh2::ErrorCode::Session(EAGAIN))
}

fn transport_dead(e: &ssh2::Error) -> bool {
    // socket send / disconnect / timeout / recv, and "the session is not usable"
    matches!(e.code(), ssh2::ErrorCode::Session(-7 | -13 | -30 | -43 | -9))
}

fn agent_socket() {
    if std::env::var_os("SSH_AUTH_SOCK").is_some() {
        return;
    }
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", crate::os::uid()));
    for s in ["ssh-agent.socket", "gcr/ssh", "keyring/ssh"] {
        let p = format!("{runtime}/{s}");
        if Path::new(&p).nx_exists() {
            std::env::set_var("SSH_AUTH_SOCK", p);
            return;
        }
    }
}

struct Answer(String);
impl ssh2::KeyboardInteractivePrompt for Answer {
    fn prompt<'a>(&mut self, _username: &str, _instructions: &str, prompts: &[ssh2::Prompt<'a>]) -> Vec<String> {
        prompts.iter().map(|_| self.0.clone()).collect()
    }
}

fn key_type(t: ssh2::HostKeyType) -> &'static str {
    match t {
        ssh2::HostKeyType::Rsa => "ssh-rsa",
        ssh2::HostKeyType::Dss => "ssh-dss",
        ssh2::HostKeyType::Ecdsa256 => "ecdsa-sha2-nistp256",
        ssh2::HostKeyType::Ecdsa384 => "ecdsa-sha2-nistp384",
        ssh2::HostKeyType::Ecdsa521 => "ecdsa-sha2-nistp521",
        ssh2::HostKeyType::Ed25519 => "ssh-ed25519",
        _ => "unknown",
    }
}

/// Opens a session and logs in. `trust`: a host key fingerprint the user confirmed. Returns the connection and, when
/// `trust` was used, the fingerprint to save with the server.
pub fn connect(server: &Server, trust: Option<&str>) -> Result<(Conn, Option<String>), ConnectError> {
    let fail = |m: String| ConnectError::Failed(m);
    let t = target(server).map_err(fail)?;
    let mut sess = Session::new().map_err(|e| fail(format!("SSH: {e}")))?;
    let mut proxy_child = None;
    let mut proxy_err: Option<Arc<Mutex<String>>> = None;
    let why = |pe: &Option<Arc<Mutex<String>>>, label: &str| -> String {
        match pe {
            None => String::new(),
            Some(e) => {
                let e = e.lock();
                let last: Vec<&str> = e.trim().lines().filter(|l| !l.trim().is_empty()).collect();
                let last = last[last.len().saturating_sub(3)..].join(" ");
                if last.is_empty() {
                    format!(" [through {label}]")
                } else {
                    format!(" [{label}: {last}]")
                }
            }
        }
    };
    let label = t.proxy.as_ref().map(|p| p.0.clone()).unwrap_or_default();
    if let Some((_, program, args, shell)) = &t.proxy {
        use crate::os::posix::net::UnixStream;
        use crate::os::process::{Command, Stdio};
        let mut cmd = if *shell {
            let mut c = Command::new("sh");
            c.arg("-c").arg(program);
            c
        } else {
            let mut c = Command::new(program);
            c.args(args);
            c
        };
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| fail(format!("Cannot start the proxy command ({label}): {e}")))?;
        let (ours, theirs) = UnixStream::pair().map_err(|e| fail(e.to_string()))?;
        let mut child_out = child.stdout.take().unwrap();
        let mut child_in = child.stdin.take().unwrap();
        let mut child_err = child.stderr.take().unwrap();
        let mut a = theirs.try_clone().map_err(|e| fail(e.to_string()))?;
        let mut b = theirs;
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut child_out, &mut a);
            let _ = a.shutdown(std::net::Shutdown::Both);
        });
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut b, &mut child_in);
        });
        let errbuf = Arc::new(Mutex::new(String::new()));
        let e2 = errbuf.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = child_err.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut e = e2.lock();
                e.push_str(&String::from_utf8_lossy(&buf[..n]));
                if e.len() > 2000 {
                    let cut = e.len() - 2000;
                    let cut = (cut..e.len()).find(|i| e.is_char_boundary(*i)).unwrap_or(0);
                    e.drain(..cut);
                }
            }
        });
        proxy_err = Some(errbuf);
        proxy_child = Some(child);
        sess.set_tcp_stream(ours);
        // a proxy such as cloudflared may first open the browser for a Cloudflare Access login
        sess.set_timeout(120_000);
    } else {
        let addrs: Vec<_> = (t.host.as_str(), t.port).to_socket_addrs().map_err(|e| fail(format!("Cannot connect to {}:{}: {e}", t.host, t.port)))?.collect();
        let mut last = String::from("no address");
        let mut stream = None;
        for a in addrs {
            match crate::os::net::connect_timeout(&a, Duration::from_secs(20)) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => last = e.to_string(),
            }
        }
        let stream = stream.ok_or_else(|| fail(format!("Cannot connect to {}:{}: {last}", t.host, t.port)))?;
        let _ = stream.set_nodelay(true);
        sess.set_tcp_stream(stream);
        sess.set_timeout(20_000);
    }
    sess.handshake().map_err(|e| fail(format!("Cannot connect to {}:{}: {e}{}", t.host, t.port, why(&proxy_err, &label))))?;

    // the host key
    let (key, ktype) = sess.host_key().map(|(k, t)| (k.to_vec(), t)).ok_or_else(|| fail("The server sent no host key.".into()))?;
    let hash = sess.host_key_hash(HashType::Sha256).map(|h| h.to_vec()).unwrap_or_default();
    use base64::Engine;
    let fingerprint = format!("SHA256:{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(hash));
    let status = {
        let mut kh = sess.known_hosts().map_err(|e| fail(e.to_string()))?;
        let file = ssh_dir().join("known_hosts");
        if file.nx_exists() {
            let _ = kh.read_file(&file, KnownHostFileKind::OpenSSH);
        }
        kh.check_port(&t.host, t.port, &key)
    };
    let mut trusted = None;
    let known = matches!(status, CheckResult::Match);
    let unknown = matches!(status, CheckResult::NotFound | CheckResult::Failure);
    if !(known || (unknown && fingerprint == server.known_host_key)) {
        if trust == Some(fingerprint.as_str()) {
            trusted = Some(fingerprint.clone());
        } else {
            let changed = matches!(status, CheckResult::Mismatch) || (!server.known_host_key.is_empty() && server.known_host_key != fingerprint);
            return Err(ConnectError::HostKey(HostKey { fingerprint, kind: key_type(ktype).into(), host: t.host.clone(), port: t.port, changed }));
        }
    }

    // the login
    let user = t.username.clone();
    let mut tried = false;
    agent_socket();
    if let Ok(mut agent) = sess.agent() {
        if agent.connect().is_ok() && agent.list_identities().is_ok() {
            for id in agent.identities().unwrap_or_default() {
                tried = true;
                if agent.userauth(&user, &id).is_ok() && sess.authenticated() {
                    break;
                }
            }
            let _ = agent.disconnect();
        }
    }
    if !sess.authenticated() {
        let files: Vec<PathBuf> = if !t.identity_file.is_empty() {
            vec![PathBuf::from(&t.identity_file)]
        } else {
            ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|k| ssh_dir().join(k)).collect()
        };
        for f in files.iter().filter(|f| f.nx_exists()) {
            tried = true;
            if sess.userauth_pubkey_file(&user, None, f, None).is_ok() && sess.authenticated() {
                break;
            }
            if !server.password.is_empty() && sess.userauth_pubkey_file(&user, None, f, Some(&server.password)).is_ok() && sess.authenticated() {
                break;
            }
        }
    }
    if !sess.authenticated() && !server.password.is_empty() {
        tried = true;
        let methods = sess.auth_methods(&user).unwrap_or("password,keyboard-interactive").to_string();
        if methods.contains("password") {
            let _ = sess.userauth_password(&user, &server.password);
        }
        if !sess.authenticated() && methods.contains("keyboard-interactive") {
            let _ = sess.userauth_keyboard_interactive(&user, &mut Answer(server.password.clone()));
        }
    }
    if !sess.authenticated() {
        if let Some(mut c) = proxy_child {
            let _ = c.kill();
        }
        if !tried {
            return Err(fail("No way to log in: save a password, set a key file, or load a key into ssh-agent.".into()));
        }
        return Err(fail(format!("Login failed for {}@{}: wrong password or key not accepted.{}", user, t.host, if t.alias != t.host { format!(" ({})", t.alias) } else { String::new() })));
    }
    sess.set_keepalive(true, 15);
    sess.set_blocking(false);
    let alive = Arc::new(AtomicBool::new(true));
    let conn = Conn { sess, open: Mutex::new(()), alive, proxy: Mutex::new(proxy_child) };
    Ok((conn, trusted))
}

impl Conn {
    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    /// Keeps the connection open through NAT and firewalls (called every few seconds).
    pub fn keepalive(&self) {
        if let Err(e) = self.sess.keepalive_send() {
            if transport_dead(&e) {
                self.alive.store(false, Ordering::SeqCst);
            }
        }
    }

    fn retry<T>(&self, deadline: Instant, mut f: impl FnMut() -> Result<T, ssh2::Error>) -> Result<T, String> {
        let mut wait = 1;
        loop {
            match f() {
                Ok(v) => return Ok(v),
                Err(e) if again(&e) => {
                    if Instant::now() > deadline {
                        return Err("Timed out.".into());
                    }
                    std::thread::sleep(Duration::from_millis(wait));
                    wait = (wait * 2).min(20);
                }
                Err(e) => {
                    if transport_dead(&e) {
                        self.alive.store(false, Ordering::SeqCst);
                    }
                    return Err(format!("SSH: {e}"));
                }
            }
        }
    }

    /// Runs a command, feeds it `stdin` and waits for its end (at most `timeout`).
    pub fn exec(&self, command: &str, stdin: Option<&str>, timeout: Duration) -> Result<Output, String> {
        if !self.alive() {
            return Err("The SSH connection was closed. Connect again.".into());
        }
        let deadline = Instant::now() + timeout;
        let mut ch = {
            let _g = self.open.lock();
            let mut ch = self.retry(deadline, || self.sess.channel_session())?;
            self.retry(deadline, || ch.exec(command))?;
            ch
        };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut buf = vec![0u8; 32 * 1024];
        let mut pending: &[u8] = stdin.map(str::as_bytes).unwrap_or(&[]);
        let mut eof_sent = false;
        let mut idle = 1u64;
        let limit = 4 * 1024 * 1024;
        loop {
            let mut progressed = false;
            if !pending.is_empty() {
                match ch.write(pending) {
                    Ok(n) => {
                        pending = &pending[n..];
                        progressed = n > 0;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => pending = &[],
                }
            }
            if pending.is_empty() && !eof_sent {
                match ch.send_eof() {
                    Ok(()) => eof_sent = true,
                    Err(e) if again(&e) => {}
                    Err(_) => eof_sent = true,
                }
            }
            for stream in 0..2 {
                loop {
                    let r = if stream == 0 { ch.read(&mut buf) } else { ch.stderr().read(&mut buf) };
                    match r {
                        Ok(0) => break,
                        Ok(n) => {
                            let sink = if stream == 0 { &mut out } else { &mut err };
                            sink.extend_from_slice(&buf[..n]);
                            if sink.len() > limit {
                                let cut = sink.len() - limit;
                                sink.drain(..cut);
                            }
                            progressed = true;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) => {
                            self.alive.store(false, Ordering::SeqCst);
                            return Err(format!("SSH: {e}"));
                        }
                    }
                }
            }
            if ch.eof() {
                break;
            }
            if Instant::now() > deadline {
                let _ = ch.close();
                return Err(format!("Timed out after {} s.", timeout.as_secs()));
            }
            if progressed {
                idle = 1;
            } else {
                std::thread::sleep(Duration::from_millis(idle));
                idle = (idle * 2).min(25);
            }
        }
        // what came between the last read and the end
        loop {
            match ch.read(&mut buf) {
                Ok(n) if n > 0 => out.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        loop {
            match ch.stderr().read(&mut buf) {
                Ok(n) if n > 0 => err.extend_from_slice(&buf[..n]),
                _ => break,
            }
        }
        let close_by = Instant::now() + Duration::from_secs(10);
        let _ = self.retry(close_by, || ch.close());
        let _ = self.retry(close_by, || ch.wait_close());
        let code = ch.exit_status().unwrap_or(1);
        let code = if code == 0 && ch.exit_signal().ok().and_then(|s| s.exit_signal).is_some() { 128 } else { code };
        Ok(Output { code, stdout: String::from_utf8_lossy(&out).into_owned(), stderr: String::from_utf8_lossy(&err).into_owned() })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn config() {
        let dir = std::env::temp_dir().join(format!("nx-sshcfg-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("config");
        crate::os::fs::write(&f, "Host web prod\n  HostName 10.0.0.5\n  User deploy\n  Port 2222\n  ProxyCommand cloudflared access ssh --hostname %h\nHost *\n  User nobody\nHost web\n  User other\n").unwrap();
        let hosts = super::read_config(&f);
        assert_eq!(hosts.len(), 3);
        assert_eq!(hosts[0].alias, "web");
        assert_eq!(hosts[0].host_name, "10.0.0.5");
        assert_eq!(hosts[0].user, "deploy");
        assert_eq!(hosts[1].port, "2222");
        assert!(hosts[0].proxy_command.starts_with("cloudflared"));
        let _ = crate::os::fs::remove_dir_all(dir);
    }
}
