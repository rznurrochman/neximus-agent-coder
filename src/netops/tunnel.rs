//! Cloudflare Tunnel in the Proxy menu: the Tunnel engine (each host is a public hostname of the server's tunnel,
//! going straight to an app such as http://localhost:3000) and the "through Cloudflare Tunnel" option of the hosts of
//! the other engines (the hostname goes through the tunnel to the local nginx / OpenResty / Caddy / NPM, so ports
//! 80/443 need not be open).
//!
//! One tunnel per server, shared with the Remote Access menu: the API token, the account and the tunnel records are
//! Remote Access's own (crate::views::access::core::{CF_TOKEN, CF_ACCOUNT, CF_ZONE, TUNNELS}). A tunnel record gains `serverId`
//! when it is the tunnel of a saved server. A cloudflared found on the server is followed (adopted), never doubled:
//! - remotely managed (`--token` / `TUNNEL_TOKEN`, made with the API or in the dashboard): its ingress is edited
//!   through the API (GET/PUT configurations), so a token is needed to change it;
//! - locally managed (config.yml + credentials file): the `ingress:` list of config.yml is edited in place (the rest
//!   of the file and the comments stay), checked with `cloudflared tunnel ingress validate` (the old file comes back
//!   when that fails), then cloudflared restarts.
//!
//! Only the rule being changed is touched: the rules of Remote Access, of the dashboard and the final catch-all stay.
//! A CNAME <hostname> → <id>.cfargotunnel.com is made through the API when there is a token, and removed only when it
//! points to this tunnel. What the Proxy keeps for itself (the hostnames it made, rules switched off) is in the data
//! file's meta table ("proxy-tunnel:<server>").
use super::host::{self, Opts};
use super::json::J;
use super::nginx as ng;
use super::proxy::{start_job, Job, JobLog};
use super::target::{Engine, Mount, Place, Target};
use super::{err, fail, shq, R};
use crate::views::access::core::{cf, CF_ACCOUNT, CF_TOKEN, CF_ZONE, PCS, TUNNELS};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The comment on the DNS records the Proxy makes.
pub const DNS_COMMENT: &str = "Neximus Proxy (Cloudflare Tunnel)";
/// The files of a tunnel that Neximus runs on a server.
pub const ENV_FILE: &str = "/etc/cloudflared/neximus.env";
pub const RUNNER: &str = "/usr/local/sbin/neximus-cloudflared";
pub const PID_FILE: &str = "/run/neximus-cloudflared.pid";
pub const LOG_FILE: &str = "/var/log/neximus-cloudflared.log";

const UNDECRYPTABLE: &str = "The saved Cloudflare token could not be decrypted here (it was saved by another user or on another machine). Save it again.";
const NO_TOKEN: &str = "Save a Cloudflare API token first (it needs Account › Cloudflare Tunnel › Edit, Account › Account Settings › Read, Zone › Zone › Read and Zone › DNS › Edit).";

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

fn to_j(v: &Value) -> J {
    J::parse(&v.to_string()).unwrap_or(J::Null)
}

fn to_v(j: &J) -> Value {
    serde_json::from_str(&j.stringify()).unwrap_or(Value::Null)
}

fn cf_err(e: String) -> super::Fail {
    err(format!("Cloudflare: {e}"))
}

fn uuid_like(t: &str) -> bool {
    let parts: Vec<&str> = t.split('-').collect();
    parts.len() == 5 && [8, 4, 4, 4, 12].iter().zip(&parts).all(|(n, p)| p.len() == *n && p.chars().all(|c| c.is_ascii_hexdigit()))
}

// ---------- the tunnel token ----------

/// What a tunnel token says: it is base64 JSON {"a": account tag, "t": tunnel id, "s": secret}.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TokenInfo {
    pub account: String,
    pub tunnel_id: String,
}

pub fn token_info(token: &str) -> Option<TokenInfo> {
    use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
    use base64::Engine;
    let t = token.trim().trim_matches(|c| c == '"' || c == '\'');
    if t.is_empty() {
        return None;
    }
    let bytes = [STANDARD, URL_SAFE, STANDARD_NO_PAD, URL_SAFE_NO_PAD].iter().find_map(|e| e.decode(t).ok())?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    let id = v.get("t")?.as_str()?;
    uuid_like(id).then(|| TokenInfo { account: s(&v, "a").to_string(), tunnel_id: id.to_lowercase() })
}

// ---------- detection support: a cloudflared process, unit or container ----------

/// A cloudflared that runs (or would run) a tunnel, as its command line says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Proc {
    /// from the cloudflared program on (an interpreter in front is left out)
    pub argv: Vec<String>,
    /// `--token` or the TUNNEL_TOKEN environment variable
    pub token: String,
    /// `--config`
    pub config: String,
    /// `--credentials-file` / `--cred-file`
    pub credentials: String,
    /// `tunnel run <name or id>`
    pub tunnel_ref: String,
}

/// Flags of cloudflared that take a value (so the word after them is not a command).
const VALUE_FLAGS: &[&str] = &[
    "token", "token-file", "config", "credentials-file", "cred-file", "credentials-contents", "url", "loglevel", "transport-loglevel", "logfile", "log-directory", "log-format", "output",
    "metrics", "protocol", "edge-ip-version", "pidfile", "origincert", "region", "retries", "grace-period", "name", "hostname", "tag", "label", "edge", "edge-bind-address",
    "ha-connections", "management-hostname", "icmpv4-src", "icmpv6-src", "trace-output", "autoupdate-freq", "service-op-ip", "max-active-flows", "unix-socket", "bastion",
    "proxy-address", "proxy-port", "http-host-header", "origin-server-name", "origin-ca-pool", "lb-pool", "features", "dns-resolver-addrs", "max-edge-addr-retries", "rpc-timeout",
    "write-stream-timeout", "connect-timeout", "tls-timeout", "tcp-keepalive", "keepalive-timeout", "keepalive-connections", "proxy-connect-timeout", "proxy-tls-timeout",
    "proxy-tcp-keepalive", "proxy-keepalive-timeout", "proxy-keepalive-connections",
];

fn base_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// The tunnel of a cloudflared command line: None for anything that is not `cloudflared tunnel [run]` (the client
/// commands `access`, `proxy-dns`, `service install`, `tunnel create`, `--version`, an interpreter running something
/// else). `env_token` is TUNNEL_TOKEN of its environment.
pub fn parse_argv(argv: &[String], env_token: &str) -> Option<Proc> {
    let start = argv.iter().take(2).position(|a| base_name(a).starts_with("cloudflared"))?;
    if start == 1 && !["sh", "bash", "dash", "ash", "busybox", "env", "nohup", "setsid", "tini", "dumb-init"].contains(&base_name(&argv[0])) {
        return None;
    }
    let args = &argv[start + 1..];
    let mut p = Proc { argv: argv[start..].to_vec(), token: env_token.trim().to_string(), ..Default::default() };
    let mut positional: Vec<&str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a.starts_with('-') && a.len() > 1 {
            let bare = a.trim_start_matches('-');
            let (name, inline) = match bare.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (bare, None),
            };
            let value = match inline {
                Some(v) => Some(v),
                None if VALUE_FLAGS.contains(&name) => {
                    i += 1;
                    args.get(i).cloned()
                }
                None => None,
            };
            let value = value.unwrap_or_default();
            match name {
                "token" => p.token = value,
                "config" => p.config = value,
                "credentials-file" | "cred-file" => p.credentials = value,
                "version" | "v" | "help" | "h" => return None,
                _ => {}
            }
        } else {
            positional.push(a);
        }
        i += 1;
    }
    match positional.first().copied() {
        Some("tunnel") => match positional.get(1).copied() {
            Some("run") | None => p.tunnel_ref = positional.get(2).map(|x| x.to_string()).unwrap_or_default(),
            _ => return None,
        },
        // the old form: `cloudflared --config x.yml` (or only a token)
        None if !p.token.is_empty() || !p.config.is_empty() => {}
        _ => return None,
    }
    Some(p)
}

/// A systemd ExecStart= line as words (its `-`, `@`, `!`, `+`, `:` prefixes and simple quotes dropped).
pub fn exec_start_argv(line: &str) -> Vec<String> {
    let l = line.trim().trim_start_matches(|c| "-@!+:".contains(c));
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut any = false;
    for c in l.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                any = true;
            }
            None if c.is_whitespace() => {
                if !cur.is_empty() || any {
                    out.push(std::mem::take(&mut cur));
                }
                any = false;
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() || any {
        out.push(cur);
    }
    out
}

/// Sets the tunnel facts of a target from its command line: remotely managed (a token) or locally managed (a config
/// file or `tunnel run <name>`).
pub fn fill_target(t: &mut Target, p: &Proc) {
    t.engine = Engine::Tunnel;
    if !matches!(t.extra, J::Obj(_)) {
        t.extra = J::obj();
    }
    if t.bin.is_empty() {
        t.bin = p.argv.first().cloned().unwrap_or_else(|| "cloudflared".into());
    }
    if let Some(ti) = token_info(&p.token) {
        t.extra.set("managed", J::s("remote"));
        t.extra.set("tunnelId", J::s(&ti.tunnel_id));
        t.extra.set("account", J::s(&ti.account));
        return;
    }
    t.extra.set("managed", J::s("local"));
    t.conf = p.config.clone();
    if !p.tunnel_ref.is_empty() {
        t.extra.set("tunnelRef", J::s(&p.tunnel_ref));
        if uuid_like(&p.tunnel_ref) {
            t.extra.set("tunnelId", J::s(p.tunnel_ref.to_lowercase()));
        }
    }
    if !p.credentials.is_empty() {
        t.extra.set("credentialsFile", J::s(&p.credentials));
    }
}

/// A cloudflared process of the server: its command line (NUL separated as in /proc/<pid>/cmdline, or one word per
/// line) and its environment ("KEY=value" pairs). None when it runs no tunnel.
pub fn target_from_process(argv: &[String], env: &[(String, String)]) -> Option<Target> {
    let token = env.iter().find(|(k, _)| k == "TUNNEL_TOKEN").map(|(_, v)| v.as_str()).unwrap_or("");
    let p = parse_argv(argv, token)?;
    let mut t = Target { engine: Engine::Tunnel, place: Place::Host, running: true, extra: J::obj(), ..Default::default() };
    fill_target(&mut t, &p);
    t.extra.set("runner", J::s("process"));
    Some(t)
}

/// A cloudflared container from `docker inspect <name>` / `podman inspect <name>` (the JSON array or its object).
pub fn target_from_inspect(runtime: &str, inspect: &str) -> Option<Target> {
    let v: Value = serde_json::from_str(inspect).ok()?;
    let o = if v.is_array() { v.get(0)?.clone() } else { v };
    let name = s(&o, "Name").trim_start_matches('/').to_string();
    let mut argv = vec![s(&o, "Path").to_string()];
    argv.extend(o["Args"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default());
    let env: Vec<(String, String)> = o.pointer("/Config/Env").and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.as_str()).filter_map(|kv| kv.split_once('=')).map(|(k, v)| (k.to_string(), v.to_string())).collect()).unwrap_or_default();
    let token = env.iter().find(|(k, _)| k == "TUNNEL_TOKEN").map(|(_, v)| v.as_str()).unwrap_or("");
    let p = parse_argv(&argv, token)?;
    let mounts = o["Mounts"].as_array().map(|a| a.iter().map(|m| Mount { host: s(m, "Source").to_string(), container: s(m, "Destination").to_string() }).filter(|m| !m.host.is_empty() && !m.container.is_empty()).collect()).unwrap_or_default();
    let image = o.pointer("/Config/Image").and_then(Value::as_str).unwrap_or("").to_string();
    let mut t = Target {
        engine: Engine::Tunnel,
        place: Place::Container { runtime: runtime.to_string(), name: name.clone(), image, mounts },
        bin: "cloudflared".into(),
        running: o.pointer("/State/Running").and_then(Value::as_bool).unwrap_or(false),
        extra: J::obj(),
        ..Default::default()
    };
    fill_target(&mut t, &p);
    t.bin = "cloudflared".into();
    t.extra.set("runner", J::s("container"));
    let network = o.pointer("/HostConfig/NetworkMode").and_then(Value::as_str).unwrap_or("").to_string();
    t.extra.set("network", J::s(&network));
    let gateway = o.pointer("/NetworkSettings/Networks").and_then(Value::as_object).and_then(|m| m.values().map(|n| s(n, "Gateway")).find(|g| !g.is_empty())).unwrap_or("");
    if !gateway.is_empty() {
        t.extra.set("gateway", J::s(gateway));
    }
    Some(t)
}

