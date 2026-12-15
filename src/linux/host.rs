//! The machines the Linux menus manage (LinuxManager of legacy/server/linux.js): "This machine" (no SSH: the scripts
//! run in a local sh, root through crate::sudo) or a saved SSH server (one connection shared by Services, Cron Jobs
//! and Monitor; root through `sudo -S` with the server's saved password, or one typed in the app and kept in memory).
//! Everything here blocks: call it off the UI thread.
use crate::os::posix::libc;
use super::shq;
use super::ssh::{self, Conn, ConnectError, HostKey, Server};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::io::Read;
use crate::os::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub const LOCAL: &str = "local";
const IDLE_MS: i64 = 20 * 60_000;

#[derive(Debug, Clone, Default)]
pub struct Info {
    pub user: String,
    pub hostname: String,
    pub distro: String,
    pub root: bool,
    pub systemd: bool,
    pub crontab: bool,
    pub has_sudo: bool,
    pub base64: bool,
    pub tz_offset: i64,
    pub tz_name: String,
    pub local: bool,
}

pub struct Output {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

#[derive(Debug, Clone)]
pub enum Error {
    /// sudo wants a password the app does not have (or the one it had stopped working): ask for it, then try again
    NeedsSudo(String),
    HostKey(HostKey),
    Msg(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NeedsSudo(m) | Error::Msg(m) => f.write_str(m),
            Error::HostKey(k) => f.write_str(if k.changed { "The server host key has CHANGED." } else { "Unknown host key." }),
        }
    }
}

impl From<String> for Error {
    fn from(m: String) -> Self {
        Error::Msg(m)
    }
}

