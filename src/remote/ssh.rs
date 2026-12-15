//! SSH connections without the `ssh` client (libssh2): log in to a saved server as legacy/server/files.js
//! connectSsh did (agent, key files, password, keyboard-interactive; ~/.ssh/config HostName, User, Port, IdentityFile,
//! ProxyCommand and ProxyJump), check its host key against known_hosts, run commands and open SFTP.
//!
//! Everything here blocks: call it from a worker thread and hand the result to the UI with `crate::rt::post`.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::hash;
use super::server::{self, Target};
use serde_json::Value;
use std::io::Read;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use crate::os::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEFAULT_KEYS: &[&str] = &["id_ed25519", "id_ecdsa", "id_rsa"];

/// A host key that the user has to confirm ("Trust this server?").
#[derive(Clone, Debug)]
pub struct HostKey {
    pub fingerprint: String,
    pub key_type: String,
    pub host: String,
    pub port: u16,
    /// known_hosts (or the key saved with the server) has another key for this host
    pub changed: bool,
}

#[derive(Debug)]
pub enum ConnectError {
    /// unknown or changed host key: ask, then connect again with `Login::trust` = its fingerprint
    HostKey(HostKey),
    /// the server refused the login; `trusted` is a host key the user confirmed on the way (worth remembering)
    Auth { message: String, trusted: Option<String> },
    Failed(String),
}

impl std::fmt::Display for ConnectError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConnectError::HostKey(k) => f.write_str(if k.changed { "The server host key has CHANGED." } else { "Unknown host key." }),
            ConnectError::Auth { message, .. } => f.write_str(message),
            ConnectError::Failed(m) => f.write_str(m),
        }
    }
}

/// How to log in.
#[derive(Clone, Default)]
pub struct Login {
    /// the saved (or typed) password; also tried as the passphrase of key files
    pub password: String,
    /// the fingerprint of a host key the user has just confirmed
    pub trust: Option<String>,
    /// only this private key (and its passphrase): nothing else is tried
    pub key_only: Option<(PathBuf, Option<String>)>,
}