/// What config.yml of a locally-managed tunnel says.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalConfig {
    /// the tunnel's id or name
    pub tunnel: String,
    pub credentials_file: String,
    pub ingress: Vec<Value>,
}

fn yaml_to_json(text: &str) -> Result<Value, String> {
    let y: serde_yaml::Value = serde_yaml::from_str(text).map_err(|e| e.to_string())?;
    serde_json::to_value(&y).map_err(|e| e.to_string())
}

pub fn parse_config(text: &str) -> Result<LocalConfig, String> {
    let v = if text.trim().is_empty() { Value::Null } else { yaml_to_json(text).map_err(|e| format!("config.yml cannot be read: {e}"))? };
    let scalar = |x: &Value| match x {
        Value::String(t) => t.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    Ok(LocalConfig {
        tunnel: scalar(&v["tunnel"]),
        credentials_file: scalar(&v["credentials-file"]),
        ingress: v["ingress"].as_array().cloned().unwrap_or_default(),
    })
}

// ---------- config.yml: the ingress list edited in place ----------

fn line_body(l: &str) -> &str {
    l.trim_end_matches(['\n', '\r'])
}

fn indent_of(l: &str) -> usize {
    l.len() - l.trim_start_matches([' ', '\t']).len()
}

fn is_ingress_key(l: &str) -> bool {
    let b = line_body(l);
    b.starts_with("ingress:") || b.starts_with("\"ingress\":") || b.starts_with("'ingress':")
}

/// One rule of the list as it is written (its comments included).
struct Entry {
    raw: String,
    value: Value,
}

/// The `ingress:` list of config.yml: where it is and its rules as written.
struct IngressBlock {
    key: usize,
    end: usize,
    prelude: String,
    indent: String,
    entries: Vec<Entry>,
}

fn find_block(lines: &[&str]) -> Result<Option<IngressBlock>, String> {
    let Some(key) = lines.iter().position(|l| is_ingress_key(l)) else { return Ok(None) };
    let after = line_body(lines[key]).split_once(':').map(|x| x.1).unwrap_or("").trim();
    if !after.is_empty() && !after.starts_with('#') {
        return Err("The ingress list of config.yml is written on one line ([...]): change it to one rule per line first, or edit it by hand.".into());
    }
    let mut end = key + 1;
    while end < lines.len() {
        let b = line_body(lines[end]);
        if b.trim().is_empty() || b.starts_with(' ') || b.starts_with('\t') || b.starts_with('-') || b.starts_with('#') {
            end += 1;
        } else {
            break;
        }
    }
    // blank lines and comments at the end belong to what follows
    while end > key + 1 && (line_body(lines[end - 1]).trim().is_empty() || lines[end - 1].starts_with('#')) {
        end -= 1;
    }
    let first_item = (key + 1..end).find(|&i| line_body(lines[i]).trim_start().starts_with('-'));
    let Some(first) = first_item else {
        return Ok(Some(IngressBlock { key, end, prelude: lines[key + 1..end].concat(), indent: "  ".into(), entries: Vec::new() }));
    };
    let n = indent_of(lines[first]);
    let indent = lines[first][..n].to_string();
    let starts: Vec<usize> = (first..end)
        .filter(|&i| {
            let b = line_body(lines[i]);
            indent_of(b) == n && (b.trim_start() == "-" || b.trim_start().starts_with("- "))
        })
        .collect();
    let mut entries = Vec::new();
    for (k, &st) in starts.iter().enumerate() {
        let stop = starts.get(k + 1).copied().unwrap_or(end);
        let mut raw = lines[st..stop].concat();
        if !raw.ends_with('\n') {
            raw.push('\n');
        }
        let dedented: String = lines[st..stop].iter().map(|l| if l.len() >= n && l[..n].trim().is_empty() { &l[n..] } else { l.trim_start() }).collect();
        let list = yaml_to_json(&dedented).map_err(|e| format!("A rule of the ingress list of config.yml cannot be read: {e}"))?;
        let value = list.as_array().and_then(|a| a.first()).cloned().ok_or("A rule of the ingress list of config.yml cannot be read.")?;
        entries.push(Entry { raw, value });
    }
    Ok(Some(IngressBlock { key, end, prelude: lines[key + 1..first].concat(), indent, entries }))
}

/// One rule written as a list item at `indent`.
fn emit_rule(rule: &Value, indent: &str) -> String {
    let text = serde_yaml::to_string(&vec![rule]).unwrap_or_default();
    text.lines().map(|l| format!("{indent}{l}\n")).collect()
}

/// config.yml with its ingress list set to `rules`. The rules that did not change keep their text (and comments),
/// the rest of the file stays as it is; a file without an ingress list gets one at the end.
pub fn set_ingress(text: &str, rules: &[Value]) -> Result<String, String> {
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let out = match find_block(&lines)? {
        None => {
            let mut out = text.to_string();
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("ingress:\n");
            for r in rules {
                out.push_str(&emit_rule(r, "  "));
            }
            out
        }
        Some(b) => {
            let mut out: String = lines[..b.key].concat();
            let mut key_line = lines[b.key].to_string();
            if !key_line.ends_with('\n') {
                key_line.push('\n');
            }
            out.push_str(&key_line);
            out.push_str(&b.prelude);
            let mut used = vec![false; b.entries.len()];
            for r in rules {
                match b.entries.iter().enumerate().position(|(i, e)| !used[i] && e.value == *r) {
                    Some(i) => {
                        used[i] = true;
                        out.push_str(&b.entries[i].raw);
                    }
                    None => out.push_str(&emit_rule(r, &b.indent)),
                }
            }
            out.push_str(&lines[b.end..].concat());
            out
        }
    };
    // never write what does not read back as the list asked for
    let back = parse_config(&out)?;
    if back.ingress != rules {
        return Err("config.yml could not be changed safely (the new ingress list does not read back the same). Edit it by hand.".into());
    }
    Ok(out)
}

// ---------- rules and items ----------

/// An item id of a rule: stable for its hostname and path.
pub fn rule_id(hostname: &str, path: &str) -> String {
    let h: String = super::md5(format!("{hostname}\n{path}").as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    format!("t{}", &h[..12])
}

fn id_of(rule: &Value) -> String {
    rule_id(s(rule, "hostname"), s(rule, "path"))
}

/// (scheme, host, port) of a service: "http://localhost:3000" → ("http", "localhost", 3000). Ports default to 80 /
/// 443; "http_status:404" → ("http_status", "404", 0); "unix:/run/app.sock" → ("unix", "/run/app.sock", 0).
pub fn parse_service(svc: &str) -> (String, String, u16) {
    let Some((scheme, rest)) = svc.split_once("://") else {
        let (a, b) = svc.split_once(':').unwrap_or((svc, ""));
        return (a.to_string(), b.to_string(), 0);
    };
    let hostport = rest.split('/').next().unwrap_or("");
    let (host, port) = if let Some(end) = hostport.strip_prefix('[').and_then(|x| x.find(']')) {
        let h = &hostport[..end + 2];
        (h.to_string(), hostport[end + 2..].trim_start_matches(':').parse().ok())
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().ok()),
            None => (hostport.to_string(), None),
        }
    };
    let default = match scheme {
        "https" => 443,
        "http" => 80,
        "ssh" => 22,
        "rdp" => 3389,
        _ => 0,
    };
    (scheme.to_string(), host, port.unwrap_or(default))
}

/// (zone id, zone name, subdomain) of a hostname: the longest zone of the token it belongs to. Without zones the
/// last two labels are taken as the zone (id "").
pub fn zone_split(hostname: &str, zones: &[cf::Named]) -> (String, String, String) {
    let h = hostname.to_lowercase();
    let best = zones.iter().filter(|z| h == z.1.to_lowercase() || h.ends_with(&format!(".{}", z.1.to_lowercase()))).max_by_key(|z| z.1.len());
    match best {
        Some(z) => {
            let sub = if h.len() > z.1.len() { h[..h.len() - z.1.len() - 1].to_string() } else { String::new() };
            (z.0.clone(), z.1.clone(), sub)
        }
        None => {
            let labels: Vec<&str> = h.split('.').collect();
            let k = labels.len().saturating_sub(2);
            (String::new(), labels[k..].join("."), labels[..k].join("."))
        }
    }
}

/// What the items of a tunnel need to know besides the rules.
#[derive(Default)]
struct View {
    tunnel_id: String,
    zones: Vec<cf::Named>,
    /// hostnames the Proxy made / routed to a local engine
    ours: Vec<String>,
    routes: Vec<String>,
    /// hostnames of Remote Access (its rules of this tunnel)
    access: Vec<String>,
}

/// A rule as an item of the Tunnel engine.
fn item_of(rule: &Value, view: &View, enabled: bool) -> J {
    let hostname = s(rule, "hostname").to_string();
    let path = s(rule, "path").to_string();
    let service = s(rule, "service").to_string();
    let (scheme, host, port) = parse_service(&service);
    let (zone_id, zone, sub) = zone_split(&hostname, &view.zones);
    let o = &rule["originRequest"];
    let web = scheme == "http" || scheme == "https";
    let owner = if view.access.contains(&hostname) { "remote-access" } else if view.ours.contains(&hostname) { "neximus" } else { "" };
    let v = json!({
        "id": rule_id(&hostname, &path),
        "kind": "proxy",
        "engine": "tunnel",
        "domains": [hostname],
        "enabled": enabled,
        "scheme": scheme,
        "forwardHost": host.trim_start_matches('[').trim_end_matches(']'),
        "forwardPort": port,
        "path": path,
        "service": service,
        "noTLSVerify": o["noTLSVerify"].as_bool().unwrap_or(false),
        "httpHostHeader": s(o, "httpHostHeader"),
        "originServerName": s(o, "originServerName"),
        "tunnel": { "zoneId": zone_id, "zone": zone, "subdomain": sub, "hostname": hostname, "tunnelId": view.tunnel_id },
        "origin": if owner == "neximus" { "neximus" } else { "external" },
        "owner": owner,
        "route": view.routes.contains(&hostname),
        // other services (ssh://, tcp://, rdp://, http_status:) and Remote Access's hostnames are only shown here
        "readonly": !web || owner == "remote-access",
    });
    to_j(&v)
}

fn text_of(v: &J) -> String {
    match v {
        J::Null => String::new(),
        other => other.text().trim().to_string(),
    }
}

/// The first non-empty text among some fields of the input (and of its `tunnel` object).
fn field(input: &J, keys: &[&str]) -> String {
    for k in keys {
        let t = text_of(input.get(k));
        if !t.is_empty() {
            return t;
        }
        let t = text_of(input.get("tunnel").get(k));
        if !t.is_empty() {
            return t;
        }
    }
    String::new()
}

