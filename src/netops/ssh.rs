//! An SSH connection to a saved server (ssh2), as legacy/server/files.js `connectSsh`: the ~/.ssh/config alias
//! (HostName, User, Port, IdentityFile, ProxyCommand, ProxyJump), ssh-agent, the default keys, the saved password
//! (also as keyboard-interactive), and the host key checked against ~/.ssh/known_hosts or the server's saved
//! `knownHostKey`. After the login the session runs non-blocking, so several commands (and tunnels) share it.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::{err, Fail, Out, R};
use base64::Engine;
use ssh2::{CheckResult, ErrorCode, HashType, KnownHostFileKind, Session};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::PathBuf;
use crate::os::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
const DEFAULT_KEYS: &[&str] = &["id_ed25519", "id_ecdsa", "id_rsa"];

/// A saved server (the "servers" collection), what a connection needs of it.
#[derive(Debug, Clone, Default)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: Option<u16>,
    pub username: String,
    pub identity_file: String,
    pub known_host_key: String,
    pub password: String,
    pub color: String,
}

impl Server {
    pub fn from_json(v: &serde_json::Value) -> Server {
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
        Server {
            id: s("id"),
            name: s("name"),
            host: s("host"),
            port: v.get("port").and_then(|p| p.as_u64().or_else(|| p.as_str().and_then(|t| t.parse().ok()))).map(|p| p as u16).filter(|p| *p > 0),
            username: s("username"),
            identity_file: s("identityFile"),
            known_host_key: s("knownHostKey"),
            password: String::new(),
            color: s("color"),
        }
    }
}

/// A host key to confirm: legacy HostKeyError.
#[derive(Debug, Clone)]
pub struct HostKey {
    pub fingerprint: String,
    pub key_type: String,
    pub host: String,
    pub port: u16,
    pub changed: bool,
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

fn home() -> PathBuf {
    crate::store::home()
}

/// The Host blocks of ~/.ssh/config (legacy ssh.js readSshConfigHosts): exact aliases, the first value wins.
fn ssh_config_alias(name: &str) -> Option<Alias> {
    let text = crate::os::fs::read_to_string(home().join(".ssh/config")).ok()?;
    let mut found: Option<Alias> = None;
    let mut current = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.find(|c: char| c == '=' || c.is_whitespace()) {
            Some(i) => (&line[..i], line[i + 1..].trim_start_matches(|c: char| c == '=' || c.is_whitespace()).trim()),
            None => continue,
        };
        let value = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(value);
        match key.to_lowercase().as_str() {
            "host" => {
                current = value.split_whitespace().filter(|a| !a.contains(['*', '?', '!'])).any(|a| a == name);
                if current && found.is_none() {
                    found = Some(Alias::default());
                }
            }
            "match" => current = false,
            k if current => {
                let a = found.as_mut().unwrap();
                let slot = match k {
                    "hostname" => &mut a.host_name,
                    "user" => &mut a.user,
                    "port" => &mut a.port,
                    "identityfile" => &mut a.identity_file,
                    "proxycommand" => &mut a.proxy_command,
                    "proxyjump" => &mut a.proxy_jump,
                    _ => continue,
                };
                if slot.is_empty() {
                    *slot = value.to_string();
                }
            }
            _ => {}
        }
    }
    found
}

fn is_set(v: &str) -> bool {
    !v.is_empty() && !v.trim().eq_ignore_ascii_case("none")
}

struct Target {
    alias: String,
    host: String,
    port: u16,
    username: String,
    identity_file: String,
    proxy: Option<(String, Vec<String>, bool, String)>, // program, args, through a shell, label
}

fn target_of(server: &Server) -> Target {
    let alias = ssh_config_alias(&server.host);
    let expand = |p: &str| if p == "~" || p.starts_with("~/") { home().join(p.trim_start_matches('~').trim_start_matches('/')).to_string_lossy().into_owned() } else { p.to_string() };
    let a = alias.clone().unwrap_or_default();
    let mut t = Target {
        alias: server.host.clone(),
        host: if a.host_name.is_empty() { server.host.clone() } else { a.host_name.clone() },
        port: server.port.or_else(|| a.port.parse().ok()).unwrap_or(22),
        username: if !server.username.is_empty() { server.username.clone() } else if !a.user.is_empty() { a.user.clone() } else { crate::sudo::user() },
        identity_file: if !server.identity_file.is_empty() { server.identity_file.clone() } else { expand(&a.identity_file) },
        proxy: None,
    };
    if is_set(&a.proxy_command) {
        let cmd = a.proxy_command.trim();
        let mut out = String::new();
        let mut chars = cmd.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '%' {
                match chars.peek().copied() {
                    Some('%') => out.push('%'),
                    Some('h') => out.push_str(&t.host),
                    Some('p') => out.push_str(&t.port.to_string()),
                    Some('r') => out.push_str(&t.username),
                    Some('n') => out.push_str(&t.alias),
                    _ => {
                        out.push('%');
                        continue;
                    }
                }
                chars.next();
            } else {
                out.push(c);
            }
        }
        t.proxy = Some(("sh".into(), vec!["-c".into(), out.clone()], true, out));
    } else if is_set(&a.proxy_jump) {
        let mut hops: Vec<String> = a.proxy_jump.split(',').map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
        if let Some(last) = hops.pop() {
            let mut args = vec!["-o".to_string(), "BatchMode=yes".into()];
            if !hops.is_empty() {
                args.push("-J".into());
                args.push(hops.join(","));
            }
            args.push("-W".into());
            args.push(format!("[{}]:{}", t.host, t.port));
            args.push(last);
            t.proxy = Some(("ssh".into(), args, false, format!("ssh -W through {}", a.proxy_jump.trim())));
        }
    }
    t
}