impl Login {
    /// The server's saved password (decrypted), and a host key to trust.
    pub fn saved(server: &Value, trust: Option<String>) -> Result<Login, String> {
        let password = if server::has_password(server) { server::reveal_password(server)? } else { String::new() };
        Ok(Login { password, trust, key_only: None })
    }
}

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// A logged-in connection. It closes when dropped (and stops a proxy command).
pub struct Conn {
    pub session: ssh2::Session,
    pub target: Target,
    /// the host key the user trusted for this connection (save it with the server: `remember_host_key`)
    pub trusted: Option<String>,
    proxy: Mutex<Option<Child>>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.session.disconnect(None, "bye", None);
        if let Some(mut c) = self.proxy.lock().ok().and_then(|mut p| p.take()) {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Conn {
    /// Runs a command: its exit code and output. `timeout` limits each wait for the server.
    pub fn exec(&self, command: &str, timeout: Duration) -> Result<Output, String> {
        self.exec_input(command, None, timeout)
    }

    /// Runs a command with `input` on its stdin.
    pub fn exec_input(&self, command: &str, input: Option<&[u8]>, timeout: Duration) -> Result<Output, String> {
        self.session.set_timeout(timeout.as_millis() as u32);
        let r = (|| {
            let mut ch = self.session.channel_session().map_err(err)?;
            ch.exec(command).map_err(err)?;
            if let Some(data) = input {
                use std::io::Write;
                ch.write_all(data).map_err(|e| e.to_string())?;
            }
            ch.send_eof().map_err(err)?;
            let mut out = Vec::new();
            ch.read_to_end(&mut out).map_err(|e| if e.kind() == std::io::ErrorKind::TimedOut { "The server did not answer in time.".to_string() } else { e.to_string() })?;
            let mut errs = Vec::new();
            let _ = ch.stderr().read_to_end(&mut errs);
            let _ = ch.wait_close();
            Ok(Output { code: ch.exit_status().unwrap_or(-1), stdout: String::from_utf8_lossy(&out).into_owned(), stderr: String::from_utf8_lossy(&errs).into_owned() })
        })();
        self.session.set_timeout(0);
        r
    }

    pub fn sftp(&self) -> Result<ssh2::Sftp, String> {
        self.session.sftp().map_err(|e| format!("SFTP: {}", e.message()))
    }
}

fn err(e: ssh2::Error) -> String {
    e.message().to_string()
}

/// Where ssh-agent listens: SSH_AUTH_SOCK, or the usual sockets of a systemd ssh-agent, gcr and gnome-keyring.
pub fn agent_socket() -> Option<PathBuf> {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| format!("/run/user/{}", crate::os::uid()));
    let candidates = [std::env::var("SSH_AUTH_SOCK").unwrap_or_default(), format!("{runtime}/ssh-agent.socket"), format!("{runtime}/gcr/ssh"), format!("{runtime}/keyring/ssh")];
    candidates.into_iter().filter(|p| !p.is_empty()).map(PathBuf::from).find(|p| p.nx_exists())
}

/// The type in a key blob ("ssh-ed25519").
pub fn blob_type(blob: &[u8]) -> String {
    if blob.len() < 4 {
        return "unknown".into();
    }
    let n = u32::from_be_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    blob.get(4..4 + n).map(|t| String::from_utf8_lossy(t).into_owned()).unwrap_or_else(|| "unknown".into())
}

#[derive(Debug, PartialEq, Eq)]
pub enum Known {
    Known,
    Changed,
    Unknown,
}

/// Does a known_hosts host field ("a,b", "[h]:2222" or "|1|salt|hash") name `name` exactly?
pub fn field_names(field: &str, name: &str) -> bool {
    if let Some(rest) = field.strip_prefix("|1|") {
        let mut parts = rest.split('|');
        let (Some(salt), Some(hash_b64)) = (parts.next(), parts.next()) else { return false };
        let Some(salt) = hash::unb64(salt) else { return false };
        return hash::b64(&hash::hmac_sha1(&salt, name.as_bytes())) == hash_b64;
    }
    field.split(',').any(|h| h.eq_ignore_ascii_case(name))
}

/// Looks a host key up in known_hosts (plain and hashed entries).
pub fn known_status(host: &str, port: u16, blob: &[u8]) -> Known {
    let Ok(text) = crate::os::fs::read_to_string(server::ssh_dir().join("known_hosts")) else { return Known::Unknown };
    let name = if port == 22 { host.to_string() } else { format!("[{host}]:{port}") };
    let kind = blob_type(blob);
    let b64 = hash::b64(blob);
    let mut status = Known::Unknown;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('@') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(hosts), Some(t), Some(key)) = (parts.next(), parts.next(), parts.next()) else { continue };
        if !field_names(hosts, &name) {
            continue;
        }
        if key == b64 {
            return Known::Known;
        }
        if t == kind {
            status = Known::Changed;
        }
    }
    status
}