/// The hostname an input asks for: a zone of the token (`zoneId`, or its name `zone`) plus `subdomain` ("" for the
/// zone itself), else `hostname` or the first of `domains`. Returns (hostname, zone id).
pub fn hostname_of(input: &J, zones: &[cf::Named]) -> R<(String, String)> {
    let zone_id = field(input, &["zoneId"]);
    let zone_name = field(input, &["zone"]).to_lowercase();
    let sub = field(input, &["subdomain"]).to_lowercase().trim_matches('.').to_string();
    let zone = if !zone_id.is_empty() {
        match zones.iter().find(|z| z.0 == zone_id) {
            Some(z) => Some((z.0.clone(), z.1.clone())),
            None if !zone_name.is_empty() && zones.is_empty() => Some((zone_id.clone(), zone_name.clone())),
            None => return fail("That domain is not one of your Cloudflare account (refresh the list of domains)."),
        }
    } else if !zone_name.is_empty() {
        Some(zones.iter().find(|z| z.1.eq_ignore_ascii_case(&zone_name)).cloned().unwrap_or((String::new(), zone_name.clone())))
    } else {
        None
    };
    let raw = match &zone {
        Some((_, name)) => if sub.is_empty() || sub == "@" { name.clone() } else { format!("{sub}.{name}") },
        None => {
            let h = field(input, &["hostname"]);
            if !h.is_empty() { h } else { input.get("domains").arr().first().map(text_of).unwrap_or_default() }
        }
    };
    if raw.is_empty() {
        return fail("Pick the domain and type the subdomain of the hostname.");
    }
    let hostname = ng::domain(&raw)?;
    if !hostname.contains('.') || hostname.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return fail(format!("\"{hostname}\" is not a full hostname (such as app.example.com)."));
    }
    let zone_id = match zone {
        Some((id, _)) if !id.is_empty() => id,
        _ => zone_split(&hostname, zones).0,
    };
    Ok((hostname, zone_id))
}

/// The origin settings the Proxy sets itself (the others of an existing rule stay).
const OWN_ORIGIN: &[&str] = &["noTLSVerify", "httpHostHeader", "originServerName"];

/// The rule of a Tunnel-engine item: `hostname` → `scheme://forwardHost:forwardPort` (+ `path`, `noTLSVerify`,
/// `httpHostHeader`, `originServerName`). `old` is the rule it replaces (its other settings stay).
pub fn rule_from_input(input: &J, hostname: &str, old: Option<&Value>) -> R<Value> {
    let scheme = if ng::s(input.get("scheme")) == "https" { "https" } else { "http" };
    let host_in = if text_of(input.get("forwardHost")).is_empty() { J::s("localhost") } else { input.get("forwardHost").clone() };
    let host = ng::forward_host(&host_in)?;
    let port = ng::port(input.get("forwardPort"), "forward port")?;
    let path = text_of(input.get("path"));
    if !path.is_empty() {
        if path.len() > 200 || path.chars().any(char::is_whitespace) {
            return fail("The path must be one regular expression without spaces (such as ^/api).");
        }
        if regex::Regex::new(&path).is_err() {
            return fail(format!("\"{path}\" is not a valid regular expression."));
        }
    }
    let mut origin = old.and_then(|o| o["originRequest"].as_object()).cloned().unwrap_or_default();
    for k in OWN_ORIGIN {
        origin.remove(*k);
    }
    if scheme == "https" && ng::flag(input.get("noTLSVerify"), false) {
        origin.insert("noTLSVerify".into(), json!(true));
    }
    for (k, what) in [("httpHostHeader", "Host header"), ("originServerName", "origin server name")] {
        let v = text_of(input.get(k));
        if !v.is_empty() {
            let d = ng::domain(v.split(':').next().unwrap_or("")).map_err(|_| err(format!("The {what} \"{v}\" is not a host name.")))?;
            let full = match v.split_once(':') {
                Some((_, p)) if k == "httpHostHeader" && p.parse::<u16>().is_ok() => format!("{d}:{p}"),
                _ => d,
            };
            origin.insert(k.into(), json!(full));
        }
    }
    let mut rule = old.and_then(Value::as_object).cloned().unwrap_or_default();
    rule.insert("hostname".into(), json!(hostname));
    rule.insert("service".into(), json!(format!("{scheme}://{host}:{port}")));
    if path.is_empty() {
        rule.remove("path");
    } else {
        rule.insert("path".into(), json!(path));
    }
    if origin.is_empty() {
        rule.remove("originRequest");
    } else {
        rule.insert("originRequest".into(), Value::Object(origin));
    }
    Ok(Value::Object(rule))
}

/// The rule that sends a host of a local engine through the tunnel: http://<engine>:80 with the Host header kept, or
/// https://<engine>:443 with `noTLSVerify` and the hostname as SNI when the host has SSL. `engine_host` is how
/// cloudflared reaches the engine (localhost, or the Docker gateway when cloudflared runs in a bridged container).
pub fn engine_rule(hostname: &str, ssl: bool, engine_host: &str) -> Value {
    if ssl {
        json!({ "hostname": hostname, "service": format!("https://{engine_host}:443"), "originRequest": { "noTLSVerify": true, "originServerName": hostname, "httpHostHeader": hostname } })
    } else {
        json!({ "hostname": hostname, "service": format!("http://{engine_host}:80"), "originRequest": { "httpHostHeader": hostname } })
    }
}

/// The host of another engine answers HTTPS itself: a certificate, forced SSL, or Caddy's automatic HTTPS (unless
/// the site is plain http:// or its TLS is off).
pub fn host_has_ssl(engine: Engine, item: &J) -> bool {
    if !text_of(item.get("certificate")).is_empty() || item.get("forceSsl").is_true() || item.get("ssl").is_true() {
        return true;
    }
    if engine == Engine::Caddy {
        let off = ["off", "none", "http"].contains(&item.get("ssl").as_str()) || ["off", "none", "http"].contains(&item.get("tls").as_str());
        let plain = item.get("domains").arr().iter().all(|d| d.as_str().starts_with("http://"));
        return !off && !plain;
    }
    false
}

/// Puts `rule` in the list: in place of the rule at `at`, else before the first rule of the same hostname without a
/// path (when it has a path: cloudflared takes the first match), else before the catch-all. The catch-all stays last.
fn place_rule(rules: &[Value], at: Option<usize>, rule: Value) -> Vec<Value> {
    let mut out = rules.to_vec();
    match at {
        Some(i) if i < out.len() => out[i] = rule,
        _ => {
            let h = s(&rule, "hostname").to_string();
            let pos = if s(&rule, "path").is_empty() { None } else { out.iter().position(|r| s(r, "hostname") == h && s(r, "path").is_empty()) };
            let pos = pos.or_else(|| out.iter().position(cf::is_catch_all)).unwrap_or(out.len());
            out.insert(pos, rule);
        }
    }
    cf::merge_ingress(&out, |_| false, Vec::new())
}

// ---------- DNS ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dns {
    Created,
    Kept,
    Replaced,
}

/// Makes `hostname` a proxied CNAME to the tunnel: kept when it already is one, created when the name is free.
/// Another record on the name (A, AAAA or a CNAME elsewhere, another tunnel too) is replaced only with `overwrite`.
pub fn ensure_cname(api: &cf::Api, zone: &str, hostname: &str, tunnel_id: &str, overwrite: bool) -> Result<Dns, String> {
    let want = cf::tunnel_cname(tunnel_id);
    let recs = api.dns_records(zone, hostname)?;
    if recs.iter().any(|r| s(r, "type") == "CNAME" && s(r, "content").eq_ignore_ascii_case(&want)) {
        return Ok(Dns::Kept);
    }
    let clash: Vec<&Value> = recs.iter().filter(|r| ["A", "AAAA", "CNAME"].contains(&s(r, "type"))).collect();
    if !clash.is_empty() && !overwrite {
        let what: Vec<String> = clash.iter().map(|r| format!("{} {}", s(r, "type"), s(r, "content"))).collect();
        return Err(format!("{hostname} already has a DNS record ({}). Choose \"Replace the DNS record\" to point it to this tunnel instead.", what.join(", ")));
    }
    for r in &clash {
        api.delete_dns(zone, s(r, "id"))?;
    }
    api.add_dns_body(zone, &cf::dns_body_for(hostname, tunnel_id, DNS_COMMENT))?;
    Ok(if clash.is_empty() { Dns::Created } else { Dns::Replaced })
}

/// Removes the CNAME of `hostname` only when it points to this tunnel. True when one was removed.
pub fn drop_cname(api: &cf::Api, zone: &str, hostname: &str, tunnel_id: &str) -> Result<bool, String> {
    let want = cf::tunnel_cname(tunnel_id);
    let mut done = false;
    for r in api.dns_records(zone, hostname)? {
        if s(&r, "type") == "CNAME" && s(&r, "content").eq_ignore_ascii_case(&want) {
            api.delete_dns(zone, s(&r, "id"))?;
            done = true;
        }
    }
    Ok(done)
}

// ---------- the shared storage (Remote Access's settings and tunnel records) ----------

/// The data file on this thread (a connection of its own: these functions run on worker threads).
fn store() -> R<crate::store::Store> {
    crate::store::Store::open().map_err(|e| err(format!("Neximus cannot open its data: {e}")))
}

fn setting(k: &str) -> String {
    store().ok().and_then(|s| s.setting(k)).and_then(|v| v.as_str().map(String::from)).unwrap_or_default()
}

fn set_setting(k: &str, v: &str) -> R<()> {
    store()?.set_setting(k, &json!(v));
    Ok(())
}

fn records() -> Vec<Value> {
    store().map(|s| s.items(TUNNELS)).unwrap_or_default()
}

fn put_record(rec: &Value) -> R<()> {
    store()?.put(TUNNELS, s(rec, "id"), rec);
    Ok(())
}

/// The API token Remote Access keeps (encrypted), if any.
pub fn saved_token() -> R<Option<String>> {
    let enc = setting(CF_TOKEN);
    if enc.is_empty() {
        return Ok(None);
    }
    crate::secrets::unprotect(&enc).map(Some).map_err(|_| err(UNDECRYPTABLE))
}

type Tp = Arc<dyn cf::Transport>;

fn override_slot() -> &'static Mutex<Option<Tp>> {
    static T: OnceLock<Mutex<Option<Tp>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(None))
}

/// Tests send the API calls to a mock instead of api.cloudflare.com.
#[cfg(test)]
pub fn set_transport(t: Option<Tp>) {
    *override_slot().lock() = t;
}

/// The API with the saved token (None without one).
fn transport() -> R<Option<Tp>> {
    if let Some(t) = override_slot().lock().clone() {
        return Ok(Some(t));
    }
    Ok(saved_token()?.map(|token| Arc::new(cf::Live { token }) as Tp))
}

fn transport_for(token: &str) -> Tp {
    override_slot().lock().clone().unwrap_or_else(|| Arc::new(cf::Live { token: token.to_string() }))
}

/// The account the API works in: the one picked in Remote Access, else the token's first (saved for both menus).
fn account_of(api: &cf::Api) -> R<String> {
    let a = setting(CF_ACCOUNT);
    if !a.is_empty() {
        return Ok(a);
    }
    let first = api.usable_accounts().map_err(cf_err)?.into_iter().next().map(|a| a.0).ok_or_else(|| err(cf::NO_ACCOUNT))?;
    set_setting(CF_ACCOUNT, &first)?;
    Ok(first)
}

struct ZoneCache {
    key: String,
    at: Instant,
    zones: Vec<cf::Named>,
}

fn zone_cache() -> &'static Mutex<Option<ZoneCache>> {
    static Z: OnceLock<Mutex<Option<ZoneCache>>> = OnceLock::new();
    Z.get_or_init(|| Mutex::new(None))
}

/// The zones of the token, kept a minute (the domain picker asks often).
fn cached_zones(tp: &Tp) -> R<Vec<cf::Named>> {
    let key = format!("{}|{}", setting(CF_TOKEN), setting(CF_ACCOUNT));
    if let Some(c) = zone_cache().lock().as_ref() {
        if c.key == key && c.at.elapsed() < Duration::from_secs(60) {
            return Ok(c.zones.clone());
        }
    }
    let api = cf::Api { t: tp.as_ref() };
    let zones = api.all_zones(&setting(CF_ACCOUNT)).map_err(|e| err(format!("{} ({e})", cf::NO_ZONES)))?;
    // (an empty list is Zone: Read missing, almost always: said, and not kept)
    if zones.is_empty() {
        return Err(err(cf::NO_ZONES));
    }
    *zone_cache().lock() = Some(ZoneCache { key, at: Instant::now(), zones: zones.clone() });
    Ok(zones)
}

