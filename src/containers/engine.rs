//! The engines (Docker and Podman speak the same Docker Engine API, they differ in how it is reached) and one
//! connected host: this machine's socket (directly or through sudo), or a saved SSH server (its socket forwarded, or
//! `docker system dial-stdio` / a socat, python3 or nc bridge there). Ported from legacy/server/docker.js.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::http::{self, enc, fail, ApiError, Body, Conn, Dialer, Kind, Options, Response, R};
use super::ssh::{self, ConnectError, Server, SshConn};
use super::tar;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use crate::os::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub const LOCAL: &str = "local";
const REMOTE_SOCKET: &str = "/var/run/docker.sock";
pub const EDIT_LIMIT: u64 = 5 * 1024 * 1024;
const LIST_LIMIT: u64 = 32 * 1024 * 1024;
const KEEP_PULLS: usize = 20;
pub const LOG_TAIL: u32 = 500;
/// bash when the image has it, otherwise sh
pub const AUTO_SHELL: &str = "if command -v bash >/dev/null 2>&1; then exec bash; else exec sh; fi";
const HELPER_IMAGE: &str = "docker.io/library/busybox:latest";
const HELPER_LABEL: &str = "io.neximus.helper";
const HELPER_IDLE: Duration = Duration::from_secs(10 * 60);
const HELPER_CHECK: Duration = Duration::from_secs(15);
pub const VOLUME_ROOT: &str = "/volume";
const DIR_BIT: u64 = 0x8000_0000;

pub struct Engine {
    pub key: &'static str,
    pub name: &'static str,
    pub cli: &'static str,
    pub color: &'static str,
    pub not_running: &'static str,
    pub permission_hint: &'static str,
    pub local_detail: &'static str,
    pub local_text: &'static str,
    pub local_hint: &'static str,
    pub remote_hint: &'static str,
}

pub static DOCKER: Engine = Engine {
    key: "docker",
    name: "Docker",
    cli: "docker",
    color: "#2496ed",
    not_running: "Docker is not running on this machine. Start it (sudo systemctl start docker) and connect again.",
    permission_hint: " Add the SSH user to the \"docker\" group (sudo usermod -aG docker <user>) and log in again.",
    local_detail: "Docker Engine",
    local_text: "Docker Engine on this machine (/var/run/docker.sock, or a rootless Docker's socket)",
    local_hint: "When your user may not open the socket (not in the docker group), Neximus reaches it through sudo and asks for the password.",
    remote_hint: "Uses the saved SSH server: the docker socket is forwarded over SSH, or docker system dial-stdio runs there. The SSH user must be allowed to use Docker (the docker group).",
};

pub static PODMAN: Engine = Engine {
    key: "podman",
    name: "Podman",
    cli: "podman",
    color: "#892ca0",
    not_running: "Podman's API socket is not enabled on this machine. Run \"systemctl --user enable --now podman.socket\" (rootful Podman: \"sudo systemctl enable --now podman.socket\") and connect again.",
    permission_hint: " The SSH user cannot open the Podman socket: use the rootless one (systemctl --user enable --now podman.socket) or log in as root.",
    local_detail: "Podman",
    local_text: "Podman on this machine, through its API socket (systemctl --user enable --now podman.socket)",
    local_hint: "Your own rootless socket first, then the rootful one (/run/podman/podman.sock), which Neximus reaches through sudo. Set CONTAINER_HOST before starting Neximus to use another socket.",
    remote_hint: "Uses the saved SSH server: Podman's API socket (podman.sock) is forwarded over SSH, or reached with socat, python3 or nc there. The SSH user must be allowed to use it (rootless: systemctl --user enable --now podman.socket).",
};

pub const LOCAL_SSH_HINT: &str = "Set by DOCKER_HOST. The host may be a ~/.ssh/config alias: its HostName, User, IdentityFile and ProxyCommand (e.g. cloudflared access ssh) are used. Log in with a key or ssh-agent.";

pub fn engine(key: &str) -> &'static Engine {
    if key == "podman" {
        &PODMAN
    } else {
        &DOCKER
    }
}

// ---------- where the engine listens ----------

#[derive(Clone, Debug)]
pub enum Endpoint {
    Unix(String),
    Tcp(String, u16),
}

impl Endpoint {
    pub fn label(&self) -> String {
        match self {
            Endpoint::Unix(p) => format!("unix://{p}"),
            Endpoint::Tcp(h, p) => format!("tcp://{h}:{p}"),
        }
    }
}

fn runtime_dir() -> String {
    std::env::var("XDG_RUNTIME_DIR").ok().filter(|v| !v.is_empty()).unwrap_or_else(|| format!("/run/user/{}", crate::os::uid()))
}

fn parse_host_var(value: &str) -> Option<Endpoint> {
    if let Some(p) = value.strip_prefix("unix://") {
        return Some(Endpoint::Unix(p.to_string()));
    }
    let rest = value.strip_prefix("tcp://")?;
    let hp = rest.split('/').next().unwrap_or("");
    let (h, p) = hp.rsplit_once(':')?;
    Some(Endpoint::Tcp(h.to_string(), p.parse().ok()?))
}

/// DOCKER_HOST=ssh://[user@]host[:port], as the docker CLI takes it: "This machine" is then that SSH host.
pub fn local_ssh(e: &Engine) -> Option<Server> {
    if e.key != "docker" {
        return None;
    }
    let value = std::env::var("DOCKER_HOST").unwrap_or_default();
    let value = value.trim();
    let rest = value.strip_prefix("ssh://").or_else(|| value.strip_prefix("SSH://"))?;
    let rest = rest.split('/').next().unwrap_or("");
    let (user, hostport) = match rest.rsplit_once('@') {
        Some((u, h)) => (u.to_string(), h),
        None => (String::new(), rest),
    };
    let (host, port) = if let Some(h) = hostport.strip_prefix('[') {
        let (h, p) = h.split_once(']').unwrap_or((h, ""));
        (h.to_string(), p.trim_start_matches(':').parse().ok())
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => (h.to_string(), p.parse().ok()),
            _ => (hostport.to_string(), None),
        }
    };
    if host.is_empty() {
        return None;
    }
    Some(Server { id: LOCAL.into(), name: value.to_string(), protocol: "ssh".into(), host, port, username: user, ..Server::default() })
}

pub fn local_endpoints(e: &Engine) -> Vec<Endpoint> {
    if e.key == "docker" {
        let host = std::env::var("DOCKER_HOST").unwrap_or_default();
        if let Some(ep) = parse_host_var(host.trim()) {
            return vec![ep];
        }
        let rootless = format!("{}/docker.sock", runtime_dir());
        let mut v = Vec::new();
        if std::path::Path::new(&rootless).nx_exists() {
            v.push(Endpoint::Unix(rootless));
        }
        v.push(Endpoint::Unix(REMOTE_SOCKET.into()));
        v
    } else {
        let host = std::env::var("CONTAINER_HOST").unwrap_or_default();
        if let Some(ep) = parse_host_var(host.trim()) {
            return vec![ep];
        }
        vec![Endpoint::Unix(format!("{}/podman/podman.sock", runtime_dir())), Endpoint::Unix("/run/podman/podman.sock".into())]
    }
}

/// A host key trusted in the app for DOCKER_HOST=ssh:// (until Neximus restarts; ssh's known_hosts covers the rest).
static LOCAL_HOST_KEY: Mutex<String> = Mutex::new(String::new());

pub fn set_local_host_key(fp: &str) {
    *LOCAL_HOST_KEY.lock().unwrap() = fp.to_string();
}

// ---------- sudo for a root-only socket ----------

static SUDO_PW: Mutex<Option<String>> = Mutex::new(None);

/// Keeps the sudo password typed for this menu (checked with sudo -v by crate::sudo::set_password).
pub fn set_sudo_password(pw: &str) {
    *SUDO_PW.lock().unwrap() = Some(pw.to_string());
}

pub fn sudo_password() -> Option<String> {
    SUDO_PW.lock().unwrap().clone().or_else(crate::sudo::password_typed)
}

fn askpass() -> std::path::PathBuf {
    crate::sudo::askpass()
}

/// `program args` as root: sudo with the typed password (askpass), or `sudo -n` when none was typed.
pub fn sudo_command(program: &str, args: &[String]) -> Command {
    if crate::sudo::is_root() {
        let mut c = Command::new(program);
        c.args(args);
        return c;
    }
    let mut c = Command::new("sudo");
    match sudo_password() {
        Some(pw) => {
            c.arg("-A").env("SUDO_ASKPASS", askpass()).env("NEXIMUS_SUDO_PASSWORD", pw);
        }
        None => {
            c.arg("-n");
        }
    }
    c.arg("--").arg(program).args(args);
    c
}

/// The program and arguments of a terminal that runs `program args` as root (sudo asks in the terminal when no
/// password was typed in the app).
pub fn sudo_terminal(program: &str, args: Vec<String>) -> (String, Vec<String>, Vec<(String, String)>) {
    if crate::sudo::is_root() {
        return (program.to_string(), args, Vec::new());
    }
    let mut a = Vec::new();
    let mut env = Vec::new();
    if let Some(pw) = sudo_password() {
        a.push("-A".to_string());
        env.push(("SUDO_ASKPASS".to_string(), askpass().to_string_lossy().into_owned()));
        env.push(("NEXIMUS_SUDO_PASSWORD".to_string(), pw));
    }
    a.push("--".into());
    a.push(program.to_string());
    a.extend(args);
    ("sudo".into(), a, env)
}

fn sudo_works() -> bool {
    let mut c = sudo_command("true", &[]);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.status().map(|s| s.success()).unwrap_or(false)
}

/// socat, python3 or nc carry the connection to the socket (Podman has no dial-stdio; a local root-only socket).
const BRIDGE_PY: &str = "import os,socket,sys,threading
s=socket.socket(socket.AF_UNIX);s.connect(sys.argv[1])
def up():
 while True:
  d=os.read(0,65536)
  if not d:
   s.shutdown(socket.SHUT_WR);return
  s.sendall(d)
threading.Thread(target=up,daemon=True).start()
while True:
 d=s.recv(65536)
 if not d:break
 os.write(1,d)";
const BRIDGE_SH: &str = "if command -v socat >/dev/null 2>&1; then exec socat - \"UNIX-CONNECT:$1\"; fi
if command -v python3 >/dev/null 2>&1; then exec python3 -c \"$2\" \"$1\"; fi
if command -v nc >/dev/null 2>&1; then exec nc -U \"$1\"; fi
echo \"socat, python3 or nc is needed to reach $1\" >&2; exit 127";