impl From<&str> for Error {
    fn from(m: &str) -> Self {
        Error::Msg(m.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub struct Host {
    pub name: String,
    pub info: Info,
    conn: Option<Conn>,
    /// the saved password of the server (sudo tries it when nothing was typed)
    password: String,
    sudo_password: Mutex<String>,
    last_used: Mutex<i64>,
}

#[derive(Default)]
struct Registry {
    hosts: HashMap<String, Arc<Host>>,
    connecting: HashMap<String, bool>,
    errors: HashMap<String, String>,
}

fn reg() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

/// What the bar of a menu shows for a machine.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub connected: bool,
    pub connecting: bool,
    pub error: Option<String>,
    pub info: Info,
    pub sudo_typed: bool,
}

pub fn status(id: &str) -> Status {
    let r = reg().lock();
    if let Some(h) = r.hosts.get(id) {
        if h.conn.as_ref().is_none_or(|c| c.alive()) {
            let typed = if h.info.local { crate::sudo::typed() } else { !h.sudo_password.lock().is_empty() };
            return Status { connected: true, connecting: false, error: None, info: h.info.clone(), sudo_typed: typed };
        }
    }
    Status { connected: false, connecting: r.connecting.get(id).copied().unwrap_or(false), error: r.errors.get(id).cloned(), ..Default::default() }
}

/// The connected host, when it is.
pub fn get(id: &str) -> Option<Arc<Host>> {
    let mut r = reg().lock();
    let h = r.hosts.get(id).cloned()?;
    if h.conn.as_ref().is_some_and(|c| !c.alive()) {
        r.hosts.remove(id);
        r.errors.insert(id.to_string(), "The SSH connection was closed.".into());
        return None;
    }
    *h.last_used.lock() = super::now_ms();
    Some(h)
}

pub fn require(id: &str) -> Result<Arc<Host>> {
    get(id).ok_or_else(|| Error::Msg("Not connected. Click Connect first.".into()))
}

/// Who a machine is, for connecting: this machine or a saved server.
#[derive(Debug, Clone)]
pub enum Target {
    Local,
    Server(Server),
}

/// Connects (or returns the connection there is). `trust`: a host key the user confirmed. Returns the host and, when
/// a new host key was trusted, its fingerprint (to save with the server).
pub fn connect(id: &str, target: Target, trust: Option<String>) -> Result<(Arc<Host>, Option<String>)> {
    // one login at a time per machine: the menus that ask at once share it
    let lock = {
        static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
        LOCKS.get_or_init(Default::default).lock().entry(id.to_string()).or_default().clone()
    };
    let _one = lock.lock();
    if let Some(h) = get(id) {
        return Ok((h, None));
    }
    reg().lock().connecting.insert(id.to_string(), true);
    let result = open(target, trust);
    let mut r = reg().lock();
    r.connecting.remove(id);
    match result {
        Ok((host, trusted)) => {
            r.errors.remove(id);
            let host = Arc::new(host);
            r.hosts.insert(id.to_string(), host.clone());
            Ok((host, trusted))
        }
        Err(e) => {
            if !matches!(e, Error::HostKey(_)) {
                r.errors.insert(id.to_string(), e.to_string());
            }
            Err(e)
        }
    }
}

/// What a host is (POSIX sh: run through `sh -c`, the login shell of the server may not be POSIX, e.g. fish).
const PROBE: &str = "echo \"os=$(uname -s)\"; echo \"uid=$(id -u)\"; echo \"user=$(id -un)\"; echo \"home=$HOME\"; echo \"host=$(hostname 2>/dev/null)\"; echo \"tz=$(date +%z)\"; echo \"zone=$(date +%Z)\"; echo \"distro=$( (. /etc/os-release 2>/dev/null && echo \"$PRETTY_NAME\") )\"; command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] && echo systemd=1; command -v crontab >/dev/null 2>&1 && echo crontab=1; command -v sudo >/dev/null 2>&1 && echo hassudo=1; command -v base64 >/dev/null 2>&1 && echo base64=1";

fn open(target: Target, trust: Option<String>) -> Result<(Host, Option<String>)> {
    #[cfg(windows)]
    if matches!(target, Target::Local) {
        return Err(Error::Msg(crate::os::not_on_windows("Services, Cron Jobs and Monitor")));
    }
    let (mut host, trusted) = match target {
        Target::Local => (
            Host { name: "This machine".into(), info: Info::default(), conn: None, password: String::new(), sudo_password: Mutex::new(String::new()), last_used: Mutex::new(super::now_ms()) },
            None,
        ),
        Target::Server(server) => {
            let (conn, trusted) = ssh::connect(&server, trust.as_deref()).map_err(|e| match e {
                ConnectError::HostKey(k) => Error::HostKey(k),
                ConnectError::Failed(m) => Error::Msg(m),
            })?;
            (
                Host { name: server.name.clone(), info: Info::default(), conn: Some(conn), password: server.password.clone(), sudo_password: Mutex::new(String::new()), last_used: Mutex::new(super::now_ms()) },
                trusted,
            )
        }
    };
    let probe = host.sh(PROBE, false, None, Duration::from_secs(60))?;
    let kv = super::collect::kv_lines(&probe.stdout);
    let g = |k: &str| kv.get(k).cloned().unwrap_or_default();
    if g("os") != "Linux" {
        let os = g("os");
        return Err(Error::Msg(format!("{} runs {}, not Linux. Services and Cron Jobs only work on Linux servers.", host.name, if os.is_empty() { "an unknown system" } else { &os })));
    }
    let tz = g("tz");
    host.info = Info {
        user: g("user"),
        hostname: g("host"),
        distro: if g("distro").is_empty() { "Linux".into() } else { g("distro") },
        root: g("uid") == "0",
        systemd: g("systemd") == "1",
        crontab: g("crontab") == "1",
        has_sudo: g("hassudo") == "1",
        base64: g("base64") == "1",
        tz_offset: super::parse_tz(&tz),
        tz_name: if g("zone").is_empty() { tz } else { g("zone") },
        local: host.conn.is_none(),
    };
    Ok((host, trusted))
}

pub fn disconnect(id: &str) {
    let mut r = reg().lock();
    r.errors.remove(id);
    // "until you disconnect": the sudo password typed for this machine goes with the connection
    if id == LOCAL && r.hosts.contains_key(id) {
        crate::sudo::forget();
    }
    r.hosts.remove(id);
}

/// Drops connections nobody used for 20 minutes, and keeps the others alive.
pub fn sweep() {
    let now = super::now_ms();
    let hosts: Vec<Arc<Host>> = {
        let mut r = reg().lock();
        let idle: Vec<String> = r.hosts.iter().filter(|(_, h)| now - *h.last_used.lock() > IDLE_MS).map(|(k, _)| k.clone()).collect();
        for id in idle {
            r.hosts.remove(&id);
        }
        r.hosts.values().cloned().collect()
    };
    for h in hosts {
        if let Some(c) = &h.conn {
            c.keepalive();
        }
    }
}

const NOT_SUDOER: &[&str] = &["not in the sudoers", "is not allowed to run sudo", "may not run sudo", "is not allowed to execute"];

fn sudo_complained(stderr: &str) -> bool {
    stderr.lines().filter(|l| !l.starts_with("sudo: unable to resolve host")).any(|l| l.starts_with("sudo: ") || l.contains("Sorry, try again") || l.contains("incorrect password"))
}

/// A local program run to its end, with a timeout.
fn run_local(program: &str, args: &[&str], stdin: Option<&str>, timeout: Duration) -> Result<Output> {
    use std::io::Write;
    use crate::os::process::CommandExt;
    let mut child = Command::new(program)
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .map_err(|e| Error::Msg(format!("Could not start {program}: {e}")))?;
    if let (Some(text), Some(mut s)) = (stdin, child.stdin.take()) {
        let text = text.to_string();
        std::thread::spawn(move || {
            let _ = s.write_all(text.as_bytes());
        });
    }
    let mut out_pipe = child.stdout.take().unwrap();
    let mut err_pipe = child.stderr.take().unwrap();
    let out_t = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = out_pipe.read_to_end(&mut v);
        v
    });
    let err_t = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = err_pipe.read_to_end(&mut v);
        v
    });
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => {
                if Instant::now() > deadline {
                    unsafe { crate::os::kill(-(child.id() as i32), libc::SIGKILL) };
                    let _ = child.wait();
                    return Err(Error::Msg(format!("Timed out after {} s.", timeout.as_secs())));
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(e) => return Err(Error::Msg(e.to_string())),
        }
    };
    let out = out_t.join().unwrap_or_default();
    let err = err_t.join().unwrap_or_default();
    use crate::os::posix::process::ExitStatusExt;
    let code = status.code().unwrap_or(if status.signal().is_some() { 128 } else { 1 });
    Ok(Output { code, stdout: String::from_utf8_lossy(&out).into_owned(), stderr: String::from_utf8_lossy(&err).into_owned() })
}