/// What the Proxy keeps per server: the hostnames it made, those it routes to a local engine, rules switched off.
#[derive(Debug, Clone, Default, PartialEq)]
struct Book {
    hosts: Vec<String>,
    routes: Vec<String>,
    disabled: Vec<Value>,
}

fn book(server: &str) -> Book {
    let m = to_v(&super::get_meta(&format!("proxy-tunnel:{server}")));
    let strs = |k: &str| m[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    Book { hosts: strs("hosts"), routes: strs("routes"), disabled: m["disabled"].as_array().cloned().unwrap_or_default() }
}

fn save_book(server: &str, b: &Book) {
    super::set_meta(&format!("proxy-tunnel:{server}"), &to_j(&json!({ "hosts": b.hosts, "routes": b.routes, "disabled": b.disabled })));
}

fn add_unique(list: &mut Vec<String>, v: &str) {
    if !list.iter().any(|x| x == v) {
        list.push(v.to_string());
    }
}

/// The saved tunnel of a server: a record with its `serverId`, or the tunnel of a Remote Access PC set up on it.
fn record_of_server(server: &str) -> Option<Value> {
    let recs = records();
    let usable = |r: &&Value| s(r, "mode") != "manual" && !s(r, "id").is_empty();
    if let Some(r) = recs.iter().filter(usable).find(|r| s(r, "serverId") == server) {
        return Some(r.clone());
    }
    let pcs = store().map(|st| st.items(PCS)).unwrap_or_default();
    pcs.iter().filter(|p| s(p, "serverId") == server && !s(p, "tunnelId").is_empty()).find_map(|p| recs.iter().filter(usable).find(|r| s(r, "id") == s(p, "tunnelId")).cloned())
}

fn record_by_id(id: &str) -> Option<Value> {
    records().into_iter().find(|r| s(r, "id") == id)
}

/// Links a tunnel to a server in the shared records (made when missing; Remote Access's fields stay).
fn link_record(server: &str, id: &str, name: &str, account: &str, managed: &str, token: Option<&str>) -> R<()> {
    if id.is_empty() {
        return Ok(());
    }
    let mut rec = record_by_id(id).unwrap_or_else(|| {
        json!({ "id": id, "name": name, "mode": "api", "accountId": account, "zoneId": setting(CF_ZONE), "rules": [], "networks": [], "made": { "tunnelId": id, "dns": [], "apps": [], "routes": [] }, "createdAt": crate::views::access::core::iso_now(), "by": "proxy" })
    });
    rec["serverId"] = json!(server);
    rec["managed"] = json!(managed);
    if s(&rec, "name").is_empty() && !name.is_empty() {
        rec["name"] = json!(name);
    }
    if s(&rec, "accountId").is_empty() && !account.is_empty() {
        rec["accountId"] = json!(account);
    }
    if let Some(t) = token.filter(|t| !t.is_empty()) {
        rec["tokenEnc"] = json!(crate::secrets::protect(t).map_err(err)?);
    }
    put_record(&rec)
}

// ---------- detection on the server ----------

/// What the probe found: cloudflared on the server and every tunnel it runs (processes, systemd units, containers,
/// a config.yml left alone).
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub bin: String,
    pub version: String,
    pub systemd: bool,
    pub crontab: bool,
    pub hostname: String,
    pub targets: Vec<Target>,
}

const PROBE: &str = r#"export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
echo @@INFO@@
b=$(command -v cloudflared 2>/dev/null)
echo "bin=$b"
[ -n "$b" ] && echo "version=$("$b" --version 2>&1 | head -n1)"
[ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1 && echo systemd=1
command -v crontab >/dev/null 2>&1 && echo crontab=1
echo "hostname=$(hostname 2>/dev/null)"
[ -f /run/neximus-cloudflared.pid ] && echo "nxpid=$(cat /run/neximus-cloudflared.pid 2>/dev/null)"
for f in /etc/cloudflared/config.yml /etc/cloudflared/config.yaml /usr/local/etc/cloudflared/config.yml /usr/local/etc/cloudflared/config.yaml /root/.cloudflared/config.yml /root/.cloudflared/config.yaml; do [ -f "$f" ] && echo "conf=$f"; done
mns=$(readlink /proc/1/ns/mnt 2>/dev/null)
for d in /proc/[0-9]*; do
  p=${d#/proc/}
  [ "$p" = "$$" ] && continue
  grep -qa cloudflared "$d/cmdline" 2>/dev/null || continue
  a0=$(tr '\0' '\n' < "$d/cmdline" 2>/dev/null | sed -n 1p)
  a1=$(tr '\0' '\n' < "$d/cmdline" 2>/dev/null | sed -n 2p)
  case "${a0##*/}" in
    cloudflared*) ;;
    sh|bash|dash|ash|busybox|env|nohup|setsid) case "${a1##*/}" in cloudflared*) ;; *) continue ;; esac ;;
    *) continue ;;
  esac
  [ "$(readlink "$d/ns/mnt" 2>/dev/null)" = "$mns" ] || continue
  echo @@PROC@@
  echo "pid=$p"
  echo "argv=$(tr '\0' '\n' < "$d/cmdline" | base64 | tr -d '\n')"
  echo "token=$(tr '\0' '\n' < "$d/environ" 2>/dev/null | sed -n 's/^TUNNEL_TOKEN=//p' | head -n1)"
  echo "home=$(tr '\0' '\n' < "$d/environ" 2>/dev/null | sed -n 's/^HOME=//p' | head -n1)"
  echo "cwd=$(readlink "$d/cwd" 2>/dev/null)"
  echo "unit=$(grep -o '[^/]*\.service' "$d/cgroup" 2>/dev/null | grep -v '^user@' | head -n1)"
done
if [ -d /run/systemd/system ] && command -v systemctl >/dev/null 2>&1; then
  for u in $(systemctl list-unit-files --type=service --no-legend 2>/dev/null | awk '{print $1}' | grep -i cloudflared); do
    echo @@UNIT@@
    echo "name=$u"
    echo "active=$(systemctl is-active "$u" 2>/dev/null)"
    echo "exec=$(systemctl cat "$u" 2>/dev/null | sed -n 's/^ExecStart=//p' | tail -n1 | base64 | tr -d '\n')"
    ef=$(systemctl cat "$u" 2>/dev/null | sed -n 's/^EnvironmentFile=-\{0,1\}//p' | tail -n1)
    [ -n "$ef" ] && [ -f "$ef" ] && echo "token=$(sed -n 's/^TUNNEL_TOKEN=//p' "$ef" | head -n1 | tr -d "\"'")"
  done
fi
for rt in docker podman; do
  command -v $rt >/dev/null 2>&1 || continue
  $rt ps -a --format '{{json .}}' 2>/dev/null | grep -i cloudflared | sed -n 's/.*"Names":\[\{0,1\}"\([^"]*\)".*/\1/p' | while read -r n; do
    echo @@CTR@@
    echo "runtime=$rt"
    echo "inspect=$($rt inspect "$n" 2>/dev/null | base64 | tr -d '\n')"
  done
done
"#;