/// Opens the transport: a TCP connection, or the stdin / stdout of a proxy command through a socket pair.
fn transport(t: &Target) -> Result<(ssh2::Session, Option<Child>, Arc<Mutex<String>>), ConnectError> {
    let mut session = ssh2::Session::new().map_err(|e| ConnectError::Failed(err(e)))?;
    let stderr = Arc::new(Mutex::new(String::new()));
    let child = if let Some(p) = &t.proxy {
        let (ours, theirs) = crate::os::posix::net::UnixStream::pair().map_err(|e| ConnectError::Failed(e.to_string()))?;
        let theirs2 = theirs.try_clone().map_err(|e| ConnectError::Failed(e.to_string()))?;
        #[cfg(unix)]
        let (stdin, stdout) = {
            use crate::os::posix::fd::OwnedFd;
            (Stdio::from(OwnedFd::from(theirs)), Stdio::from(OwnedFd::from(theirs2)))
        };
        // (Windows: a socket cannot be a program's stdin; two threads carry the bytes)
        #[cfg(windows)]
        let (stdin, stdout) = (Stdio::piped(), Stdio::piped());
        let mut child = Command::new(&p.program).args(&p.args).stdin(stdin).stdout(stdout).stderr(Stdio::piped()).spawn().map_err(|e| ConnectError::Failed(format!("{}: {e}", p.label)))?;
        #[cfg(windows)]
        if let (Some(mut to), Some(mut from)) = (child.stdin.take(), child.stdout.take()) {
            let (mut a, mut b) = (theirs, theirs2);
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut a, &mut to);
            });
            std::thread::spawn(move || {
                let _ = std::io::copy(&mut from, &mut b);
                let _ = b.shutdown(std::net::Shutdown::Both);
            });
        }
        if let Some(mut e) = child.stderr.take() {
            let buf = stderr.clone();
            std::thread::spawn(move || {
                let mut b = [0u8; 1024];
                while let Ok(n) = e.read(&mut b) {
                    if n == 0 {
                        break;
                    }
                    let mut s = buf.lock().unwrap();
                    s.push_str(&String::from_utf8_lossy(&b[..n]));
                    if s.len() > 2000 {
                        let cut = s.len() - 2000;
                        let cut = (cut..s.len()).find(|i| s.is_char_boundary(*i)).unwrap_or(0);
                        s.drain(..cut);
                    }
                }
            });
        }
        session.set_tcp_stream(ours);
        Some(child)
    } else {
        let addrs: Vec<_> = (t.host.as_str(), t.port).to_socket_addrs().map_err(|e| ConnectError::Failed(format!("Cannot connect to {}:{}: {e}", t.host, t.port)))?.collect();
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
        let stream = stream.ok_or_else(|| ConnectError::Failed(format!("Cannot connect to {}:{}: {last}", t.host, t.port)))?;
        // a transfer or a listing on a link that died must fail, not wait for ever (the session has no timeout);
        // three minutes, so that a terminal still lives through a short loss of the network
        super::xfer::dead_link_timeout(&stream, 180);
        session.set_tcp_stream(stream);
        None
    };
    Ok((session, child, stderr))
}

/// Logs in to a saved SSH server.
pub fn connect(server: &Value, login: &Login) -> Result<Conn, ConnectError> {
    let t = server::target_of(server).map_err(ConnectError::Failed)?;
    let (mut session, child, proxy_err) = transport(&t)?;
    let why = |base: String| -> String {
        match &t.proxy {
            None => base,
            Some(p) => {
                let e = proxy_err.lock().map(|s| s.trim().lines().filter(|l| !l.is_empty()).rev().take(3).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join(" ")).unwrap_or_default();
                if e.is_empty() { format!("{base} [through {}]", p.label) } else { format!("{base} [{}: {e}]", p.label) }
            }
        }
    };
    let stop = |c: Option<Child>| {
        if let Some(mut c) = c {
            let _ = c.kill();
            let _ = c.wait();
        }
    };
    // a proxy such as cloudflared may first open the browser for a login
    session.set_timeout(if t.proxy.is_some() { 120_000 } else { 20_000 });
    if let Err(e) = session.handshake() {
        let m = why(format!("Cannot connect to {}:{}: {}", t.host, t.port, e.message()));
        stop(child);
        return Err(ConnectError::Failed(m));
    }
    // the host key, before anything is sent
    let Some((blob, _)) = session.host_key() else {
        stop(child);
        return Err(ConnectError::Failed("The server sent no host key.".into()));
    };
    let blob = blob.to_vec();
    let fp = hash::fingerprint(&blob);
    let saved = server::s(server, "knownHostKey");
    let status = known_status(&t.host, t.port, &blob);
    let mut trusted = None;
    let ok = status == Known::Known || (status == Known::Unknown && fp == saved);
    if !ok {
        if login.trust.as_deref() == Some(fp.as_str()) {
            trusted = Some(fp.clone());
        } else {
            stop(child);
            let changed = status == Known::Changed || (!saved.is_empty() && saved != fp);
            return Err(ConnectError::HostKey(HostKey { fingerprint: fp, key_type: blob_type(&blob), host: t.host.clone(), port: t.port, changed }));
        }
    }
    let conn = Conn { session, target: t, trusted, proxy: Mutex::new(child) };
    authenticate(&conn, login).map_err(|e| match e {
        ConnectError::Auth { message, .. } => ConnectError::Auth { message, trusted: conn.trusted.clone() },
        other => other,
    })?;
    conn.session.set_timeout(0);
    conn.session.set_keepalive(false, 15);
    Ok(conn)
}

