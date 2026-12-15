//! The hosts of the Firewall, Proxy and Sites menus (legacy/server/linux.js LinuxManager): "This machine" (no SSH:
//! scripts run in a local sh, root through crate::sudo) or a saved SSH server, with one connection per server shared
//! by the three menus. Scripts that need root run through sudo when the user is not root: on a server the typed
//! password (or the saved login password) goes to `sudo -S` on stdin, never on a command line.
use super::ssh::{self, Conn, Server};
use super::{err, fail, shq, Fail, Out, R};
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use crate::os::process::{Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

pub const LOCAL: &str = "local";
const IDLE: Duration = Duration::from_secs(20 * 60);

#[derive(Debug, Clone, Default)]
pub struct Info {
    pub user: String,
    pub home: String,
    pub hostname: String,
    pub distro: String,
    pub root: bool,
    pub systemd: bool,
    pub crontab: bool,
    pub has_sudo: bool,
    pub base64: bool,
    pub tz_name: String,
    pub local: bool,
}

pub struct Live {
    pub local: bool,
    conn: Option<Conn>,
    pub info: Info,
    password: String,
    sudo_password: Mutex<String>,
    last_used: Mutex<Instant>,
    server: Option<Server>,
}

#[derive(Default)]
struct State {
    hosts: HashMap<String, Arc<Live>>,
    connecting: HashSet<String>,
    errors: HashMap<String, String>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

/// What the bar shows for a host.
#[derive(Debug, Clone, Default)]
pub struct Status {
    pub connected: bool,
    pub connecting: bool,
    pub error: Option<String>,
    pub info: Info,
    pub sudo_typed: bool,
}

pub fn status(id: &str) -> Status {
    let s = state().lock();
    if let Some(h) = s.hosts.get(id) {
        let typed = if h.local { crate::sudo::typed() } else { !h.sudo_password.lock().is_empty() };
        return Status { connected: true, connecting: false, error: None, info: h.info.clone(), sudo_typed: typed };
    }
    Status { connected: false, connecting: s.connecting.contains(id), error: s.errors.get(id).cloned(), ..Default::default() }
}

pub fn is_local(id: &str) -> bool {
    id == LOCAL
}

pub fn set_connecting(id: &str, on: bool) {
    let mut s = state().lock();
    if on {
        s.connecting.insert(id.to_string());
    } else {
        s.connecting.remove(id);
    }
}

/// Connects (blocking: call it off the UI thread). `server` is None for this machine. Returns the fingerprint to
/// save as the server's knownHostKey when one was trusted just now.
pub fn connect(id: &str, server: Option<Server>, trust: Option<String>) -> R<Option<String>> {
    if state().lock().hosts.contains_key(id) {
        return Ok(None);
    }
    let result = open(id, server, trust);
    let mut s = state().lock();
    s.connecting.remove(id);
    match result {
        Ok((live, trusted)) => {
            s.errors.remove(id);
            s.hosts.insert(id.to_string(), Arc::new(live));
            Ok(trusted)
        }
        Err(e) => {
            if !matches!(e, Fail::HostKey(_)) {
                s.errors.insert(id.to_string(), e.to_string());
            }
            Err(e)
        }
    }
}

/// What a host is (POSIX sh: run through `sh -c`, the login shell of the server may not be POSIX, e.g. fish).
const PROBE: &[&str] = &[
    "echo \"os=$(uname -s)\"",
    "echo \"uid=$(id -u)\"",
    "echo \"user=$(id -un)\"",
    "echo \"home=$HOME\"",
    "echo \"host=$(hostname 2>/dev/null)\"",
    "echo \"tz=$(date +%z)\"",
    "echo \"zone=$(date +%Z)\"",
    "echo \"distro=$( (. /etc/os-release 2>/dev/null && echo \"$PRETTY_NAME\") )\"",
    "command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] && echo systemd=1",
    "command -v crontab >/dev/null 2>&1 && echo crontab=1",
    "command -v sudo >/dev/null 2>&1 && echo hassudo=1",
    "command -v base64 >/dev/null 2>&1 && echo base64=1",
];

fn open(id: &str, server: Option<Server>, trust: Option<String>) -> R<(Live, Option<String>)> {
    #[cfg(windows)]
    if id == LOCAL {
        return fail(crate::os::not_on_windows("Firewall, Proxy and Sites"));
    }
    let (mut live, trusted, name) = if id == LOCAL {
        (Live { local: true, conn: None, info: Info::default(), password: String::new(), sudo_password: Mutex::new(String::new()), last_used: Mutex::new(Instant::now()), server: None }, None, "This machine".to_string())
    } else {
        let mut server = server.ok_or_else(|| err("Server not found."))?;
        let (conn, trusted) = ssh::connect(&server, trust.as_deref())?;
        // a key trusted just now is the one a second login (the firewall's check) must find
        if let Some(fp) = &trusted {
            server.known_host_key = fp.clone();
        }
        let name = server.name.clone();
        (Live { local: false, conn: Some(conn), info: Info::default(), password: server.password.clone(), sudo_password: Mutex::new(String::new()), last_used: Mutex::new(Instant::now()), server: Some(server) }, trusted, name)
    };
    let probe = run(&live, &format!("sh -c {}", shq(&PROBE.join("; "))), None, Duration::from_secs(60))?;
    let kv = super::kv(&probe.stdout);
    let g = |k: &str| kv.get(k).cloned().unwrap_or_default();
    if g("os") != "Linux" {
        let os = g("os");
        return fail(format!("{name} runs {}, not Linux. Services and Cron Jobs only work on Linux servers.", if os.is_empty() { "an unknown system" } else { &os }));
    }
    live.info = Info {
        user: g("user"),
        home: g("home"),
        hostname: g("host"),
        distro: if g("distro").is_empty() { "Linux".into() } else { g("distro") },
        root: g("uid") == "0",
        systemd: g("systemd") == "1",
        crontab: g("crontab") == "1",
        has_sudo: g("hassudo") == "1",
        base64: g("base64") == "1",
        tz_name: if !g("zone").is_empty() { g("zone") } else { g("tz") },
        local: live.local,
    };
    Ok((live, trusted))
}

pub fn disconnect(id: &str) {
    let mut s = state().lock();
    s.errors.remove(id);
    // "until you disconnect": the sudo password typed for this machine goes with the connection
    if id == LOCAL && s.hosts.contains_key(id) {
        crate::sudo::forget();
    }
    s.hosts.remove(id);
}

/// Drops connections not used for 20 minutes.
pub fn sweep() {
    state().lock().hosts.retain(|_, h| h.last_used.lock().elapsed() < IDLE);
}

fn live(id: &str) -> R<Arc<Live>> {
    let h = state().lock().hosts.get(id).cloned().ok_or_else(|| err("Not connected. Click Connect first."))?;
    *h.last_used.lock() = Instant::now();
    Ok(h)
}

pub fn info(id: &str) -> R<Info> {
    Ok(live(id)?.info.clone())
}

/// The server record behind a connected host (its port, for the firewall's SSH check).
pub fn server_port(id: &str) -> u16 {
    state().lock().hosts.get(id).and_then(|h| h.server.as_ref().and_then(|s| s.port)).unwrap_or(22)
}

/// Runs a command in the user's shell.
fn run(h: &Live, command: &str, stdin: Option<&[u8]>, timeout: Duration) -> R<Out> {
    match &h.conn {
        Some(c) => c.exec(command, stdin, timeout),
        None => run_local("sh", &["-c", command], stdin, timeout),
    }
}

/// A local program to its end, with a time limit.
pub fn run_local(program: &str, args: &[&str], stdin: Option<&[u8]>, timeout: Duration) -> R<Out> {
    let mut child = Command::new(program)
        .args(args)
        .stdin(if stdin.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| err(format!("{program}: {e}")))?;
    if let (Some(data), Some(mut s)) = (stdin, child.stdin.take()) {
        let data = data.to_vec();
        std::thread::spawn(move || {
            use std::io::Write;
            let _ = s.write_all(&data);
        });
    }
    let mut so = child.stdout.take().unwrap();
    let mut se = child.stderr.take().unwrap();
    let t1 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let deadline = Instant::now() + timeout;
    let code = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st.code().unwrap_or(128),
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return fail(format!("Timed out after {} s.", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(e) => return fail(e.to_string()),
        }
    };
    let stdout = String::from_utf8_lossy(&t1.join().unwrap_or_default()).into_owned();
    let stderr = String::from_utf8_lossy(&t2.join().unwrap_or_default()).into_owned();
    Ok(Out { code, stdout, stderr })
}

/// How a script runs: as root, its time limit, and a secret it reads from stdin.
#[derive(Clone, Default)]
pub struct Opts {
    pub root: bool,
    pub timeout: Option<Duration>,
    /// text the script reads from stdin after a line "NXSTDIN" (a sudo that needed no password leaves its
    /// password line in front of it, so the script skips everything up to that line)
    pub secret: Option<String>,
}

impl Opts {
    pub fn root() -> Opts {
        Opts { root: true, ..Default::default() }
    }
    pub fn secs(mut self, s: u64) -> Opts {
        self.timeout = Some(Duration::from_secs(s));
        self
    }
    pub fn secret(mut self, s: String) -> Opts {
        self.secret = Some(s);
        self
    }
}

fn sudo_complained(stderr: &str) -> bool {
    let cleaned: Vec<&str> = stderr.lines().filter(|l| !l.starts_with("sudo: unable to resolve host")).collect();
    cleaned.iter().any(|l| l.starts_with("sudo: ")) || stderr.contains("Sorry, try again") || stderr.contains("incorrect password")
}

fn not_sudoer(stderr: &str) -> bool {
    ["not in the sudoers", "is not allowed to run sudo", "may not run sudo", "is not allowed to execute"].iter().any(|p| stderr.contains(p))
}

/// A POSIX sh script, as root when asked (legacy LinuxManager #sh / #shOn).
pub fn sh(id: &str, script: &str, opts: Opts) -> R<Out> {
    let h = live(id)?;
    let res = sh_on(&h, None, script, &opts);
    // a connection that no longer opens channels is gone: the menus show "not connected" again
    if let Err(Fail::Msg(m)) = &res {
        if !h.local && m.starts_with("SSH: ") {
            let mut s = state().lock();
            if s.hosts.get(id).is_some_and(|x| Arc::ptr_eq(x, &h)) {
                s.hosts.remove(id);
                s.errors.insert(id.to_string(), format!("The connection was lost ({}).", m.trim_start_matches("SSH: ")));
            }
        }
    }
    res
}

fn sh_on(h: &Live, conn: Option<&Conn>, script: &str, opts: &Opts) -> R<Out> {
    let timeout = opts.timeout.unwrap_or(Duration::from_secs(60));
    let data = opts.secret.as_ref().map(|s| format!("NXSTDIN\n{s}"));
    let exec = |cmd: &str, stdin: Option<&[u8]>| match conn.or(h.conn.as_ref()) {
        Some(c) => c.exec(cmd, stdin, timeout),
        None => run_local("sh", &["-c", cmd], stdin, timeout),
    };
    if !opts.root || h.info.root {
        return exec(&format!("sh -c {}", shq(script)), data.as_deref().map(str::as_bytes));
    }
    if h.local {
        // crate::sudo knows the password typed in the app and says when it is needed
        let script = script.to_string();
        return match crate::sudo::run("sh", &["-c", &script], data.as_deref(), None) {
            Ok(o) => {
                if o.code != 0 && not_sudoer(&o.stderr) {
                    return fail(format!("{} may not use sudo for this on this machine. Add the user to sudoers, or run Neximus as root.", crate::sudo::user()));
                }
                Ok(Out { code: o.code, stdout: o.stdout, stderr: o.stderr })
            }
            Err(crate::sudo::SudoError::NeedsPassword(m)) => Err(Fail::Sudo(m)),
            Err(crate::sudo::SudoError::Failed(m)) => fail(m),
        };
    }
    if !h.info.has_sudo {
        return fail(format!("{} is not root and the server has no sudo. Log in as root (or install sudo) to change this.", h.info.user));
    }
    let typed = h.sudo_password.lock().clone();
    let password = if typed.is_empty() { h.password.clone() } else { typed.clone() };
    let inner = if data.is_none() { format!("exec </dev/null\n{script}") } else { script.to_string() };
    let res = if !password.is_empty() {
        let stdin = format!("{password}\n{}", data.clone().unwrap_or_default());
        exec(&format!("sudo -S -p '' sh -c {}", shq(&inner)), Some(stdin.as_bytes()))?
    } else {
        exec(&format!("sudo -n sh -c {}", shq(&inner)), data.as_deref().map(str::as_bytes))?
    };
    if res.code != 0 && sudo_complained(&res.stderr) {
        if not_sudoer(&res.stderr) {
            return fail(format!("{} may not use sudo on this server. Log in as root (or add the user to sudoers) to change this.", h.info.user));
        }
        // a typed password that stopped working: forget it and try the saved one once more
        if !typed.is_empty() {
            h.sudo_password.lock().clear();
            if !h.password.is_empty() && h.password != password {
                return sh_on(h, conn, script, opts);
            }
        }
        return Err(Fail::Sudo(if password.is_empty() { format!("This needs root: type the sudo password of {}.", h.info.user) } else { format!("sudo did not accept the password of {}. Type the sudo password.", h.info.user) }));
    }
    Ok(res)
}

/// Like `sh`, but a failing script is an error with the last lines it printed.
pub fn sh_ok(id: &str, script: &str, opts: Opts) -> R<Out> {
    let res = sh(id, script, opts)?;
    if res.code != 0 {
        let text = if res.stderr.trim().is_empty() { &res.stdout } else { &res.stderr };
        let tail = super::last_lines(text, 6);
        return fail(if tail.is_empty() { format!("Failed (exit code {}).", res.code) } else { tail });
    }
    Ok(res)
}

/// The sudo password typed for a server, checked with `sudo -k` and kept in memory only. On this machine
/// crate::sudo takes it (crate::sudo::ask).
pub fn set_sudo_password(id: &str, password: &str) -> R<()> {
    let h = live(id)?;
    if h.info.root {
        return Ok(());
    }
    if h.local {
        return crate::sudo::set_password(password).map_err(err);
    }
    if password.is_empty() {
        return fail("Type the password.");
    }
    let res = run(&h, "sudo -k -S -p '' true", Some(format!("{password}\n").as_bytes()), Duration::from_secs(20))?;
    if res.code != 0 {
        if not_sudoer(&res.stderr) {
            return fail(format!("{} may not use sudo on this server.", h.info.user));
        }
        return fail("Wrong password.");
    }
    *h.sudo_password.lock() = password.to_string();
    Ok(())
}

/// A function that runs a script over a NEW SSH connection (closed right after), with this connection's login and
/// sudo password: taken before a firewall change, so it still works when that change breaks the current connection.
pub type FreshShell = Box<dyn Fn(&str, Opts) -> R<Out> + Send>;

pub fn fresh_shell(id: &str) -> R<FreshShell> {
    let h = live(id)?;
    if h.local {
        // nothing to log in to on this machine (the native app has no page that a firewall change could cut off)
        return Ok(Box::new(move |script, opts| sh_on(&h, None, script, &opts)));
    }
    let server = h.server.clone().ok_or_else(|| err("Server not found."))?;
    let snapshot = Arc::new(Live { local: false, conn: None, info: h.info.clone(), password: h.password.clone(), sudo_password: Mutex::new(h.sudo_password.lock().clone()), last_used: Mutex::new(Instant::now()), server: None });
    Ok(Box::new(move |script, opts| {
        let s = server.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(ssh::connect(&s, None));
        });
        let conn = match rx.recv_timeout(Duration::from_secs(25)) {
            Ok(Ok((c, _))) => c,
            Ok(Err(e)) => return Err(e),
            Err(_) => return fail("the new login did not finish within 25 s"),
        };
        sh_on(&snapshot, Some(&conn), script, &opts)
    }))
}