impl Host {
    pub fn is_local(&self) -> bool {
        self.conn.is_none()
    }

    /// Runs a command in the user's shell.
    fn run(&self, command: &str, stdin: Option<&str>, timeout: Duration) -> Result<Output> {
        match &self.conn {
            None => run_local("sh", &["-c", command], stdin, timeout),
            Some(c) => c.exec(command, stdin, timeout).map(|o| Output { code: o.code, stdout: o.stdout, stderr: o.stderr }).map_err(Error::Msg),
        }
    }

    /// A POSIX sh script, as root when asked: directly for root, else through sudo with the known password.
    pub fn sh(&self, script: &str, root: bool, stdin: Option<&str>, timeout: Duration) -> Result<Output> {
        *self.last_used.lock() = super::now_ms();
        if !root || self.info.root {
            return self.run(&format!("sh -c {}", shq(script)), stdin, timeout);
        }
        if self.is_local() {
            // crate::sudo knows the password and turns a refusing sudo into "needs sudo"
            if !crate::sudo::has_sudo() {
                return Err(Error::Msg(format!("{} is not root and this machine has no sudo. Install sudo, or run Neximus as root, to do this.", crate::sudo::user())));
            }
            if !crate::sudo::typed() {
                // no password in memory: sudo may not ask (-n), so it fails at once instead of counting a wrong password
                let o = run_local("sudo", &["-n", "--", "sh", "-c", script], stdin, timeout)?;
                if o.code != 0 && NOT_SUDOER.iter().any(|n| o.stderr.contains(n)) {
                    return Err(Error::Msg(format!("{} may not use sudo for this on this machine. Add the user to sudoers, or run Neximus as root.", crate::sudo::user())));
                }
                if o.code != 0 && sudo_complained(&o.stderr) {
                    return Err(Error::NeedsSudo(format!("This needs root: type the sudo password of {}.", crate::sudo::user())));
                }
                return Ok(o);
            }
            let script = script.to_string();
            let stdin = stdin.map(String::from);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(crate::sudo::run("sh", &["-c", &script], stdin.as_deref(), None));
            });
            return match rx.recv_timeout(timeout) {
                Ok(Ok(o)) => {
                    if o.code != 0 && NOT_SUDOER.iter().any(|n| o.stderr.contains(n)) {
                        return Err(Error::Msg(format!("{} may not use sudo for this on this machine. Add the user to sudoers, or run Neximus as root.", crate::sudo::user())));
                    }
                    if o.code != 0 && sudo_complained(&o.stderr) {
                        let had = crate::sudo::typed();
                        crate::sudo::forget();
                        return Err(Error::NeedsSudo(if had { format!("sudo did not accept the password of {}. Type the sudo password.", crate::sudo::user()) } else { format!("This needs root: type the sudo password of {}.", crate::sudo::user()) }));
                    }
                    Ok(Output { code: o.code, stdout: o.stdout, stderr: o.stderr })
                }
                Ok(Err(crate::sudo::SudoError::NeedsPassword(_))) => Err(Error::NeedsSudo(if crate::sudo::typed() { format!("sudo did not accept the password of {}. Type the sudo password.", crate::sudo::user()) } else { format!("This needs root: type the sudo password of {}.", crate::sudo::user()) })),
                Ok(Err(crate::sudo::SudoError::Failed(m))) => Err(Error::Msg(m)),
                Err(_) => Err(Error::Msg(format!("Timed out after {} s.", timeout.as_secs()))),
            };
        }
        if !self.info.has_sudo {
            return Err(Error::Msg(format!("{} is not root and the server has no sudo. Log in as root (or install sudo) to change this.", self.info.user)));
        }
        let typed = self.sudo_password.lock().clone();
        let password = if typed.is_empty() { self.password.clone() } else { typed.clone() };
        // the script never reads stdin, so a password that sudo didn't need goes nowhere
        let inner = if stdin.is_none() { format!("exec </dev/null\n{script}") } else { script.to_string() };
        let res = if !password.is_empty() {
            self.run(&format!("sudo -S -p '' sh -c {}", shq(&inner)), Some(&format!("{password}\n{}", stdin.unwrap_or(""))), timeout)?
        } else {
            self.run(&format!("sudo -n sh -c {}", shq(&inner)), stdin, timeout)?
        };
        if res.code != 0 && sudo_complained(&res.stderr) {
            if NOT_SUDOER.iter().any(|n| res.stderr.contains(n)) {
                return Err(Error::Msg(format!("{} may not use sudo on this server. Log in as root (or add the user to sudoers) to change this.", self.info.user)));
            }
            // a typed password that stopped working: forget it and try the saved one once more
            if !typed.is_empty() {
                self.sudo_password.lock().clear();
                if !self.password.is_empty() && self.password != typed {
                    return self.sh(script, root, stdin, timeout);
                }
            }
            return Err(Error::NeedsSudo(if password.is_empty() { format!("This needs root: type the sudo password of {}.", self.info.user) } else { format!("sudo did not accept the password of {}. Type the sudo password.", self.info.user) }));
        }
        Ok(res)
    }

    /// Like `sh`, but a failing script is an error with the end of its output.
    pub fn sh_ok(&self, script: &str, root: bool, stdin: Option<&str>, timeout: Duration) -> Result<Output> {
        let res = self.sh(script, root, stdin, timeout)?;
        if res.code != 0 {
            let text = if res.stderr.trim().is_empty() { &res.stdout } else { &res.stderr };
            let t = super::tail_lines(text, 6);
            return Err(Error::Msg(if t.is_empty() { format!("Failed (exit code {}).", res.code) } else { t }));
        }
        Ok(res)
    }

    /// The sudo password typed in the app, checked with `sudo -k` (no cached ticket) and kept in memory only.
    pub fn set_sudo_password(&self, password: &str) -> std::result::Result<(), String> {
        if self.info.root {
            return Ok(());
        }
        if self.is_local() {
            return crate::sudo::set_password(password);
        }
        if password.is_empty() {
            return Err("Type the password.".into());
        }
        let res = self.run("sudo -k -S -p '' true", Some(&format!("{password}\n")), Duration::from_secs(20)).map_err(|e| e.to_string())?;
        if res.code != 0 {
            if NOT_SUDOER.iter().any(|n| res.stderr.contains(n)) {
                return Err(format!("{} may not use sudo on this server.", self.info.user));
            }
            return Err("Wrong password.".into());
        }
        *self.sudo_password.lock() = password.to_string();
        Ok(())
    }

    pub fn sudo_typed(&self) -> bool {
        if self.is_local() {
            crate::sudo::typed()
        } else {
            !self.sudo_password.lock().is_empty()
        }
    }
}