struct Answer(String);
impl ssh2::KeyboardInteractivePrompt for Answer {
    fn prompt(&mut self, _u: &str, _i: &str, prompts: &[ssh2::Prompt]) -> Vec<String> {
        prompts.iter().map(|_| self.0.clone()).collect()
    }
}

fn authenticate(conn: &Conn, login: &Login) -> Result<(), ConnectError> {
    let s = &conn.session;
    let user = conn.target.username.clone();
    let denied = || ConnectError::Auth { message: format!("Login failed for {}@{}: wrong password or key not accepted.", user, conn.target.host), trusted: None };
    if let Some((file, pass)) = &login.key_only {
        if !file.nx_is_file() {
            return Err(ConnectError::Failed(format!("Cannot use {}: it is not a private key file.", file.display())));
        }
        return match s.userauth_pubkey_file(&user, None, file, pass.as_deref()) {
            Ok(()) if s.authenticated() => Ok(()),
            _ => Err(denied()),
        };
    }
    let methods = s.auth_methods(&user).map(|m| m.to_string()).unwrap_or_default();
    if s.authenticated() {
        return Ok(()); // "none" was accepted
    }
    let mut tried = false;
    let allows = |m: &str| methods.is_empty() || methods.split(',').any(|x| x == m);
    if allows("publickey") {
        if let Some(sock) = agent_socket() {
            if let Ok(mut agent) = s.agent() {
                let _ = agent.set_identity_path(&sock);
                if agent.connect().is_ok() && agent.list_identities().is_ok() {
                    for id in agent.identities().unwrap_or_default() {
                        tried = true;
                        if agent.userauth(&user, &id).is_ok() && s.authenticated() {
                            let _ = agent.disconnect();
                            return Ok(());
                        }
                    }
                    let _ = agent.disconnect();
                }
            }
        }
        let files: Vec<PathBuf> = if !conn.target.identity_file.is_empty() {
            vec![PathBuf::from(&conn.target.identity_file)]
        } else {
            DEFAULT_KEYS.iter().map(|k| server::ssh_dir().join(k)).collect()
        };
        for f in files.iter().filter(|f| f.nx_is_file()) {
            tried = true;
            if s.userauth_pubkey_file(&user, None, f, None).is_ok() && s.authenticated() {
                return Ok(());
            }
            if !login.password.is_empty() && s.userauth_pubkey_file(&user, None, f, Some(&login.password)).is_ok() && s.authenticated() {
                return Ok(());
            }
        }
    }
    if !login.password.is_empty() {
        tried = true;
        if allows("password") && s.userauth_password(&user, &login.password).is_ok() && s.authenticated() {
            return Ok(());
        }
        if allows("keyboard-interactive") && s.userauth_keyboard_interactive(&user, &mut Answer(login.password.clone())).is_ok() && s.authenticated() {
            return Ok(());
        }
    }
    if !tried {
        return Err(ConnectError::Failed("No way to log in: save a password, set a key file, or load a key into ssh-agent.".into()));
    }
    Err(denied())
}

/// Saves a host key the user trusted with the server (UI thread).
pub fn remember_host_key(server_id: &str, fingerprint: &str) {
    crate::app::with(|a| {
        if let Some(mut v) = a.store.items("servers").into_iter().find(|s| server::s(s, "id") == server_id) {
            v["knownHostKey"] = serde_json::json!(fingerprint);
            a.store.put("servers", server_id, &v);
        }
    });
}