/// Streams `source` into a new private file in /tmp on the host, as the login user (legacy `upload`). Returns its path.
pub fn upload(id: &str, source: &mut dyn Read, timeout: Duration) -> R<String> {
    let h = live(id)?;
    let script = "umask 077; f=$(mktemp /tmp/neximus-upload.XXXXXX) || exit 1; cat > \"$f\" || { rm -f \"$f\"; exit 1; }; echo \"$f\"";
    let res = match &h.conn {
        Some(c) => c.exec_stream(&format!("sh -c {}", shq(script)), source, timeout)?,
        None => {
            let mut child = Command::new("sh").args(["-c", script]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| err(e.to_string()))?;
            let mut stdin = child.stdin.take().unwrap();
            let copied = std::io::copy(source, &mut stdin);
            drop(stdin);
            let o = child.wait_with_output().map_err(|e| err(e.to_string()))?;
            if let Err(e) = copied {
                return fail(format!("The upload failed: {e}"));
            }
            Out { code: o.status.code().unwrap_or(1), stdout: String::from_utf8_lossy(&o.stdout).into_owned(), stderr: String::from_utf8_lossy(&o.stderr).into_owned() }
        }
    };
    let file = res.stdout.trim().lines().last().unwrap_or("").to_string();
    let ok = file.starts_with("/tmp/neximus-upload.") && file["/tmp/neximus-upload.".len()..].chars().all(|c| c.is_ascii_alphanumeric()) && file.len() > "/tmp/neximus-upload.".len();
    if res.code == 0 && ok {
        return Ok(file);
    }
    let e = res.stderr.trim().lines().last().unwrap_or("").to_string();
    fail(format!("The upload to the server failed{}.", if e.is_empty() { format!(" (exit code {})", res.code) } else { format!(": {e}") }))
}

