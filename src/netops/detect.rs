//! What the Proxy menu finds on a server, so it follows what is there instead of configuring it again: nginx,
//! OpenResty, Caddy and cloudflared installed on the server (binary, version, running, config) and the same engines
//! or an Nginx Proxy Manager in Docker/Podman containers (any name, compose too: matched by image, else by what the
//! container runs), their mounts and published ports, and who listens on 80/443. One script collects it all in one
//! round trip; tokens are blanked on the server before anything comes back. `choose` picks the engine the menu
//! works on when the user has not picked one.
use super::host::Opts;
use super::json::J;
use super::target::{Engine, Mount, Place, Target};
use super::{unb64, R};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// sed expressions that blank tunnel tokens (in command lines, unit files and container JSON)
const REDACT: &str = r#"s/(--token[= ]+)[^ "]+/\1***/g; s/("--token", *")[^"]*/\1***/g; s/(TUNNEL_TOKEN=)[^" ]*/\1***/g"#;

fn script() -> String {
    format!(
        r#"export PATH="/usr/local/openresty/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
nx_redact='{REDACT}'
nx_b64() {{ base64 | tr -d '\n'; }}
for p in apt-get dnf yum apk pacman zypper; do command -v $p >/dev/null 2>&1 && {{ echo "pkg=$p"; break; }}; done
command -v systemctl >/dev/null 2>&1 && [ -d /run/systemd/system ] && echo systemd=1
for b in nginx openresty caddy cloudflared; do
  p=$(command -v $b 2>/dev/null)
  [ -z "$p" ] && [ $b = openresty ] && [ -x /usr/local/openresty/bin/openresty ] && p=/usr/local/openresty/bin/openresty
  [ -n "$p" ] || continue
  echo "bin_$b=$p"
  echo "real_$b=$(readlink -f "$p" 2>/dev/null)"
  case $b in
    nginx|openresty) echo "V_$b=$(timeout 10 "$p" -V 2>&1 | nx_b64)" ;;
    caddy) echo "V_$b=$(timeout 10 "$p" version 2>&1 | head -n 1 | nx_b64)" ;;
    cloudflared) echo "V_$b=$(timeout 10 "$p" --version 2>&1 | head -n 1 | nx_b64)" ;;
  esac
done
if command -v systemctl >/dev/null 2>&1; then
  for u in nginx openresty caddy cloudflared; do
    en=$(systemctl is-enabled $u 2>/dev/null)
    [ -n "$en" ] || continue
    echo "unit_$u=$(systemctl is-active $u 2>/dev/null) $en $(systemctl show -p ExecStart --value $u 2>/dev/null | sed -E "$nx_redact" | nx_b64)"
  done
fi
for f in /etc/cloudflared/config.yml /etc/cloudflared/config.yaml /usr/local/etc/cloudflared/config.yml /root/.cloudflared/config.yml; do [ -f "$f" ] && echo "cfconf=$f"; done
nx_ns=$(readlink /proc/$$/ns/mnt)
for d in /proc/[0-9]*; do
  read -r c < "$d/comm" 2>/dev/null || continue
  case "$c" in nginx|openresty|caddy|cloudflared|docker-proxy|rootlessport) ;; *) continue ;; esac
  pid=${{d#/proc/}}
  exe=$(readlink "$d/exe" 2>/dev/null)
  same=0; [ "$(readlink "$d/ns/mnt" 2>/dev/null)" = "$nx_ns" ] && same=1
  cid=$(grep -oE '[0-9a-f]{{64}}' "$d/cgroup" 2>/dev/null | head -n 1)
  echo "proc=$pid $c $same ${{cid:--}} ${{exe:--}}"
  case "$c" in caddy|cloudflared)
    echo "args=$pid $(tr '\0' ' ' < "$d/cmdline" | sed -E "$nx_redact" | nx_b64)"
    tr '\0' '\n' < "$d/environ" 2>/dev/null | grep -q '^TUNNEL_TOKEN=' && echo "tokenenv=$pid" ;;
  esac
done
if command -v ss >/dev/null 2>&1; then echo "ss=$(ss -ltnp 2>/dev/null | nx_b64)"
elif command -v netstat >/dev/null 2>&1; then echo "netstat=$(netstat -ltnp 2>/dev/null | nx_b64)"
fi
echo "tcp=$(cat /proc/net/tcp /proc/net/tcp6 2>/dev/null | nx_b64)"
for rt in docker podman; do
  command -v $rt >/dev/null 2>&1 || continue
  [ $rt = podman ] && [ "$(readlink -f "$(command -v docker 2>/dev/null)" 2>/dev/null)" = "$(readlink -f "$(command -v podman)")" ] && continue
  echo "@@RT@@"
  echo "rt=$rt"
  nx_ps=$(timeout 20 $rt ps -a --no-trunc --format '{{{{json .}}}}' 2>/dev/null | grep -Ei 'nginx|openresty|caddy|proxy-manager|cloudflare')
  echo "ps=$(printf '%s\n' "$nx_ps" | sed -E "$nx_redact" | nx_b64)"
  ids=$(printf '%s\n' "$nx_ps" | sed -n 's/.*"I[Dd]":"\([0-9a-f]*\)".*/\1/p')
  [ -n "$ids" ] || continue
  echo "inspect=$(timeout 20 $rt inspect $ids 2>/dev/null | sed -E "$nx_redact" | nx_b64)"
  for id in $ids; do
    l=$(printf '%s\n' "$nx_ps" | grep "$id")
    printf '%s' "$l" | grep -qi '"State":"running"' || continue
    printf '%s' "$l" | grep -Eqi 'proxy-manager|cloudflared' && continue
    echo "probe=$id $(timeout 15 $rt exec $id sh -c 'for b in openresty nginx caddy; do command -v $b >/dev/null 2>&1 || continue; echo "bin=$(command -v $b)"; if [ $b = caddy ]; then caddy version; else $b -V; fi; break; done' 2>&1 | nx_b64)"
  done
done
true
"#
    )
}

// ---------- parsing ----------

/// What `nginx -V` / `openresty -V` says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NginxV {
    pub openresty: bool,
    pub version: String,
    pub prefix: String,
    pub conf: String,
    pub pid: String,
    /// the folder of the access log (where Neximus's host logs go)
    pub logs: String,
    /// "builtin", "dynamic" or ""
    pub stream: String,
}