/// The carrier of a proxied connection: a socket pair, the other end pumped to the proxy command's stdin / stdout.
fn open_proxy(program: &str, args: &[String]) -> std::io::Result<(crate::os::posix::net::UnixStream, Child, std::sync::Arc<parking_lot::Mutex<String>>)> {
    let mut child = Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn()?;
    let (ours, theirs) = crate::os::posix::net::UnixStream::pair()?;
    let mut to_child = child.stdin.take().unwrap();
    let mut from_child = child.stdout.take().unwrap();
    let mut errs = child.stderr.take().unwrap();
    let stderr = std::sync::Arc::new(parking_lot::Mutex::new(String::new()));
    let mut a = theirs.try_clone()?;
    let mut b = theirs;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut from_child, &mut a);
        let _ = a.shutdown(std::net::Shutdown::Both);
    });
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut b, &mut to_child);
    });
    let keep = stderr.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 2048];
        while let Ok(n) = errs.read(&mut buf) {
            if n == 0 {
                break;
            }
            let mut s = keep.lock();
            s.push_str(&String::from_utf8_lossy(&buf[..n]));
            if s.len() > 2000 {
                let mut cut = s.len() - 2000;
                while !s.is_char_boundary(cut) {
                    cut += 1;
                }
                *s = s[cut..].to_string();
            }
        }
    });
    Ok((ours, child, stderr))
}

struct Prompter(String);

impl ssh2::KeyboardInteractivePrompt for Prompter {
    fn prompt<'a>(&mut self, _u: &str, _i: &str, prompts: &[ssh2::Prompt<'a>]) -> Vec<String> {
        prompts.iter().map(|_| self.0.clone()).collect()
    }
}

