//! SSH for the Publish menu, self-contained (ssh2): the saved servers of the SSH menu with their password, key file,
//! ~/.ssh/config alias (HostName, Port, User, IdentityFile, ProxyCommand, ProxyJump) and ssh-agent; the host key
//! checked against ~/.ssh/known_hosts or the key the user trusted (the server's `knownHostKey`, as legacy
//! server/files.js connectSsh); commands with live output, stdin, timeout and cancel; SFTP listing for the folder
//! picker.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::remote::xfer;
use base64::Engine;
use serde_json::Value;
use ssh2::{CheckResult, HashType, KnownHostFileKind, Session};
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use crate::os::posix::net::UnixStream;
use std::path::PathBuf;
use crate::os::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default)]
pub struct Target {
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub identity_file: String,
    proxy_command: String,
    proxy_jump: String,
}

#[derive(Clone, Debug)]
pub struct HostKey {
    pub fingerprint: String,
    pub key_type: String,
    pub host: String,
    pub port: u16,
    pub changed: bool,
}

#[derive(Debug)]
pub enum ConnectError {
    HostKey(HostKey),
    Other(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ConnectError::HostKey(k) => write!(f, "The host key of {}:{} is not trusted yet ({}).", k.host, k.port, k.fingerprint),
            ConnectError::Other(s) => f.write_str(s),
        }
    }
}

fn home() -> PathBuf {
    crate::store::home()
}

fn expand_home(p: &str) -> String {
    if p == "~" || p.starts_with("~/") {
        format!("{}{}", home().display(), &p[1..])
    } else {
        p.to_string()
    }
}

/// The settings of an exact `Host` alias of ~/.ssh/config (first value of each key wins, as in ssh).
fn ssh_config(alias: &str) -> Vec<(String, String)> {
    let Ok(text) = crate::os::fs::read_to_string(home().join(".ssh/config")) else { return Vec::new() };
    let mut out: Vec<(String, String)> = Vec::new();
    let mut inside = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = match line.split_once(|c: char| c.is_whitespace() || c == '=') {
            Some((k, v)) => (k.to_lowercase(), v.trim().trim_start_matches('=').trim().to_string()),
            None => continue,
        };
        if key == "host" {
            inside = value.split_whitespace().any(|h| h == alias);
            continue;
        }
        if key == "match" {
            inside = false;
            continue;
        }
        if inside && !out.iter().any(|(k, _)| *k == key) {
            out.push((key, value.trim_matches('"').to_string()));
        }
    }
    out
}

pub fn target(server: &Value) -> Target {
    let host = server["host"].as_str().unwrap_or("").trim().to_string();
    let cfg = ssh_config(&host);
    let get = |k: &str| cfg.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone()).unwrap_or_default();
    let port = server["port"].as_u64().or_else(|| server["port"].as_str().and_then(|s| s.parse().ok())).filter(|p| *p > 0).or_else(|| get("port").parse().ok()).unwrap_or(22) as u16;
    let user = server["username"].as_str().filter(|s| !s.is_empty()).map(String::from).or_else(|| Some(get("user")).filter(|s| !s.is_empty())).unwrap_or_else(|| std::env::var("USER").unwrap_or_else(|_| "root".into()));
    let identity = server["identityFile"].as_str().filter(|s| !s.is_empty()).map(expand_home).unwrap_or_else(|| expand_home(&get("identityfile")));
    let hostname = get("hostname");
    let is_set = |v: &str| !v.is_empty() && !v.eq_ignore_ascii_case("none");
    let pc = get("proxycommand");
    let pj = get("proxyjump");
    Target {
        alias: host.clone(),
        host: if hostname.is_empty() { host } else { hostname },
        port,
        username: user,
        identity_file: identity,
        proxy_command: if is_set(&pc) { pc } else { String::new() },
        proxy_jump: if is_set(&pj) { pj } else { String::new() },
    }
}