#[cfg(test)]
mod tests {

    /// Runs a command as sshd does for a user whose login shell is fish (`fish -c`), in a throwaway HOME; None
    /// without fish.
    fn in_fish(tag: &str, command: &str) -> Option<(std::process::Output, std::path::PathBuf)> {
        let fish = crate::agents::which("fish")?;
        let home = std::env::temp_dir().join(format!("nx-fish-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        let o = std::process::Command::new(fish)
            .args(["--no-config", "-c", command])
            .current_dir(&home)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", home.join(".config"))
            .env("XDG_DATA_HOME", home.join(".local/share"))
            .env("XDG_CACHE_HOME", home.join(".cache"))
            .output()
            .unwrap();
        Some((o, home))
    }

    #[test]
    fn probe_runs_in_fish() {
        let Some((o, home)) = in_fish("probe", &format!("sh -c {}", super::shq(super::PROBE))) else { return };
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        let _ = std::fs::remove_dir_all(&home);
        assert!(out.contains("os=Linux"), "{out}\n{}", String::from_utf8_lossy(&o.stderr));
        assert!(out.contains(&format!("home={}", home.display())), "{out}");
    }

    #[test]
    fn local_runs() {
        let o = super::run_local("sh", &["-c", "echo hi; echo err >&2; exit 3"], None, std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(o.stdout, "hi\n");
        assert_eq!(o.stderr, "err\n");
        assert_eq!(o.code, 3);
        let o = super::run_local("sh", &["-c", "cat"], Some("abc"), std::time::Duration::from_secs(5)).unwrap();
        assert_eq!(o.stdout, "abc");
        assert!(super::run_local("sh", &["-c", "sleep 3"], None, std::time::Duration::from_millis(200)).is_err());
        assert!(super::sudo_complained("sudo: a password is required\n"));
        assert!(!super::sudo_complained("sudo: unable to resolve host x\n"));
    }
}