pub struct Conn {
    sess: Session,
    proxy: Option<Child>,
    alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.alive.store(false, std::sync::atomic::Ordering::Relaxed);
        self.sess.set_blocking(true);
        self.sess.set_timeout(2000);
        let _ = self.sess.disconnect(None, "bye", None);
        if let Some(mut c) = self.proxy.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// libssh2's "would block"
fn again(e: &ssh2::Error) -> bool {
    e.code() == ErrorCode::Session(-37)
}

fn retry<T>(deadline: Instant, mut f: impl FnMut() -> Result<T, ssh2::Error>) -> R<T> {
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if again(&e) => {
                if Instant::now() > deadline {
                    return Err(err("The server did not answer in time."));
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            Err(e) => return Err(err(format!("SSH: {}", e.message()))),
        }
    }
}

fn fingerprint(sess: &Session) -> (String, String, Vec<u8>) {
    let fp = sess.host_key_hash(HashType::Sha256).map(|h| base64::engine::general_purpose::STANDARD_NO_PAD.encode(h)).unwrap_or_default();
    let (blob, ty) = sess.host_key().map(|(b, _)| {
        let n = if b.len() >= 4 { u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize } else { 0 };
        (b.to_vec(), b.get(4..4 + n).map(|t| String::from_utf8_lossy(t).into_owned()).unwrap_or_else(|| "unknown".into()))
    }).unwrap_or_default();
    (format!("SHA256:{fp}"), ty, blob)
}

/// Opens and logs in. `trust`: a fingerprint the user confirmed. Returns the connection and the fingerprint to
/// remember (when one was trusted just now).
pub fn connect(server: &Server, trust: Option<&str>) -> R<(Conn, Option<String>)> {
    let t = target_of(server);
    let (mut sess, proxy, proxy_err) = (Session::new().map_err(|e| err(e.message().to_string()))?, None::<Child>, None::<std::sync::Arc<parking_lot::Mutex<String>>>);
    let mut proxy = proxy;
    let mut proxy_err = proxy_err;
    let why = |pe: &Option<std::sync::Arc<parking_lot::Mutex<String>>>| match (&t.proxy, pe) {
        (Some((_, _, _, label)), Some(e)) => {
            let text = e.lock().clone();
            let s = text.trim().lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>();
            let tail = s[s.len().saturating_sub(3)..].join(" ");
            if tail.is_empty() { format!(" [through {label}]") } else { format!(" [{label}: {tail}]") }
        }
        _ => String::new(),
    };
    if let Some((program, args, _, _)) = &t.proxy {
        let (sock, child, stderr) = open_proxy(program, args).map_err(|e| err(format!("Cannot start the proxy command: {e}")))?;
        sess.set_tcp_stream(sock);
        proxy = Some(child);
        proxy_err = Some(stderr);
    } else {
        let addrs: Vec<_> = (t.host.as_str(), t.port).to_socket_addrs().map_err(|e| err(format!("Cannot connect to {}:{}: {e}", t.host, t.port)))?.collect();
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
        let stream = stream.ok_or_else(|| err(format!("Cannot connect to {}:{}: {}", t.host, t.port, last.map(|e| e.to_string()).unwrap_or_else(|| "no address".into()))))?;
        let _ = stream.set_nodelay(true);
        sess.set_tcp_stream(stream);
    }
    sess.set_timeout(if t.proxy.is_some() { 120_000 } else { 20_000 });
    if let Err(e) = sess.handshake() {
        return Err(err(format!("Cannot connect to {}:{}: {}{}", t.host, t.port, e.message(), why(&proxy_err))));
    }
    // the host key
    let (fp, key_type, blob) = fingerprint(&sess);
    let status = sess.known_hosts().ok().and_then(|mut kh| {
        kh.read_file(&home().join(".ssh/known_hosts"), KnownHostFileKind::OpenSSH).ok()?;
        Some(kh.check_port(&t.host, t.port, &blob))
    });
    let known = matches!(status, Some(CheckResult::Match));
    let mismatch = matches!(status, Some(CheckResult::Mismatch));
    let mut trusted = None;
    if !(known || (!mismatch && fp == server.known_host_key)) {
        if trust == Some(fp.as_str()) {
            trusted = Some(fp.clone());
        } else {
            let changed = mismatch || (!server.known_host_key.is_empty() && server.known_host_key != fp);
            return Err(Fail::HostKey(HostKey { fingerprint: fp, key_type, host: t.host.clone(), port: t.port, changed }));
        }
    }
    // the login: agent, key files, password
    let user = t.username.clone();
    let password = server.password.clone();
    if std::env::var_os("SSH_AUTH_SOCK").is_some() {
        let _ = sess.userauth_agent(&user);
    }
    let files: Vec<PathBuf> = if !t.identity_file.is_empty() { vec![PathBuf::from(&t.identity_file)] } else { DEFAULT_KEYS.iter().map(|k| home().join(".ssh").join(k)).collect() };
    for f in files {
        if sess.authenticated() {
            break;
        }
        if !f.nx_is_file() {
            continue;
        }
        if sess.userauth_pubkey_file(&user, None, &f, None).is_err() && !password.is_empty() {
            let _ = sess.userauth_pubkey_file(&user, None, &f, Some(&password));
        }
    }
    if !sess.authenticated() && !password.is_empty() {
        if sess.userauth_password(&user, &password).is_err() && !sess.authenticated() {
            let _ = sess.userauth_keyboard_interactive(&user, &mut Prompter(password.clone()));
        }
    }
    if !sess.authenticated() {
        let tried_any = std::env::var_os("SSH_AUTH_SOCK").is_some() || !password.is_empty() || DEFAULT_KEYS.iter().any(|k| home().join(".ssh").join(k).nx_is_file()) || !t.identity_file.is_empty();
        if !tried_any {
            return Err(err("No way to log in: save a password, set a key file, or load a key into ssh-agent."));
        }
        return Err(err(format!("Login failed for {}@{}: wrong password or key not accepted.", user, t.host)));
    }
    sess.set_keepalive(true, 15);
    sess.set_timeout(0);
    sess.set_blocking(false);
    // keepalives every 15 s, as the Electron app's ssh2 does, so idle connections survive NAT and firewalls
    let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (a, s2) = (alive.clone(), sess.clone());
    std::thread::spawn(move || {
        while a.load(std::sync::atomic::Ordering::Relaxed) {
            for _ in 0..15 {
                std::thread::sleep(Duration::from_secs(1));
                if !a.load(std::sync::atomic::Ordering::Relaxed) {
                    return;
                }
            }
            let _ = s2.keepalive_send();
        }
    });
    Ok((Conn { sess, proxy, alive }, trusted))
}

impl Conn {
    /// Runs a command; `input` is fed to its stdin, then closed.
    pub fn exec(&self, command: &str, input: Option<&[u8]>, timeout: Duration) -> R<Out> {
        let mut reader: &[u8] = input.unwrap_or(&[]);
        self.exec_stream(command, &mut reader, timeout)
    }

