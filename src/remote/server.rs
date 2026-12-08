//! Saved servers (the "servers" collection, JSON as legacy/server/ssh.js writes it): checking a server from the
//! dialog, its password, how it is shown, the `ssh` command line that opens it, and ~/.ssh/config hosts.
//!
//! A server: { id, name, protocol: ssh|ftp|ftps|ftps-implicit, host, port (number|null), username, identityFile,
//! args, remoteCommand, remotePath, ftpInsecure, color, passwordEnc ("nx1:..."), knownHostKey, createdAt }.
#[allow(unused_imports)]
use crate::os::NxPath;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const DEFAULT_COLOR: &str = "#22d3ee";
pub const PROTOCOLS: &[(&str, &str)] = &[("ssh", "SSH (terminal + SFTP files)"), ("ftp", "FTP"), ("ftps", "FTPS (explicit TLS)"), ("ftps-implicit", "FTPS (implicit TLS, port 990)")];

pub fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn id(v: &Value) -> String {
    s(v, "id").to_string()
}

pub fn name(v: &Value) -> String {
    s(v, "name").to_string()
}

pub fn protocol(v: &Value) -> &str {
    match s(v, "protocol") {
        "" => "ssh",
        p => p,
    }
}

pub fn is_ssh(v: &Value) -> bool {
    protocol(v) == "ssh"
}

pub fn port(v: &Value) -> Option<u16> {
    match v.get("port") {
        Some(Value::Number(n)) => n.as_u64().map(|p| p as u16),
        Some(Value::String(t)) => t.trim().parse().ok(),
        _ => None,
    }
}

pub fn color(v: &Value) -> String {
    let c = s(v, "color");
    if is_hex_color(c) { c.to_string() } else { DEFAULT_COLOR.to_string() }
}

pub fn has_password(v: &Value) -> bool {
    !s(v, "passwordEnc").is_empty()
}

/// "SFTP", "FTP", "FTPS", "FTPS (implicit)" (the Files menu's label of a server).
pub fn file_protocol_label(v: &Value) -> &'static str {
    match protocol(v) {
        "ftp" => "FTP",
        "ftps" => "FTPS",
        "ftps-implicit" => "FTPS (implicit)",
        _ => "SFTP",
    }
}

/// user@host:port as the cards show it.
pub fn target(v: &Value) -> String {
    let user = s(v, "username");
    format!("{}{}{}", if user.is_empty() { String::new() } else { format!("{user}@") }, s(v, "host"), port(v).map(|p| format!(":{p}")).unwrap_or_default())
}

fn is_hex_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit())
}

/// The folder of this user's SSH files: NEXIMUS_SSH_DIR (tests) or ~/.ssh.
pub fn ssh_dir() -> PathBuf {
    match std::env::var_os("NEXIMUS_SSH_DIR") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => crate::store::home().join(".ssh"),
    }
}

pub fn expand_home(p: &str) -> PathBuf {
    if p == "~" {
        return crate::store::home();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return crate::store::home().join(rest);
    }
    PathBuf::from(p)
}

pub fn find_ssh() -> Option<String> {
    crate::agents::which("ssh")
}

pub const SSH_MISSING: &str = "No SSH client found. Install it with your package manager (e.g. sudo apt install openssh-client).";

/// Splits "-J bastion -o 'Foo Bar'" into arguments, honouring single and double quotes; pieces with no space between
/// them are one argument (-oUser="a b").
pub fn split_args(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    let mut chars = text.chars().peekable();
    let mut glued = false;
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            if let Some(x) = cur.take() {
                out.push(x);
            }
            glued = false;
            continue;
        }
        let mut part = String::new();
        if c == '"' || c == '\'' {
            chars.next();
            let mut closed = false;
            for ch in chars.by_ref() {
                if ch == c {
                    closed = true;
                    break;
                }
                part.push(ch);
            }
            if !closed {
                // an unclosed quote: the rest as it is
                part.insert(0, c);
            }
        } else {
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() || ch == '"' || ch == '\'' {
                    break;
                }
                part.push(ch);
                chars.next();
            }
        }
        match (&mut cur, glued) {
            (Some(x), true) => x.push_str(&part),
            _ => {
                if let Some(x) = cur.take() {
                    out.push(x);
                }
                cur = Some(part);
            }
        }
        glued = true;
    }
    if let Some(x) = cur {
        out.push(x);
    }
    out
}