pub fn shq(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

fn bridge_command(socket: &str) -> String {
    format!("sh -c {} sh {} {}", shq(BRIDGE_SH), shq(socket), shq(BRIDGE_PY))
}

const PODMAN_SOCKETS: &str = "p=$(podman info --format \"{{.Host.RemoteSocket.Path}}\" 2>/dev/null)
p=${p#unix://}
for s in \"$p\" \"${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/podman/podman.sock\" /run/podman/podman.sock; do
  if [ -n \"$s\" ] && [ -S \"$s\" ]; then echo \"sock:$s\"; fi
done
command -v podman >/dev/null 2>&1 && echo has-podman
exit 0";

fn spawn_bridge(mut cmd: Command) -> R<Conn> {
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| ApiError::new(502, format!("Could not start sudo: {e}")))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().ok_or_else(|| ApiError::new(502, "no stdout"))?;
    let mut stderr = child.stderr.take();
    let conn = Conn::new(Kind::Proc { child, stdin, stdout });
    let sink = conn.stderr.clone();
    if let Some(mut e) = stderr.take() {
        std::thread::spawn(move || {
            let mut buf = [0u8; 1024];
            while let Ok(n) = e.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Ok(mut s) = sink.lock() {
                    s.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if s.len() > 2000 {
                        let cut = s.len() - 2000;
                        s.replace_range(..cut, "");
                    }
                }
            }
        });
    }
    Ok(conn)
}

// ---------- a connected host ----------

#[derive(Clone, Debug, Default)]
pub struct Info {
    pub version: String,
    pub api_version: String,
    pub os: String,
    pub arch: String,
    pub name: String,
}

/// How the API is reached, for the terminal command of `exec -it`.
#[derive(Clone, Debug)]
pub enum Reach {
    Unix(String),
    Tcp(String, u16),
    Sudo(String),
    /// DOCKER_HOST=ssh://: the docker CLI reaches it itself
    LocalSsh,
    /// a saved server: the remote socket (None: docker system dial-stdio)
    Ssh(Option<String>),
}

struct Helper {
    cid: String,
    checked: Instant,
    used: Instant,
    busy: u32,
}

pub struct Host {
    pub id: String,
    pub engine: &'static Engine,
    pub dial: Dialer,
    pub via: String,
    pub info: Mutex<Info>,
    pub reach: Reach,
    pub server: Option<Server>,
    pub ssh: Option<Arc<SshConn>>,
    pub alive: AtomicBool,
    pub revision: AtomicU64,
    helpers: Mutex<HashMap<String, Helper>>,
    helper_lock: Mutex<()>,
    /// the event stream's connection, ended by `close`
    events: Mutex<Option<Arc<AtomicBool>>>,
    /// the engine answered /build/prune with "not found": the build cache option is hidden from then on
    pub no_build_cache: AtomicBool,
}

pub enum ConnectErr {
    NeedsSudo(String),
    HostKey { fingerprint: String, key_type: String, host: String, port: u16, changed: bool },
    Failed(String),
}

/// Why the local engine cannot be reached: not installed at all (its CLI is missing), or installed but not running.
fn not_running(engine: &Engine) -> String {
    if crate::agents::which(engine.cli).is_none() {
        format!("{} is not installed on this machine. Install it from Help > Dependencies (the {} package), then connect again.", engine.name, engine.cli)
    } else {
        engine.not_running.to_string()
    }
}

fn unix_dialer(path: String, engine: &'static Engine) -> Dialer {
    Arc::new(move || match crate::os::net::unix_connect(&path) {
        Ok(s) => Ok(Conn::new(Kind::Unix(s))),
        Err(e) => match e.raw_os_error() {
            Some(libc::ENOENT) | Some(libc::ECONNREFUSED) => fail(400, not_running(engine)),
            Some(libc::EACCES) | Some(libc::EPERM) => fail(403, format!("Cannot reach {} on this machine: {e}", engine.name)),
            _ => fail(400, format!("Cannot reach {} on this machine: {e}", engine.name)),
        },
    })
}

fn tcp_dialer(host: String, port: u16, engine: &'static Engine) -> Dialer {
    Arc::new(move || match crate::os::net::connect(host.as_str(), port) {
        Ok(s) => Ok(Conn::new(Kind::Tcp(s))),
        Err(e) => fail(400, format!("Cannot reach {} at {host}:{port}: {e}", engine.name)),
    })
}

fn sudo_dialer(path: String) -> Dialer {
    Arc::new(move || {
        let args = vec!["-c".to_string(), BRIDGE_SH.to_string(), "sh".to_string(), path.clone(), BRIDGE_PY.to_string()];
        spawn_bridge(sudo_command("sh", &args))
    })
}

fn opts(engine: &Engine, timeout: u64, stream: bool) -> Options {
    Options { timeout: if timeout == 0 { None } else { Some(Duration::from_secs(timeout)) }, stream, engine: engine.name }
}

fn ping(dial: &Dialer, engine: &'static Engine) -> R<Info> {
    let version = http::request(dial, "GET", "/version", Body::Empty, opts(engine, 20, false))?.json()?;
    let info = http::request(dial, "GET", "/info", Body::Empty, opts(engine, 20, false))?.json().unwrap_or(Value::Null);
    let s = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    if s(&version, "Version").is_empty() {
        return fail(502, format!("That is not a {} API.", engine.name));
    }
    let os = if s(&info, "OperatingSystem").is_empty() { s(&version, "Os") } else { s(&info, "OperatingSystem") };
    Ok(Info { version: s(&version, "Version"), api_version: s(&version, "ApiVersion"), os, arch: s(&version, "Arch"), name: s(&info, "Name") })
}

/// Connects to the engine API on the unix socket `path` (blocking; the Build cleaner's tests use a fake engine).
#[allow(dead_code)]
pub fn connect_unix(engine: &'static Engine, path: &str) -> R<Arc<Host>> {
    let dial = unix_dialer(path.to_string(), engine);
    let info = ping(&dial, engine)?;
    Ok(Host::new(LOCAL, engine, dial, format!("unix://{path}"), info, Reach::Unix(path.to_string()), None, None))
}

/// Connects (blocking; off the UI thread). `server`: the saved server, None for this machine.
pub fn connect(engine: &'static Engine, id: &str, server: Option<Server>, password: &str, trust: Option<&str>) -> Result<(Arc<Host>, Option<String>), ConnectErr> {
    let local_ssh_server = if id == LOCAL { local_ssh(engine) } else { None };
    if id == LOCAL && local_ssh_server.is_none() {
        let mut first: Option<ApiError> = None;
        for ep in local_endpoints(engine) {
            let (dial, reach) = match &ep {
                Endpoint::Unix(p) => (unix_dialer(p.clone(), engine), Reach::Unix(p.clone())),
                Endpoint::Tcp(h, p) => (tcp_dialer(h.clone(), *p, engine), Reach::Tcp(h.clone(), *p)),
            };
            match ping(&dial, engine) {
                Ok(info) => return Ok((Host::new(id, engine, dial, ep.label(), info, reach, None, None), None)),
                Err(e) => {
                    let permission = e.status == 403;
                    let path = match &ep {
                        Endpoint::Unix(p) if permission => p.clone(),
                        _ => {
                            first.get_or_insert(e);
                            continue;
                        }
                    };
                    if crate::sudo::is_root() || !crate::sudo::has_sudo() {
                        first.get_or_insert(e);
                        continue;
                    }
                    // the socket is there but closed to this user: through sudo (the password is asked for first)
                    if !sudo_works() {
                        return Err(ConnectErr::NeedsSudo(format!("{} on this machine needs root ({}): type the sudo password of {}.", engine.name, ep.label(), crate::sudo::user())));
                    }
                    let dial = sudo_dialer(path.clone());
                    match ping(&dial, engine) {
                        Ok(info) => return Ok((Host::new(id, engine, dial, format!("sudo > {}", ep.label()), info, Reach::Sudo(path), None, None), None)),
                        Err(e2) => first = Some(e2),
                    }
                }
            }
        }
        return Err(ConnectErr::Failed(first.map(|e| e.message).unwrap_or_else(|| not_running(engine))));
    }
    let server = match local_ssh_server.map(|mut s| {
        s.known_host_key = LOCAL_HOST_KEY.lock().unwrap().clone();
        s
    }).or(server) {
        Some(s) => s,
        None => return Err(ConnectErr::Failed("Server not found.".into())),
    };
    if server.protocol != "ssh" {
        return Err(ConnectErr::Failed(format!("{} is an FTP server. {} needs an SSH server.", server.name, engine.name)));
    }
    let (conn, trusted) = match ssh::connect(&server, password, trust) {
        Ok(v) => v,
        Err(ConnectError::HostKey { fingerprint, key_type, host, port, changed }) => return Err(ConnectErr::HostKey { fingerprint, key_type, host, port, changed }),
        Err(ConnectError::Failed(e)) => return Err(ConnectErr::Failed(e.message)),
    };
    let unreachable = |why: String| ConnectErr::Failed(format!("{} is not reachable on {}: {why}", engine.name, server.name));
    // the ways to the engine, tried in order
    let mut dials: Vec<(String, Dialer, Option<String>)> = Vec::new();
    if engine.key == "docker" {
        let c = conn.clone();
        dials.push((format!("ssh > {REMOTE_SOCKET}"), Arc::new(move || c.streamlocal(REMOTE_SOCKET).map(|ch| Conn::new(Kind::Ssh(ch)))), Some(REMOTE_SOCKET.to_string())));
        let c = conn.clone();
        dials.push(("ssh > docker system dial-stdio".into(), Arc::new(move || c.exec("docker system dial-stdio").map(|ch| Conn::new(Kind::Ssh(ch)))), None));
    } else {
        let out = conn.exec_text(&format!("sh -c {}", shq(PODMAN_SOCKETS)), Duration::from_secs(20)).map_err(|e| unreachable(e.message))?;
        let mut sockets: Vec<String> = Vec::new();
        for l in out.lines() {
            if let Some(s) = l.strip_prefix("sock:") {
                let s = s.trim().to_string();
                if !sockets.contains(&s) {
                    sockets.push(s);
                }
            }
        }
        if sockets.is_empty() {
            conn.close();
            return Err(ConnectErr::Failed(if out.contains("has-podman") {
                format!("Podman's API socket is not enabled on {}. Run \"systemctl --user enable --now podman.socket\" there (rootful Podman: \"sudo systemctl enable --now podman.socket\"), and for a rootless user \"sudo loginctl enable-linger <user>\" so it stays up without a login.", server.name)
            } else {
                format!("Podman is not installed on {} (or not on the PATH of the SSH user).", server.name)
            }));
        }
        for s in &sockets {
            let c = conn.clone();
            let p = s.clone();
            dials.push((format!("ssh > {s}"), Arc::new(move || c.streamlocal(&p).map(|ch| Conn::new(Kind::Ssh(ch)))), Some(s.clone())));
        }
        for s in &sockets {
            let c = conn.clone();
            let cmd = bridge_command(s);
            dials.push((format!("ssh > bridge > {s}"), Arc::new(move || c.exec(&cmd).map(|ch| Conn::new(Kind::Ssh(ch)))), Some(s.clone())));
        }
    }
    let mut last = String::from("no way to reach it");
    for (via, dial, socket) in dials {
        match ping(&dial, engine) {
            Ok(info) => {
                let reach = if id == LOCAL { Reach::LocalSsh } else { Reach::Ssh(socket) };
                return Ok((Host::new(id, engine, dial, via, info, reach, Some(server), Some(conn)), trusted));
            }
            Err(e) => last = e.message,
        }
    }
    conn.close();
    let hint = if last.to_lowercase().contains("permission denied") { engine.permission_hint } else { "" };
    Err(unreachable(format!("{last}{hint}")))
}

#[derive(Clone, Debug, Default)]
pub struct Port {
    pub text: String,
    pub public: Option<u64>,
}

#[derive(Clone, Debug, Default)]
pub struct Mount {
    pub kind: String,
    pub name: String,
    pub destination: String,
    pub rw: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub image: String,
    pub image_id: String,
    pub created: i64,
    pub state: String,
    pub status: String,
    pub ports: Vec<Port>,
    pub project: String,
    pub mounts: Vec<Mount>,
    /// the networks it is attached to (by name)
    pub networks: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Image {
    pub id: String,
    pub tags: Vec<String>,
    pub size: u64,
    pub created: i64,
}

#[derive(Clone, Debug, Default)]
pub struct Volume {
    pub name: String,
    pub driver: String,
    pub kind: String,
    pub device: String,
    pub mountpoint: String,
    pub created: Option<i64>,
    pub options: BTreeMap<String, String>,
    pub anonymous: bool,
    pub project: String,
}

#[derive(Clone, Debug, Default)]
pub struct Network {
    pub id: String,
    pub name: String,
    pub driver: String,
    pub scope: String,
    pub internal: bool,
    pub created: Option<i64>,
    /// one of the engine's own networks (bridge, host, none; podman's "podman"): never deleted
    pub builtin: bool,
}

/// The networks every engine makes itself and refuses to delete.
pub const BUILTIN_NETWORKS: [&str; 4] = ["bridge", "host", "none", "podman"];

/// What one prune removed: how many things and the space it freed (bytes; networks free none).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pruned {
    pub count: u64,
    pub space: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Usage {
    pub count: u64,
    pub active: u64,
    pub size: u64,
    pub reclaimable: u64,
}

#[derive(Clone, Debug, Default)]
pub struct DiskUsage {
    pub images: Usage,
    pub containers: Usage,
    pub volumes: Usage,
    pub build_cache: Usage,
    /// volume name -> size (-1: not measured)
    pub volume_sizes: HashMap<String, i64>,
    /// what pruning only the dangling (untagged) unused images would free
    pub dangling: u64,
    /// the engine lists a build cache (Podman's compat API has none)
    pub has_build_cache: bool,
}

#[derive(Clone, Debug, Default)]
pub struct FileEntry {
    pub name: String,
    pub dir: bool,
    pub link: bool,
    pub size: Option<u64>,
    pub mtime: Option<i64>,
    pub mode: Option<u32>,
    pub perms: String,
    pub owner: String,
}

#[derive(Clone, Debug, Default)]
pub struct Listing {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<FileEntry>,
    pub partial: bool,
    pub read_only: bool,
    pub note: String,
}

pub struct FileData {
    pub path: String,
    pub content: String,
    pub mode: u32,
    pub owner: String,
}

#[derive(Clone, Debug, Default)]
pub struct RunInput {
    pub image: String,
    pub name: String,
    pub ports: String,
    pub env: String,
    pub volumes: String,
    pub command: String,
    pub restart: String,
    pub interactive: bool,
    pub auto_remove: bool,
}

#[derive(Clone, Debug, Default)]
pub struct VolumeInput {
    pub kind: String,
    pub name: String,
    pub path: String,
    pub server: String,
    pub username: String,
    pub password: String,
    pub domain: String,
    pub options: String,
    pub labels: String,
}

/// An image pull and its progress.
#[derive(Clone, Debug, Default)]
pub struct Pull {
    pub id: String,
    pub host_id: String,
    pub image: String,
    pub state: String,
    pub status: String,
    pub current: u64,
    pub total: u64,
    pub layer_count: usize,
    pub layers_done: usize,
    pub error: Option<String>,
    pub layers: HashMap<String, (u64, u64, bool)>,
}

pub struct PullJob {
    pub data: Mutex<Pull>,
    pub cancel: Arc<AtomicBool>,
    pub done: Mutex<Option<R<()>>>,
}

pub fn pulls(engine: &Engine) -> &'static Mutex<Vec<Arc<PullJob>>> {
    static D: OnceLock<Mutex<Vec<Arc<PullJob>>>> = OnceLock::new();
    static P: OnceLock<Mutex<Vec<Arc<PullJob>>>> = OnceLock::new();
    if engine.key == "podman" { P.get_or_init(|| Mutex::new(Vec::new())) } else { D.get_or_init(|| Mutex::new(Vec::new())) }
}

/// Container names and ids, image ids or references, for an API path.
pub fn check_ref(value: &str, what: &str) -> R<String> {
    let ok = !value.is_empty()
        && value.len() <= 256
        && value.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && value.chars().all(|c| c.is_ascii_alphanumeric() || "_.:@/-".contains(c));
    if ok {
        Ok(enc(value))
    } else {
        fail(400, format!("Invalid {} id.", what.to_lowercase()))
    }
}

pub fn check_volume(value: &str) -> R<String> {
    let ok = !value.is_empty() && value.len() <= 255 && value.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) && value.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
    if ok {
        Ok(enc(value))
    } else {
        fail(400, "A volume name may only use letters, digits, \"_\", \".\" and \"-\", and starts with a letter or digit.")
    }
}