/// The probe's output: named sections of key=value lines.
fn blocks(text: &str) -> Vec<(String, std::collections::HashMap<String, String>)> {
    let mut out: Vec<(String, std::collections::HashMap<String, String>)> = Vec::new();
    let mut confs: Vec<String> = Vec::new();
    for line in text.lines() {
        let l = line.trim_end();
        if l.len() > 4 && l.starts_with("@@") && l.ends_with("@@") {
            out.push((l[2..l.len() - 2].to_string(), Default::default()));
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        if out.is_empty() {
            out.push((String::new(), Default::default()));
        }
        if k == "conf" {
            confs.push(v.to_string());
        }
        out.last_mut().unwrap().1.entry(k.to_string()).or_insert_with(|| v.to_string());
    }
    if let Some(info) = out.iter_mut().find(|b| b.0 == "INFO") {
        info.1.insert("confs".into(), confs.join("\n"));
    }
    out
}

fn unb64_lines(t: &str) -> Vec<String> {
    super::unb64(t).map(|x| x.lines().map(String::from).collect()).unwrap_or_default()
}

/// The targets of the probe's output (before config.yml files are read).
pub fn parse_probe(text: &str) -> Found {
    let mut found = Found::default();
    let mut units_seen: Vec<String> = Vec::new();
    let mut nxpid = String::new();
    for (name, kv) in blocks(text) {
        let g = |k: &str| kv.get(k).cloned().unwrap_or_default();
        match name.as_str() {
            "INFO" => {
                found.bin = g("bin");
                found.version = g("version");
                found.systemd = g("systemd") == "1";
                found.crontab = g("crontab") == "1";
                found.hostname = g("hostname");
                nxpid = g("nxpid").trim().to_string();
                for c in g("confs").lines().filter(|c| !c.is_empty()) {
                    found.targets.push(Target { engine: Engine::Tunnel, place: Place::Host, conf: c.to_string(), running: false, extra: J::obj().with("managed", J::s("local")).with("runner", J::s("none")), ..Default::default() });
                }
            }
            "PROC" => {
                let argv = unb64_lines(&g("argv"));
                let Some(p) = parse_argv(&argv, &g("token")) else { continue };
                let mut t = Target { engine: Engine::Tunnel, place: Place::Host, running: true, extra: J::obj(), ..Default::default() };
                fill_target(&mut t, &p);
                let pid = g("pid");
                let unit = g("unit");
                let runner = if !nxpid.is_empty() && nxpid == pid { "neximus" } else if !unit.is_empty() { "systemd" } else { "process" };
                t.extra.set("runner", J::s(runner));
                t.extra.set("pid", J::s(&pid));
                if runner == "systemd" {
                    t.extra.set("unit", J::s(&unit));
                    units_seen.push(unit.clone());
                }
                t.extra.set("home", J::s(if g("home").is_empty() { "/root".to_string() } else { g("home") }));
                t.extra.set("cwd", J::s(g("cwd")));
                found.targets.push(t);
            }
            "UNIT" => {
                let unit = g("name");
                if units_seen.contains(&unit) {
                    continue;
                }
                let argv = exec_start_argv(&super::unb64(&g("exec")).unwrap_or_default());
                let Some(p) = parse_argv(&argv, &g("token")) else { continue };
                let mut t = Target { engine: Engine::Tunnel, place: Place::Host, running: g("active") == "active", extra: J::obj(), ..Default::default() };
                fill_target(&mut t, &p);
                t.extra.set("runner", J::s("systemd"));
                t.extra.set("unit", J::s(&unit));
                t.extra.set("home", J::s("/root"));
                found.targets.push(t);
            }
            "CTR" => {
                let inspect = super::unb64(&g("inspect")).unwrap_or_default();
                if let Some(t) = target_from_inspect(&g("runtime"), &inspect) {
                    found.targets.push(t);
                }
            }
            _ => {}
        }
    }
    // a config.yml that a running cloudflared uses is that cloudflared's, not a tunnel of its own
    found.targets.sort_by_key(|t| !t.running);
    found
}

/// Where cloudflared looks for its config when none is given (`home` of its user).
fn default_configs(home: &str) -> Vec<String> {
    let mut out = Vec::new();
    for dir in [format!("{home}/.cloudflared"), format!("{home}/.cloudflare-warp"), format!("{home}/cloudflare-warp"), "/etc/cloudflared".into(), "/usr/local/etc/cloudflared".into()] {
        out.push(format!("{dir}/config.yml"));
        out.push(format!("{dir}/config.yaml"));
    }
    out
}

fn ex(t: &Target, k: &str) -> String {
    t.extra.get(k).text()
}

/// The host path of a target's config (candidates when it has none yet).
fn conf_candidates(t: &Target) -> Vec<(String, String)> {
    let engine_paths: Vec<String> = if !t.conf.is_empty() {
        let c = if t.conf.starts_with('/') { t.conf.clone() } else { format!("{}/{}", ex(t, "cwd").trim_end_matches('/'), t.conf) };
        vec![c]
    } else if t.in_container() {
        vec!["/etc/cloudflared/config.yml".into(), "/home/nonroot/.cloudflared/config.yml".into(), "/root/.cloudflared/config.yml".into()]
    } else {
        default_configs(&if ex(t, "home").is_empty() { "/root".to_string() } else { ex(t, "home") })
    };
    engine_paths.into_iter().filter_map(|e| t.host_path(&e).map(|h| (e, h))).collect()
}

/// Reads the config.yml of the locally-managed targets: the tunnel id (or name) and the account of the credentials.
fn read_configs(server: &str, found: &mut Found) -> R<()> {
    let mut wanted: Vec<String> = Vec::new();
    for t in found.targets.iter().filter(|t| ex(t, "managed") == "local") {
        for (_, h) in conf_candidates(t) {
            if !wanted.contains(&h) {
                wanted.push(h);
            }
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let mut script = String::new();
    for h in &wanted {
        script.push_str(&format!(
            "f={}\nif [ -f \"$f\" ]; then echo @@CONF@@; echo \"path=$f\"; echo \"text=$(base64 < \"$f\" | tr -d '\\n')\"; c=$(sed -n 's/^credentials-file:[[:space:]]*//p' \"$f\" | head -n1 | tr -d \"\\\"'\" | sed 's/[[:space:]]*#.*//'); [ -n \"$c\" ] && [ -f \"$c\" ] && echo \"account=$(sed -n 's/.*\"AccountTag\"[[:space:]]*:[[:space:]]*\"\\([^\"]*\\)\".*/\\1/p' \"$c\" | head -n1)\"; fi\n",
            shq(h)
        ));
    }
    let out = ng::root(server, &script, Opts::default().secs(30))?;
    let mut texts: Vec<(String, String, String)> = Vec::new();
    for (name, kv) in blocks(&out.stdout) {
        if name == "CONF" {
            texts.push((kv.get("path").cloned().unwrap_or_default(), super::unb64(kv.get("text").map(String::as_str).unwrap_or("")).unwrap_or_default(), kv.get("account").cloned().unwrap_or_default()));
        }
    }
    for t in found.targets.iter_mut().filter(|t| ex(t, "managed") == "local") {
        let Some((engine_path, host_path, text, account)) = conf_candidates(t).into_iter().find_map(|(e, h)| texts.iter().find(|x| x.0 == h).map(|x| (e, h, x.1.clone(), x.2.clone()))) else { continue };
        t.conf = engine_path;
        t.extra.set("confHost", J::s(&host_path));
        if let Ok(c) = parse_config(&text) {
            if uuid_like(&c.tunnel) {
                t.extra.set("tunnelId", J::s(c.tunnel.to_lowercase()));
            } else if !c.tunnel.is_empty() && ex(t, "tunnelRef").is_empty() {
                t.extra.set("tunnelRef", J::s(&c.tunnel));
            }
            if !c.credentials_file.is_empty() {
                t.extra.set("credentialsFile", J::s(&c.credentials_file));
            }
        }
        if !account.is_empty() {
            t.extra.set("account", J::s(&account));
        }
    }
    // a lone config.yml that a cloudflared of the list uses is not another tunnel
    let used: Vec<String> = found.targets.iter().filter(|t| ex(t, "runner") != "none").map(|t| ex(t, "confHost")).filter(|c| !c.is_empty()).collect();
    found.targets.retain(|t| ex(t, "runner") != "none" || (!used.contains(&ex(t, "confHost")) && (!ex(t, "tunnelId").is_empty() || !ex(t, "tunnelRef").is_empty())));
    Ok(())
}

/// Every cloudflared tunnel on the server (running first).
pub fn detect(server: &str) -> R<Found> {
    let out = ng::root(server, PROBE, Opts::default().secs(60))?;
    let mut found = parse_probe(&out.stdout);
    read_configs(server, &mut found)?;
    Ok(found)
}

/// For detect.rs (WP-P1): the cloudflared targets of a server.
pub fn detect_targets(server: &str) -> R<Vec<Target>> {
    Ok(detect(server)?.targets)
}

// ---------- the tunnel of a server ----------

/// The tunnel the Proxy works with on a server.
#[derive(Debug, Clone, Default)]
struct Tun {
    id: String,
    name: String,
    /// "remote" | "local"
    managed: String,
    account: String,
    /// the cloudflared that runs it (None: only known from the saved record)
    target: Option<Target>,
}

/// The tunnel of a server: the cloudflared asked for (`t`), else the one of the saved record, else the running one;
/// else a saved record without a running cloudflared (its hostnames can be set before it runs).
fn resolve(server: &str, found: &Found, t: Option<&Target>) -> Option<Tun> {
    let rec = record_of_server(server);
    let rec_id = rec.as_ref().map(|r| s(r, "id").to_string()).unwrap_or_default();
    let cands: Vec<&Target> = found.targets.iter().filter(|x| !ex(x, "managed").is_empty()).collect();
    let pick = t
        .filter(|x| x.engine == Engine::Tunnel)
        .and_then(|want| cands.iter().find(|c| c.id() == want.id()).copied().or(if ex(want, "managed").is_empty() { None } else { Some(want) }))
        .or_else(|| cands.iter().find(|c| !rec_id.is_empty() && ex(c, "tunnelId") == rec_id).copied())
        .or_else(|| cands.iter().find(|c| c.running && (!ex(c, "tunnelId").is_empty() || !ex(c, "tunnelRef").is_empty())).copied())
        .or_else(|| cands.first().copied());
    if let Some(x) = pick {
        let id = ex(x, "tunnelId");
        let rec = record_by_id(&id);
        return Some(Tun {
            name: rec.as_ref().map(|r| s(r, "name").to_string()).filter(|n| !n.is_empty()).unwrap_or_else(|| ex(x, "tunnelRef")),
            account: if !ex(x, "account").is_empty() { ex(x, "account") } else { rec.as_ref().map(|r| s(r, "accountId").to_string()).filter(|a| !a.is_empty()).unwrap_or_else(|| setting(CF_ACCOUNT)) },
            id,
            managed: ex(x, "managed"),
            target: Some(x.clone()),
        });
    }
    rec.map(|r| Tun {
        id: s(&r, "id").to_string(),
        name: s(&r, "name").to_string(),
        managed: if s(&r, "managed") == "local" { "local".into() } else { "remote".into() },
        account: if s(&r, "accountId").is_empty() { setting(CF_ACCOUNT) } else { s(&r, "accountId").to_string() },
        target: None,
    })
}

/// The ingress as it is now, and where it lives.
enum Ing {
    Remote { config: Value },
    Local { text: String, host_path: String },
}

fn read_ingress(server: &str, tun: &Tun, api: Option<&cf::Api>) -> R<(Vec<Value>, Ing)> {
    if tun.managed == "local" {
        let t = tun.target.as_ref().ok_or_else(|| err("The cloudflared of this tunnel was not found on the server."))?;
        let host_path = if !ex(t, "confHost").is_empty() { ex(t, "confHost") } else { t.host_path(&t.conf).unwrap_or_default() };
        if host_path.is_empty() {
            return fail("The config.yml of this tunnel was not found (inside a container it must be in a mounted folder to be edited).");
        }
        let text = ng::root(server, &format!("cat {}", shq(&host_path)), Opts::default())?;
        if text.code != 0 {
            return fail(format!("{host_path} cannot be read: {}", text.stderr.trim()));
        }
        let c = parse_config(&text.stdout).map_err(err)?;
        return Ok((c.ingress, Ing::Local { text: text.stdout, host_path }));
    }
    let api = api.ok_or_else(|| err(format!("This tunnel is managed in Cloudflare (remotely). {NO_TOKEN}")))?;
    if tun.id.is_empty() || tun.account.is_empty() {
        return fail("The id or the account of this tunnel is not known.");
    }
    let config = api.config_raw(&tun.account, &tun.id).map_err(cf_err)?;
    Ok((config["ingress"].as_array().cloned().unwrap_or_default(), Ing::Remote { config }))
}

/// `cloudflared tunnel ingress validate` where cloudflared runs: Err with what it said when the rules are wrong. A
/// cloudflared too old for the command is not an error.
fn validate(server: &str, t: &Target) -> R<()> {
    let bin = if t.bin.is_empty() || t.in_container() { "cloudflared".to_string() } else { t.bin.clone() };
    let o = t.exec(server, &format!("{} tunnel --config {} ingress validate 2>&1", shq(&bin), shq(&t.conf)), Opts::default().secs(60))?;
    let text = format!("{}{}", o.stdout, o.stderr);
    if o.code != 0 && !["Incorrect Usage", "No help topic", "unknown command", "flag provided but not defined"].iter().any(|m| text.contains(m)) {
        return Err(super::Fail::Output("cloudflared did not accept the new ingress rules; config.yml was put back.".into(), text));
    }
    Ok(())
}

/// Restarts the cloudflared of a target the way it runs: its systemd unit, its container, Neximus's runner, or the
/// process itself (stopped and started again with the same command line and TUNNEL_* environment).
fn restart(server: &str, t: &Target) -> R<String> {
    if !t.running {
        return Ok("cloudflared is not running: the change applies when it starts.".into());
    }
    let script = match (ex(t, "runner").as_str(), &t.place) {
        (_, Place::Container { runtime, name, .. }) => format!("{runtime} restart {} >/dev/null", shq(name)),
        ("systemd", _) => format!("systemctl restart {}", shq(&ex(t, "unit"))),
        ("neximus", _) => format!("{RUNNER} restart"),
        _ => {
            let pid = ex(t, "pid");
            if pid.is_empty() || !pid.chars().all(|c| c.is_ascii_digit()) {
                return fail("The cloudflared process is not known.");
            }
            format!(
                r#"pid={pid}
[ -d /proc/$pid ] || {{ echo "cloudflared (pid $pid) is gone." >&2; exit 1; }}
cmd=$(mktemp) && envf=$(mktemp) || exit 1
cp /proc/$pid/cmdline "$cmd"
tr '\0' '\n' < /proc/$pid/environ | grep -E '^(TUNNEL_[A-Z_]*|HOME|PATH|USER)=' > "$envf"
cwd=$(readlink /proc/$pid/cwd)
kill $pid
i=0; while [ -d /proc/$pid ] && [ "$(cut -d' ' -f3 /proc/$pid/stat 2>/dev/null)" != Z ] && [ $i -lt 20 ]; do sleep 1; i=$((i+1)); done
[ -d /proc/$pid ] && [ "$(cut -d' ' -f3 /proc/$pid/stat 2>/dev/null)" != Z ] && kill -9 $pid
(
  while IFS= read -r l; do export "$l"; done < "$envf"
  cd "${{cwd:-/}}" 2>/dev/null || cd /
  xargs -0 sh -c 'nohup "$@" </dev/null >>{LOG_FILE} 2>&1 & echo "started=$!"' sh < "$cmd"
)
rm -f "$cmd" "$envf""#
            )
        }
    };
    // on the server itself (a container restarts from outside)
    let o = ng::root(server, &script, Opts::default().secs(90))?;
    if o.code != 0 {
        return Err(super::Fail::Output("cloudflared did not restart.".into(), format!("{}{}", o.stdout, o.stderr)));
    }
    Ok("cloudflared restarted.".into())
}

/// Writes the ingress where it lives: the API configuration, or config.yml (backed up, validated, put back on
/// failure) and a restart. Returns what happened.
fn write_ingress(server: &str, tun: &Tun, api: Option<&cf::Api>, ing: &Ing, rules: &[Value]) -> R<String> {
    let rules = cf::merge_ingress(rules, |_| false, Vec::new());
    match ing {
        Ing::Remote { config } => {
            let api = api.ok_or_else(|| err(NO_TOKEN))?;
            let mut c = config.clone();
            if !c.is_object() {
                c = json!({});
            }
            c["ingress"] = Value::Array(rules);
            api.put_config_raw(&tun.account, &tun.id, &c).map_err(cf_err)?;
            Ok("The tunnel's configuration at Cloudflare was updated (cloudflared picks it up by itself).".into())
        }
        Ing::Local { text, host_path } => {
            let t = tun.target.as_ref().ok_or_else(|| err("The cloudflared of this tunnel was not found on the server."))?;
            let new = set_ingress(text, &rules).map_err(err)?;
            let sum: String = super::md5(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
            let f = shq(host_path);
            let script = format!(
                "f={f}\n[ \"$(md5sum < \"$f\" | cut -c1-32)\" = {sum} ] || {{ echo 'config.yml was changed meanwhile: refresh and try again.' >&2; exit 3; }}\ncp -p \"$f\" \"$f.neximus-bak\" && printf %s {} | base64 -d > \"$f.neximus-new\" && cat \"$f.neximus-new\" > \"$f\" && rm -f \"$f.neximus-new\"",
                shq(&super::b64(&new))
            );
            let o = ng::root(server, &script, Opts::default())?;
            if o.code != 0 {
                return fail(format!("config.yml was not saved: {}", o.stderr.trim()));
            }
            if let Err(e) = validate(server, t) {
                let _ = ng::root(server, &format!("f={f}\ncp -p \"$f.neximus-bak\" \"$f\""), Opts::default());
                return Err(e);
            }
            let r = restart(server, t)?;
            Ok(format!("config.yml was saved (the old one is {host_path}.neximus-bak). {r}"))
        }
    }
}

/// Edits of one tunnel go one at a time.
fn edit_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

/// Everything an edit needs, read once.
struct Ctx {
    server: String,
    tun: Tun,
    tp: Option<Tp>,
    zones: Vec<cf::Named>,
    rules: Vec<Value>,
    ing: Ing,
    book: Book,
    found: Found,
}

impl Ctx {
    fn open(server: &str, t: Option<&Target>) -> R<Ctx> {
        let found = detect(server)?;
        let tun = resolve(server, &found, t).ok_or_else(|| err("This server has no Cloudflare Tunnel yet: set it up first."))?;
        let tp = transport()?;
        let zones = match &tp {
            Some(tp) => cached_zones(tp).unwrap_or_default(),
            None => Vec::new(),
        };
        let api = tp.as_ref().map(|t| cf::Api { t: t.as_ref() });
        let (rules, ing) = read_ingress(server, &tun, api.as_ref())?;
        Ok(Ctx { server: server.to_string(), tun, tp, zones, rules, ing, book: book(server), found })
    }

    fn api(&self) -> Option<cf::Api<'_>> {
        self.tp.as_ref().map(|t| cf::Api { t: t.as_ref() })
    }

    fn write(&self, rules: &[Value]) -> R<String> {
        write_ingress(&self.server, &self.tun, self.api().as_ref(), &self.ing, rules)
    }

    fn view(&self) -> View {
        let access = record_by_id(&self.tun.id).map(|r| r["rules"].as_array().map(|a| a.iter().map(|x| s(x, "hostname").to_string()).collect()).unwrap_or_default()).unwrap_or_default();
        View { tunnel_id: self.tun.id.clone(), zones: self.zones.clone(), ours: self.book.hosts.clone(), routes: self.book.routes.clone(), access }
    }

    fn items(&self) -> Vec<J> {
        let view = self.view();
        let mut out: Vec<J> = self.rules.iter().filter(|r| !s(r, "hostname").is_empty()).map(|r| item_of(r, &view, true)).collect();
        for r in &self.book.disabled {
            if !self.rules.iter().any(|x| id_of(x) == id_of(r)) {
                out.push(item_of(r, &view, false));
            }
        }
        out
    }

    /// Points the hostname at the tunnel (or says what to add by hand without a token).
    fn dns_add(&self, hostname: &str, zone: &str, overwrite: bool) -> R<String> {
        let cname = cf::tunnel_cname(&self.tun.id);
        let Some(api) = self.api() else {
            return Ok(format!("Add a proxied CNAME record {hostname} → {cname} in Cloudflare DNS (no API token is saved)."));
        };
        if self.tun.id.is_empty() {
            return Ok("The tunnel id is not known: add the CNAME record by hand.".into());
        }
        let zone = if zone.is_empty() { zone_split(hostname, &self.zones).0 } else { zone.to_string() };
        if zone.is_empty() {
            return Ok(format!("{hostname} is not in a zone this token can edit: add a proxied CNAME record {hostname} → {cname} by hand."));
        }
        Ok(match ensure_cname(&api, &zone, hostname, &self.tun.id, overwrite).map_err(cf_err)? {
            Dns::Created => format!("DNS: {hostname} → {cname} was added."),
            Dns::Kept => format!("DNS: {hostname} already points to the tunnel."),
            Dns::Replaced => format!("DNS: the old record of {hostname} was replaced by a CNAME to the tunnel."),
        })
    }

    /// Removes the CNAME of a hostname that no rule uses any more (only when it points to this tunnel).
    fn dns_drop(&self, hostname: &str, rules: &[Value], book: &Book) -> String {
        if rules.iter().any(|r| s(r, "hostname") == hostname) || book.disabled.iter().any(|r| s(r, "hostname") == hostname) {
            return String::new();
        }
        let Some(api) = self.api() else {
            return format!("Remove the CNAME record of {hostname} in Cloudflare DNS when it is not needed any more.");
        };
        let zone = zone_split(hostname, &self.zones).0;
        if zone.is_empty() || self.tun.id.is_empty() {
            return String::new();
        }
        match drop_cname(&api, &zone, hostname, &self.tun.id) {
            Ok(true) => format!("DNS: the CNAME of {hostname} was removed."),
            Ok(false) => String::new(),
            Err(e) => format!("DNS {hostname}: {e}"),
        }
    }
}

fn join(parts: &[String]) -> String {
    parts.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ")
}

// ---------- the functions of the routes ----------

/// `GET /api/linux/{host}/proxy/tunnel`.
pub fn state(server: &str, t: Option<&Target>) -> R<J> {
    let mut found = detect(server)?;
    let tun = resolve(server, &found, t);
    let has_token = !setting(CF_TOKEN).is_empty();
    let mut warnings: Vec<String> = Vec::new();
    let tp = match transport() {
        Ok(tp) => tp,
        Err(e) => {
            warnings.push(e.to_string());
            None
        }
    };
    let zones = match &tp {
        Some(tp) => cached_zones(tp).unwrap_or_else(|e| {
            warnings.push(e.to_string());
            Vec::new()
        }),
        None => Vec::new(),
    };
    let mut running_ids: Vec<String> = found.targets.iter().filter(|x| x.running && !ex(x, "managed").is_empty()).map(|x| format!("{}{}", ex(x, "tunnelId"), ex(x, "tunnelRef"))).collect();
    running_ids.sort();
    running_ids.dedup();
    if running_ids.len() > 1 {
        warnings.push(format!("{} cloudflared tunnels run on this server; the Proxy works with one of them.", running_ids.len()));
    }
    let mut tunnel = Value::Null;
    let mut hostnames: Vec<J> = Vec::new();
    if let Some(tun) = &tun {
        let mut status = match &tun.target {
            Some(x) if x.running => "running".to_string(),
            Some(_) => "stopped".to_string(),
            None => "not running here".to_string(),
        };
        let mut connections = 0usize;
        let mut name = tun.name.clone();
        if let (Some(tp), false, false) = (&tp, tun.id.is_empty(), tun.account.is_empty()) {
            match (cf::Api { t: tp.as_ref() }).tunnel(&tun.account, &tun.id) {
                Ok(info) => {
                    status = info.status;
                    connections = info.connections;
                    if !info.name.is_empty() {
                        name = info.name;
                    }
                }
                Err(e) => warnings.push(format!("Cloudflare: {e}")),
            }
        }
        tunnel = json!({
            "id": tun.id, "name": name, "managed": tun.managed, "status": status, "connections": connections, "account": tun.account,
            "cname": if tun.id.is_empty() { String::new() } else { cf::tunnel_cname(&tun.id) },
            "target": tun.target.as_ref().map(|x| x.id()), "runner": tun.target.as_ref().map(|x| ex(x, "runner")), "conf": tun.target.as_ref().map(|x| x.conf.clone()),
        });
        let api = tp.as_ref().map(|t| cf::Api { t: t.as_ref() });
        match read_ingress(server, tun, api.as_ref()) {
            Ok((rules, ing)) => {
                let ctx = Ctx { server: server.to_string(), tun: tun.clone(), tp: tp.clone(), zones: zones.clone(), rules, ing, book: book(server), found: Found::default() };
                hostnames = ctx.items();
            }
            Err(e) => warnings.push(e.to_string()),
        }
    }
    let chosen = tun.as_ref().and_then(|x| x.target.clone());
    let place = match chosen.as_ref().map(|x| &x.place) {
        Some(Place::Container { runtime, name, .. }) => format!("{runtime}:{name}"),
        _ => "host".into(),
    };
    let running = found.targets.iter().any(|x| x.running);
    let installed = !found.bin.is_empty() || found.targets.iter().any(|x| x.in_container());
    let targets: Vec<Value> = found.targets.drain(..).map(|x| to_v(&x.to_json())).collect();
    let v = json!({
        "cloudflared": { "installed": installed, "version": found.version, "running": running, "place": place, "bin": found.bin },
        "tunnel": tunnel,
        "token": has_token,
        "account": tun.as_ref().map(|x| x.account.clone()).filter(|a| !a.is_empty()).unwrap_or_else(|| setting(CF_ACCOUNT)),
        "zones": zones.iter().map(|z| json!({ "id": z.0, "name": z.1 })).collect::<Vec<_>>(),
        "hostnames": hostnames.iter().map(to_v).collect::<Vec<_>>(),
        "targets": targets,
        "warnings": warnings,
    });
    Ok(to_j(&v))
}

/// `GET /api/cloudflare/zones`: the zones of the saved token, for the domain picker (kept a minute).
pub fn zones() -> R<Vec<J>> {
    let tp = transport()?.ok_or_else(|| err(NO_TOKEN))?;
    Ok(cached_zones(&tp)?.iter().map(|z| J::obj().with("id", J::s(&z.0)).with("name", J::s(&z.1))).collect())
}

/// `PUT /api/linux/{host}/proxy/tunnel/token`: checks the token with Cloudflare and saves it where Remote Access keeps
/// its token (both menus use it), with the account (and a zone) when none was picked yet.
pub fn save_token(token: &str) -> R<J> {
    let t = token.trim();
    if t.is_empty() {
        return fail("Paste the token.");
    }
    if !regex::Regex::new(r"^[A-Za-z0-9_-]{20,200}$").unwrap().is_match(t) {
        return fail("That does not look like a Cloudflare API token.");
    }
    let tp = transport_for(t);
    let api = cf::Api { t: tp.as_ref() };
    let status = api.verify().map_err(|e| err(format!("The token was refused: {e}")))?;
    if status != "active" {
        return fail(format!("The token is {status}."));
    }
    set_setting(CF_TOKEN, &crate::secrets::protect(t).map_err(err)?)?;
    *zone_cache().lock() = None;
    let mut account = setting(CF_ACCOUNT);
    if account.is_empty() {
        if let Ok(list) = api.usable_accounts() {
            if let Some(a) = list.first() {
                account = a.0.clone();
                set_setting(CF_ACCOUNT, &account)?;
            }
        }
    }
    let zones = api.all_zones(&account).unwrap_or_default();
    if setting(CF_ZONE).is_empty() {
        if let Some(z) = zones.first() {
            set_setting(CF_ZONE, &z.0)?;
        }
    }
    Ok(to_j(&json!({ "ok": true, "account": account, "zones": zones.iter().map(|z| json!({ "id": z.0, "name": z.1 })).collect::<Vec<_>>() })))
}

/// Writes the token where the Neximus runner / unit reads it and starts cloudflared (systemd when the server has it,
/// else the runner with a pid file and an @reboot cron line). The token comes on stdin, never on a command line.
fn start_script(systemd: bool, crontab: bool, args: &str) -> String {
    let runner = format!(
        r#"#!/bin/sh
# Runs the Cloudflare Tunnel of this server without systemd (written by Neximus).
PIDFILE={PID_FILE}
ENVFILE={ENV_FILE}
LOG={LOG_FILE}
running() {{ [ -f "$PIDFILE" ] && kill -0 "$(cat "$PIDFILE")" 2>/dev/null; }}
start() {{
  running && return 0
  set -a; . "$ENVFILE"; set +a
  BIN=$(command -v cloudflared || echo /usr/local/bin/cloudflared)
  nohup "$BIN" tunnel --no-autoupdate $NX_CF_ARGS run </dev/null >>"$LOG" 2>&1 &
  echo $! > "$PIDFILE"
}}
stop() {{
  if running; then
    kill "$(cat "$PIDFILE")"
    i=0; while running && [ $i -lt 10 ]; do sleep 1; i=$((i+1)); done
    running && kill -9 "$(cat "$PIDFILE")"
  fi
  rm -f "$PIDFILE"
}}
case "$1" in
  start) start ;;
  stop) stop ;;
  restart) stop; start ;;
  status) running && echo running || echo stopped ;;
  *) echo "usage: $0 start|stop|restart|status" >&2; exit 2 ;;