/// configure arguments, with their single quotes.
fn configure_args(text: &str) -> Vec<String> {
    let Some(line) = text.lines().find_map(|l| l.trim().strip_prefix("configure arguments:")) else { return vec![] };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    for c in line.chars() {
        match c {
            '\'' => quote = !quote,
            c if c.is_whitespace() && !quote => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            c => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub fn parse_v(text: &str) -> NginxV {
    let args = configure_args(text);
    let opt = |k: &str| args.iter().find_map(|a| a.strip_prefix(&format!("--{k}="))).map(String::from);
    let first = text.lines().find(|l| l.contains("version:")).unwrap_or("");
    let openresty = first.contains("openresty/");
    let version = regex::Regex::new(r"(?:nginx|openresty)/(\S+)").unwrap().captures(first).map(|c| c[1].to_string()).unwrap_or_default();
    let prefix = opt("prefix").unwrap_or_else(|| if openresty { "/usr/local/openresty/nginx".into() } else { "/usr/local/nginx".into() });
    let abs = |p: String| if p.starts_with('/') { p } else { format!("{prefix}/{p}") };
    let conf = abs(opt("conf-path").unwrap_or_else(|| "conf/nginx.conf".into()));
    let pid = abs(opt("pid-path").unwrap_or_else(|| "logs/nginx.pid".into()));
    let log = opt("http-log-path").map(abs).unwrap_or_else(|| format!("{prefix}/logs/access.log"));
    let stream = if args.iter().any(|a| a == "--with-stream=dynamic") {
        "dynamic"
    } else if args.iter().any(|a| a == "--with-stream") {
        "builtin"
    } else {
        ""
    };
    NginxV { openresty, version, prefix, conf, pid, logs: super::nginx::dirname(&log), stream: stream.into() }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Proc {
    pub pid: u32,
    pub comm: String,
    /// in the server's own mount namespace (not in a container)
    pub host: bool,
    pub container: String,
    pub exe: String,
}

pub fn parse_proc(line: &str) -> Option<Proc> {
    let p: Vec<&str> = line.splitn(5, ' ').collect();
    if p.len() < 5 {
        return None;
    }
    Some(Proc { pid: p[0].parse().ok()?, comm: p[1].into(), host: p[2] == "1", container: if p[3] == "-" { String::new() } else { p[3].into() }, exe: if p[4] == "-" { String::new() } else { p[4].into() } })
}

/// Listening TCP sockets on 80/443: (port, [(process, pid)]). `ss -ltnp` (with or without its header) or
/// `netstat -ltnp`; /proc/net/tcp gives ports without owners.
pub fn listeners(ss: &str, netstat: &str, tcp: &str) -> BTreeMap<u16, Vec<(String, u32)>> {
    let mut out: BTreeMap<u16, Vec<(String, u32)>> = BTreeMap::new();
    let port_of = |addr: &str| addr.rsplit(':').next().and_then(|p| p.parse::<u16>().ok()).filter(|p| *p == 80 || *p == 443);
    let user = regex::Regex::new(r#"\("([^"]+)",pid=(\d+)"#).unwrap();
    for line in ss.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 || f[0] == "State" || f[0] == "Netid" {
            continue;
        }
        // with -n and without a Netid column the 4th field is the local address
        let Some(port) = f.iter().skip(2).take(3).find_map(|a| if a.contains(':') { port_of(a) } else { None }) else { continue };
        let e = out.entry(port).or_default();
        for c in user.captures_iter(line) {
            let v = (c[1].to_string(), c[2].parse().unwrap_or(0));
            if !e.contains(&v) {
                e.push(v);
            }
        }
    }
    for line in netstat.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 7 || !f[0].starts_with("tcp") {
            continue;
        }
        let Some(port) = port_of(f[3]) else { continue };
        let e = out.entry(port).or_default();
        if let Some((pid, name)) = f[6].split_once('/') {
            let v = (name.trim_end_matches(':').to_string(), pid.parse().unwrap_or(0));
            if !e.contains(&v) {
                e.push(v);
            }
        }
    }
    for line in tcp.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 4 || f[3] != "0A" {
            continue;
        }
        if let Some(port) = f[1].rsplit(':').next().and_then(|h| u16::from_str_radix(h, 16).ok()).filter(|p| *p == 80 || *p == 443) {
            out.entry(port).or_default();
        }
    }
    out
}

/// `--config X` / `--config=X` in a command line.
fn flag_value(args: &str, flag: &str) -> String {
    let w: Vec<&str> = args.split_whitespace().collect();
    for (i, a) in w.iter().enumerate() {
        if *a == flag {
            return w.get(i + 1).map(|s| s.to_string()).unwrap_or_default();
        }
        if let Some(v) = a.strip_prefix(&format!("{flag}=")) {
            return v.to_string();
        }
    }
    String::new()
}

/// A container from `inspect`, before it is turned into a target.
#[derive(Debug, Clone, Default)]
pub struct Box {
    pub runtime: String,
    pub id: String,
    pub name: String,
    pub image: String,
    pub running: bool,
    pub mounts: Vec<Mount>,
    /// published ports: (container port "81/tcp", host ip, host port)
    pub published: Vec<(String, String, u16)>,
    pub ip: String,
    pub network_host: bool,
    pub command: String,
    pub token_env: bool,
    pub compose: String,
}

pub fn parse_inspect(runtime: &str, text: &str) -> Vec<Box> {
    let Some(J::Arr(list)) = J::parse(text.trim()) else { return vec![] };
    list.iter()
        .map(|c| {
            let ports = c.get("NetworkSettings").get("Ports");
            let bindings = if matches!(ports, J::Obj(_)) { ports.clone() } else { c.get("HostConfig").get("PortBindings").clone() };
            let mut published = Vec::new();
            if let J::Obj(m) = &bindings {
                for (k, v) in m {
                    for b in v.arr() {
                        if let Ok(p) = b.get("HostPort").text().parse::<u16>() {
                            published.push((k.clone(), b.get("HostIp").text(), p));
                        }
                    }
                }
            }
            let mut ip = c.get("NetworkSettings").get("IPAddress").text();
            if ip.is_empty() {
                if let J::Obj(nets) = c.get("NetworkSettings").get("Networks") {
                    ip = nets.iter().map(|(_, n)| n.get("IPAddress").text()).find(|i| !i.is_empty()).unwrap_or_default();
                }
            }
            let words = |v: &J| v.arr().iter().map(|x| x.text()).collect::<Vec<_>>().join(" ");
            let cfg = c.get("Config");
            let state = c.get("State");
            Box {
                runtime: runtime.into(),
                id: c.get("Id").text(),
                name: c.get("Name").text().trim_start_matches('/').to_string(),
                image: cfg.get("Image").text(),
                running: state.get("Running").is_true() || state.get("Status").as_str() == "running",
                mounts: c.get("Mounts").arr().iter().filter(|m| !m.get("Source").text().is_empty()).map(|m| Mount { host: m.get("Source").text(), container: m.get("Destination").text() }).collect(),
                published,
                ip,
                network_host: c.get("HostConfig").get("NetworkMode").as_str() == "host",
                command: format!("{} {}", words(cfg.get("Entrypoint")), words(cfg.get("Cmd"))).trim().to_string(),
                token_env: cfg.get("Env").arr().iter().any(|e| e.text().starts_with("TUNNEL_TOKEN=")),
                compose: cfg.get("Labels").get("com.docker.compose.project").text(),
            }
        })
        .collect()
}

/// One found engine with what the page shows about it.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub target: Target,
    /// running | stopped | installed
    pub state: String,
    pub conflicts: Vec<String>,
    pub usable: bool,
    pub why: String,
    /// container ports published on 80/443 (also when stopped)
    pub claims: Vec<u16>,
    container_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct Detected {
    pub found: Vec<Found>,
    /// "80" / "443" → a target id, a process name, or "" when nothing listens
    pub ports: BTreeMap<u16, String>,
    pub pkg: String,
    pub systemd: bool,
}

impl Detected {
    /// Engines found elsewhere (cloudflared): they never hold 80/443, so ports and conflicts stay as they are.
    pub fn add(&mut self, targets: Vec<Target>) {
        for t in targets {
            if self.get(&t.id()).is_some() {
                continue;
            }
            let state = if t.running {
                "running"
            } else if t.in_container() {
                "stopped"
            } else {
                "installed"
            };
            let why = if t.in_container() && !t.running { "The container is stopped. Start it first.".to_string() } else { String::new() };
            self.found.push(Found { usable: why.is_empty(), why, state: state.into(), target: t, ..Default::default() });
        }
    }

    pub fn targets(&self) -> Vec<Target> {
        self.found.iter().map(|f| f.target.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Option<&Found> {
        self.found.iter().find(|f| f.target.id() == id)
    }

    pub fn installable(&self) -> Vec<&'static str> {
        let has = |e: Engine, host_only: bool| self.found.iter().any(|f| f.target.engine == e && (!host_only || !f.target.in_container()));
        let mut out = Vec::new();
        if !has(Engine::Nginx, true) {
            out.push("nginx");
        }
        if !has(Engine::OpenResty, true) {
            out.push("openresty");
        }
        if !has(Engine::Caddy, true) {
            out.push("caddy");
        }
        if !has(Engine::Npm, false) {
            out.push("npm");
        }
        if !has(Engine::Tunnel, false) {
            out.push("tunnel");
        }
        out
    }

    pub fn to_json(&self, chosen: Option<&str>) -> J {
        let targets = self
            .found
            .iter()
            .map(|f| {
                let mut j = f.target.to_json();
                j.set("state", J::s(&f.state));
                j.set("conflicts", J::Arr(f.conflicts.iter().map(J::s).collect()));
                j.set("usable", J::Bool(f.usable));
                j.set("why", J::s(&f.why));
                j
            })
            .collect();
        let mut ports = J::obj();
        for p in [80u16, 443] {
            ports.set(&p.to_string(), J::s(self.ports.get(&p).cloned().unwrap_or_default()));
        }
        J::obj()
            .with("targets", J::Arr(targets))
            .with("ports", ports)
            .with("chosen", chosen.map(J::s).unwrap_or(J::Null))
            .with("installable", J::Arr(self.installable().into_iter().map(J::s).collect()))
    }
}

fn host_engine_of(bin_key: &str) -> Engine {
    match bin_key {
        "openresty" => Engine::OpenResty,
        "caddy" => Engine::Caddy,
        "cloudflared" => Engine::Tunnel,
        _ => Engine::Nginx,
    }
}

/// Which engine a container runs: by image, else by what the probe found inside, else by its command.
fn engine_of_box(b: &Box, probe: &str) -> Option<Engine> {
    let img = b.image.to_lowercase();
    if img.contains("nginx-proxy-manager") {
        return Some(Engine::Npm);
    }
    if img.contains("cloudflared") || img.starts_with("cloudflare/") {
        return Some(Engine::Tunnel);
    }
    if img.contains("openresty") || probe.contains("openresty/") {
        return Some(Engine::OpenResty);
    }
    if img.contains("caddy") || probe.lines().any(|l| l.starts_with("bin=") && l.ends_with("/caddy")) {
        return Some(Engine::Caddy);
    }
    if img.contains("nginx") || probe.contains("nginx version:") {
        return Some(Engine::Nginx);
    }
    let cmd = b.command.to_lowercase();
    if cmd.contains("cloudflared") {
        return Some(Engine::Tunnel);
    }
    if cmd.contains("caddy") {
        return Some(Engine::Caddy);
    }
    if cmd.contains("nginx") {
        return Some(Engine::Nginx);
    }
    None
}

fn local_ip(ip: &str) -> String {
    if ip.is_empty() || ip == "0.0.0.0" || ip == "::" || ip == "[::]" {
        "127.0.0.1".into()
    } else {
        ip.trim_start_matches('[').trim_end_matches(']').to_string()
    }
}

/// The whole detection from the script's output (cloudflared included).
pub fn parse(text: &str) -> Detected {
    parse_inner(text, true)
}

/// cloudflared found in the script's output (on the server and in containers).
pub fn cloudflared_from_output(text: &str) -> Vec<Target> {
    parse_inner(text, true).found.into_iter().filter(|f| f.target.engine == Engine::Tunnel).map(|f| f.target).collect()
}

/// cloudflared on the server: the one place the lead swaps for WP-P3's detection at merge time
/// (`super::tunnel::detect_targets(server).unwrap_or_default()`).
fn cloudflared_targets(server: &str, script_output: &str) -> Vec<Target> {
    // tunnel.rs knows cloudflared in depth (token or config.yml, runner, container network); this script's own
    // findings are the fallback when its probe fails
    super::tunnel::detect_targets(server).unwrap_or_else(|_| cloudflared_from_output(script_output))
}

fn parse_inner(text: &str, with_tunnels: bool) -> Detected {
    let parts: Vec<&str> = text.split("\n@@RT@@\n").collect();
    let k = super::kv(parts[0]);
    let g = |key: &str| k.get(key).cloned().unwrap_or_default();
    let dec = |key: &str| unb64(&g(key)).unwrap_or_default();
    let procs: Vec<Proc> = g("proc").lines().filter_map(parse_proc).collect();
    let args: HashMap<u32, String> = g("args").lines().filter_map(|l| l.split_once(' ')).map(|(p, a)| (p.parse().unwrap_or(0), unb64(a).unwrap_or_default())).collect();
    let token_env: Vec<u32> = g("tokenenv").lines().filter_map(|p| p.trim().parse().ok()).collect();
    let units: HashMap<String, (String, String, String)> = ["nginx", "openresty", "caddy", "cloudflared"]
        .iter()
        .filter_map(|u| {
            let v = g(&format!("unit_{u}"));
            if v.is_empty() {
                return None;
            }
            let mut w = v.splitn(3, ' ');
            Some((u.to_string(), (w.next().unwrap_or("").into(), w.next().unwrap_or("").into(), unb64(w.next().unwrap_or("")).unwrap_or_default())))
        })
        .collect();
    let mut found: Vec<Found> = Vec::new();

    // ----- on the server itself -----
    let mut nginx_reals: Vec<String> = Vec::new();
    for key in ["openresty", "nginx", "caddy", "cloudflared"] {
        let bin = g(&format!("bin_{key}"));
        let has_proc = procs.iter().any(|p| p.host && p.comm == key);
        if key == "cloudflared" && !with_tunnels {
            continue;
        }
        if bin.is_empty() && !(key == "cloudflared" && (has_proc || units.contains_key(key) || !g("cfconf").is_empty())) {
            continue;
        }
        let real = g(&format!("real_{key}"));
        let v = dec(&format!("V_{key}"));
        let mut engine = host_engine_of(key);
        let mut t = Target { engine, place: Place::Host, bin: bin.clone(), ..Default::default() };
        let unit = units.get(key).cloned();
        let mut extra = J::obj();
        if let Some((active, enabled, _)) = &unit {
            extra.set("unit", J::s(key));
            extra.set("unitActive", J::s(active));
            extra.set("unitEnabled", J::s(enabled));
        }
        match key {
            "nginx" | "openresty" => {
                let nv = parse_v(&v);
                // an `nginx` on the PATH that is OpenResty's, or the same binary twice
                if (key == "nginx" && nv.openresty) || (!real.is_empty() && nginx_reals.contains(&real)) {
                    continue;
                }
                nginx_reals.push(real.clone());
                engine = if nv.openresty { Engine::OpenResty } else { Engine::Nginx };
                t.engine = engine;
                t.version = nv.version.clone();
                t.conf = nv.conf.clone();
                t.running = procs.iter().any(|p| p.host && (p.comm == "nginx" || p.comm == "openresty") && !real.is_empty() && p.exe.trim_end_matches(" (deleted)") == real);
                extra.set("prefix", J::s(&nv.prefix));
                extra.set("pid", J::s(&nv.pid));
                extra.set("logs", J::s(&nv.logs));
                extra.set("stream", J::s(&nv.stream));
                extra.set("real", J::s(&real));
            }
            "caddy" => {
                t.version = v.split_whitespace().next().unwrap_or("").to_string();
                let p = procs.iter().find(|p| p.host && p.comm == "caddy");
                t.running = p.is_some();
                let cmd = p.and_then(|p| args.get(&p.pid)).cloned().or_else(|| unit.as_ref().map(|u| u.2.clone())).unwrap_or_default();
                let conf = flag_value(&cmd, "--config");
                t.conf = if conf.is_empty() { "/etc/caddy/Caddyfile".into() } else { conf };
                extra.set("adapter", J::s(flag_value(&cmd, "--adapter")));
            }
            _ => {
                t.version = regex::Regex::new(r"version (\S+)").unwrap().captures(&v).map(|c| c[1].to_string()).unwrap_or_default();
                let p = procs.iter().find(|p| p.host && p.comm == "cloudflared");
                t.running = p.is_some();
                let cmd = p.and_then(|p| args.get(&p.pid)).cloned().unwrap_or_default();
                let service = unit.as_ref().map(|u| u.2.clone()).unwrap_or_default();
                let (mode, source) = if cmd.contains("--token") {
                    ("remote", "args")
                } else if p.is_some_and(|p| token_env.contains(&p.pid)) {
                    ("remote", "env")
                } else if service.contains("--token") {
                    ("remote", "service")
                } else {
                    ("local", "")
                };
                let mut conf = flag_value(&cmd, "--config");
                if conf.is_empty() {
                    conf = flag_value(&service, "--config");
                }
                if conf.is_empty() && mode == "local" {
                    conf = g("cfconf").lines().next().unwrap_or("").to_string();
                }
                t.conf = conf.clone();
                extra.set("mode", J::s(mode));
                extra.set("config", J::s(&conf));
                extra.set("tokenSource", J::s(source));
            }
        }
        t.extra = extra;
        let state = if t.running {
            "running"
        } else if unit.is_some() {
            "stopped"
        } else {
            "installed"
        };
        found.push(Found { target: t, state: state.into(), usable: true, ..Default::default() });
    }

    // ----- containers -----
    for part in parts.iter().skip(1) {
        let k = super::kv(part);
        let rt = k.get("rt").cloned().unwrap_or_default();
        let probes: HashMap<String, String> = k.get("probe").map(|p| p.lines().filter_map(|l| l.split_once(' ')).map(|(id, b)| (id.to_string(), unb64(b).unwrap_or_default())).collect()).unwrap_or_default();
        let boxes = parse_inspect(&rt, &k.get("inspect").and_then(|i| unb64(i)).unwrap_or_default());
        for b in boxes {
            let probe = probes.iter().find(|(id, _)| b.id.starts_with(id.as_str()) || id.starts_with(&b.id)).map(|(_, p)| p.clone()).unwrap_or_default();
            let Some(engine) = engine_of_box(&b, &probe) else { continue };
            if engine == Engine::Tunnel && !with_tunnels {
                continue;
            }
            let mut t = Target {
                engine,
                place: Place::Container { runtime: rt.clone(), name: b.name.clone(), image: b.image.clone(), mounts: b.mounts.clone() },
                running: b.running,
                ..Default::default()
            };
            let mut extra = J::obj().with("containerId", J::s(b.id.chars().take(12).collect::<String>()));
            if !b.compose.is_empty() {
                extra.set("compose", J::s(&b.compose));
            }
            let mut why = String::new();
            match engine {
                Engine::Nginx | Engine::OpenResty => {
                    let nv = parse_v(&probe);
                    let bin_line = probe.lines().find_map(|l| l.strip_prefix("bin=")).unwrap_or("");
                    t.bin = if engine == Engine::OpenResty { "openresty".into() } else { "nginx".into() };
                    if bin_line.ends_with("/openresty") || bin_line.ends_with("/nginx") {
                        t.bin = bin_line.rsplit('/').next().unwrap_or("nginx").to_string();
                    }
                    t.version = nv.version.clone();
                    t.conf = if probe.contains("configure arguments") { nv.conf.clone() } else if engine == Engine::OpenResty { "/usr/local/openresty/nginx/conf/nginx.conf".into() } else { "/etc/nginx/nginx.conf".into() };
                    extra.set("pid", J::s(if nv.pid.is_empty() { "/var/run/nginx.pid".to_string() } else { nv.pid.clone() }));
                    extra.set("logs", J::s(if probe.contains("configure arguments") { nv.logs.clone() } else { "/var/log/nginx".into() }));
                    extra.set("stream", J::s(&nv.stream));
                    let dir = super::nginx::dirname(&t.conf);
                    if t.host_path(&dir).is_none() {
                        why = format!("Its config folder {dir} is not mounted from the server, so Neximus cannot edit it.");
                    }
                }
                Engine::Caddy => {
                    t.bin = "caddy".into();
                    t.version = probe.lines().find(|l| l.starts_with('v')).and_then(|l| l.split_whitespace().next()).unwrap_or("").to_string();
                    let conf = flag_value(&b.command, "--config");
                    t.conf = if conf.is_empty() { "/etc/caddy/Caddyfile".into() } else { conf };
                    if t.host_path(&super::nginx::dirname(&t.conf)).is_none() {
                        why = format!("Its Caddyfile folder {} is not mounted from the server, so Neximus cannot edit it.", super::nginx::dirname(&t.conf));
                    }
                }
                Engine::Npm => {
                    let api = b.published.iter().find(|(c, _, _)| c == "81/tcp" || c == "81");
                    let (host, port) = if b.network_host {
                        ("127.0.0.1".to_string(), 81)
                    } else if let Some((_, ip, p)) = api {
                        (local_ip(ip), *p)
                    } else {
                        (b.ip.clone(), 81)
                    };
                    extra.set("apiHost", J::s(&host));
                    extra.set("apiPort", J::n(port as f64));
                    extra.set("apiPublished", J::Bool(api.is_some() || b.network_host));
                    if let Some(m) = b.mounts.iter().find(|m| m.container == "/data") {
                        extra.set("dataDir", J::s(&m.host));
                    }
                    if host.is_empty() {
                        why = "Its admin port 81 is not published and the container has no IP address Neximus can reach.".into();
                    }
                }
                Engine::Tunnel => {
                    let (mode, source) = if b.command.contains("--token") {
                        ("remote", "args")
                    } else if b.token_env {
                        ("remote", "env")
                    } else {
                        ("local", "")
                    };
                    let conf = flag_value(&b.command, "--config");
                    t.conf = conf.clone();
                    extra.set("mode", J::s(mode));
                    extra.set("config", J::s(&conf));
                    extra.set("tokenSource", J::s(source));
                }
            }
            if !b.running && why.is_empty() {
                why = "The container is stopped. Start it first.".into();
            }
            t.extra = extra;
            let claims: Vec<u16> = b.published.iter().filter(|(c, _, p)| (*p == 80 || *p == 443) && (c.ends_with("/tcp") || !c.contains('/'))).map(|(_, _, p)| *p).collect();
            let state = if b.running { "running" } else { "stopped" };
            found.push(Found { usable: why.is_empty(), why, target: t, state: state.into(), claims, container_id: b.id.clone(), conflicts: vec![] });
        }
    }

    // ----- who listens on 80/443 -----
    let lst = listeners(&unb64(&g("ss")).unwrap_or_default(), &unb64(&g("netstat")).unwrap_or_default(), &unb64(&g("tcp")).unwrap_or_default());
    let mut ports: BTreeMap<u16, String> = BTreeMap::new();
    for port in [80u16, 443] {
        let mut owner = String::new();
        let mut forwarder = false;
        for (name, pid) in lst.get(&port).cloned().unwrap_or_default() {
            if name == "docker-proxy" || name == "rootlessport" || name == "conmon" || name == "pasta" || name == "slirp4netns" {
                forwarder = true;
                continue;
            }
            let p = procs.iter().find(|p| p.pid == pid);
            let hit = match p {
                Some(p) if !p.container.is_empty() && !p.host => found.iter().position(|f| !f.container_id.is_empty() && f.container_id.starts_with(&p.container)),
                Some(p) if p.host => found.iter().position(|f| {
                    !f.target.in_container()
                        && match f.target.engine {
                            Engine::Nginx | Engine::OpenResty => f.target.extra.get("real").as_str() == p.exe.trim_end_matches(" (deleted)") && !p.exe.is_empty(),
                            Engine::Caddy => p.comm == "caddy",
                            Engine::Tunnel => p.comm == "cloudflared",
                            Engine::Npm => false,
                        }
                }),
                _ => None,
            };
            if let Some(i) = hit {
                owner = found[i].target.id();
                break;
            }
            if owner.is_empty() {
                owner = name.clone();
            }
        }
        // a published port without a userland proxy (or behind docker-proxy): the running container that publishes it
        if owner.is_empty() || forwarder {
            if let Some(f) = found.iter().find(|f| f.target.running && f.claims.contains(&port)) {
                owner = f.target.id();
            }
        }
        if let Some(f) = found.iter_mut().find(|f| f.target.id() == owner) {
            if !f.target.ports.contains(&port) {
                f.target.ports.push(port);
            }
        }
        ports.insert(port, owner);
    }
    for f in found.iter_mut() {
        if f.target.running {
            for p in f.claims.clone() {
                if !f.target.ports.contains(&p) {
                    f.target.ports.push(p);
                }
            }
        }
        f.target.ports.sort();
    }
    // two engines that want the same port
    let ids: Vec<(String, Vec<u16>)> = found.iter().map(|f| (f.target.id(), f.target.ports.iter().chain(f.claims.iter()).copied().collect())).collect();
    for f in found.iter_mut() {
        let me = f.target.id();
        let mine: Vec<u16> = f.target.ports.iter().chain(f.claims.iter()).copied().collect();
        f.conflicts = ids.iter().filter(|(id, ps)| *id != me && ps.iter().any(|p| mine.contains(p))).map(|(id, _)| id.clone()).collect();
    }
    Detected { found, ports, pkg: g("pkg"), systemd: g("systemd") == "1" }
}

/// The target the menu works on: the saved one while it is there (old settings: "native" = nginx on the server,
/// "npm" = Neximus's NPM container, else any NPM), else the running engine that owns 443, else 80, else the only one.
pub fn choose(d: &Detected, saved: &str, mode: &str) -> Option<String> {
    if !saved.is_empty() && d.get(saved).is_some() {
        return Some(saved.to_string());
    }
    if saved.is_empty() {
        match mode {
            "native" => {
                if let Some(f) = d.found.iter().find(|f| f.target.engine == Engine::Nginx && !f.target.in_container()) {
                    return Some(f.target.id());
                }
            }
            "npm" => {
                let npm: Vec<&Found> = d.found.iter().filter(|f| f.target.engine == Engine::Npm).collect();
                let ours = npm.iter().find(|f| matches!(&f.target.place, Place::Container { name, .. } if name == super::npm::NPM_CONTAINER));
                if let Some(f) = ours.or(npm.first()) {
                    return Some(f.target.id());
                }
            }
            _ => {}
        }
    }
    for port in [443u16, 80] {
        let owner = d.ports.get(&port).cloned().unwrap_or_default();
        if d.get(&owner).is_some_and(|f| f.target.running) {
            return Some(owner);
        }
    }
    if d.found.len() == 1 {
        return Some(d.found[0].target.id());
    }
    None
}

// ---------- on the server ----------

fn cache() -> &'static Mutex<HashMap<String, (Instant, Detected)>> {
    static C: OnceLock<Mutex<HashMap<String, (Instant, Detected)>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn forget(server: &str) {
    cache().lock().remove(server);
}

/// Everything on the server (kept 30 seconds, like the nginx overview).
pub fn detect(server: &str, fresh: bool) -> R<Detected> {
    if !fresh {
        if let Some((at, d)) = cache().lock().get(server) {
            if at.elapsed() < Duration::from_secs(30) {
                return Ok(d.clone());
            }
        }
    }
    let res = super::host::sh(server, &script(), Opts::root().secs(120))?;
    let mut d = parse_inner(&res.stdout, false);
    d.add(cloudflared_targets(server, &res.stdout));
    cache().lock().insert(server.to_string(), (Instant::now(), d.clone()));
    Ok(d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::b64;

    pub const NGINX_V: &str = "nginx version: nginx/1.22.1\nbuilt with OpenSSL 3.0.22 25 Aug 2026\nTLS SNI support enabled\nconfigure arguments: --with-cc-opt='-g -O2 -ffile-prefix-map=/build/reproducible-path/nginx-1.22.1=. -fstack-protector-strong' --with-ld-opt='-Wl,-z,relro' --prefix=/usr/share/nginx --conf-path=/etc/nginx/nginx.conf --http-log-path=/var/log/nginx/access.log --error-log-path=stderr --lock-path=/var/lock/nginx.lock --pid-path=/run/nginx.pid --modules-path=/usr/lib/nginx/modules --with-http_v2_module --with-stream=dynamic --with-stream_geoip_module=dynamic\n";
    pub const OPENRESTY_V: &str = "nginx version: openresty/1.31.9.1\nbuilt by gcc 12.2.0 (Debian 12.2.0-14+deb12u1) \nbuilt with OpenSSL 3.5.9 29 Sep 2026\nTLS SNI support enabled\nconfigure arguments: --prefix=/usr/local/openresty/nginx --with-cc-opt='-O2 -DNGX_LUA_ABORT_AT_PANIC -I/usr/local/openresty/zlib/include' --add-module=../ngx_lua-0.10.32rc8 --with-stream --with-http_v2_module --with-http_ssl_module\n";
    const SS: &str = "State  Recv-Q Send-Q Local Address:Port  Peer Address:PortProcess\nLISTEN 0      128      0.0.0.0:22   0.0.0.0:* users:((\"sshd\",pid=1,fd=3))\nLISTEN 0      511      0.0.0.0:80   0.0.0.0:* users:((\"nginx\",pid=16,fd=5),(\"nginx\",pid=17,fd=5))\nLISTEN 0      4096     0.0.0.0:443  0.0.0.0:* users:((\"docker-proxy\",pid=900,fd=4))\nLISTEN 0      511      0.0.0.0:8081 0.0.0.0:* users:((\"openresty\",pid=13,fd=6))\nLISTEN 0      511         [::]:80      [::]:* users:((\"nginx\",pid=16,fd=6))\n";
    const PS: &str = "{\"Command\":\"\\\"/docker-entrypoint.sh nginx -g 'daemon off;'\\\"\",\"ID\":\"1111111111111111111111111111111111111111111111111111111111111111\",\"Image\":\"nginx:1.27\",\"Names\":\"web-nginx\",\"State\":\"running\"}\n{\"Command\":\"\\\"/init\\\"\",\"ID\":\"2222222222222222222222222222222222222222222222222222222222222222\",\"Image\":\"jc21/nginx-proxy-manager:2.12.1\",\"Names\":\"my-npm\",\"State\":\"running\"}\n";
    const INSPECT: &str = r#"[{"Id":"1111111111111111111111111111111111111111111111111111111111111111","Name":"/web-nginx","Config":{"Image":"nginx:1.27","Cmd":["nginx","-g","daemon off;"],"Labels":{"com.docker.compose.project":"web"}},"State":{"Status":"running","Running":true},"HostConfig":{"NetworkMode":"web_default"},"Mounts":[{"Type":"bind","Source":"/srv/box/nginx","Destination":"/etc/nginx"}],"NetworkSettings":{"IPAddress":"","Ports":{"443/tcp":[{"HostIp":"0.0.0.0","HostPort":"443"}]},"Networks":{"web_default":{"IPAddress":"172.18.0.2"}}}},
{"Id":"2222222222222222222222222222222222222222222222222222222222222222","Name":"/my-npm","Config":{"Image":"jc21/nginx-proxy-manager:2.12.1","Cmd":null},"State":{"Status":"running","Running":true},"HostConfig":{"NetworkMode":"bridge"},"Mounts":[{"Source":"/srv/npm/data","Destination":"/data"}],"NetworkSettings":{"IPAddress":"172.17.0.3","Ports":{"80/tcp":[{"HostIp":"0.0.0.0","HostPort":"80"}],"81/tcp":[{"HostIp":"127.0.0.1","HostPort":"8181"}]}}},
{"Id":"4444444444444444444444444444444444444444444444444444444444444444","Name":"/tunnel","Config":{"Image":"cloudflare/cloudflared:latest","Cmd":["tunnel","--no-autoupdate","run","--token","***"]},"State":{"Status":"exited","Running":false},"HostConfig":{"NetworkMode":"host"},"Mounts":[],"NetworkSettings":{"Ports":{}}},
{"Id":"5555555555555555555555555555555555555555555555555555555555555555","Name":"/npm2","Config":{"Image":"jc21/nginx-proxy-manager:latest","Env":["X=1"]},"State":{"Running":false,"Status":"exited"},"HostConfig":{"NetworkMode":"bridge"},"Mounts":[],"NetworkSettings":{"IPAddress":"172.17.0.9","Ports":{}}}]"#;

    fn sample() -> String {
        let procs = "proc=13 openresty 1 - /usr/local/openresty/nginx/sbin/nginx\nproc=16 nginx 1 - /usr/sbin/nginx\nproc=17 nginx 1 - /usr/sbin/nginx\nproc=900 docker-proxy 1 - /usr/bin/docker-proxy\nproc=1200 nginx 0 1111111111111111111111111111111111111111111111111111111111111111 /usr/sbin/nginx\n";
        let probe = format!("bin=/usr/sbin/nginx\n{}", NGINX_V);
        format!(
            "pkg=apt-get\nbin_nginx=/usr/sbin/nginx\nreal_nginx=/usr/sbin/nginx\nV_nginx={}\nbin_openresty=/usr/local/openresty/bin/openresty\nreal_openresty=/usr/local/openresty/nginx/sbin/nginx\nV_openresty={}\n{procs}ss={}\ntcp=\n@@RT@@\nrt=docker\nps={}\ninspect={}\nprobe=1111111111111111111111111111111111111111111111111111111111111111 {}\n",
            b64(NGINX_V),
            b64(OPENRESTY_V),
            b64(SS),
            b64(PS),
            b64(INSPECT),
            b64(&probe)
        )
    }

    #[test]
    fn nginx_v() {
        let v = parse_v(NGINX_V);
        assert_eq!((v.version.as_str(), v.conf.as_str(), v.pid.as_str(), v.logs.as_str(), v.stream.as_str(), v.openresty), ("1.22.1", "/etc/nginx/nginx.conf", "/run/nginx.pid", "/var/log/nginx", "dynamic", false));
        let o = parse_v(OPENRESTY_V);
        assert_eq!((o.version.as_str(), o.conf.as_str(), o.pid.as_str(), o.logs.as_str(), o.stream.as_str(), o.openresty), ("1.31.9.1", "/usr/local/openresty/nginx/conf/nginx.conf", "/usr/local/openresty/nginx/logs/nginx.pid", "/usr/local/openresty/nginx/logs", "builtin", true));
    }

    #[test]
    fn ports_from_ss_netstat_and_proc() {
        let l = listeners(SS, "", "");
        assert_eq!(l[&80], vec![("nginx".to_string(), 16), ("nginx".to_string(), 17)]);
        assert_eq!(l[&443], vec![("docker-proxy".to_string(), 900)]);
        assert!(!l.contains_key(&8081));
        let n = listeners("", "Active Internet connections (only servers)\nProto Recv-Q Send-Q Local Address Foreign Address State PID/Program name\ntcp 0 0 0.0.0.0:80 0.0.0.0:* LISTEN 812/nginx: master\ntcp6 0 0 :::443 :::* LISTEN 99/caddy\n", "");
        assert_eq!(n[&80], vec![("nginx".to_string(), 812)]);
        assert_eq!(n[&443], vec![("caddy".to_string(), 99)]);
        let t = listeners("", "", "  sl  local_address rem_address   st\n   0: 00000000:0050 00000000:0000 0A 00000000:00000000\n   1: 00000000:01BB 00000000:0000 01 0\n");
        assert!(t.contains_key(&80) && !t.contains_key(&443));
        // ss without the process column (not root)
        let s = listeners("LISTEN 0 511 *:443 *:*\n", "", "");
        assert!(s[&443].is_empty());
    }

    #[test]
    fn detection_and_choice() {
        let d = parse(&sample());
        let ids: Vec<String> = d.found.iter().map(|f| f.target.id()).collect();
        assert_eq!(ids, vec!["openresty@host", "nginx@host", "nginx@docker:web-nginx", "npm@docker:my-npm", "tunnel@docker:tunnel", "npm@docker:npm2"]);
        let ng = d.get("nginx@host").unwrap();
        assert!(ng.target.running);
        assert_eq!(ng.target.ports, vec![80]);
        assert_eq!(ng.target.conf, "/etc/nginx/nginx.conf");
        assert_eq!(ng.state, "running");
        let or = d.get("openresty@host").unwrap();
        assert!(or.target.running);
        assert!(or.target.ports.is_empty());
        assert_eq!(or.target.conf, "/usr/local/openresty/nginx/conf/nginx.conf");
        assert_eq!(or.target.extra.get("pid").text(), "/usr/local/openresty/nginx/logs/nginx.pid");
        let web = d.get("nginx@docker:web-nginx").unwrap();
        assert_eq!(web.target.ports, vec![443]);
        assert!(web.usable, "{}", web.why);
        assert_eq!(web.target.host_path("/etc/nginx/conf.d/a.conf").as_deref(), Some("/srv/box/nginx/conf.d/a.conf"));
        assert_eq!(web.target.extra.get("compose").text(), "web");
        let npm = d.get("npm@docker:my-npm").unwrap();
        assert_eq!((npm.target.extra.get("apiHost").text(), npm.target.extra.get("apiPort").text()), ("127.0.0.1".into(), "8181".into()));
        assert_eq!(npm.target.extra.get("dataDir").text(), "/srv/npm/data");
        assert_eq!(npm.conflicts, vec!["nginx@host"]);
        assert!(ng.conflicts.contains(&"npm@docker:my-npm".to_string()));
        let npm2 = d.get("npm@docker:npm2").unwrap();
        assert_eq!(npm2.target.extra.get("apiHost").text(), "172.17.0.9");
        assert_eq!(npm2.state, "stopped");
        assert!(!npm2.usable);
        let tun = d.get("tunnel@docker:tunnel").unwrap();
        assert_eq!((tun.target.extra.get("mode").text(), tun.target.extra.get("tokenSource").text()), ("remote".into(), "args".into()));
        assert_eq!(d.ports[&80], "nginx@host");
        assert_eq!(d.ports[&443], "nginx@docker:web-nginx");
        // 443 wins, then the saved one, then the old modes
        assert_eq!(choose(&d, "", "").as_deref(), Some("nginx@docker:web-nginx"));
        assert_eq!(choose(&d, "openresty@host", "").as_deref(), Some("openresty@host"));
        assert_eq!(choose(&d, "", "native").as_deref(), Some("nginx@host"));
        assert_eq!(choose(&d, "", "npm").as_deref(), Some("npm@docker:my-npm"));
        assert_eq!(choose(&d, "caddy@host", "").as_deref(), Some("nginx@docker:web-nginx"));
        assert_eq!(d.installable(), vec!["caddy"]);
        let j = d.to_json(Some("nginx@host"));
        assert_eq!(j.get("ports").get("443").text(), "nginx@docker:web-nginx");
        assert_eq!(j.get("targets").arr().len(), 6);
        // nothing on 80/443 and two engines: no choice
        let mut e = d.clone();
        e.ports.clear();
        assert_eq!(choose(&e, "", ""), None);
        e.found.truncate(1);
        assert_eq!(choose(&e, "", "").as_deref(), Some("openresty@host"));
    }

    #[test]
    fn host_caddy_and_cloudflared() {
        let text = format!(
            "bin_caddy=/usr/bin/caddy\nreal_caddy=/usr/bin/caddy\nV_caddy={}\nbin_cloudflared=/usr/bin/cloudflared\nV_cloudflared={}\nunit_cloudflared=active enabled {}\nproc=50 caddy 1 - /usr/bin/caddy\nargs=50 {}\nproc=60 cloudflared 1 - /usr/bin/cloudflared\nargs=60 {}\nss={}\n",
            b64("v2.8.4 h1:abc="),
            b64("cloudflared version 2025.1.0 (built 2025-01-01)"),
            b64("{ path=/usr/bin/cloudflared ; argv[]=/usr/bin/cloudflared --no-autoupdate tunnel run --token *** ; }"),
            b64("/usr/bin/caddy run --environ --config /etc/caddy/Caddyfile --adapter caddyfile "),
            b64("/usr/bin/cloudflared --no-autoupdate tunnel run --token *** "),
            b64("LISTEN 0 4096 *:443 *:* users:((\"caddy\",pid=50,fd=7))\nLISTEN 0 4096 *:80 *:* users:((\"caddy\",pid=50,fd=8))\n"),
        );
        let d = parse(&text);
        let c = d.get("caddy@host").unwrap();
        assert_eq!((c.target.version.as_str(), c.target.conf.as_str(), c.target.running), ("v2.8.4", "/etc/caddy/Caddyfile", true));
        assert_eq!(c.target.ports, vec![80, 443]);
        let t = d.get("tunnel@host").unwrap();
        assert_eq!(t.target.version, "2025.1.0");
        assert_eq!(t.target.extra.get("mode").text(), "remote");
        assert_eq!(t.target.extra.get("tokenSource").text(), "args");
        assert_eq!(t.state, "running");
        assert_eq!(choose(&d, "", "").as_deref(), Some("caddy@host"));
        // the way detect() puts it together: without cloudflared, then cloudflared added
        let mut split = parse_inner(&text, false);
        assert!(split.get("tunnel@host").is_none());
        split.add(cloudflared_targets("srv", &text));
        assert_eq!(split.get("tunnel@host").unwrap().state, "running");
        assert_eq!(split.found.len(), d.found.len());
        // a locally managed tunnel with its config
        let d2 = parse(&format!("bin_cloudflared=/usr/local/bin/cloudflared\ncfconf=/etc/cloudflared/config.yml\nproc=7 cloudflared 1 - /usr/local/bin/cloudflared\nargs=7 {}\n", b64("cloudflared tunnel --config /etc/cloudflared/config.yml run")));
        let t2 = d2.get("tunnel@host").unwrap();
        assert_eq!((t2.target.extra.get("mode").text(), t2.target.conf.as_str()), ("local".into(), "/etc/cloudflared/config.yml"));
        // the script blanks tokens on the server: check the sed expressions
        assert!(script().contains("TUNNEL_TOKEN=)[^\" ]*/\\1***/g"));
    }
}