/// A connected, logged-in session (and the proxy command that carries it, if any).
pub struct Conn {
    pub sess: Session,
    proxy: Option<Child>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.sess.disconnect(None, "bye", None);
        if let Some(c) = self.proxy.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn open_proxy(t: &Target) -> Result<(UnixStream, Child), String> {
    let mut cmd = if !t.proxy_command.is_empty() {
        let command = t.proxy_command.replace("%%", "\u{0}").replace("%h", &t.host).replace("%p", &t.port.to_string()).replace("%r", &t.username).replace("%n", &t.alias).replace('\u{0}', "%");
        let mut c = Command::new("sh");
        c.args(["-c", &command]);
        c
    } else {
        let ssh = crate::agents::which("ssh").ok_or_else(|| format!("{} uses ProxyJump, which needs the ssh program (OpenSSH client).", t.alias))?;
        let mut hops: Vec<String> = t.proxy_jump.split(',').map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
        let last = hops.pop().unwrap_or_default();
        let mut c = Command::new(ssh);
        c.args(["-o", "BatchMode=yes"]);
        if !hops.is_empty() {
            c.args(["-J", &hops.join(",")]);
        }
        c.args(["-W", &format!("[{}]:{}", t.host, t.port), &last]);
        c
    };
    let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("Cannot start the proxy for {}: {e}", t.alias))?;
    let (ours, theirs) = UnixStream::pair().map_err(|e| e.to_string())?;
    let mut out = child.stdout.take().unwrap();
    let mut input = child.stdin.take().unwrap();
    let mut a = theirs.try_clone().map_err(|e| e.to_string())?;
    let mut b = theirs;
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut out, &mut a);
        let _ = a.shutdown(std::net::Shutdown::Both);
    });
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut b, &mut input);
    });
    Ok((ours, child))
}

pub fn fingerprint(sess: &Session) -> String {
    let hash = sess.host_key_hash(HashType::Sha256).unwrap_or(&[]);
    format!("SHA256:{}", base64::engine::general_purpose::STANDARD_NO_PAD.encode(hash))
}

fn key_type(blob: &[u8]) -> String {
    if blob.len() < 4 {
        return "unknown".into();
    }
    let n = u32::from_be_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    blob.get(4..4 + n).map(|s| String::from_utf8_lossy(s).into_owned()).unwrap_or_else(|| "unknown".into())
}

struct Answer(String);
impl ssh2::KeyboardInteractivePrompt for Answer {
    fn prompt<'a>(&mut self, _u: &str, _i: &str, prompts: &[ssh2::Prompt<'a>]) -> Vec<String> {
        prompts.iter().map(|_| self.0.clone()).collect()
    }
}

/// Connects and logs in. `trust`: a fingerprint the user just confirmed. Ok gives the session and, when the user's
/// confirmation was used, the fingerprint to remember as the server's `knownHostKey`.
pub fn connect(server: &Value, password: &str, trust: Option<&str>) -> Result<(Conn, Option<String>), ConnectError> {
    let t = target(server);
    let other = |s: String| ConnectError::Other(s);
    let mut sess = Session::new().map_err(|e| other(e.to_string()))?;
    let proxied = !t.proxy_command.is_empty() || !t.proxy_jump.is_empty();
    let mut proxy = None;
    if proxied {
        let (sock, child) = open_proxy(&t).map_err(other)?;
        sess.set_tcp_stream(sock);
        proxy = Some(child);
    } else {
        let addr = (t.host.as_str(), t.port).to_socket_addrs().map_err(|e| other(format!("Cannot connect to {}:{}: {e}", t.host, t.port)))?.next().ok_or_else(|| other(format!("Cannot resolve {}", t.host)))?;
        let tcp = crate::os::net::connect_timeout(&addr, Duration::from_secs(20)).map_err(|e| other(format!("Cannot connect to {}:{}: {e}", t.host, t.port)))?;
        xfer::dead_link_timeout(&tcp, 90);
        sess.set_tcp_stream(tcp);
    }
    // a proxy such as cloudflared may first open the browser for a login
    sess.set_timeout(if proxied { 120_000 } else { 20_000 });
    sess.handshake().map_err(|e| other(format!("Cannot connect to {}:{}: {e}{}", t.host, t.port, if proxied { " [through the proxy]" } else { "" })))?;
    sess.set_keepalive(true, 15);
    // the host key
    let (blob, _) = sess.host_key().ok_or_else(|| other("The server sent no host key.".into()))?;
    let blob = blob.to_vec();
    let fp = fingerprint(&sess);
    let mut status = CheckResult::NotFound;
    if let Ok(mut kh) = sess.known_hosts() {
        let file = home().join(".ssh/known_hosts");
        if kh.read_file(&file, KnownHostFileKind::OpenSSH).is_ok() {
            status = kh.check_port(&t.host, t.port, &blob);
        }
    }
    let known = server["knownHostKey"].as_str().unwrap_or("");
    let mut trusted = None;
    let ok = matches!(status, CheckResult::Match) || (!matches!(status, CheckResult::Mismatch) && fp == known);
    if !ok {
        if trust == Some(fp.as_str()) {
            trusted = Some(fp.clone());
        } else {
            let changed = matches!(status, CheckResult::Mismatch) || (!known.is_empty() && known != fp);
            return Err(ConnectError::HostKey(HostKey { fingerprint: fp, key_type: key_type(&blob), host: t.host.clone(), port: t.port, changed }));
        }
    }
    // the login: ssh-agent, key files (the password may be their passphrase), password, keyboard-interactive
    let user = t.username.clone();
    let mut tried = false;
    if std::env::var_os("SSH_AUTH_SOCK").is_some() {
        tried = true;
        let _ = sess.userauth_agent(&user);
    }
    let files: Vec<PathBuf> = if !t.identity_file.is_empty() {
        vec![PathBuf::from(&t.identity_file)]
    } else {
        ["id_ed25519", "id_ecdsa", "id_rsa"].iter().map(|k| home().join(".ssh").join(k)).collect()
    };
    for f in files {
        if sess.authenticated() {
            break;
        }
        if f.nx_exists() {
            tried = true;
            let pass = (!password.is_empty()).then_some(password);
            if sess.userauth_pubkey_file(&user, None, &f, pass).is_err() && pass.is_some() {
                let _ = sess.userauth_pubkey_file(&user, None, &f, None);
            }
        }
    }
    if !sess.authenticated() && !password.is_empty() {
        tried = true;
        if sess.userauth_password(&user, password).is_err() && !sess.authenticated() {
            let _ = sess.userauth_keyboard_interactive(&user, &mut Answer(password.to_string()));
        }
    }
    if !tried {
        return Err(other("No way to log in: save a password, set a key file, or load a key into ssh-agent.".into()));
    }
    if !sess.authenticated() {
        return Err(other(format!("Login failed for {user}@{}: wrong password or key not accepted.", t.host)));
    }
    sess.set_timeout(0);
    Ok((Conn { sess, proxy }, trusted))
}