/// The arguments of `ssh` for a saved server.
pub fn ssh_args(v: &Value) -> Vec<String> {
    let extra = split_args(s(v, "args"));
    let remote = s(v, "remoteCommand");
    let wants_tty = !remote.is_empty() && !extra.iter().any(|a| a == "-T" || (a.len() > 1 && a.starts_with('-') && a[1..].chars().all(|c| c == 't')));
    let mut out = Vec::new();
    if let Some(p) = port(v) {
        out.push("-p".into());
        out.push(p.to_string());
    }
    if !s(v, "identityFile").is_empty() {
        out.push("-i".into());
        out.push(s(v, "identityFile").into());
    }
    if !s(v, "username").is_empty() {
        out.push("-l".into());
        out.push(s(v, "username").into());
    }
    if wants_tty {
        out.push("-t".into());
    }
    out.extend(extra);
    out.push(s(v, "host").into());
    if !remote.is_empty() {
        out.push(remote.into());
    }
    out
}

pub fn quote(arg: &str) -> String {
    if arg.is_empty() || arg.contains(char::is_whitespace) || arg.contains('"') {
        format!("\"{}\"", arg.replace('"', "\\\""))
    } else {
        arg.to_string()
    }
}

pub fn ssh_command_line(v: &Value) -> String {
    std::iter::once("ssh".to_string()).chain(ssh_args(v)).map(|a| quote(&a)).collect::<Vec<_>>().join(" ")
}

fn default_port(protocol: &str) -> u16 {
    match protocol {
        "ftp" | "ftps" => 21,
        "ftps-implicit" => 990,
        _ => 22,
    }
}

/// What a card shows as its "command": the ssh command line, or an ftp:// URL.
pub fn describe(v: &Value) -> String {
    let p = protocol(v);
    if p == "ssh" {
        return ssh_command_line(v);
    }
    let scheme = if p == "ftp" { "ftp" } else { "ftps" };
    let port = port(v).filter(|x| *x != default_port(p)).map(|x| format!(":{x}")).unwrap_or_default();
    let user = s(v, "username");
    let path = if s(v, "remotePath").is_empty() { "/" } else { s(v, "remotePath") };
    format!("{scheme}://{}{}{port}{path}", if user.is_empty() { String::new() } else { format!("{user}@") }, s(v, "host"))
}

fn valid_host(h: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || "_.:%[]".contains(c);
    !h.is_empty() && h.chars().next().is_some_and(ok) && h.chars().all(|c| ok(c) || c == '-')
}

fn valid_user(u: &str) -> bool {
    !u.starts_with('-') && !u.contains('@') && !u.contains(char::is_whitespace)
}