esac
"#
    );
    let mut s = String::from("export PATH=\"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH\"\nset -e\n");
    s.push_str("while IFS= read -r l; do [ \"$l\" = NXSTDIN ] && break; done\nTOK=\nIFS= read -r TOK || true\n");
    s.push_str("command -v cloudflared >/dev/null 2>&1 || { echo 'cloudflared is not installed.' >&2; exit 1; }\n");
    s.push_str(&format!("umask 077\nmkdir -p /etc/cloudflared\nrm -f {ENV_FILE}\n{{ [ -n \"$TOK\" ] && printf 'TUNNEL_TOKEN=%s\\n' \"$TOK\"; printf 'NX_CF_ARGS=%s\\n' {}; }} > {ENV_FILE}\numask 022\n", shq(&shq(args))));
    if systemd {
        s.push_str(&format!(
            r#"U=cloudflared.service
if systemctl cat "$U" >/dev/null 2>&1 && ! systemctl cat "$U" 2>/dev/null | grep -q '{ENV_FILE}'; then U=neximus-cloudflared.service; fi
BIN=$(command -v cloudflared)
cat > /etc/systemd/system/$U <<EOF
# Cloudflare Tunnel of this server (written by Neximus; the token is in {ENV_FILE})
[Unit]
Description=Cloudflare Tunnel
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile={ENV_FILE}
ExecStart=$BIN tunnel --no-autoupdate \$NX_CF_ARGS run
Restart=on-failure
RestartSec=5s

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
systemctl enable "$U" >/dev/null 2>&1 || true
systemctl restart "$U"
echo "unit=$U"
"#
        ));
    } else {
        s.push_str(&format!("mkdir -p {}\ncat > {RUNNER} <<'NXEOF'\n{runner}NXEOF\nchmod 755 {RUNNER}\n{RUNNER} restart\n", shq(RUNNER.rsplit_once('/').map(|x| x.0).unwrap_or("/usr/local/sbin"))));
        if crontab {
            s.push_str(&format!("( crontab -l 2>/dev/null | grep -v '{RUNNER}'; echo '@reboot {RUNNER} start' ) | crontab - || true\n"));
        }
        s.push_str("sleep 1\n");
        s.push_str(&format!("{RUNNER} status\n"));
    }
    s
}