/// "nginx" -> "nginx:latest": without a tag the API would pull every tag of the image.
pub fn image_ref(value: &str) -> R<String> {
    let image = value.trim();
    if image.is_empty() || image.contains(char::is_whitespace) || image.starts_with('-') || image.len() > 512 {
        return fail(400, "Image name is required, e.g. nginx or nginx:1.27-alpine.");
    }
    if image.contains('@') {
        return Ok(image.to_string());
    }
    let last = image.rsplit('/').next().unwrap_or(image);
    Ok(if last.contains(':') { image.to_string() } else { format!("{image}:latest") })
}

/// Normalizes an absolute path of a container (legacy remotePath).
pub fn remote_path(value: &str) -> R<String> {
    if !value.starts_with('/') || value.contains('\0') || value.len() > 4096 {
        return fail(400, "Path must be an absolute remote path.");
    }
    let mut parts: Vec<&str> = Vec::new();
    for p in value.split('/') {
        match p {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            x => parts.push(x),
        }
    }
    Ok(format!("/{}", parts.join("/")))
}

pub fn dirname(p: &str) -> String {
    match p.rsplit_once('/') {
        Some(("", _)) | None => "/".into(),
        Some((d, _)) => d.to_string(),
    }
}

pub fn basename(p: &str) -> String {
    p.rsplit('/').next().unwrap_or("").to_string()
}

pub fn perm_string(mode: u32, dir: bool, link: bool) -> String {
    let chars = ['r', 'w', 'x'];
    let bits: String = (0..9).map(|i| if mode & (1 << (8 - i)) != 0 { chars[i % 3] } else { '-' }).collect();
    format!("{}{bits}", if link { 'l' } else if dir { 'd' } else { '-' })
}

/// Splits a command line like a shell (quotes group words), as legacy splitArgs.
pub fn split_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    let mut chars = text.chars().peekable();
    let mut joined = false;
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            if let Some(s) = cur.take() {
                out.push(s);
            }
            joined = false;
            continue;
        }
        let piece = if c == '"' || c == '\'' {
            let mut s = String::new();
            for d in chars.by_ref() {
                if d == c {
                    break;
                }
                s.push(d);
            }
            s
        } else {
            let mut s = String::from(c);
            while let Some(&d) = chars.peek() {
                if d.is_whitespace() || d == '"' || d == '\'' {
                    break;
                }
                s.push(d);
                chars.next();
            }
            s
        };
        match (&mut cur, joined) {
            (Some(s), true) => s.push_str(&piece),
            _ => cur = Some(piece),
        }
        joined = true;
    }
    if let Some(s) = cur {
        out.push(s);
    }
    out
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn parse_time(text: &str) -> Option<i64> {
    // 2024-05-01T10:20:30.123456789Z or with an offset
    let t = text.trim();
    if t.len() < 19 {
        return None;
    }
    let num = |a: usize, b: usize| t.get(a..b).and_then(|x| x.parse::<i64>().ok());
    let (y, mo, d, h, mi, se) = (num(0, 4)?, num(5, 7)?, num(8, 10)?, num(11, 13)?, num(14, 16)?, num(17, 19)?);
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    let mut secs = days * 86400 + h * 3600 + mi * 60 + se;
    let rest = &t[19..];
    let rest = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(off) = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-')) {
        let sign = if rest.starts_with('+') { 1 } else { -1 };
        let oh = off.get(0..2).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        let om = off.get(3..5).and_then(|x| x.parse::<i64>().ok()).unwrap_or(0);
        secs -= sign * (oh * 3600 + om * 60);
    }
    Some(secs * 1000)
}

fn volume_of(v: &Value) -> Volume {
    let map = |k: &str| -> BTreeMap<String, String> {
        v.get(k).and_then(|x| x.as_object()).map(|o| o.iter().map(|(a, b)| (a.clone(), b.as_str().map(String::from).unwrap_or_else(|| b.to_string()))).collect()).unwrap_or_default()
    };
    let options = map("Options");
    let labels = map("Labels");
    let driver = s(v, "Driver");
    let typ = options.get("type").cloned().unwrap_or_default().to_lowercase();
    let o = options.get("o").cloned().unwrap_or_default();
    let kind = if driver != "local" {
        driver.clone()
    } else if typ.starts_with("nfs") {
        "nfs".into()
    } else if typ.starts_with("cifs") || typ.starts_with("smb") {
        "cifs".into()
    } else if o.split(',').any(|x| x == "bind") {
        "bind".into()
    } else {
        "local".into()
    };
    let name = s(v, "Name");
    Volume {
        anonymous: name.len() == 64 && name.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
        project: labels.get("com.docker.compose.project").or_else(|| labels.get("io.podman.compose.project")).cloned().unwrap_or_default(),
        name,
        driver,
        kind,
        device: options.get("device").cloned().unwrap_or_default(),
        mountpoint: s(v, "Mountpoint"),
        created: parse_time(&s(v, "CreatedAt")),
        options,
    }
}

/// "8080:80", "80", "127.0.0.1:8080:80/udp" -> an ExposedPorts key and a PortBindings entry.
fn parse_port(spec: &str) -> R<(String, Value)> {
    let bad = || ApiError::new(400, format!("Port \"{spec}\" must look like 8080:80, 80 or 127.0.0.1:8080:80/udp."));
    let mut sp = spec.split('/');
    let main = sp.next().unwrap_or("");
    let proto = sp.next().unwrap_or("tcp");
    if sp.next().is_some() {
        return Err(bad());
    }
    let mut parts: Vec<&str> = main.split(':').collect();
    let container = parts.pop().unwrap_or("");
    let host_port = if parts.is_empty() { "" } else { parts.pop().unwrap_or("") };
    let ip = parts.join(":").trim_start_matches('[').trim_end_matches(']').to_string();
    let port = |v: &str| !v.is_empty() && v.len() <= 5 && v.chars().all(|c| c.is_ascii_digit()) && (1..=65535).contains(&v.parse::<u32>().unwrap_or(0));
    if !port(container) || (!host_port.is_empty() && !port(host_port)) || !["tcp", "udp", "sctp"].contains(&proto) {
        return Err(bad());
    }
    Ok((format!("{container}/{proto}"), json!({ "HostIp": ip, "HostPort": host_port })))
}

impl Host {
    #[allow(clippy::too_many_arguments)]
    fn new(id: &str, engine: &'static Engine, dial: Dialer, via: String, info: Info, reach: Reach, server: Option<Server>, ssh: Option<Arc<SshConn>>) -> Arc<Host> {
        Arc::new(Host {
            id: id.to_string(),
            engine,
            dial,
            via,
            info: Mutex::new(info),
            reach,
            server,
            ssh,
            alive: AtomicBool::new(true),
            revision: AtomicU64::new(0),
            helpers: Mutex::new(HashMap::new()),
            helper_lock: Mutex::new(()),
            events: Mutex::new(None),
            no_build_cache: AtomicBool::new(false),
        })
    }

    pub fn info(&self) -> Info {
        self.info.lock().unwrap().clone()
    }

    fn check(&self) -> R<()> {
        if !self.alive.load(Ordering::Relaxed) {
            return fail(409, format!("Not connected to {}. Click Connect first.", self.engine.name));
        }
        Ok(())
    }

    pub fn request(&self, method: &str, path: &str, body: Body, timeout: u64, stream: bool) -> R<Response> {
        self.check()?;
        http::request(&self.dial, method, path, body, opts(self.engine, timeout, stream))
    }

    pub fn get(&self, path: &str) -> R<Value> {
        self.request("GET", path, Body::Empty, 120, false)?.json()
    }

    fn post(&self, path: &str, body: Option<Value>, timeout: u64) -> R<Value> {
        self.request("POST", path, body.map(Body::Json).unwrap_or(Body::Empty), timeout, false)?.json()
    }

    fn delete(&self, path: &str, timeout: u64) -> R<Value> {
        self.request("DELETE", path, Body::Empty, timeout, false)?.json()
    }

    pub fn ping(&self) -> R<Info> {
        let info = ping(&self.dial, self.engine)?;
        *self.info.lock().unwrap() = info.clone();
        Ok(info)
    }