/// The fields of the server dialog (strings, as typed) checked and merged into `existing`, as normalizeServer.
/// The password is not touched here (see `set_password`).
pub fn normalize(input: &Value, existing: Option<&Value>) -> Result<Value, String> {
    let empty = json!({});
    let ex = existing.unwrap_or(&empty);
    let get = |k: &str| -> String {
        match input.get(k) {
            Some(Value::String(t)) => t.clone(),
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::Bool(b)) => b.to_string(),
            Some(Value::Null) => String::new(),
            Some(_) => String::new(),
            None => match ex.get(k) {
                Some(Value::String(t)) => t.clone(),
                Some(Value::Number(n)) => n.to_string(),
                _ => String::new(),
            },
        }
    };
    let protocol = match get("protocol").as_str() {
        p @ ("ssh" | "ftp" | "ftps" | "ftps-implicit") => p.to_string(),
        _ => "ssh".into(),
    };
    let is_ssh = protocol == "ssh";
    let remote_path = get("remotePath").trim().to_string();
    if !remote_path.is_empty() && (!remote_path.starts_with('/') || remote_path.len() > 500) {
        return Err("Start folder must be an absolute path such as /var/www.".into());
    }
    let host = get("host").trim().to_string();
    if host.is_empty() {
        return Err("Host is required.".into());
    }
    if !valid_host(&host) {
        return Err("Host must be a hostname, an IP address or a Host alias from ~/.ssh/config.".into());
    }
    let username = get("username").trim().to_string();
    if !username.is_empty() && !valid_user(&username) {
        return Err("Username cannot contain spaces or \"@\", or start with \"-\".".into());
    }
    let port_text = get("port").trim().to_string();
    let port: Option<u16> = if port_text.is_empty() {
        None
    } else {
        match port_text.parse::<u32>() {
            Ok(p) if (1..=65535).contains(&p) => Some(p as u16),
            _ => return Err("Port must be a number from 1 to 65535.".into()),
        }
    };
    let mut identity = if is_ssh { get("identityFile").trim().trim_matches('"').to_string() } else { String::new() };
    if !identity.is_empty() {
        let p = expand_home(&identity);
        let p = if p.is_absolute() { p } else { crate::store::home().join(p) };
        if !p.nx_is_file() {
            return Err(format!("Key file does not exist: {}", p.display()));
        }
        identity = p.to_string_lossy().into_owned();
    }
    let args: String = if is_ssh { get("args").trim().chars().take(500).collect() } else { String::new() };
    let remote_command: String = if is_ssh { get("remoteCommand").trim().chars().take(500).collect() } else { String::new() };
    let default_name = if username.is_empty() { host.clone() } else { format!("{username}@{host}") };
    let name: String = {
        let n: String = get("name").trim().chars().take(40).collect();
        if n.is_empty() { default_name.chars().take(40).collect() } else { n }
    };
    let ex_port = port_of(ex);
    let same_endpoint = s(ex, "host") == host && ex_port == port && (if s(ex, "protocol").is_empty() { "ssh" } else { s(ex, "protocol") }) == protocol;
    let insecure = protocol.starts_with("ftps") && matches!(input.get("ftpInsecure").or(ex.get("ftpInsecure")), Some(Value::Bool(true)));
    let color = get("color").to_lowercase();
    Ok(json!({
        "id": if s(ex, "id").is_empty() { crate::agents::uuid() } else { s(ex, "id").to_string() },
        "name": name,
        "protocol": protocol,
        "host": host,
        "port": port,
        "username": username,
        "identityFile": identity,
        "args": args,
        "remoteCommand": remote_command,
        "remotePath": remote_path,
        "ftpInsecure": insecure,
        "color": if is_hex_color(&color) { color } else { DEFAULT_COLOR.to_string() },
        "passwordEnc": s(ex, "passwordEnc"),
        "knownHostKey": if same_endpoint { s(ex, "knownHostKey") } else { "" },
        "createdAt": if s(ex, "createdAt").is_empty() { crate::agents::chrono_now() } else { s(ex, "createdAt").to_string() },
    }))
}

fn port_of(v: &Value) -> Option<u16> {
    port(v)
}

/// A non-empty `password` replaces the saved one, `clear` removes it; otherwise it is kept.
pub fn set_password(mut v: Value, password: &str, clear: bool) -> Result<Value, String> {
    if clear {
        v["passwordEnc"] = json!("");
        return Ok(v);
    }
    if password.is_empty() {
        return Ok(v);
    }
    if password.len() > 1000 {
        return Err("Password is too long.".into());
    }
    v["passwordEnc"] = json!(crate::secrets::protect(password)?);
    Ok(v)
}