/// One HTTP exchange with `port` on the host's loopback (through the SSH connection; on this machine directly).
pub fn tunnel_exchange(id: &str, port: u16, request: &[u8], timeout: Duration) -> R<Vec<u8>> {
    tunnel_exchange_to(id, "127.0.0.1", port, request, timeout)
}

/// One request to `host:port` as the server reaches it (its loopback, or a container's IP).
pub fn tunnel_exchange_to(id: &str, host: &str, port: u16, request: &[u8], timeout: Duration) -> R<Vec<u8>> {
    let h = live(id)?;
    match &h.conn {
        Some(c) => c.tunnel_exchange_to(host, port, request, timeout),
        None => {
            use std::io::Write;
            let ip: std::net::IpAddr = host.parse().map_err(|_| err(format!("{host} is not an IP address.")))?;
            let mut s = crate::os::net::connect_timeout(&std::net::SocketAddr::new(ip, port), Duration::from_secs(10)).map_err(|e| err(e.to_string()))?;
            let _ = s.set_read_timeout(Some(timeout));
            s.write_all(request).map_err(|e| err(e.to_string()))?;
            let mut out = Vec::new();
            let _ = s.read_to_end(&mut out);
            Ok(out)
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
        let Some((o, home)) = in_fish("netops-probe", &format!("sh -c {}", super::shq(&super::PROBE.join("; ")))) else { return };
        let out = String::from_utf8_lossy(&o.stdout).into_owned();
        let _ = std::fs::remove_dir_all(&home);
        assert!(out.contains("os=Linux"), "{out}\n{}", String::from_utf8_lossy(&o.stderr));
        assert!(out.contains(&format!("home={}", home.display())), "{out}");
    }
}