/// The official cloudflared: the .deb or .rpm of the latest GitHub release, else its static binary.
pub const INSTALL_SCRIPT: &str = r#"export PATH="/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
set -e
if command -v cloudflared >/dev/null 2>&1; then echo "cloudflared is installed: $(cloudflared --version 2>&1 | head -n1)"; exit 0; fi
case "$(uname -m)" in
  x86_64|amd64) deb=amd64; rpm=x86_64; bin=amd64 ;;
  aarch64|arm64) deb=arm64; rpm=aarch64; bin=arm64 ;;
  armv7l|armv6l|armhf|arm) deb=armhf; rpm=; bin=arm ;;
  i386|i686) deb=386; rpm=; bin=386 ;;
  *) echo "There is no cloudflared build for $(uname -m)." >&2; exit 1 ;;
esac
U=https://github.com/cloudflare/cloudflared/releases/latest/download
get() {
  echo "Downloading $1"
  if command -v curl >/dev/null 2>&1; then curl -fsSL --retry 3 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then wget -q -O "$2" "$1"
  else echo "Neither curl nor wget is installed." >&2; return 1; fi
}
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
if command -v dpkg >/dev/null 2>&1 && command -v apt-get >/dev/null 2>&1; then
  get "$U/cloudflared-linux-$deb.deb" "$d/cloudflared.deb"
  dpkg -i "$d/cloudflared.deb"
elif command -v rpm >/dev/null 2>&1 && [ -n "$rpm" ]; then
  get "$U/cloudflared-linux-$rpm.rpm" "$d/cloudflared.rpm"
  if command -v dnf >/dev/null 2>&1; then dnf install -y "$d/cloudflared.rpm"
  elif command -v yum >/dev/null 2>&1; then yum install -y "$d/cloudflared.rpm"
  else rpm -Uvh "$d/cloudflared.rpm"; fi
else
  get "$U/cloudflared-linux-$bin" "$d/cloudflared"
  install -m 755 "$d/cloudflared" /usr/local/bin/cloudflared
fi
cloudflared --version
"#;

fn install_now(server: &str) -> R<String> {
    let o = ng::root(server, &format!("{INSTALL_SCRIPT} 2>&1"), Opts::default().secs(900))?;
    if o.code != 0 {
        return Err(super::Fail::Output("cloudflared could not be installed.".into(), format!("{}{}", o.stdout, o.stderr)));
    }
    Ok(o.stdout)
}

/// `POST /api/linux/{host}/proxy/install/cloudflared`.
pub fn install(server: &str) -> R<Job> {
    host::info(server)?;
    let host = server.to_string();
    Ok(start_job(server, "Install cloudflared", "the cloudflared .deb / .rpm of the latest GitHub release, else its binary in /usr/local/bin", move |_| Ok((install_now(&host)?, String::new()))))
}

/// Starts a tunnel that is set up but stopped: its unit, its container, or the runner with its config.
fn start_stopped(server: &str, found: &Found, t: &Target) -> R<String> {
    let script = match (&t.place, ex(t, "runner").as_str()) {
        (Place::Container { runtime, name, .. }, _) => format!("{runtime} start {} >/dev/null", shq(name)),
        (_, "systemd") => format!("systemctl enable {u} >/dev/null 2>&1 || true\nsystemctl start {u}", u = shq(&ex(t, "unit"))),
        (_, "neximus") => format!("{RUNNER} start"),
        _ => {
            if t.conf.is_empty() || t.conf.contains(|c: char| c.is_whitespace() || c == '\'' || c == '"') {
                return fail("This tunnel's config.yml is not known: start cloudflared by hand.");
            }
            let o = ng::root(server, &start_script(found.systemd, found.crontab, &format!("--config {}", t.conf)), Opts::default().secret(String::new()).secs(120))?;
            if o.code != 0 {
                return Err(super::Fail::Output("cloudflared did not start.".into(), format!("{}{}", o.stdout, o.stderr)));
            }
            return Ok(format!("cloudflared was started with {}.", t.conf));
        }
    };
    let o = ng::root(server, &script, Opts::default().secs(120))?;
    if o.code != 0 {
        return Err(super::Fail::Output("cloudflared did not start.".into(), format!("{}{}", o.stdout, o.stderr)));
    }
    Ok("cloudflared was started.".into())
}

fn setup_now(server: &str, name: Option<&str>, log: &JobLog) -> R<String> {
    let found = detect(server)?;
    // a tunnel on the server already: followed, never doubled
    if let Some(tun) = resolve(server, &found, None) {
        if let Some(t) = tun.target.clone() {
            let mut msg = format!("This server runs the {} tunnel {}: the Proxy follows it.", if tun.managed == "remote" { "remotely-managed" } else { "locally-managed" }, if tun.id.is_empty() { &tun.name } else { &tun.id });
            if !t.running {
                log.log("Starting the stopped cloudflared…\n");
                msg = format!("{msg} {}", start_stopped(server, &found, &t)?);
            }
            link_record(server, &tun.id, &tun.name, &tun.account, &tun.managed, None)?;
            return Ok(msg);
        }
    }
    let tp = transport()?.ok_or_else(|| err(NO_TOKEN))?;
    let api = cf::Api { t: tp.as_ref() };
    let known = record_of_server(server);
    let (account, id, tname, note) = match known {
        Some(rec) => {
            let account = if s(&rec, "accountId").is_empty() { account_of(&api)? } else { s(&rec, "accountId").to_string() };
            (account, s(&rec, "id").to_string(), s(&rec, "name").to_string(), "The tunnel saved for this server is used.".to_string())
        }
        None => {
            let account = account_of(&api)?;
            let wanted = name.map(str::trim).filter(|n| !n.is_empty()).map(String::from).unwrap_or_else(|| format!("neximus-{}", crate::views::access::core::slug(if found.hostname.is_empty() { server } else { &found.hostname })));
            log.log("Looking for a tunnel of that name…\n");
            let existing = api.tunnels(&account).map_err(cf_err)?.into_iter().find(|x| x.name == wanted);
            match existing {
                Some(x) => (account, x.id, wanted.clone(), format!("The tunnel {wanted} exists in your account: it is used.")),
                None => {
                    log.log(&format!("Creating the tunnel {wanted}…\n"));
                    let id = api.create_tunnel(&account, &wanted).map_err(cf_err)?;
                    api.put_config_raw(&account, &id, &json!({ "ingress": [{ "service": "http_status:404" }] })).map_err(cf_err)?;
                    (account, id, wanted.clone(), format!("The tunnel {wanted} was created."))
                }
            }
        }
    };
    log.log("Getting the tunnel token…\n");
    let token = api.token(&account, &id).map_err(cf_err)?;
    if found.bin.is_empty() {
        log.log("Installing cloudflared…\n");
        log.log(&install_now(server)?);
    }
    log.log("Starting cloudflared…\n");
    let o = ng::root(server, &start_script(found.systemd, found.crontab, ""), Opts::default().secret(token.clone()).secs(120))?;
    log.log(&o.stdout);
    if o.code != 0 {
        return Err(super::Fail::Output("cloudflared did not start.".into(), format!("{}{}", o.stdout, o.stderr)));
    }
    link_record(server, &id, &tname, &account, "remote", Some(&token))?;
    let how = if found.systemd { "as a systemd service" } else { "in the background (no systemd here; it starts again at boot through cron)" };
    Ok(format!("{note} cloudflared runs {how}. Add hostnames now."))
}

/// `POST /api/linux/{host}/proxy/tunnel/setup {name?}`: adopts the tunnel the server runs (starting it when stopped),
/// else uses the tunnel saved for this server (by either menu) or one of that name, else creates one; then installs
/// cloudflared when missing and runs it with the tunnel token (systemd, else a background process with a pid file).
pub fn setup(server: &str, name: Option<&str>) -> R<Job> {
    host::info(server)?;
    let host = server.to_string();
    let name = name.map(String::from);
    Ok(start_job(server, "Set up the Cloudflare Tunnel", "find or create the server's tunnel, then run cloudflared with its token", move |log| {
        let _g = edit_lock().lock();
        let msg = setup_now(&host, name.as_deref(), &log)?;
        Ok((format!("{}{msg}\n", log.output()), msg))
    }))
}