/// Bytes to text without splitting a character between two reads.
#[derive(Default)]
pub struct Utf8Buf(Vec<u8>);

impl Utf8Buf {
    pub fn push(&mut self, bytes: &[u8]) -> String {
        self.0.extend_from_slice(bytes);
        match std::str::from_utf8(&self.0) {
            Ok(s) => {
                let s = s.to_string();
                self.0.clear();
                s
            }
            Err(e) => {
                let good = e.valid_up_to();
                let keep = if e.error_len().is_none() { self.0.len() - good } else { 0 };
                let text = String::from_utf8_lossy(&self.0[..self.0.len() - keep]).into_owned();
                self.0.drain(..self.0.len() - keep);
                text
            }
        }
    }
}

/// Runs a command on the server. Its output goes to `out(text, is_stderr)` as it comes; `stdin` is streamed in.
/// Returns the exit code.
pub fn exec(conn: &Conn, command: &str, mut stdin: Option<&mut dyn Read>, out: &mut dyn FnMut(&str, bool), cancel: &AtomicBool, timeout: Duration) -> Result<i32, String> {
    let sess = &conn.sess;
    sess.set_blocking(true);
    let mut ch = sess.channel_session().map_err(|e| format!("SSH: {e}"))?;
    ch.exec(command).map_err(|e| format!("SSH: {e}"))?;
    sess.set_blocking(false);
    let started = Instant::now();
    let mut buf = vec![0u8; 32 * 1024];
    let mut pending: Vec<u8> = Vec::new();
    let mut off = 0;
    let mut input_done = stdin.is_none();
    let mut eof_sent = false;
    let (mut o, mut e) = (Utf8Buf::default(), Utf8Buf::default());
    let mut link = xfer::LinkWatch::default();
    let failure: Option<String> = loop {
        let mut progress = false;
        if cancel.load(Ordering::Relaxed) {
            break Some("Cancelled.".into());
        }
        if let Err(e) = link.check(sess) {
            break Some(format!("SSH: {e}"));
        }
        if started.elapsed() > timeout {
            break Some(format!("Timed out after {} minutes.", (timeout.as_secs() + 30) / 60));
        }
        // stdin
        if !input_done {
            if off >= pending.len() {
                pending.clear();
                off = 0;
                let src = stdin.as_mut().unwrap();
                match src.read(&mut buf) {
                    Ok(0) => input_done = true,
                    Ok(n) => pending.extend_from_slice(&buf[..n]),
                    Err(err) => break Some(err.to_string()),
                }
                progress = true;
            }
            if off < pending.len() {
                match ch.write(&pending[off..]) {
                    Ok(n) => {
                        off += n;
                        progress = n > 0;
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(err) => break Some(format!("SSH: {err}")),
                }
            }
        } else if !eof_sent {
            match ch.send_eof() {
                Ok(_) => eof_sent = true,
                Err(err) if err.code() == ssh2::ErrorCode::Session(-37) => {}
                Err(_) => eof_sent = true,
            }
        }
        // output
        match ch.read(&mut buf) {
            Ok(n) if n > 0 => {
                out(&o.push(&buf[..n]), false);
                progress = true;
            }
            _ => {}
        }
        match ch.stderr().read(&mut buf) {
            Ok(n) if n > 0 => {
                out(&e.push(&buf[..n]), true);
                progress = true;
            }
            _ => {}
        }
        if ch.eof() {
            break None;
        }
        if !progress {
            std::thread::sleep(Duration::from_millis(8));
        }
    };
    if let Some(f) = failure {
        let _ = ch.close();
        sess.set_blocking(true);
        return Err(f);
    }
    sess.set_blocking(true);
    // what is still buffered
    loop {
        match ch.read(&mut buf) {
            Ok(n) if n > 0 => out(&o.push(&buf[..n]), false),
            _ => break,
        }
    }
    let _ = ch.wait_close();
    Ok(ch.exit_status().unwrap_or(1))
}

/// A command whose output is only returned (the tail of it, `max` bytes).
pub fn exec_quiet(conn: &Conn, command: &str, cancel: &AtomicBool, timeout: Duration, max: usize) -> Result<(i32, String), String> {
    let mut text = String::new();
    let code = exec(
        conn,
        command,
        None,
        &mut |s, err| {
            if !err {
                text.push_str(s);
                if text.len() > max * 2 {
                    let cut = text.len() - max;
                    let cut = (cut..text.len()).find(|i| text.is_char_boundary(*i)).unwrap_or(cut);
                    text.drain(..cut);
                }
            }
        },
        cancel,
        timeout,
    )?;
    Ok((code, text))
}

pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub link: bool,
}