/// `ssh` for a terminal: the saved password is given by an askpass helper at ssh's own password prompt, once; every
/// other question (host keys, passphrases, a second password try) is asked in the terminal itself through /dev/tty.
/// Returns the program, its arguments and the environment to add.
pub fn terminal_launch(server: &Value, password: Option<&str>) -> Result<(String, Vec<String>, Vec<(String, String)>), String> {
    let exe = server::find_ssh().ok_or(server::SSH_MISSING)?;
    let args = server::ssh_args(server);
    let mut env = Vec::new();
    if let Some(pw) = password.filter(|p| !p.is_empty()) {
        let dir = runtime_dir();
        let script = dir.join("ssh-askpass");
        write_askpass(&script)?;
        let once = dir.join(format!("askpass-{}", crate::agents::uuid()));
        env.push(("SSH_ASKPASS".to_string(), script.to_string_lossy().into_owned()));
        env.push(("SSH_ASKPASS_REQUIRE".to_string(), "force".to_string()));
        env.push(("NEXIMUS_SSH_PASSWORD".to_string(), pw.to_string()));
        env.push(("NEXIMUS_SSH_ONCE".to_string(), once.to_string_lossy().into_owned()));
    }
    Ok((exe, args, env))
}

/// A private folder for helper files (0700).
pub fn runtime_dir() -> PathBuf {
    let base = std::env::var("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|_| std::env::temp_dir());
    let dir = base.join(format!("neximus-{}", crate::os::uid()));
    use crate::os::posix::fs::{DirBuilderExt, PermissionsExt};
    let _ = crate::os::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir);
    let _ = crate::os::fs::set_permissions(&dir, crate::os::fs::Permissions::from_mode(0o700));
    dir
}

/// The askpass helper (it holds no secret: the password comes from the environment of that one ssh).
fn write_askpass(path: &Path) -> Result<(), String> {
    const SCRIPT: &str = r#"#!/bin/sh
# Neximus: ssh asks here (SSH_ASKPASS_REQUIRE=force). The saved password answers ssh's own first login prompt once;
# anything else (host keys, passphrases, another password) is asked in the terminal.
prompt="$1"
case "$prompt" in
  *"'s password: "|*"'s password:"|"("*") Password: "|"("*") Password:"|"Password: "|"Password:")
    if [ -n "$NEXIMUS_SSH_PASSWORD" ] && [ -n "$NEXIMUS_SSH_ONCE" ] && [ ! -e "$NEXIMUS_SSH_ONCE" ]; then
      : > "$NEXIMUS_SSH_ONCE"
      printf '\033[90m(saved password)\033[0m\r\n' > /dev/tty 2>/dev/null
      printf '%s\n' "$NEXIMUS_SSH_PASSWORD"
      exit 0
    fi ;;
esac
exec 3<>/dev/tty || exit 1
printf '%s' "$prompt" >&3
case "$prompt" in
  *"(yes/no"*|*"yes/no)"*|*"Are you sure"*)
    IFS= read -r answer <&3 ;;
  *)
    stty -echo <&3 2>/dev/null
    IFS= read -r answer <&3
    stty echo <&3 2>/dev/null
    printf '\r\n' >&3 ;;
esac
printf '%s\n' "$answer"
"#;
    let current = crate::os::fs::read_to_string(path).unwrap_or_default();
    if current != SCRIPT {
        crate::os::fs::write(path, SCRIPT).map_err(|e| format!("askpass: {e}"))?;
    }
    use crate::os::posix::fs::PermissionsExt;
    crate::os::fs::set_permissions(path, crate::os::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn hashed_names() {
        // "|1|salt|hash" made with: salt = 20 zero bytes, name = example.com
        let salt = [0u8; 20];
        let h = super::hash::b64(&super::hash::hmac_sha1(&salt, b"example.com"));
        let field = format!("|1|{}|{}", super::hash::b64(&salt), h);
        assert!(super::field_names(&field, "example.com"));
        assert!(!super::field_names(&field, "example.org"));
        assert!(super::field_names("a.com,example.com", "EXAMPLE.com"));
    }
}