/// The hostnames of the server's tunnel as Tunnel-engine items (switched-off ones included).
pub fn items(server: &str, t: Option<&Target>) -> R<Vec<J>> {
    let found = detect(server)?;
    let Some(tun) = resolve(server, &found, t) else { return Ok(Vec::new()) };
    let tp = transport()?;
    let zones = match &tp {
        Some(tp) => cached_zones(tp).unwrap_or_default(),
        None => Vec::new(),
    };
    let api = tp.as_ref().map(|x| cf::Api { t: x.as_ref() });
    let (rules, ing) = read_ingress(server, &tun, api.as_ref())?;
    Ok(Ctx { server: server.to_string(), tun, tp, zones, rules, ing, book: book(server), found }.items())
}

fn find_rule<'a>(rules: &'a [Value], id: &str) -> Option<(usize, &'a Value)> {
    rules.iter().enumerate().find(|(_, r)| !s(r, "hostname").is_empty() && id_of(r) == id)
}

fn check_editable(ctx: &Ctx, rule: &Value) -> R<()> {
    let item = item_of(rule, &ctx.view(), true);
    if item.get("readonly").is_true() {
        return fail(if item.get("owner").as_str() == "remote-access" { "This hostname belongs to the Remote Access menu: change it there." } else { "Only http:// and https:// services can be changed here." });
    }
    Ok(())
}

/// Adds (`existing_id` None) or changes a hostname of the tunnel; the message tells what happened.
pub fn save(server: &str, t: Option<&Target>, existing_id: Option<&str>, input: &J) -> R<String> {
    let _g = edit_lock().lock();
    let ctx = Ctx::open(server, t)?;
    let mut book = ctx.book.clone();
    let old_active = existing_id.and_then(|id| find_rule(&ctx.rules, id));
    let old_off = existing_id.and_then(|id| book.disabled.iter().position(|r| id_of(r) == id));
    if existing_id.is_some() && old_active.is_none() && old_off.is_none() {
        return fail("This hostname is gone. Refresh.");
    }
    let old: Option<Value> = old_active.map(|x| x.1.clone()).or_else(|| old_off.map(|i| book.disabled[i].clone()));
    if let Some(o) = &old {
        check_editable(&ctx, o)?;
    }
    let (hostname, zone) = hostname_of(input, &ctx.zones)?;
    let rule = rule_from_input(input, &hostname, old.as_ref())?;
    let new_id = id_of(&rule);
    let old_id = old.as_ref().map(id_of);
    let clash = ctx.rules.iter().chain(book.disabled.iter()).any(|r| id_of(r) == new_id && Some(new_id.clone()) != old_id && !s(r, "hostname").is_empty());
    if clash {
        return fail(format!("{hostname}{} is already a hostname of this tunnel.", if s(&rule, "path").is_empty() { String::new() } else { format!(" ({})", s(&rule, "path")) }));
    }
    let enabled = ng::flag(input.get("enabled"), true);
    let mut msgs = Vec::new();
    let mut rules = ctx.rules.clone();
    if let Some(i) = old_off {
        book.disabled.remove(i);
    }
    if enabled {
        rules = place_rule(&rules, old_active.map(|x| x.0), rule.clone());
    } else {
        if let Some((i, _)) = old_active {
            rules.remove(i);
        }
        book.disabled.push(rule.clone());
    }
    if rules != ctx.rules {
        msgs.push(ctx.write(&rules)?);
    }
    add_unique(&mut book.hosts, &hostname);
    save_book(server, &book);
    if enabled {
        msgs.push(ctx.dns_add(&hostname, &zone, ng::flag(input.get("overwriteDns"), false) || ng::flag(input.get("tunnel").get("overwriteDns"), false))?);
    }
    if let Some(o) = &old {
        let old_host = s(o, "hostname");
        if old_host != hostname {
            msgs.push(ctx.dns_drop(old_host, &rules, &book));
        }
    }
    let what = format!("{}{hostname} → {}.", if enabled { "Saved: " } else { "Saved (off): " }, s(&rule, "service"));
    Ok(join(&[vec![what], msgs].concat()))
}

/// Removes a hostname of the tunnel (and its CNAME when it points to this tunnel and no other rule uses it).
pub fn remove(server: &str, t: Option<&Target>, id: &str) -> R<String> {
    let _g = edit_lock().lock();
    let ctx = Ctx::open(server, t)?;
    let mut book = ctx.book.clone();
    let mut rules = ctx.rules.clone();
    let hostname;
    if let Some((i, r)) = find_rule(&ctx.rules, id) {
        check_editable(&ctx, r)?;
        hostname = s(r, "hostname").to_string();
        rules.remove(i);
    } else if let Some(i) = book.disabled.iter().position(|r| id_of(r) == id) {
        hostname = s(&book.disabled[i], "hostname").to_string();
        book.disabled.remove(i);
    } else {
        return fail("This hostname is gone. Refresh.");
    }
    let mut msgs = vec![format!("Removed {hostname}.")];
    if rules != ctx.rules {
        msgs.push(ctx.write(&rules)?);
    }
    if !rules.iter().chain(book.disabled.iter()).any(|r| s(r, "hostname") == hostname) {
        book.hosts.retain(|h| *h != hostname);
        book.routes.retain(|h| *h != hostname);
    }
    save_book(server, &book);
    msgs.push(ctx.dns_drop(&hostname, &rules, &book));
    Ok(join(&msgs))
}

/// Switches a hostname off (its rule leaves the ingress and is kept by Neximus; its DNS record stays) or on again.
pub fn set_enabled(server: &str, t: Option<&Target>, id: &str, enabled: bool) -> R<String> {
    let _g = edit_lock().lock();
    let ctx = Ctx::open(server, t)?;
    let mut book = ctx.book.clone();
    if enabled {
        let Some(i) = book.disabled.iter().position(|r| id_of(r) == id) else {
            return if find_rule(&ctx.rules, id).is_some() { Ok("It is on.".into()) } else { fail("This hostname is gone. Refresh.") };
        };
        let rule = book.disabled.remove(i);
        let rules = place_rule(&ctx.rules, None, rule.clone());
        let w = ctx.write(&rules)?;
        save_book(server, &book);
        let hostname = s(&rule, "hostname").to_string();
        let d = ctx.dns_add(&hostname, "", false)?;
        return Ok(join(&[format!("{hostname} is on."), w, d]));
    }
    let Some((i, rule)) = find_rule(&ctx.rules, id) else {
        return if book.disabled.iter().any(|r| id_of(r) == id) { Ok("It is off.".into()) } else { fail("This hostname is gone. Refresh.") };
    };
    check_editable(&ctx, rule)?;
    let rule = rule.clone();
    let mut rules = ctx.rules.clone();
    rules.remove(i);
    let w = ctx.write(&rules)?;
    book.disabled.push(rule.clone());
    save_book(server, &book);
    Ok(join(&[format!("{} is off (its DNS record stays).", s(&rule, "hostname")), w]))
}

/// The hostname of an engine's host that goes through the tunnel: `tunnel.hostname`, else zone + subdomain, else
/// the host's first domain.
fn routed_hostname(item: &J, zones: &[cf::Named]) -> R<(String, String)> {
    let tn = item.get("tunnel");
    let mut input = tn.clone();
    if !matches!(input, J::Obj(_)) {
        input = J::obj();
    }
    if text_of(tn.get("hostname")).is_empty() && text_of(tn.get("zoneId")).is_empty() && text_of(tn.get("zone")).is_empty() {
        let first = item.get("domains").arr().first().map(text_of).unwrap_or_default();
        input.set("hostname", J::s(first.trim_start_matches("https://").trim_start_matches("http://")));
    }
    hostname_of(&input, zones)
}

/// How cloudflared reaches an engine of the server: localhost, or the Docker gateway when cloudflared runs in a
/// bridged container.
fn engine_host(tun: &Tun) -> String {
    match &tun.target {
        Some(t) if t.in_container() && ex(t, "network") != "host" => {
            let g = ex(t, "gateway");
            if g.is_empty() { "172.17.0.1".into() } else { g }
        }
        _ => "localhost".into(),
    }
}

/// The "through Cloudflare Tunnel" option of a host of another engine: its hostname goes through the server's tunnel
/// to the engine (http://localhost:80 keeping the Host header, or https://localhost:443 with noTLSVerify and the
/// hostname as SNI when the host has SSL), with its CNAME. `item.tunnel.on == false` takes the route away.
pub fn route_host(server: &str, engine_target: &Target, item: &J) -> R<()> {
    let tn = item.get("tunnel");
    if tn.get("on") == &J::Bool(false) {
        let zones = transport().ok().flatten().map(|tp| cached_zones(&tp).unwrap_or_default()).unwrap_or_default();
        let (h, _) = routed_hostname(item, &zones)?;
        return unroute_host(server, &h);
    }
    let _g = edit_lock().lock();
    let ctx = Ctx::open(server, None)?;
    let (hostname, zone) = routed_hostname(item, &ctx.zones)?;
    let rule = engine_rule(&hostname, host_has_ssl(engine_target.engine, item), &engine_host(&ctx.tun));
    let at = ctx.rules.iter().position(|r| s(r, "hostname") == hostname && s(r, "path").is_empty());
    if let Some(i) = at {
        // a rule made elsewhere for this hostname is replaced only when it is a web rule outside Remote Access
        let r = &ctx.rules[i];
        if ctx.view().access.contains(&hostname) {
            return fail(format!("{hostname} is a hostname of the Remote Access menu."));
        }
        let (scheme, _, _) = parse_service(s(r, "service"));
        if scheme != "http" && scheme != "https" {
            return fail(format!("{hostname} already goes to {} through the tunnel.", s(r, "service")));
        }
    }
    let rules = place_rule(&ctx.rules, at, rule);
    let mut book = ctx.book.clone();
    if rules != ctx.rules {
        ctx.write(&rules)?;
    }
    book.disabled.retain(|r| !(s(r, "hostname") == hostname && s(r, "path").is_empty()));
    add_unique(&mut book.hosts, &hostname);
    add_unique(&mut book.routes, &hostname);
    save_book(server, &book);
    ctx.dns_add(&hostname, &zone, ng::flag(tn.get("overwriteDns"), false))?;
    Ok(())
}

/// Takes a host of another engine out of the tunnel: its rule (when it goes to a local engine) and its CNAME (when it
/// points to this tunnel). Nothing to do is not an error.
pub fn unroute_host(server: &str, hostname: &str) -> R<()> {
    let hostname = ng::domain(hostname)?;
    let _g = edit_lock().lock();
    let found = detect(server)?;
    if resolve(server, &found, None).is_none() {
        return Ok(());
    }
    let ctx = Ctx::open(server, None)?;
    let local = |r: &Value| {
        let (scheme, host, port) = parse_service(s(r, "service"));
        (scheme == "http" && port == 80 || scheme == "https" && port == 443) && (host == "localhost" || host == "127.0.0.1" || host == engine_host(&ctx.tun))
    };
    let rules: Vec<Value> = ctx.rules.iter().filter(|r| !(s(r, "hostname") == hostname && s(r, "path").is_empty() && local(r))).cloned().collect();
    if rules != ctx.rules {
        ctx.write(&rules)?;
    }
    let mut book = ctx.book.clone();
    book.routes.retain(|h| *h != hostname);
    if !rules.iter().any(|r| s(r, "hostname") == hostname) {
        book.hosts.retain(|h| *h != hostname);
    }
    save_book(server, &book);
    ctx.dns_drop(&hostname, &rules, &book);
    Ok(())
}

#[cfg(test)]
mod tests;