/// A folder of the server: (its real path, its parent, the entries).
pub fn sftp_list(conn: &Conn, path: &str) -> Result<(String, Option<String>, Vec<Entry>), String> {
    let sftp = conn.sess.sftp().map_err(|e| format!("SFTP: {e}"))?;
    let real = sftp.realpath(std::path::Path::new(if path.is_empty() { "." } else { path })).map_err(|e| format!("{path}: {e}"))?;
    let stat = sftp.stat(&real).map_err(|e| format!("{}: {e}", real.display()))?;
    if !stat.nx_is_dir() {
        return Err(format!("{} is not a folder.", real.display()));
    }
    let mut entries = Vec::new();
    for (p, st) in sftp.readdir(&real).map_err(|e| format!("{}: {e}", real.display()))? {
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name == "." || name == ".." || name.is_empty() {
            continue;
        }
        let link = st.file_type().is_symlink();
        let dir = if link { sftp.stat(&p).map(|s| s.nx_is_dir()).unwrap_or(false) } else { st.nx_is_dir() };
        entries.push(Entry { name, dir, link });
    }
    let real_s = real.to_string_lossy().into_owned();
    let parent = if real_s == "/" { None } else { Some(real.parent().map(|p| p.to_string_lossy().into_owned()).filter(|p| !p.is_empty()).unwrap_or_else(|| "/".into())) };
    Ok((real_s, parent, entries))
}

pub fn sftp_mkdir(conn: &Conn, path: &str) -> Result<(), String> {
    let sftp = conn.sess.sftp().map_err(|e| format!("SFTP: {e}"))?;
    sftp.mkdir(std::path::Path::new(path), 0o755).map_err(|e| format!("{path}: {e}"))
}

pub fn home_dir(conn: &Conn) -> String {
    conn.sess.sftp().ok().and_then(|s| s.realpath(std::path::Path::new(".")).ok()).map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "/".into())
}

/// The saved password of a server, decrypted ("" when it has none).
pub fn password_of(server: &Value) -> Result<String, String> {
    match server["passwordEnc"].as_str().filter(|s| !s.is_empty()) {
        Some(enc) => crate::secrets::unprotect(enc).map_err(|_| "The saved password cannot be decrypted on this machine: enter it again in the SSH menu.".to_string()),
        None => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn utf8_split() {
        let mut b = Utf8Buf::default();
        let bytes = "aé€".as_bytes();
        let first = b.push(&bytes[..2]);
        let rest = b.push(&bytes[2..]);
        assert_eq!(format!("{first}{rest}"), "aé€");
        assert_eq!(first, "a");
    }

    #[test]
    fn targets() {
        let t = target(&serde_json::json!({"host": "no-such-alias-xyz", "port": 2222, "username": "bob", "identityFile": "~/k"}));
        assert_eq!(t.host, "no-such-alias-xyz");
        assert_eq!(t.port, 2222);
        assert_eq!(t.username, "bob");
        assert!(t.identity_file.ends_with("/k") && !t.identity_file.starts_with('~'));
    }
}