    /// Ends the connection (the helpers it made are removed first, still worth a try).
    pub fn close(&self) {
        let helpers: Vec<String> = self.helpers.lock().unwrap().drain().map(|(_, h)| h.cid).collect();
        if self.alive.load(Ordering::Relaxed) {
            for cid in helpers {
                if let Ok(r) = check_ref(&cid, "Container") {
                    let _ = self.delete(&format!("/containers/{r}?force=1"), 10);
                }
            }
        }
        self.alive.store(false, Ordering::Relaxed);
        if let Some(c) = self.events.lock().unwrap().take() {
            c.store(true, Ordering::Relaxed);
        }
        if let Some(c) = &self.ssh {
            c.close();
        }
        for job in pulls(self.engine).lock().unwrap().iter() {
            if job.data.lock().unwrap().host_id == self.id {
                job.cancel.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Docker's event stream: calls `changed` for each change of a container, an image, a volume or a network, until the
    /// stream ends. Our own file manager's exec / archive calls are left out.
    pub fn watch_events(&self, changed: &dyn Fn()) -> R<()> {
        let filters = enc(&json!({ "type": ["container", "image", "volume", "network"] }).to_string());
        let res = self.request("GET", &format!("/events?filters={filters}"), Body::Empty, 20, true)?;
        *self.events.lock().unwrap() = Some(res.cancel_handle());
        let alive = &self.alive;
        res.lines(|line| {
            if let Ok(ev) = serde_json::from_str::<Value>(line) {
                let action = ev.get("Action").or_else(|| ev.get("status")).and_then(|x| x.as_str()).unwrap_or("");
                let quiet = ["exec", "archive-path", "extract-to-dir", "attach", "detach", "resize", "top", "copy", "commit", "mount", "unmount", "sync"].iter().any(|q| action.starts_with(q));
                if !quiet {
                    self.revision.fetch_add(1, Ordering::Relaxed);
                    changed();
                }
            }
            alive.load(Ordering::Relaxed)
        })
    }

    // ----- containers -----

    pub fn containers(&self) -> R<Vec<Container>> {
        let list = self.get("/containers/json?all=1")?;
        let mut out = Vec::new();
        for c in list.as_array().cloned().unwrap_or_default() {
            if c.pointer(&format!("/Labels/{}", HELPER_LABEL.replace('/', "~1"))).is_some() {
                continue;
            }
            let id = s(&c, "Id");
            let name = c.get("Names").and_then(|n| n.get(0)).and_then(|n| n.as_str()).unwrap_or("").trim_start_matches('/').to_string();
            let labels = c.get("Labels").cloned().unwrap_or(Value::Null);
            let project = labels.get("com.docker.compose.project").or_else(|| labels.get("io.podman.compose.project")).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let mut ports: Vec<(u64, u64, String)> = Vec::new();
            for p in c.get("Ports").and_then(|p| p.as_array()).cloned().unwrap_or_default() {
                ports.push((p.get("PublicPort").and_then(|x| x.as_u64()).unwrap_or(0), p.get("PrivatePort").and_then(|x| x.as_u64()).unwrap_or(0), s(&p, "Type")));
            }
            ports.sort();
            let mut seen = Vec::new();
            let mut list_ports = Vec::new();
            for (public, private, kind) in ports {
                let text = if public > 0 { format!("{public}:{private}/{kind}") } else { format!("{private}/{kind}") };
                if seen.contains(&text) {
                    continue;
                }
                seen.push(text.clone());
                list_ports.push(Port { text, public: (public > 0).then_some(public) });
            }
            let mounts = c
                .get("Mounts")
                .and_then(|m| m.as_array())
                .cloned()
                .unwrap_or_default()
                .iter()
                .map(|m| Mount { kind: s(m, "Type"), name: s(m, "Name"), destination: s(m, "Destination"), rw: m.get("RW").and_then(|x| x.as_bool()) != Some(false) })
                .collect();
            let mut networks: Vec<String> = c.pointer("/NetworkSettings/Networks").and_then(|n| n.as_object()).map(|o| o.keys().cloned().collect()).unwrap_or_default();
            networks.sort();
            out.push(Container {
                networks,
                name: if name.is_empty() { id.chars().take(12).collect() } else { name },
                image: s(&c, "Image"),
                image_id: s(&c, "ImageID"),
                created: c.get("Created").and_then(|x| x.as_i64()).unwrap_or(0) * 1000,
                state: s(&c, "State"),
                status: s(&c, "Status"),
                ports: list_ports,
                project,
                mounts,
                id,
            });
        }
        Ok(out)
    }

    pub fn inspect(&self, cid: &str) -> R<Value> {
        self.get(&format!("/containers/{}/json", check_ref(cid, "Container")?))
    }

    /// One reading of `docker stats` (CPU %, memory) of a running container.
    pub fn stats(&self, cid: &str) -> R<Value> {
        self.request("GET", &format!("/containers/{}/stats?stream=false", check_ref(cid, "Container")?), Body::Empty, 30, false)?.json()
    }

    pub fn container_action(&self, cid: &str, action: &str) -> R<()> {
        if !["start", "stop", "restart", "pause", "unpause", "kill"].contains(&action) {
            return fail(404, "Unknown action.");
        }
        self.request("POST", &format!("/containers/{}/{action}", check_ref(cid, "Container")?), Body::Empty, 70, false)?.bytes(1 << 20)?;
        Ok(())
    }

    /// `docker rm`: `force` stops a running one first (-f), `volumes` also removes its anonymous volumes (-v).
    pub fn remove_container(&self, cid: &str, force: bool, volumes: bool) -> R<()> {
        self.delete(&format!("/containers/{}?force={}&v={}", check_ref(cid, "Container")?, force as u8, volumes as u8), 120)?;
        Ok(())
    }

    /// `docker container prune`: every stopped container.
    pub fn prune_containers(&self) -> R<Pruned> {
        let r = self.post("/containers/prune", None, 300)?;
        Ok(Pruned { count: r.get("ContainersDeleted").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0) as u64, space: r.get("SpaceReclaimed").and_then(|x| x.as_u64()).unwrap_or(0) })
    }

    /// Creates a container, pulling its image first when the engine doesn't have it.
    fn create(&self, body: &Value, name: &str) -> R<Value> {
        let path = if name.is_empty() { "/containers/create".to_string() } else { format!("/containers/create?name={}", enc(name)) };
        match self.post(&path, Some(body.clone()), 120) {
            Ok(v) => Ok(v),
            Err(e) if e.status == 404 && { let m = e.message.to_lowercase(); m.contains("no such image") || m.contains("image not known") } => {
                let image = body.get("Image").and_then(|x| x.as_str()).unwrap_or("").to_string();
                let job = start_pull(self.engine, &self.id, &image)?;
                self.run_pull(&job)?;
                self.post(&path, Some(body.clone()), 120)
            }
            Err(e) => Err(e),
        }
    }

    /// Like `docker run -d`: create (pulling the image first if it is missing), then start.
    pub fn run(&self, input: &RunInput) -> R<(String, Vec<String>)> {
        let image = image_ref(&input.image)?;
        let name = input.name.trim();
        if !name.is_empty() {
            let ok = name.len() <= 128 && name.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) && name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c));
            if !ok {
                return fail(400, "Name may only use letters, digits, \"_\", \".\" and \"-\".");
            }
        }
        let mut exposed = serde_json::Map::new();
        let mut bindings = serde_json::Map::new();
        for spec in input.ports.split(|c: char| c.is_whitespace() || c == ',').filter(|x| !x.is_empty()) {
            let (key, binding) = parse_port(spec)?;
            exposed.insert(key.clone(), json!({}));
            bindings.entry(key).or_insert_with(|| json!([])).as_array_mut().unwrap().push(binding);
        }
        let mut env = Vec::new();
        for line in input.env.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let key = line.split('=').next().unwrap_or("");
            let ok = line.contains('=') && key.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
            if !ok {
                return fail(400, format!("Environment line \"{line}\" must look like KEY=value."));
            }
            env.push(line.to_string());
        }
        let binds: Vec<String> = input.volumes.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        for b in &binds {
            let ok = b.char_indices().any(|(i, c)| c == ':' && i > 0 && b[i + 1..].starts_with('/'));
            if !ok {
                return fail(400, format!("Volume \"{b}\" must look like /host/path:/container/path or volume-name:/path."));
            }
        }
        let restart = if ["no", "always", "unless-stopped", "on-failure"].contains(&input.restart.as_str()) { input.restart.clone() } else { "no".into() };
        let cmd = split_args(&input.command);
        let mut body = json!({
            "Image": image,
            "Env": env,
            "ExposedPorts": exposed,
            "Tty": input.interactive,
            "OpenStdin": input.interactive,
            "HostConfig": { "PortBindings": bindings, "Binds": binds, "RestartPolicy": { "Name": restart }, "AutoRemove": input.auto_remove && restart == "no" },
        });
        if !cmd.is_empty() {
            body["Cmd"] = json!(cmd);
        }
        let created = self.create(&body, name)?;
        let id = s(&created, "Id");
        if let Err(e) = self.request("POST", &format!("/containers/{}/start", check_ref(&id, "Container")?), Body::Empty, 120, false).and_then(|r| r.bytes(1 << 20)) {
            return fail(e.status, format!("The container was created but did not start: {}", e.message));
        }
        let warnings = created.get("Warnings").and_then(|w| w.as_array()).map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        Ok((id, warnings))
    }

    // ----- images -----

    pub fn images(&self) -> R<Vec<Image>> {
        let list = self.get("/images/json")?;
        Ok(list
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|i| Image {
                id: s(i, "Id"),
                tags: i.get("RepoTags").and_then(|t| t.as_array()).map(|a| a.iter().filter_map(|x| x.as_str()).filter(|t| *t != "<none>:<none>").map(String::from).collect()).unwrap_or_default(),
                size: i.get("Size").and_then(|x| x.as_u64()).unwrap_or(0),
                created: i.get("Created").and_then(|x| x.as_i64()).unwrap_or(0) * 1000,
            })
            .collect())
    }

    pub fn remove_image(&self, id: &str, force: bool) -> R<()> {
        self.delete(&format!("/images/{}?force={}", check_ref(id, "Image")?, force as u8), 120)?;
        Ok(())
    }

    /// `docker image prune`: the dangling (untagged) images no container uses, or with `all` every unused one (-a).
    pub fn prune_images(&self, all: bool) -> R<Pruned> {
        let filters = enc(&json!({ "dangling": [if all { "false" } else { "true" }] }).to_string());
        let r = self.post(&format!("/images/prune?filters={filters}"), None, 300)?;
        let deleted = r.get("ImagesDeleted").and_then(|x| x.as_array()).map(|a| a.iter().filter(|d| d.get("Deleted").is_some_and(|v| !v.is_null())).count()).unwrap_or(0);
        Ok(Pruned { count: deleted as u64, space: r.get("SpaceReclaimed").and_then(|x| x.as_u64()).unwrap_or(0) })
    }

    /// `docker builder prune`: the build cache no build uses. An engine without the API (Podman's compat API)
    /// answers 404: remembered in `no_build_cache`, and said so.
    pub fn prune_build_cache(&self) -> R<Pruned> {
        match self.post("/build/prune", None, 600) {
            Ok(r) => Ok(Pruned { count: r.get("CachesDeleted").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0) as u64, space: r.get("SpaceReclaimed").and_then(|x| x.as_u64()).unwrap_or(0) }),
            Err(e) if e.status == 404 || e.status == 405 || e.status == 501 => {
                self.no_build_cache.store(true, Ordering::Relaxed);
                fail(404, format!("{} has no build cache API.", self.engine.name))
            }
            Err(e) => Err(e),
        }
    }

    // ----- networks -----

    pub fn networks(&self) -> R<Vec<Network>> {
        let list = self.get("/networks")?;
        let mut out: Vec<Network> = list
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|n| {
                let name = s(n, "Name");
                Network {
                    id: s(n, "Id"),
                    builtin: BUILTIN_NETWORKS.contains(&name.as_str()),
                    driver: s(n, "Driver"),
                    scope: s(n, "Scope"),
                    internal: n.get("Internal").and_then(|x| x.as_bool()).unwrap_or(false),
                    created: parse_time(&s(n, "Created")),
                    name,
                }
            })
            .collect();
        out.sort_by(|a, b| b.builtin.cmp(&a.builtin).then_with(|| a.name.cmp(&b.name)));
        Ok(out)
    }

    /// `docker network rm` (by name or id). The built-in ones are refused here already.
    pub fn remove_network(&self, name: &str) -> R<()> {
        let r = check_ref(name, "Network")?;
        if BUILTIN_NETWORKS.contains(&name) {
            return fail(403, format!("{name} is a built-in network and cannot be deleted."));
        }
        self.delete(&format!("/networks/{r}"), 60)?;
        Ok(())
    }

    /// `docker network prune`: every network no container uses (the built-in ones stay).
    pub fn prune_networks(&self) -> R<Pruned> {
        let r = self.post("/networks/prune", None, 300)?;
        Ok(Pruned { count: r.get("NetworksDeleted").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0) as u64, space: 0 })
    }

    /// Runs a pull to its end (the job's progress is updated as it goes).
    pub fn run_pull(&self, job: &Arc<PullJob>) -> R<()> {
        let image = job.data.lock().unwrap().image.clone();
        let result = (|| {
            let res = self.request("POST", &format!("/images/create?fromImage={}", enc(&image)), Body::Empty, 60, true)?;
            let cancel = res.cancel_handle();
            let watch = job.cancel.clone();
            // the job's cancel ends the stream
            let stop = Arc::new(AtomicBool::new(false));
            let stop2 = stop.clone();
            std::thread::spawn(move || {
                while !stop2.load(Ordering::Relaxed) {
                    if watch.load(Ordering::Relaxed) {
                        cancel.store(true, Ordering::Relaxed);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(150));
                }
            });
            let mut last = Instant::now();
            let engine = self.engine.key;
            let r = res.lines(|line| {
                if let Ok(msg) = serde_json::from_str::<Value>(line) {
                    pull_progress(&mut job.data.lock().unwrap(), &msg);
                }
                if last.elapsed() > Duration::from_millis(250) {
                    last = Instant::now();
                    super::menu::post_pulls(engine);
                }
                true
            });
            stop.store(true, Ordering::Relaxed);
            r
        })();
        let cancelled = job.cancel.load(Ordering::Relaxed);
        let out = {
            let mut d = job.data.lock().unwrap();
            match (&result, cancelled, d.error.clone()) {
                (_, true, _) => {
                    d.state = "cancelled".into();
                    Err(ApiError::new(400, "The image pull was cancelled."))
                }
                (Err(e), _, err) => {
                    d.state = "error".into();
                    let why = err.unwrap_or_else(|| e.message.clone());
                    d.error = Some(why.clone());
                    Err(ApiError::new(e.status, format!("Could not pull {image}: {why}")))
                }
                (Ok(()), _, Some(err)) => {
                    d.state = "error".into();
                    Err(ApiError::new(400, format!("Could not pull {image}: {err}")))
                }
                (Ok(()), _, None) => {
                    d.state = "done".into();
                    d.current = d.total;
                    Ok(())
                }
            }
        };
        *job.done.lock().unwrap() = Some(out.clone());
        super::menu::post_pulls(self.engine.key);
        out
    }

    // ----- volumes -----

    pub fn volumes(&self) -> R<Vec<Volume>> {
        let v = self.get("/volumes")?;
        let mut list: Vec<Volume> = v.get("Volumes").and_then(|x| x.as_array()).cloned().unwrap_or_default().iter().map(volume_of).collect();
        list.sort_by(|a, b| a.anonymous.cmp(&b.anonymous).then_with(|| a.name.cmp(&b.name)));
        Ok(list)
    }

    pub fn inspect_volume(&self, name: &str) -> R<Value> {
        self.get(&format!("/volumes/{}", check_volume(name)?))
    }

    /// kind: local (the engine's own storage), bind (a folder of the host), nfs or cifs; all use the "local"
    /// driver, whose options are those of mount(8).
    pub fn create_volume(&self, input: &VolumeInput) -> R<Volume> {
        let name = input.name.trim();
        if !name.is_empty() {
            check_volume(name)?;
        }
        let no_comma = |v: &str, label: &str| -> R<String> {
            let v = v.trim();
            if v.contains(|c: char| c == ',' || c.is_whitespace()) {
                return fail(400, format!("{label} cannot contain commas or spaces (they separate the mount options)."));
            }
            Ok(v.to_string())
        };
        let extra = input.options.trim().trim_matches(',').to_string();
        if extra.contains(char::is_whitespace) {
            return fail(400, "Mount options are separated by commas, without spaces.");
        }
        let server = || -> R<String> {
            let v = no_comma(&input.server, "Server")?;
            if v.is_empty() {
                return fail(400, "Server address is required.");
            }
            Ok(v)
        };
        let opts = match input.kind.as_str() {
            "bind" => {
                let dir = input.path.trim();
                if !dir.starts_with('/') {
                    return fail(400, "Host folder must be an absolute path, e.g. /srv/data.");
                }
                let o: Vec<&str> = ["bind", extra.as_str()].into_iter().filter(|x| !x.is_empty()).collect();
                json!({ "type": "none", "o": o.join(","), "device": dir })
            }
            "nfs" => {
                let addr = server()?;
                let exp = input.path.trim();
                if !exp.starts_with('/') {
                    return fail(400, "Export path must start with /, e.g. /exports/data.");
                }
                json!({ "type": "nfs", "o": format!("addr={addr},{}", if extra.is_empty() { "rw,nfsvers=4" } else { &extra }), "device": format!(":{exp}") })
            }
            "cifs" => {
                let addr = server()?;
                let share = input.path.trim().trim_start_matches(['/', '\\']).to_string();
                if share.is_empty() || share.contains(char::is_whitespace) {
                    return fail(400, "Share name is required, e.g. backups (or backups/sub/folder), without spaces.");
                }
                let mut o = vec![format!("addr={addr}")];
                for (key, label, value) in [("username", "Username", &input.username), ("password", "Password", &input.password), ("domain", "Domain", &input.domain)] {
                    let v = no_comma(value, label)?;
                    if !v.is_empty() {
                        o.push(format!("{key}={v}"));
                    }
                }
                o.push(if extra.is_empty() { "vers=3.0,file_mode=0777,dir_mode=0777".into() } else { extra.clone() });
                json!({ "type": "cifs", "o": o.join(","), "device": format!("//{addr}/{}", share.replace('\\', "/")) })
            }
            "local" | "" => {
                if !extra.is_empty() {
                    return fail(400, "Mount options are for a host folder, NFS or CIFS volume.");
                }
                json!({})
            }
            _ => return fail(400, "Unknown volume type."),
        };
        let mut labels = serde_json::Map::new();
        for line in input.labels.lines().map(str::trim).filter(|l| !l.is_empty()) {
            match line.find('=') {
                Some(at) if at >= 1 => {
                    labels.insert(line[..at].trim().to_string(), json!(line[at + 1..].trim()));
                }
                _ => return fail(400, format!("Label \"{line}\" must look like key=value.")),
            }
        }
        let mut body = json!({ "Driver": "local", "DriverOpts": opts, "Labels": labels });
        if !name.is_empty() {
            body["Name"] = json!(name);
        }
        Ok(volume_of(&self.post("/volumes/create", Some(body), 120)?))
    }

    pub fn remove_volume(&self, name: &str, force: bool) -> R<()> {
        check_volume(name)?;
        self.stop_helpers(Some(name));
        self.delete(&format!("/volumes/{}?force={}", check_volume(name)?, force as u8), 120)?;
        Ok(())
    }

    /// Every volume no container uses (Docker 1.42+ needs all=true for named ones; others don't know the filter).
    pub fn prune_volumes(&self) -> R<Pruned> {
        self.stop_helpers(None);
        let filters = enc(&json!({ "all": ["true"] }).to_string());
        let r = match self.post(&format!("/volumes/prune?filters={filters}"), None, 300) {
            Ok(r) => r,
            Err(e) if { let m = e.message.to_lowercase(); m.contains("filter") || m.contains("all") } => self.post("/volumes/prune", None, 300)?,
            Err(e) => return Err(e),
        };
        Ok(Pruned { count: r.get("VolumesDeleted").and_then(|x| x.as_array()).map(|a| a.len()).unwrap_or(0) as u64, space: r.get("SpaceReclaimed").and_then(|x| x.as_u64()).unwrap_or(0) })
    }

    /// `docker system df`: totals per kind and what a prune could free. Docker 29+ sends the totals itself.
    pub fn disk_usage(&self) -> R<DiskUsage> {
        let df = self.request("GET", "/system/df", Body::Empty, 180, false)?.json()?;
        let arr = |k: &str| df.get(k).and_then(|x| x.as_array()).cloned().unwrap_or_default();
        let n = |v: &Value, k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0).max(0.0) as u64;
        let images = arr("Images");
        let containers = arr("Containers");
        let volumes = arr("Volumes");
        let cache = arr("BuildCache");
        let pick = |usage: Option<&Value>, fallback: Usage| -> Usage {
            match usage {
                Some(u) if u.get("TotalSize").and_then(|x| x.as_f64()).is_some() => Usage {
                    count: u.get("TotalCount").and_then(|x| x.as_u64()).unwrap_or(fallback.count),
                    active: u.get("ActiveCount").and_then(|x| x.as_u64()).unwrap_or(fallback.active),
                    size: n(u, "TotalSize"),
                    reclaimable: u.get("Reclaimable").and_then(|x| x.as_u64()).unwrap_or(fallback.reclaimable),
                },
                _ => fallback,
            }
        };
        let unused: Vec<&Value> = images.iter().filter(|i| i.get("Containers").and_then(|x| x.as_i64()).unwrap_or(0) <= 0).collect();
        let untagged = |i: &Value| i.get("RepoTags").and_then(|t| t.as_array()).map(|a| a.iter().all(|t| t.as_str() == Some("<none>:<none>"))).unwrap_or(true);
        let dangling: u64 = unused.iter().filter(|i| untagged(i)).map(|i| n(i, "Size").saturating_sub(n(i, "SharedSize"))).sum();
        let has_build_cache = df.get("BuildCache").is_some_and(|b| b.is_array()) || df.get("BuildCacheUsage").is_some_and(|b| b.is_object());
        let layers = n(&df, "LayersSize");
        let usize_of = |v: &Value| v.pointer("/UsageData/Size").and_then(|x| x.as_i64()).unwrap_or(-1);
        let refs = |v: &Value| v.pointer("/UsageData/RefCount").and_then(|x| x.as_i64()).unwrap_or(-1);
        let mut sizes = HashMap::new();
        for v in &volumes {
            sizes.insert(s(v, "Name"), usize_of(v));
        }
        Ok(DiskUsage {
            images: pick(
                df.get("ImageUsage"),
                Usage {
                    count: images.len() as u64,
                    active: (images.len() - unused.len()) as u64,
                    size: if layers > 0 { layers } else { images.iter().map(|i| n(i, "Size")).sum() },
                    reclaimable: unused.iter().map(|i| n(i, "Size").saturating_sub(n(i, "SharedSize"))).sum(),
                },
            ),
            containers: pick(
                df.get("ContainerUsage"),
                Usage {
                    count: containers.len() as u64,
                    active: containers.iter().filter(|c| s(c, "State") == "running").count() as u64,
                    size: containers.iter().map(|c| n(c, "SizeRw")).sum(),
                    reclaimable: containers.iter().filter(|c| s(c, "State") != "running").map(|c| n(c, "SizeRw")).sum(),
                },
            ),
            volumes: pick(
                df.get("VolumeUsage"),
                Usage {
                    count: volumes.len() as u64,
                    active: volumes.iter().filter(|v| refs(v) > 0).count() as u64,
                    size: volumes.iter().map(|v| usize_of(v).max(0) as u64).sum(),
                    reclaimable: volumes.iter().filter(|v| refs(v) == 0).map(|v| usize_of(v).max(0) as u64).sum(),
                },
            ),
            build_cache: pick(
                df.get("BuildCacheUsage"),
                Usage {
                    count: cache.len() as u64,
                    active: cache.iter().filter(|b| b.get("InUse").and_then(|x| x.as_bool()).unwrap_or(false)).count() as u64,
                    size: cache.iter().map(|b| n(b, "Size")).sum(),
                    reclaimable: cache.iter().filter(|b| !b.get("InUse").and_then(|x| x.as_bool()).unwrap_or(false) && !b.get("Shared").and_then(|x| x.as_bool()).unwrap_or(false)).map(|b| n(b, "Size")).sum(),
                },
            ),
            volume_sizes: sizes,
            dangling,
            has_build_cache,
        })
    }

    // ----- the helper containers of volumes -----

    fn start_helper(&self, binds: Vec<String>, cmd: Vec<&str>) -> R<String> {
        let body = json!({ "Image": HELPER_IMAGE, "Cmd": cmd, "Labels": { HELPER_LABEL: "1" }, "HostConfig": { "Binds": binds, "NetworkMode": "none" } });
        let created = self.create(&body, "")?;
        let id = s(&created, "Id");
        let r = check_ref(&id, "Container")?;
        if let Err(e) = self.request("POST", &format!("/containers/{r}/start"), Body::Empty, 120, false).and_then(|x| x.bytes(1 << 20)) {
            let _ = self.delete(&format!("/containers/{r}?force=1"), 30);
            return fail(e.status, format!("The helper container did not start: {}", e.message));
        }
        Ok(id)
    }

    /// A one-off helper: runs `cmd` to the end, then is removed. Fails with its output.
    fn run_helper(&self, binds: Vec<String>, cmd: Vec<&str>, what: &str) -> R<()> {
        let cid = self.start_helper(binds, cmd)?;
        let r = check_ref(&cid, "Container")?;
        let result = (|| {
            let w = self.post(&format!("/containers/{r}/wait"), None, 0)?;
            let code = w.get("StatusCode").and_then(|x| x.as_i64()).unwrap_or(-1);
            if code == 0 {
                return Ok(());
            }
            let mut output = String::new();
            if let Ok(res) = self.request("GET", &format!("/containers/{r}/logs?stdout=1&stderr=1&tail=20"), Body::Empty, 30, true) {
                if let Ok(raw) = res.bytes(1 << 20) {
                    let mut cur = std::io::Cursor::new(raw.clone());
                    let mut parts = Vec::new();
                    while let Ok(Some((_, p))) = http::read_frame(&mut cur) {
                        parts.extend(p);
                    }
                    let text = String::from_utf8_lossy(if parts.is_empty() { &raw } else { &parts }).trim().to_string();
                    output = text.lines().last().unwrap_or("").to_string();
                }
            }
            let failure = w.pointer("/Error/Message").and_then(|x| x.as_str()).unwrap_or("").to_string();
            fail(400, format!("Could not {what}: {}", if !output.is_empty() { output } else if !failure.is_empty() { failure } else { format!("exit code {code}") }))
        })();
        let _ = self.delete(&format!("/containers/{r}?force=1"), 30);
        result
    }

    /// Runs `f(helper id)` with the volume mounted at /volume in a running helper (made on first use, reused,
    /// removed after 10 idle minutes). The file manager of a volume goes through here.
    pub fn with_volume<T>(&self, name: &str, f: impl FnOnce(&str) -> R<T>) -> R<T> {
        check_volume(name)?;
        self.check()?;
        let cid = {
            let _guard = self.helper_lock.lock().unwrap();
            let existing = self.helpers.lock().unwrap().get(name).map(|h| (h.cid.clone(), h.busy, h.checked));
            let mut cid = None;
            if let Some((c, busy, checked)) = existing {
                if busy > 0 || checked.elapsed() < HELPER_CHECK {
                    cid = Some(c);
                } else {
                    let running = self.inspect(&c).ok().is_some_and(|i| i.pointer("/State/Running").and_then(|x| x.as_bool()) == Some(true) && i.pointer("/State/Paused").and_then(|x| x.as_bool()) != Some(true));
                    if running {
                        if let Some(h) = self.helpers.lock().unwrap().get_mut(name) {
                            h.checked = Instant::now();
                        }
                        cid = Some(c);
                    } else {
                        self.helpers.lock().unwrap().remove(name);
                        let _ = self.delete(&format!("/containers/{}?force=1", enc(&c)), 30);
                    }
                }
            }
            match cid {
                Some(c) => c,
                None => {
                    let c = self.start_helper(vec![format!("{name}:{VOLUME_ROOT}")], vec!["sleep", "86400"])?;
                    self.helpers.lock().unwrap().insert(name.to_string(), Helper { cid: c.clone(), checked: Instant::now(), used: Instant::now(), busy: 0 });
                    c
                }
            }
        };
        if let Some(h) = self.helpers.lock().unwrap().get_mut(name) {
            h.busy += 1;
        }
        let out = f(&cid);
        if let Some(h) = self.helpers.lock().unwrap().get_mut(name) {
            h.busy = h.busy.saturating_sub(1);
            h.used = Instant::now();
        }
        out
    }

    /// Removes helpers idle for 10 minutes (called now and then by the host's watcher).
    pub fn reap_helpers(&self) {
        let idle: Vec<(String, String)> = self.helpers.lock().unwrap().iter().filter(|(_, h)| h.busy == 0 && h.used.elapsed() > HELPER_IDLE).map(|(k, h)| (k.clone(), h.cid.clone())).collect();
        for (k, cid) in idle {
            self.helpers.lock().unwrap().remove(&k);
            let _ = self.delete(&format!("/containers/{}?force=1", enc(&cid)), 30);
        }
    }

    /// The helpers of the host (of one volume): they hold the volume, so they go before it is deleted or pruned.
    fn stop_helpers(&self, name: Option<&str>) {
        let _guard = self.helper_lock.lock().unwrap();
        let gone: Vec<String> = {
            let mut h = self.helpers.lock().unwrap();
            let keys: Vec<String> = h.keys().filter(|k| name.is_none_or(|n| n == k.as_str())).cloned().collect();
            keys.iter().filter_map(|k| h.remove(k)).map(|x| x.cid).collect()
        };
        for cid in gone {
            let _ = self.delete(&format!("/containers/{}?force=1", enc(&cid)), 30);
        }
    }

    /// Helpers a previous run left behind.
    pub fn remove_leftover_helpers(&self) {
        let filters = enc(&json!({ "label": [HELPER_LABEL] }).to_string());
        if let Ok(list) = self.get(&format!("/containers/json?all=1&filters={filters}")) {
            let mine: Vec<String> = self.helpers.lock().unwrap().values().map(|h| h.cid.clone()).collect();
            for c in list.as_array().cloned().unwrap_or_default() {
                let id = s(&c, "Id");
                if !mine.contains(&id) {
                    let _ = self.delete(&format!("/containers/{}?force=1", enc(&id)), 20);
                }
            }
        }
    }

    /// A .tar.gz of everything in the volume, written to `dest` while busybox tar makes it.
    pub fn backup_volume(&self, name: &str, dest: &std::path::Path) -> R<u64> {
        self.with_volume(name, |cid| {
            let mut file = crate::os::fs::File::create(dest).map_err(|e| ApiError::new(400, format!("Cannot write {}: {e}", dest.display())))?;
            let (code, stderr, bytes) = self.exec_stream(cid, &["tar", "-czf", "-", "-C", VOLUME_ROOT, "."], &mut |data| file.write_all(data).is_ok());
            let code = code?;
            if code != 0 {
                drop(file);
                let _ = crate::os::fs::remove_file(dest);
                return fail(400, if stderr.trim().is_empty() { format!("tar exited with code {code}") } else { stderr.trim().to_string() });
            }
            Ok(bytes)
        })
    }

    /// Unpacks a .tar or .tar.gz into the volume. replace: empty it first.
    pub fn restore_volume(&self, name: &str, src: &std::path::Path, replace: bool) -> R<()> {
        let mut head = [0u8; 512];
        let mut f = crate::os::fs::File::open(src).map_err(|e| ApiError::new(400, format!("Cannot read {}: {e}", src.display())))?;
        let n = f.read(&mut head).unwrap_or(0);
        if n == 0 {
            return fail(400, "The archive is empty.");
        }
        let gzip = n >= 2 && head[0] == 0x1f && head[1] == 0x8b;
        if !gzip && n >= 262 && &head[257..262] != b"ustar" {
            return fail(400, "That is not a .tar or .tar.gz archive.");
        }
        if gzip {
            // checked whole before anything is emptied: a damaged, cut or not-a-tar .gz must not cost the volume
            let test = Command::new("gzip").arg("-t").arg(src).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().map_err(|e| ApiError::new(400, format!("gzip is needed to unpack a .tar.gz: {e}")))?;
            if !test.success() {
                return fail(400, "The .tar.gz is damaged or cut short (gzip -t failed). The volume was not touched.");
            }
            let mut child = Command::new("gzip").arg("-dc").arg(src).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| ApiError::new(400, format!("gzip is needed to unpack a .tar.gz: {e}")))?;
            let mut inner = [0u8; 512];
            let mut got = 0;
            if let Some(mut o) = child.stdout.take() {
                while got < inner.len() {
                    match o.read(&mut inner[got..]) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => got += k,
                    }
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            if got < 262 || &inner[257..262] != b"ustar" {
                return fail(400, "That .gz file does not hold a tar archive. The volume was not touched.");
            }
        }
        self.with_volume(name, |cid| {
            if replace {
                self.sh(cid, "cd -- \"$1\" && rm -rf -- ..?* .[!.]* *; [ -z \"$(ls -A)\" ] || { echo \"Could not empty the volume.\" >&2; exit 1; }", &[VOLUME_ROOT], "empty the volume")?;
            }
            let body: Box<dyn Read + Send> = if gzip {
                // unpacked here: the engine is given a plain tar
                let child = Command::new("gzip").arg("-dc").arg(src).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| ApiError::new(400, format!("gzip is needed to unpack a .tar.gz: {e}")))?;
                Box::new(ChildReader(child))
            } else {
                Box::new(crate::os::fs::File::open(src).map_err(|e| ApiError::new(400, e.to_string()))?)
            };
            match self.request("PUT", &format!("/containers/{}/archive?path={}", check_ref(cid, "Container")?, enc(VOLUME_ROOT)), Body::Stream(body, "application/x-tar"), 0, false).and_then(|r| r.bytes(1 << 20)) {
                Ok(_) => Ok(()),
                Err(e) => {
                    let m = e.message.to_lowercase();
                    if ["gzip", "header", "invalid", "unexpected eof"].iter().any(|x| m.contains(x)) {
                        fail(400, format!("The archive could not be unpacked: {}", e.message))
                    } else {
                        Err(e)
                    }
                }
            }
        })
    }

    /// A new local volume with a copy of everything in `name` (cp -a keeps owners, modes and links).
    pub fn clone_volume(&self, name: &str, target: &str) -> R<Volume> {
        check_volume(name)?;
        let to = target.trim();
        check_volume(to)?;
        if to == name {
            return fail(400, "Choose another name for the copy.");
        }
        let source = self.inspect_volume(name)?;
        match self.inspect_volume(to) {
            Ok(_) => return fail(409, format!("A volume named {to} already exists.")),
            Err(e) if e.status == 404 => {}
            Err(e) => return Err(e),
        }
        let labels: serde_json::Map<String, Value> = source
            .get("Labels")
            .and_then(|l| l.as_object())
            .map(|o| o.iter().filter(|(k, _)| !k.starts_with("com.docker.compose.") && !k.starts_with("io.podman.compose.")).map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        self.post("/volumes/create", Some(json!({ "Name": to, "Driver": "local", "Labels": labels })), 120)?;
        if let Err(e) = self.run_helper(vec![format!("{name}:/from:ro"), format!("{to}:/to")], vec!["cp", "-a", "/from/.", "/to/"], "copy the volume") {
            let _ = self.delete(&format!("/volumes/{}?force=1", enc(to)), 60);
            return Err(e);
        }
        Ok(volume_of(&self.inspect_volume(to)?))
    }

    // ----- exec without a terminal -----

    /// Runs `cmd` in a running container and hands its stdout to `out` as it comes. (exit code, stderr, bytes)
    fn exec_stream(&self, cid: &str, cmd: &[&str], out: &mut dyn FnMut(&[u8]) -> bool) -> (R<i64>, String, u64) {
        let mut stderr = String::new();
        let mut bytes = 0u64;
        let r = (|| {
            let exec = self.post(&format!("/containers/{}/exec", check_ref(cid, "Container")?), Some(json!({ "AttachStdout": true, "AttachStderr": true, "Tty": false, "Cmd": cmd })), 60)?;
            let eid = s(&exec, "Id");
            let mut stream = http::hijack(&self.dial, &format!("/exec/{}/start", check_ref(&eid, "Exec")?), &json!({ "Detach": false, "Tty": false }), self.engine.name)?;
            loop {
                match http::read_frame(&mut stream) {
                    Ok(Some((2, p))) => {
                        stderr.push_str(&String::from_utf8_lossy(&p));
                        if stderr.len() > 8000 {
                            let mut cut = stderr.len() - 8000;
                            while !stderr.is_char_boundary(cut) {
                                cut += 1;
                            }
                            stderr.replace_range(..cut, "");
                        }
                    }
                    Ok(Some((_, p))) => {
                        bytes += p.len() as u64;
                        if !out(&p) {
                            break;
                        }
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
            drop(stream);
            let info = self.get(&format!("/exec/{}/json", check_ref(&eid, "Exec")?))?;
            Ok(info.get("ExitCode").and_then(|x| x.as_i64()).unwrap_or(-1))
        })();
        (r, stderr, bytes)
    }

    fn exec_capture(&self, cid: &str, cmd: &[&str], limit: usize) -> R<(String, String, i64)> {
        let mut out = Vec::new();
        let mut too_much = false;
        let (code, stderr, _) = self.exec_stream(cid, cmd, &mut |d| {
            out.extend_from_slice(d);
            if out.len() > limit {
                too_much = true;
                return false;
            }
            true
        });
        if too_much {
            return fail(413, "The command printed too much.");
        }
        Ok((String::from_utf8_lossy(&out).into_owned(), stderr.trim().to_string(), code?))
    }

    /// A POSIX sh script with arguments ($1, $2, ...), for the file operations the API doesn't have.
    /// 409: the container is not running; 424: it has no shell.
    fn sh(&self, cid: &str, script: &str, args: &[&str], what: &str) -> R<String> {
        let mut cmd = vec!["sh", "-c", script, "sh"];
        cmd.extend_from_slice(args);
        let (stdout, stderr, code) = match self.exec_capture(cid, &cmd, 32 * 1024 * 1024) {
            Ok(r) => r,
            Err(e) if e.status == 409 || e.message.to_lowercase().contains("container state improper") || e.message.to_lowercase().contains("is not running") => {
                return fail(409, format!("The container is not running. Start it to {what}."));
            }
            Err(e) => return Err(e),
        };
        if code == 126 || code == 127 {
            return fail(424, format!("This container has no shell or tools to {what} ({}).", stderr.lines().next().filter(|l| !l.is_empty()).unwrap_or("sh not found")));
        }
        if code != 0 {
            return fail(400, stderr.lines().filter(|l| !l.is_empty()).last().map(String::from).unwrap_or_else(|| format!("Could not {what} (exit code {code}).")));
        }
        Ok(stdout)
    }

    // ----- files inside a container -----

    /// The X-Docker-Container-Path-Stat of a path (404: it does not exist).
    fn stat(&self, cid: &str, p: &str) -> R<Value> {
        let res = match self.request("HEAD", &format!("/containers/{}/archive?path={}", check_ref(cid, "Container")?, enc(p)), Body::Empty, 30, true) {
            Ok(r) => r,
            Err(e) if e.status == 404 => {
                let m = e.message.to_lowercase();
                return fail(404, if m.contains("container") && !m.contains("path") && !m.contains("file") { e.message } else { format!("{p} does not exist.") });
            }
            Err(e) => return Err(e),
        };
        let header = res.header("X-Docker-Container-Path-Stat").map(String::from);
        let Some(header) = header else { return fail(502, format!("{} did not describe the path.", self.engine.name)) };
        use base64::Engine as _;
        let raw = base64::engine::general_purpose::STANDARD.decode(header.trim()).map_err(|_| ApiError::new(502, "Bad path description."))?;
        serde_json::from_slice(&raw).map_err(|_| ApiError::new(502, "Bad path description."))
    }

    /// Follows a symlink, so opening or saving it reads or changes the file it points to.
    fn resolve(&self, cid: &str, p: &str) -> R<(String, Value)> {
        let st = self.stat(cid, p)?;
        let target = s(&st, "linkTarget");
        if target.is_empty() || target == p {
            return Ok((p.to_string(), st));
        }
        let st2 = self.stat(cid, &target)?;
        Ok((target, st2))
    }

    fn archive(&self, cid: &str, p: &str, timeout: u64) -> R<Response> {
        self.request("GET", &format!("/containers/{}/archive?path={}", check_ref(cid, "Container")?, enc(p)), Body::Empty, timeout, true)
    }

    /// uid / gid of a path: the first tar header of an archive of it is enough.
    fn owner_of(&self, cid: &str, p: &str) -> (u64, u64) {
        let Ok(mut res) = self.archive(cid, p, 30) else { return (0, 0) };
        let mut owner = (0, 0);
        let _ = tar::read(
            &mut res,
            |e| {
                owner = (e.uid, e.gid);
                tar::Take::Stop
            },
            |_, _| false,
            u64::MAX,
        );
        owner
    }

    pub fn list_files(&self, cid: &str, dir: &str, root: &str) -> R<Listing> {
        let p = remote_path(dir)?;
        let (entries, partial, read_only, note) = match self.list_by_shell(cid, &p) {
            Ok(e) => (e, false, false, String::new()),
            Err(e) if e.status == 409 || e.status == 424 => {
                let (entries, partial) = self.list_by_archive(cid, &p)?;
                (entries, partial, true, e.message)
            }
            Err(e) => return Err(e),
        };
        let parent = if p == "/" || p == root { None } else { Some(dirname(&p)) };
        Ok(Listing { path: p, parent, entries, partial, read_only, note })
    }

    fn list_by_shell(&self, cid: &str, dir: &str) -> R<Vec<FileEntry>> {
        let script = [
            "cd -- \"$1\" || exit 3",
            "shift",
            "command -v stat >/dev/null 2>&1 || exit 127",
            "for f in .[!.]* ..?* *; do if [ -e \"$f\" ] || [ -L \"$f\" ]; then set -- \"$@\" \"$f\"; fi; done",
            "[ \"$#\" -eq 0 ] && exit 0",
            "stat -c '%F|%s|%Y|%a|%U|%G|%u|%g|%n' -- \"$@\" 2>/dev/null",
            "echo '//'",
            "for f; do if [ -L \"$f\" ] && [ -d \"$f\" ]; then printf \"%s\\n\" \"$f\"; fi; done",
            "exit 0",
        ]
        .join("\n");
        let out = self.sh(cid, &script, &[dir], "list files")?;
        let (stats, links) = out.split_once("\n//\n").unwrap_or((&out, ""));
        let link_dirs: Vec<&str> = links.lines().filter(|l| !l.is_empty()).collect();
        let mut entries = Vec::new();
        for line in stats.lines() {
            let parts: Vec<&str> = line.split('|').collect();
            if parts.len() < 9 {
                continue;
            }
            let name = parts[8..].join("|");
            let link = parts[0] == "symbolic link";
            let dir = parts[0] == "directory" || link_dirs.contains(&name.as_str());
            let mode = u32::from_str_radix(parts[3], 8).unwrap_or(0);
            let owner = format!("{}:{}", if parts[4] == "UNKNOWN" { parts[6] } else { parts[4] }, if parts[5] == "UNKNOWN" { parts[7] } else { parts[5] });
            entries.push(FileEntry {
                perms: perm_string(mode, dir, link),
                size: if dir { None } else { parts[1].parse().ok() },
                mtime: parts[2].parse::<i64>().ok().map(|t| t * 1000),
                mode: Some(mode),
                owner,
                name,
                dir,
                link,
            });
        }
        Ok(entries)
    }

    /// Without a shell (or with the container stopped) the folder is read from a tar of it, up to 32 MB.
    fn list_by_archive(&self, cid: &str, dir: &str) -> R<(Vec<FileEntry>, bool)> {
        let st = self.stat(cid, dir)?;
        let target = s(&st, "linkTarget");
        let target = if target.is_empty() { dir.to_string() } else { target };
        let mut res = self.archive(cid, &target, 0)?;
        let mut entries: Vec<FileEntry> = Vec::new();
        let mut root: Option<String> = None;
        let (_, partial) = tar::read(
            &mut res,
            |e| {
                let name = e.name.trim_start_matches("./").trim_start_matches('/').trim_end_matches('/').to_string();
                let Some(r) = root.clone() else {
                    root = Some(name);
                    return tar::Take::Skip;
                };
                let rel = if r.is_empty() || r == "." { Some(name.clone()) } else { name.strip_prefix(&format!("{r}/")).map(String::from) };
                let Some(rel) = rel.filter(|x| !x.is_empty()) else { return tar::Take::Skip };
                let mut it = rel.splitn(2, '/');
                let child = it.next().unwrap_or("").to_string();
                if it.next().is_some() {
                    if !entries.iter().any(|x| x.name == child) {
                        entries.push(FileEntry { name: child, dir: true, ..FileEntry::default() });
                    }
                    return tar::Take::Skip;
                }
                let dir = e.kind == b'5';
                let link = e.kind == b'2';
                let mode = e.mode & 0o7777;
                entries.retain(|x| x.name != child);
                entries.push(FileEntry { perms: perm_string(mode, dir, link), size: if dir { None } else { Some(e.size) }, mtime: Some(e.mtime), mode: Some(mode), owner: format!("{}:{}", e.uid, e.gid), name: child, dir, link });
                tar::Take::Skip
            },
            |_, _| true,
            LIST_LIMIT,
        )
        .map_err(http::io_error)?;
        Ok((entries, partial))
    }

    pub fn read_file(&self, cid: &str, file: &str) -> R<FileData> {
        let (p, st) = self.resolve(cid, &remote_path(file)?)?;
        let name = basename(&p);
        let mode = st.get("mode").and_then(|x| x.as_u64()).unwrap_or(0);
        if mode & DIR_BIT != 0 {
            return fail(400, format!("{name} is a folder."));
        }
        if st.get("size").and_then(|x| x.as_u64()).unwrap_or(0) > EDIT_LIMIT {
            return fail(413, format!("{name} is too big to edit here (limit 5 MB). Download it instead."));
        }
        let mut res = self.archive(cid, &p, 0)?;
        let mut data = Vec::new();
        let mut entry: Option<tar::Entry> = None;
        tar::read(
            &mut res,
            |e| {
                if entry.is_some() {
                    return tar::Take::Stop;
                }
                entry = Some(e.clone());
                if e.size > EDIT_LIMIT {
                    tar::Take::Stop
                } else {
                    tar::Take::Data
                }
            },
            |_, d| {
                data.extend_from_slice(d);
                true
            },
            EDIT_LIMIT * 2,
        )
        .map_err(http::io_error)?;
        let Some(e) = entry else { return fail(502, format!("{} sent no data for {name}.", self.engine.name)) };
        if e.size > EDIT_LIMIT {
            return fail(413, format!("{name} is too big to edit here (limit 5 MB). Download it instead."));
        }
        if data.contains(&0) {
            return fail(415, format!("{name} looks like a binary file. Download it instead."));
        }
        let content = String::from_utf8(data).map_err(|_| ApiError::new(415, format!("{name} is not UTF-8 text, so saving it here could damage it. Download it instead.")))?;
        Ok(FileData { path: p, content, mode: e.mode & 0o7777, owner: format!("{}:{}", e.uid, e.gid) })
    }

    /// Saves a file (the editor, "+ File", uploads). `body` gives exactly `size` bytes.
    pub fn write_file(&self, cid: &str, file: &str, body: Box<dyn Read + Send>, size: u64, create: bool) -> R<String> {
        let mut target = remote_path(file)?;
        if target == "/" {
            return fail(400, "Choose a file name.");
        }
        let mut existing: Option<Value> = None;
        match self.resolve(cid, &target) {
            Ok((p, st)) => {
                target = p;
                existing = Some(st);
            }
            Err(e) if e.status == 404 => {}
            Err(e) => return Err(e),
        }
        if existing.is_some() && create {
            return fail(409, format!("{} already exists.", basename(&target)));
        }
        let ex_mode = existing.as_ref().and_then(|st| st.get("mode").and_then(|x| x.as_u64())).unwrap_or(0);
        if existing.is_some() && ex_mode & DIR_BIT != 0 {
            return fail(400, format!("{} is a folder.", basename(&target)));
        }
        let dir = dirname(&target);
        let (uid, gid) = self.owner_of(cid, if existing.is_some() { &target } else { &dir });
        let now = (crate::term::session::now_ms() / 1000) as u64;
        let head = tar::header(&tar::Header { name: basename(&target), size, mode: if existing.is_some() { (ex_mode & 0o7777) as u32 } else { 0o644 }, uid, gid, mtime: now, kind: b'0' });
        let tail = [tar::padding(size), tar::end()].concat();
        let stream = std::io::Cursor::new(head).chain(LimitExact { inner: body, left: size }).chain(std::io::Cursor::new(tail));
        self.request("PUT", &format!("/containers/{}/archive?path={}", check_ref(cid, "Container")?, enc(&dir)), Body::Stream(Box::new(stream), "application/x-tar"), 0, false)?.bytes(1 << 20)?;
        Ok(target)
    }

    pub fn mkdir(&self, cid: &str, dir: &str) -> R<()> {
        let p = remote_path(dir)?;
        if p == "/" {
            return fail(400, "Choose a folder name.");
        }
        match self.stat(cid, &p) {
            Ok(_) => return fail(409, format!("{} already exists.", basename(&p))),
            Err(e) if e.status == 404 => {}
            Err(e) => return Err(e),
        }
        let parent = dirname(&p);
        let (uid, gid) = self.owner_of(cid, &parent);
        let now = (crate::term::session::now_ms() / 1000) as u64;
        let mut body = tar::header(&tar::Header { name: format!("{}/", basename(&p)), size: 0, mode: 0o755, uid, gid, mtime: now, kind: b'5' });
        body.extend(tar::end());
        self.request("PUT", &format!("/containers/{}/archive?path={}", check_ref(cid, "Container")?, enc(&parent)), Body::Bytes(body, "application/x-tar"), 120, false)?.bytes(1 << 20)?;
        Ok(())
    }

    pub fn rename(&self, cid: &str, from: &str, to: &str) -> R<()> {
        let (a, b) = (remote_path(from)?, remote_path(to)?);
        if a == "/" || b == "/" {
            return fail(400, "The root folder cannot be renamed.");
        }
        self.sh(cid, "if [ -e \"$2\" ] || [ -L \"$2\" ]; then echo \"${2##*/} already exists.\" >&2; exit 17; fi; mv -- \"$1\" \"$2\"", &[&a, &b], "rename files").map(|_| ())
    }

    pub fn chmod(&self, cid: &str, p: &str, mode: &str) -> R<()> {
        let m = mode.trim();
        if !(3..=4).contains(&m.len()) || !m.chars().all(|c| ('0'..='7').contains(&c)) {
            return fail(400, "Mode must be octal, e.g. 755.");
        }
        self.sh(cid, "chmod \"$1\" -- \"$2\"", &[m, &remote_path(p)?], "change permissions").map(|_| ())
    }

    pub fn remove_files(&self, cid: &str, paths: &[String]) -> R<()> {
        let list: Vec<String> = paths.iter().map(|p| remote_path(p)).collect::<R<_>>()?;
        if list.is_empty() {
            return fail(400, "Nothing to delete.");
        }
        if list.iter().any(|p| p == "/") {
            return fail(400, "The root folder cannot be deleted.");
        }
        let refs: Vec<&str> = list.iter().map(|s| s.as_str()).collect();
        self.sh(cid, "rm -rf -- \"$@\"", &refs, "delete files").map(|_| ())
    }

    /// The name a download gets: the file itself, or a folder as .tar.
    pub fn download_name(&self, cid: &str, file: &str) -> R<(String, bool)> {
        let (p, st) = self.resolve(cid, &remote_path(file)?)?;
        let dir = st.get("mode").and_then(|x| x.as_u64()).unwrap_or(0) & DIR_BIT != 0;
        let base = basename(&p);
        Ok((format!("{}{}", if base.is_empty() { "root" } else { &base }, if dir { ".tar" } else { "" }), dir))
    }

    /// A file is saved as itself, a folder as a .tar of it.
    pub fn download(&self, cid: &str, file: &str, dest: &std::path::Path) -> R<u64> {
        let (p, st) = self.resolve(cid, &remote_path(file)?)?;
        let dir = st.get("mode").and_then(|x| x.as_u64()).unwrap_or(0) & DIR_BIT != 0;
        let mut res = self.archive(cid, &p, 0)?;
        let mut out = crate::os::fs::File::create(dest).map_err(|e| ApiError::new(400, format!("Cannot write {}: {e}", dest.display())))?;
        if dir {
            return std::io::copy(&mut res, &mut out).map_err(http::io_error);
        }
        let mut found = false;
        let mut written = 0u64;
        let mut failed = None;
        tar::read(
            &mut res,
            |_| {
                if found {
                    return tar::Take::Stop;
                }
                found = true;
                tar::Take::Data
            },
            |_, d| {
                written += d.len() as u64;
                if let Err(e) = out.write_all(d) {
                    failed = Some(e);
                    return false;
                }
                true
            },
            u64::MAX,
        )
        .map_err(http::io_error)?;
        if let Some(e) = failed {
            return fail(400, e.to_string());
        }
        Ok(written)
    }

    /// The follow-up stream of `docker logs -f --tail 500` (multiplexed unless the container has a TTY).
    pub fn logs(&self, cid: &str) -> R<(Response, bool)> {
        let res = self.request("GET", &format!("/containers/{}/logs?follow=1&stdout=1&stderr=1&tail={LOG_TAIL}", check_ref(cid, "Container")?), Body::Empty, 30, true)?;
        let ct = res.header("Content-Type").unwrap_or("").to_string();
        Ok((res, !ct.contains("raw-stream") || ct.contains("multiplexed")))
    }

    /// The program, arguments and environment of an interactive `exec -it` in a terminal, as this host is reached.
    pub fn exec_terminal(&self, cid: &str, user: &str, cmd: &[String]) -> (String, Vec<String>, Vec<(String, String)>) {
        let mut exec: Vec<String> = vec!["exec".into(), "-it".into(), "-e".into(), "TERM=xterm-256color".into(), "-e".into(), "COLORTERM=truecolor".into()];
        if !user.is_empty() {
            exec.push("-u".into());
            exec.push(user.into());
        }
        exec.push(cid.into());
        exec.extend(cmd.iter().cloned());
        self.cli_terminal(exec, None)
    }

    /// The program, arguments and environment of a CLI command (`exec`: the arguments after `docker` / `podman`) run
    /// in a terminal as this host is reached: the local CLI pointed at its socket, through sudo, or over ssh. `cwd`:
    /// the folder it runs in on that host (over ssh: a `cd` first; locally the caller sets the terminal's folder).
    pub fn cli_terminal(&self, exec: Vec<String>, cwd: Option<&str>) -> (String, Vec<String>, Vec<(String, String)>) {
        let cli = self.engine.cli.to_string();
        let url = |u: &str| -> Vec<String> {
            if self.engine.key == "docker" {
                vec!["-H".into(), u.into()]
            } else {
                vec!["--remote".into(), "--url".into(), u.into()]
            }
        };
        match &self.reach {
            Reach::Unix(p) => {
                let mut a = if self.engine.key == "podman" && p.starts_with(&runtime_dir()) { Vec::new() } else { url(&format!("unix://{p}")) };
                if self.engine.key == "docker" && p == REMOTE_SOCKET && std::env::var("DOCKER_HOST").is_err() {
                    a.clear();
                }
                a.extend(exec);
                (cli, a, Vec::new())
            }
            Reach::Tcp(h, port) => {
                let mut a = url(&format!("tcp://{h}:{port}"));
                a.extend(exec);
                (cli, a, Vec::new())
            }
            Reach::Sudo(p) => {
                let mut a = url(&format!("unix://{p}"));
                a.extend(exec);
                sudo_terminal(&cli, a)
            }
            Reach::LocalSsh => (cli, exec, Vec::new()),
            Reach::Ssh(socket) => {
                let server = self.server.clone().unwrap_or_default();
                let mut remote: Vec<String> = vec![cli.clone()];
                if let Some(sock) = socket {
                    if !(self.engine.key == "docker" && sock == REMOTE_SOCKET) {
                        remote.extend(url(&format!("unix://{sock}")));
                    }
                }
                remote.extend(exec);
                let mut line = remote.iter().map(|a| if a.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=@".contains(c)) { a.clone() } else { shq(a) }).collect::<Vec<_>>().join(" ");
                if let Some(dir) = cwd.filter(|d| !d.is_empty()) {
                    line = format!("cd {} && {line}", shq(dir));
                }
                let mut args: Vec<String> = vec!["-t".into(), "-o".into(), "StrictHostKeyChecking=accept-new".into()];
                if let Some(p) = server.port {
                    args.push("-p".into());
                    args.push(p.to_string());
                }
                if !server.identity_file.is_empty() {
                    args.push("-i".into());
                    args.push(server.identity_file.clone());
                }
                if !server.username.is_empty() {
                    args.push("-l".into());
                    args.push(server.username.clone());
                }
                args.push(server.host.clone());
                args.push("--".into());
                args.push(line);
                ("ssh".into(), args, Vec::new())
            }
        }
    }
}

/// Reads exactly `left` bytes of `inner` (a shorter upload is an error, a longer one is cut).
struct LimitExact {
    inner: Box<dyn Read + Send>,
    left: u64,
}

impl Read for LimitExact {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        let max = buf.len().min(self.left as usize);
        let n = self.inner.read(&mut buf[..max])?;
        if n == 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "The upload was cut off."));
        }
        self.left -= n as u64;
        Ok(n)
    }
}