    /// Runs a command with stdin streamed from `input` (an upload).
    pub fn exec_stream(&self, command: &str, input: &mut dyn Read, timeout: Duration) -> R<Out> {
        let deadline = Instant::now() + timeout;
        let mut ch = retry(deadline, || self.sess.channel_session())?;
        retry(deadline, || ch.exec(command))?;
        let mut pending: Vec<u8> = Vec::new();
        let (mut input_done, mut eof_sent) = (false, false);
        let (mut out, mut errs) = (Vec::new(), Vec::new());
        let mut buf = vec![0u8; 65536];
        let mut idle = 0u64;
        loop {
            let mut progressed = false;
            if !eof_sent {
                if pending.is_empty() && !input_done {
                    match input.read(&mut buf) {
                        Ok(0) | Err(_) => input_done = true,
                        Ok(n) => pending.extend_from_slice(&buf[..n]),
                    }
                }
                if !pending.is_empty() {
                    match ch.write(&pending) {
                        Ok(n) => {
                            pending.drain(..n);
                            progressed = true;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                        Err(_) => {
                            pending.clear();
                            input_done = true;
                        }
                    }
                }
                if pending.is_empty() && input_done {
                    match ch.send_eof() {
                        Ok(()) => eof_sent = true,
                        Err(e) if again(&e) => {}
                        Err(_) => eof_sent = true,
                    }
                }
            }
            for (stream, sink) in [(0, &mut out), (1, &mut errs)] {
                let r = if stream == 0 { ch.read(&mut buf) } else { ch.stderr().read(&mut buf) };
                match r {
                    Ok(n) if n > 0 => {
                        sink.extend_from_slice(&buf[..n]);
                        if sink.len() > OUTPUT_LIMIT * 2 {
                            let cut = sink.len() - OUTPUT_LIMIT;
                            sink.drain(..cut);
                        }
                        progressed = true;
                    }
                    _ => {}
                }
            }
            if ch.eof() && !progressed {
                break;
            }
            if progressed {
                idle = 0;
            } else {
                if Instant::now() > deadline {
                    let _ = ch.close();
                    return Err(err(format!("Timed out after {} s.", timeout.as_secs())));
                }
                idle += 1;
                std::thread::sleep(Duration::from_millis(idle.min(20)));
            }
        }
        let _ = retry(Instant::now() + Duration::from_secs(10), || ch.wait_close());
        let code = ch.exit_status().unwrap_or(1);
        let text = |b: Vec<u8>| {
            let s = String::from_utf8_lossy(&b).into_owned();
            if s.len() > OUTPUT_LIMIT { s[s.len() - OUTPUT_LIMIT..].to_string() } else { s }
        };
        Ok(Out { code, stdout: text(out), stderr: text(errs) })
    }

    /// One request and its whole answer over a TCP connection to `port` on the server's loopback (the Nginx Proxy
    /// Manager API); the answer ends when the server closes.
    pub fn tunnel_exchange(&self, port: u16, request: &[u8], timeout: Duration) -> R<Vec<u8>> {
        self.tunnel_exchange_to("127.0.0.1", port, request, timeout)
    }

    /// The same to an address the server reaches (a container's IP when its port is not published).
    pub fn tunnel_exchange_to(&self, host: &str, port: u16, request: &[u8], timeout: Duration) -> R<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        let mut ch = retry(deadline, || self.sess.channel_direct_tcpip(host, port, None)).map_err(|e| err(format!("SSH tunnel to {host}:{port}: {e}")))?;
        let mut sent = 0;
        while sent < request.len() {
            match ch.write(&request[sent..]) {
                Ok(n) => sent += n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if Instant::now() > deadline {
                        return Err(err("Nginx Proxy Manager did not answer in time."));
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(err(format!("Nginx Proxy Manager: {e}"))),
            }
        }
        let mut out = Vec::new();
        let mut buf = vec![0u8; 65536];
        loop {
            match ch.read(&mut buf) {
                Ok(0) => {
                    if ch.eof() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(3));
                }
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if ch.eof() {
                        break;
                    }
                    if Instant::now() > deadline {
                        return Err(err("Nginx Proxy Manager did not answer in time."));
                    }
                    std::thread::sleep(Duration::from_millis(3));
                }
                Err(_) => break,
            }
        }
        let _ = ch.close();
        Ok(out)
    }
}