pub const UNDECRYPTABLE: &str = "The saved password cannot be decrypted on this machine (it was saved with another key). Save it again.";

/// The plain password (for Copy password and logins).
pub fn reveal_password(v: &Value) -> Result<String, String> {
    let enc = s(v, "passwordEnc");
    if enc.is_empty() {
        return Err("This server has no saved password.".into());
    }
    crate::secrets::unprotect(enc).map_err(|_| UNDECRYPTABLE.to_string())
}

/// A "Host" entry of ~/.ssh/config (wildcard patterns skipped).
#[derive(Clone, Debug, Default)]
pub struct ConfigHost {
    pub alias: String,
    pub host_name: String,
    pub user: String,
    pub port: String,
    pub identity_file: String,
    pub proxy_command: String,
    pub proxy_jump: String,
}

pub fn config_hosts() -> Vec<ConfigHost> {
    config_hosts_in(&ssh_dir().join("config"))
}

pub fn config_hosts_in(file: &Path) -> Vec<ConfigHost> {
    let Ok(text) = crate::os::fs::read_to_string(file) else { return Vec::new() };
    let mut hosts: Vec<ConfigHost> = Vec::new();
    let mut current: Vec<usize> = Vec::new();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = split_option(line) else { continue };
        let value = value.trim_matches('"').to_string();
        match key.to_lowercase().as_str() {
            "host" => {
                current.clear();
                for alias in value.split_whitespace().filter(|a| !a.contains(['*', '?', '!'])) {
                    hosts.push(ConfigHost { alias: alias.to_string(), ..Default::default() });
                    current.push(hosts.len() - 1);
                }
            }
            "match" => current.clear(),
            k => {
                for &i in &current {
                    let h = &mut hosts[i];
                    // like ssh, the first value given for a host wins
                    let field = match k {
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

/// "Key value" or "Key=value".
pub fn split_option(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    let end = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = &line[..end];
    let rest = line[end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim();
    if key.is_empty() || rest.is_empty() {
        return None;
    }
    Some((key.to_string(), rest.to_string()))
}

/// Where a saved SSH server really is, with a matching ~/.ssh/config block applied (as ssh does).
#[derive(Clone, Debug)]
pub struct Target {
    pub alias: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub identity_file: String,
    /// ProxyCommand (run with sh -c) or ProxyJump (ssh -W): the command that carries the connection
    pub proxy: Option<Proxy>,
}

#[derive(Clone, Debug)]
pub struct Proxy {
    pub label: String,
    pub program: String,
    pub args: Vec<String>,
}

fn is_set(v: &str) -> bool {
    !v.trim().is_empty() && !v.trim().eq_ignore_ascii_case("none")
}

pub fn target_of(v: &Value) -> Result<Target, String> {
    let host = s(v, "host").to_string();
    let alias = config_hosts().into_iter().find(|h| h.alias == host);
    let a = alias.clone().unwrap_or_default();
    let me = std::env::var("USER").unwrap_or_else(|_| "root".into());
    let mut t = Target {
        alias: host.clone(),
        host: if a.host_name.is_empty() { host.clone() } else { a.host_name.clone() },
        port: port(v).or_else(|| a.port.parse().ok()).unwrap_or(22),
        username: if !s(v, "username").is_empty() { s(v, "username").to_string() } else if !a.user.is_empty() { a.user.clone() } else { me },
        identity_file: if !s(v, "identityFile").is_empty() {
            s(v, "identityFile").to_string()
        } else if !a.identity_file.is_empty() {
            expand_home(&a.identity_file).to_string_lossy().into_owned()
        } else {
            String::new()
        },
        proxy: None,
    };
    if alias.is_some() {
        if is_set(&a.proxy_command) {
            let cmd = expand_tokens(a.proxy_command.trim(), &t);
            t.proxy = Some(Proxy { label: cmd.clone(), program: "sh".into(), args: vec!["-c".into(), cmd] });
        } else if is_set(&a.proxy_jump) {
            let exe = find_ssh().ok_or_else(|| format!("{} uses ProxyJump. {SSH_MISSING}", t.alias))?;
            let mut hops: Vec<String> = a.proxy_jump.split(',').map(|h| h.trim().to_string()).filter(|h| !h.is_empty()).collect();
            let last = hops.pop().unwrap_or_default();
            let mut args = vec!["-o".to_string(), "BatchMode=yes".to_string()];
            if !hops.is_empty() {
                args.push("-J".into());
                args.push(hops.join(","));
            }
            args.push("-W".into());
            args.push(format!("[{}]:{}", t.host, t.port));
            args.push(last);
            t.proxy = Some(Proxy { label: format!("ssh -W through {}", a.proxy_jump.trim()), program: exe, args });
        }
    }
    Ok(t)
}

fn expand_tokens(cmd: &str, t: &Target) -> String {
    let mut out = String::new();
    let mut it = cmd.chars();
    while let Some(c) = it.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('%') => out.push('%'),
            Some('h') => out.push_str(&t.host),
            Some('p') => out.push_str(&t.port.to_string()),
            Some('r') => out.push_str(&t.username),
            Some('n') => out.push_str(&t.alias),
            Some(x) => {
                out.push('%');
                out.push(x);
            }
            None => out.push('%'),
        }
    }
    out
}

/// A copy of a saved server under a new id and name (no host key carried over).
pub fn duplicate(v: &Value, existing_names: &[String]) -> Value {
    let mut copy = v.clone();
    copy["id"] = json!(crate::agents::uuid());
    // names are cut at 40 characters: the room for " copy" and the number is taken from the name itself, or a long
    // name would give the same cut text for every number (and this loop would never end)
    let fit = |suffix: &str| -> String {
        let room = 40usize.saturating_sub(suffix.chars().count());
        format!("{}{suffix}", name(v).chars().take(room).collect::<String>().trim_end())
    };
    let mut n = fit(" copy");
    let mut i = 2;
    while existing_names.contains(&n) {
        n = fit(&format!(" copy {i}"));
        i += 1;
    }
    copy["name"] = json!(n);
    copy["createdAt"] = json!(crate::agents::chrono_now());
    copy
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn duplicate_of_a_long_name_ends() {
        let long = "a".repeat(40);
        let v = json!({"id": "x", "name": long, "host": "h"});
        let first = name(&duplicate(&v, &[long.clone()]));
        assert_eq!(first.chars().count(), 40);
        assert!(first.ends_with(" copy"), "{first}");
        let second = name(&duplicate(&v, &[long.clone(), first.clone()]));
        assert!(second.ends_with(" copy 2") && second.chars().count() == 40, "{second}");
        assert_eq!(name(&duplicate(&json!({"id": "y", "name": "web"}), &["web".into(), "web copy".into()])), "web copy 2");
    }
    #[test]
    fn args() {
        assert_eq!(split_args("-J bastion -o 'Foo Bar' -oUser=\"a b\""), vec!["-J", "bastion", "-o", "Foo Bar", "-oUser=a b"]);
        let v = json!({"host": "h", "port": 2222, "username": "me", "remoteCommand": "tmux new -A -s main", "args": ""});
        assert_eq!(ssh_command_line(&v), "ssh -p 2222 -l me -t h \"tmux new -A -s main\"");
        let f = json!({"protocol": "ftps-implicit", "host": "h", "port": 990, "username": "u"});
        assert_eq!(describe(&f), "ftps://u@h/");
    }
    #[test]
    fn normalizes() {
        let v = normalize(&json!({"host": "example.com", "port": "22", "username": "root"}), None).unwrap();
        assert_eq!(v["name"], "root@example.com");
        assert_eq!(v["port"], 22);
        assert!(normalize(&json!({"host": "-oProxy"}), None).is_err());
        assert!(normalize(&json!({"host": "h", "port": "99999"}), None).is_err());
    }
}