struct ChildReader(crate::os::process::Child);

impl Read for ChildReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self.0.stdout.as_mut() {
            Some(s) => s.read(buf),
            None => Ok(0),
        }
    }
}

impl Drop for ChildReader {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Starts tracking a pull (the job is shown in the Images tab); `Host::run_pull` runs it.
pub fn start_pull(engine: &Engine, host_id: &str, value: &str) -> R<Arc<PullJob>> {
    let image = image_ref(value)?;
    let job = Arc::new(PullJob {
        data: Mutex::new(Pull { id: crate::agents::uuid(), host_id: host_id.to_string(), image, state: "running".into(), status: "Starting...".into(), ..Pull::default() }),
        cancel: Arc::new(AtomicBool::new(false)),
        done: Mutex::new(None),
    });
    let mut list = pulls(engine).lock().unwrap();
    list.insert(0, job.clone());
    // keep the 20 latest finished ones
    let mut finished = 0;
    list.retain(|j| {
        if j.data.lock().unwrap().state == "running" {
            return true;
        }
        finished += 1;
        finished <= KEEP_PULLS
    });
    drop(list);
    super::menu::post_pulls(engine.key);
    Ok(job)
}

fn pull_progress(job: &mut Pull, msg: &Value) {
    if let Some(err) = msg.get("error") {
        job.error = Some(msg.pointer("/errorDetail/message").and_then(|x| x.as_str()).map(String::from).unwrap_or_else(|| err.as_str().unwrap_or("").to_string()));
        return;
    }
    let status = s(msg, "status");
    let id = s(msg, "id");
    let layer_states = ["Pulling fs layer", "Waiting", "Downloading", "Verifying Checksum", "Download complete", "Extracting", "Pull complete", "Already exists"];
    if !id.is_empty() && layer_states.contains(&status.as_str()) {
        let layer = job.layers.entry(id).or_insert((0, 0, false));
        match status.as_str() {
            "Downloading" => {
                if let Some(total) = msg.pointer("/progressDetail/total").and_then(|x| x.as_u64()).filter(|t| *t > 0) {
                    layer.1 = total;
                    layer.0 = msg.pointer("/progressDetail/current").and_then(|x| x.as_u64()).unwrap_or(0);
                }
            }
            "Download complete" | "Extracting" => layer.0 = layer.1,
            "Pull complete" | "Already exists" => {
                layer.0 = layer.1;
                layer.2 = true;
            }
            _ => {}
        }
        let (mut c, mut t, mut d) = (0, 0, 0);
        for l in job.layers.values() {
            c += l.0;
            t += l.1;
            if l.2 {
                d += 1;
            }
        }
        job.current = c;
        job.total = t;
        job.layer_count = job.layers.len();
        job.layers_done = d;
        job.status = status;
    } else if !status.is_empty() {
        job.status = status;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parsing() {
        assert_eq!(split_args(r#"sh -c "echo hi" -oUser="a b""#), vec!["sh", "-c", "echo hi", "-oUser=a b"]);
        assert_eq!(image_ref("nginx").unwrap(), "nginx:latest");
        assert_eq!(image_ref("localhost:5000/app").unwrap(), "localhost:5000/app:latest");
        assert_eq!(image_ref("nginx:1.27").unwrap(), "nginx:1.27");
        assert!(image_ref("-x").is_err());
        assert_eq!(parse_port("8080:80").unwrap().0, "80/tcp");
        assert_eq!(parse_port("127.0.0.1:5432:5432/udp").unwrap().1["HostIp"], "127.0.0.1");
        assert!(parse_port("80/foo").is_err());
        assert_eq!(remote_path("/a/./b/../c/").unwrap(), "/a/c");
        assert_eq!(dirname("/a"), "/");
        assert_eq!(dirname("/a/b"), "/a");
        assert_eq!(perm_string(0o755, true, false), "drwxr-xr-x");
        assert_eq!(parse_time("1970-01-02T00:00:01Z"), Some(86_401_000));
        assert_eq!(parse_time("2024-01-01T02:00:00+02:00"), parse_time("2024-01-01T00:00:00Z"));
        assert!(check_ref("abc/def:1", "Image").is_ok());
        assert!(check_ref("../x", "Image").is_err());
        let s = local_ssh(&DOCKER);
        assert!(s.is_none() || std::env::var("DOCKER_HOST").is_ok());
    }

    #[test]
    fn tar_round_trip() {
        let mut data = tar::header(&tar::Header { name: "a-very-long-name-".repeat(8), size: 5, mode: 0o640, uid: 1000, gid: 1000, mtime: 1, kind: b'0' });
        data.extend_from_slice(b"hello");
        data.extend(tar::padding(5));
        data.extend(tar::header(&tar::Header { name: "dir/".into(), size: 0, mode: 0o755, uid: 0, gid: 0, mtime: 1, kind: b'5' }));
        data.extend(tar::end());
        let mut seen = Vec::new();
        let mut body = Vec::new();
        tar::read(
            &mut std::io::Cursor::new(data),
            |e| {
                seen.push((e.name.clone(), e.size, e.mode, e.uid, e.kind));
                tar::Take::Data
            },
            |_, d| {
                body.extend_from_slice(d);
                true
            },
            u64::MAX,
        )
        .unwrap();
        assert_eq!(seen[0], ("a-very-long-name-".repeat(8), 5, 0o640, 1000, b'0'));
        assert_eq!(seen[1].0, "dir/");
        assert_eq!(body, b"hello");
    }

    /// The fake engine of scripts/test/fake_docker.py on a socket of its own (None when python3 is missing).
    struct Fake {
        child: crate::os::process::Child,
        dir: std::path::PathBuf,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = crate::os::fs::remove_dir_all(&self.dir);
        }
    }

    fn fake(engine: &'static Engine, flags: &[&str]) -> Option<(Fake, Arc<Host>)> {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/test/fake_docker.py");
        if Command::new("python3").arg("-c").arg("pass").status().map(|s| !s.success()).unwrap_or(true) || !std::path::Path::new(script).nx_exists() {
            eprintln!("python3 or the fake engine is missing: skipped");
            return None;
        }
        // a short folder: a unix socket path has at most 107 bytes
        let dir = std::path::PathBuf::from(format!("/tmp/nxfk-{}-{}", std::process::id(), flags.len()));
        let _ = crate::os::fs::create_dir_all(&dir);
        let sock = dir.join("e.sock");
        let child = Command::new("python3").arg("-I").arg(script).arg(&sock).args(flags).stdout(Stdio::null()).stderr(Stdio::null()).spawn().ok()?;
        let f = Fake { child, dir };
        for _ in 0..100 {
            if sock.nx_exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let path = sock.to_string_lossy().to_string();
        let dial = unix_dialer(path.clone(), engine);
        let info = ping(&dial, engine).ok()?;
        Some((f, Host::new(LOCAL, engine, dial, format!("unix://{path}"), info, Reach::Unix(path), None, None)))
    }

    /// The calls of the bulk actions, networks and prunes against the fake engine (never a real one).
    #[test]
    fn fake_engine_bulk_calls() {
        let Some((_f, h)) = fake(&DOCKER, &[]) else { return };
        // networks: the built-in ones are marked and refused here already
        let nets = h.networks().unwrap();
        assert!(nets.iter().any(|n| n.name == "bridge" && n.builtin));
        assert!(nets.iter().any(|n| n.name == "shop_default" && !n.builtin && n.driver == "bridge"));
        assert_eq!(h.remove_network("bridge").unwrap_err().status, 403);
        let cs = h.containers().unwrap();
        let web = cs.iter().find(|c| c.name == "web").unwrap();
        assert_eq!(web.networks, vec!["bridge".to_string(), "monitoring".to_string()]);
        // a network with a running container is refused by the engine; an unused one goes
        let shop = nets.iter().find(|n| n.name == "shop_default").unwrap();
        assert!(h.remove_network(&shop.id).is_err());
        let old = nets.iter().find(|n| n.name == "old-net").unwrap();
        h.remove_network(&old.id).unwrap();
        // a running container needs force; -v is passed
        assert!(h.remove_container(&web.id, false, false).is_err());
        h.remove_container(&web.id, true, true).unwrap();
        // disk usage: the build cache is there, the dangling images are counted on their own
        let d = h.disk_usage().unwrap();
        assert!(d.has_build_cache);
        assert_eq!(d.dangling, (92 + 31) * 1024 * 1024);
        assert!(d.images.reclaimable >= d.dangling);
        // prunes: stopped containers (the "locked" one refuses), dangling then all unused images, networks, cache
        let p = h.prune_containers().unwrap();
        assert_eq!(p.count, 3, "grafana, migrate-once, scratchpad");
        assert!(p.space > 0);
        assert!(h.containers().unwrap().iter().any(|c| c.name == "locked-worker"));
        let p = h.prune_images(false).unwrap();
        assert_eq!(p.count, 2);
        let p = h.prune_images(true).unwrap();
        assert!(p.count >= 2, "node and nginx are unused now: {p:?}");
        assert!(h.images().unwrap().iter().any(|i| i.tags.contains(&"postgres:16".to_string())), "still used by shop-db-1");
        let p = h.prune_networks().unwrap();
        assert!(p.count >= 2 && p.space == 0);
        assert!(h.networks().unwrap().iter().any(|n| n.name == "bridge"));
        let p = h.prune_build_cache().unwrap();
        assert_eq!(p.space, 380 * 1024 * 1024);
        let p = h.prune_volumes().unwrap();
        assert!(p.count >= 2, "{p:?}");
        assert!(h.volumes().unwrap().iter().any(|v| v.name == "shop_pgdata"), "in use");
    }

    /// Podman's compat API has no build cache: df says so, and /build/prune is remembered as refused.
    #[test]
    fn fake_podman_has_no_build_cache() {
        let Some((_f, h)) = fake(&PODMAN, &["--podman"]) else { return };
        assert!(!h.disk_usage().unwrap().has_build_cache);
        assert_eq!(h.prune_build_cache().unwrap_err().status, 404);
        assert!(h.no_build_cache.load(Ordering::Relaxed));
        assert!(h.networks().unwrap().iter().any(|n| n.name == "podman" && n.builtin));
    }

    /// A bulk run through the shared runner: each id its own result, a refusing one fails without ending the run.
    #[test]
    fn fake_engine_bulk_run() {
        let Some((_f, h)) = fake(&DOCKER, &["--many", "5"]) else { return };
        let cs = h.containers().unwrap();
        let mut ids: Vec<String> = cs.iter().filter(|c| c.name.starts_with("batch-") || c.name == "locked-worker").map(|c| c.id.clone()).collect();
        ids.sort();
        let host = h.clone();
        let mut w: crate::views::bulk::Worker = Box::new(move |id: &str, o: &crate::views::bulk::Opts| host.remove_container(id, crate::views::bulk::on(o, "force"), false).map(|_| String::new()).map_err(|e| e.message));
        let cancel = AtomicBool::new(false);
        let s = crate::views::bulk::run_all(&mut w, &ids, &Default::default(), &cancel, &mut |_, _, _| {});
        assert_eq!(s.ok(), 5);
        assert_eq!(s.failed().len(), 1);
        assert!(s.outcomes.iter().find(|o| !o.ok).unwrap().text.contains("busy"));
        assert_eq!(h.containers().unwrap().iter().filter(|c| c.name.starts_with("batch-")).count(), 0);
    }

    /// Read-only requests to this machine's Docker (set NEXIMUS_DOCKER_LIVE=1).
    #[test]
    fn live_docker() {
        if std::env::var_os("NEXIMUS_DOCKER_LIVE").is_none() {
            return;
        }
        let (host, _) = match connect(&DOCKER, LOCAL, None, "", None) {
            Ok(h) => h,
            Err(ConnectErr::Failed(e)) | Err(ConnectErr::NeedsSudo(e)) => panic!("{e}"),
            Err(_) => panic!("host key"),
        };
        let c = host.containers().unwrap();
        let i = host.images().unwrap();
        let v = host.volumes().unwrap();
        let df = host.disk_usage().unwrap();
        println!("{} containers, {} images, {} volumes, images {} B", c.len(), i.len(), v.len(), df.images.size);
        let running = c.iter().find(|c| c.state == "running").expect("a running container");
        let info = host.inspect(&running.id).unwrap();
        assert!(info.get("Id").is_some());
        let st = host.stats(&running.id).unwrap();
        assert!(st.get("memory_stats").is_some());
        // logs without follow: a chunked or plain body, multiplexed frames
        let res = host.request("GET", &format!("/containers/{}/logs?stdout=1&stderr=1&tail=3", running.id), Body::Empty, 30, true).unwrap();
        let raw = res.bytes(1 << 20).unwrap();
        println!("logs: {} bytes", raw.len());
        // the file manager by archive (no exec): a folder and a file
        let (entries, partial) = host.list_by_archive(&running.id, "/etc").unwrap();
        assert!(!entries.is_empty() && !partial);
        let f = host.read_file(&running.id, "/etc/hostname").unwrap();
        println!("hostname: {}", f.content.trim());
        assert!(host.read_file(&running.id, "/etc").is_err());
        // exec without a terminal (hijacked, multiplexed): the shell listing
        let listed = host.list_by_shell(&running.id, "/etc");
        println!("list by shell: {:?}", listed.as_ref().map(|e| e.len()).map_err(|e| e.message.clone()));
        // the bridge a root-only socket goes through (here without sudo)
        let args = vec!["-c".to_string(), BRIDGE_SH.to_string(), "sh".to_string(), REMOTE_SOCKET.to_string(), BRIDGE_PY.to_string()];
        let dial: Dialer = Arc::new(move || {
            let mut c = Command::new("sh");
            c.args(&args);
            spawn_bridge(c)
        });
        let info = ping(&dial, &DOCKER).unwrap();
        println!("through the bridge: Docker {}", info.version);
        let (p, a, _) = host.exec_terminal(&running.id, "", &["sh".into(), "-c".into(), AUTO_SHELL.into()]);
        println!("terminal: {p} {}", a.join(" "));
        // the event stream ends when the host closes
        let h2 = host.clone();
        let t = std::thread::spawn(move || h2.watch_events(&|| {}));
        std::thread::sleep(Duration::from_millis(800));
        host.close();
        let r = t.join().unwrap();
        println!("events ended: {:?}", r.err().map(|e| e.message));
    }
}
