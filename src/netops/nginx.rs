//! The native nginx engine of the Proxy and Sites menus: legacy/server/proxy-config.js (validating items, writing
//! their nginx config, reading back what Neximus wrote, certbot / openssl output, htpasswd) and nginx-engine.js
//! (what Neximus does to nginx on a server). Neximus only ever touches files it created:
//!
//!   /etc/nginx/neximus/http/<kind>-<id>.conf[.off]   one item each (server blocks); ".off" = disabled
//!   /etc/nginx/neximus/stream/stream-<id>.conf       TCP/UDP streams
//!   /etc/nginx/neximus/access/access-<id>.conf       access lists (+ .htpasswd)
//!   /etc/nginx/neximus/certs/<name>/                 uploaded certificates
//!   /etc/nginx/neximus/snippets/*.conf               shared snippets, rewritten on every change
//!   <conf.d | http.d | sites-enabled>/neximus.conf   one include line, so nginx reads the http folder
//!   nginx.conf: one marked "stream { include ...; }" block, only when streams are switched on
//!
//! Each managed file starts with a marker line and a "# neximus-meta:" line holding the item as JSON (with its
//! `kind`), which is how items are read back. Every change is one transaction on the server: the managed files are
//! copied to a backup, the new ones are written next to their place and moved in, `nginx -t` checks the whole
//! config, and nginx reloads only when that passes; otherwise the backup comes back and nginx's message is shown.
use super::host::{self, Opts};
use super::json::J;
use super::target::{Engine, Place, Target};
use super::{b64, fail, last_lines, shq, Fail, Out, R};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

pub const ROOT: &str = "/etc/nginx/neximus";
pub const ACME_ROOT: &str = "/var/www/neximus-acme";
pub const MARK: &str = "# neximus-managed: Neximus writes this file; edit it in the Proxy menu, not here";
const META: &str = "# neximus-meta: ";
pub const HOST_KINDS: &[&str] = &["proxy", "redirect", "dead", "static"];
pub const KINDS: &[&str] = &["proxy", "redirect", "dead", "static", "stream", "access"];
/// OpenResty's Lua phases of a host: the item field and its directive
pub const LUA_PHASES: &[(&str, &str)] = &[("access", "access_by_lua_block"), ("rewrite", "rewrite_by_lua_block"), ("content", "content_by_lua_block"), ("headerFilter", "header_filter_by_lua_block"), ("bodyFilter", "body_filter_by_lua_block"), ("log", "log_by_lua_block")];
const PATH: &str = "export PATH=\"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH:/usr/local/openresty/bin\"";
const DEPLOY_HOOK: &str = "/etc/letsencrypt/renewal-hooks/deploy/neximus-nginx-reload";
const CF_INI: &str = "/etc/letsencrypt/neximus-cloudflare.ini";
pub const STREAM_BEGIN: &str = "# neximus-stream-begin: TCP/UDP streams of the Proxy menu (added by Neximus)";
pub const STREAM_END: &str = "# neximus-stream-end";

fn re(p: &str) -> regex::Regex {
    regex::Regex::new(p).unwrap()
}

pub fn dir_of_kind(kind: &str) -> &'static str {
    match kind {
        "stream" => "stream",
        "access" => "access",
        _ => "http",
    }
}

/// `str(v)`: the value as text, trimmed.
pub fn s(v: &J) -> String {
    v.text().trim().to_string()
}

/// `bool(v, fallback)` of proxy-config.js.
pub fn flag(v: &J, fallback: bool) -> bool {
    match v {
        J::Null => fallback,
        J::Bool(b) => *b,
        J::Num(n) => *n == 1.0,
        J::Str(t) => t == "1" || t == "true" || t == "on",
        _ => false,
    }
}

// ---------- values that end up in nginx config ----------

const LABEL: &str = "[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?";
const IPV4: &str = r"^(25[0-5]|2[0-4]\d|1?\d?\d)(\.(25[0-5]|2[0-4]\d|1?\d?\d)){3}$";

pub fn domain(value: &str) -> R<String> {
    let raw = value.trim();
    let d = raw.to_lowercase();
    let d = d.strip_suffix('.').unwrap_or(&d).to_string();
    let ok = re(&format!(r"^(\*\.)?({LABEL}\.)*{LABEL}$")).is_match(&d) || re(IPV4).is_match(&d);
    if d.is_empty() || d.len() > 253 || !ok {
        return fail(format!("\"{raw}\" is not a valid domain name."));
    }
    Ok(d)
}

fn split_words(text: &str) -> Vec<String> {
    re(r"[\s,]+").split(text).map(String::from).collect()
}

/// A list of domains (an array, or text separated by spaces or commas), each checked, without repeats.
pub fn domains(list: &J, max: usize) -> R<Vec<String>> {
    let raw: Vec<String> = match list {
        J::Arr(a) => a.iter().map(s).collect(),
        other => split_words(&s(other)),
    };
    let mut out: Vec<String> = Vec::new();
    for r in raw.iter().map(|x| x.trim()).filter(|x| !x.is_empty()) {
        let d = domain(r)?;
        if !out.contains(&d) {
            out.push(d);
        }
    }
    if out.is_empty() {
        return fail("Add at least one domain name.");
    }
    if out.len() > max {
        return fail(format!("At most {max} domain names."));
    }
    Ok(out)
}

/// A host to forward to: a name, an IPv4 address or an IPv6 address (with or without brackets).
pub fn forward_host(value: &J) -> R<String> {
    let raw = s(value);
    let mut h = raw.to_lowercase();
    if h.starts_with('[') && h.ends_with(']') && h.len() >= 2 {
        h = h[1..h.len() - 1].to_string();
    }
    if h.is_empty() {
        return fail("The forward host is required.");
    }
    if h.contains(':') {
        if !re(r"(?i)^[0-9a-f:.]+$").is_match(&h) || h.len() > 45 {
            return fail(format!("\"{raw}\" is not a valid IPv6 address."));
        }
        return Ok(format!("[{h}]"));
    }
    if !(re(IPV4).is_match(&h) || (h.len() <= 253 && re(&format!(r"^({LABEL}\.)*{LABEL}$")).is_match(&h))) {
        return fail(format!("\"{raw}\" is not a valid host name or IP address."));
    }
    Ok(h)
}

/// JavaScript's Number() of a text (empty is 0, not a number is None).
pub fn number(text: &str) -> Option<f64> {
    let t = text.trim();
    if t.is_empty() {
        return Some(0.0);
    }
    t.parse::<f64>().ok().filter(|n| n.is_finite())
}

pub fn port(value: &J, what: &str) -> R<i64> {
    let n = match value {
        J::Num(n) => Some(*n),
        other => number(&s(other)),
    };
    match n {
        Some(n) if n.fract() == 0.0 && (1.0..=65535.0).contains(&n) => Ok(n as i64),
        _ => fail(format!("The {what} must be a number from 1 to 65535.")),
    }
}

/// A location path: a plain prefix such as /api/ (no spaces, quotes, braces, semicolons or variables).
pub fn location_path(value: &J) -> R<String> {
    let p = s(value);
    if !re(r"^/[A-Za-z0-9._~/%@+,!*()=-]*$").is_match(&p) || p.len() > 200 {
        return fail(format!("\"{p}\" is not a valid location path (it starts with / and has no spaces, quotes, braces or semicolons)."));
    }
    Ok(p)
}

/// Where a redirect goes: a host with an optional port and path, or a full http(s) URL.
pub fn redirect_target(value: &J) -> R<String> {
    let t = s(value);
    if t.is_empty() || t.chars().count() > 500 || t.contains(|c: char| c.is_whitespace() || "\"'\\$;{}".contains(c)) {
        return fail(format!("\"{t}\" is not a valid redirect target (a domain like example.com/path, or a URL)."));
    }
    let Some(m) = re(r"(?i)^(https?://)?([^/:?#]+)(:\d+)?([/?#].*)?$").captures(&t) else {
        return fail(format!("\"{t}\" is not a valid redirect target."));
    };
    domain(&m[2])?;
    if let Some(p) = m.get(3) {
        port(&J::s(&p.as_str()[1..]), "port")?;
    }
    Ok(t)
}

pub fn client_address(value: &J) -> R<String> {
    let a = s(value).to_lowercase();
    let ok = re(r"(?i)^(all|((25[0-5]|2[0-4]\d|1?\d?\d)(\.(25[0-5]|2[0-4]\d|1?\d?\d)){3}(/([12]?\d|3[0-2]))?)|([0-9a-f:]+:[0-9a-f:.]*(/(\d{1,2}|1[01]\d|12[0-8]))?))$").is_match(&a);
    if !ok {
        return fail(format!("\"{}\" is not an IP address, a network such as 10.0.0.0/8, or \"all\".", s(value)));
    }
    Ok(a)
}

pub fn email(value: &J, required: bool) -> R<String> {
    let e = s(value);
    if e.is_empty() && !required {
        return Ok(String::new());
    }
    if !re(r#"^[^\s@"'`\\;]+@[^\s@"'`\\;]+\.[^\s@"'`\\;]+$"#).is_match(&e) || e.chars().count() > 200 {
        return fail("Type a valid e-mail address.");
    }
    Ok(e)
}

pub fn cert_name(value: &str) -> R<String> {
    let n = value.trim();
    if !re(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$").is_match(n) {
        return fail(format!("\"{n}\" is not a valid certificate name (letters, digits, dots, dashes)."));
    }
    Ok(n.to_string())
}

pub fn item_id(value: &str) -> R<String> {
    let id = value.trim();
    if !re(r"^[a-z0-9]{4,40}$").is_match(id) {
        return fail("Unknown item.");
    }
    Ok(id.to_string())
}

pub fn new_id() -> String {
    super::random_hex(5)
}

/// Custom nginx lines: free text the user is warned about. It must keep braces balanced so it cannot close the block
/// it sits in and open another (nginx -t catches everything else, and a failed test changes nothing).
pub fn snippet(value: &J) -> R<String> {
    let text = value.text().replace("\r\n", "\n").replace('\r', "\n").trim().to_string();
    if text.is_empty() {
        return Ok(String::new());
    }
    if text.chars().count() > 8000 {
        return fail("The custom nginx configuration is too long (8000 characters at most).");
    }
    if text.contains('\0') {
        return fail("The custom nginx configuration contains a NUL character.");
    }
    let chars: Vec<char> = text.chars().collect();
    let (mut depth, mut quote, mut i) = (0i32, None::<char>, 0usize);
    while i < chars.len() {
        let c = chars[i];
        if let Some(q) = quote {
            if c == '\\' {
                i += 1;
            } else if c == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        if c == '#' {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            continue;
        } else if c == '"' || c == '\'' {
            quote = Some(c);
        } else if c == '{' {
            depth += 1;
        } else if c == '}' {
            depth -= 1;
            if depth < 0 {
                return fail("The custom nginx configuration closes a block it did not open (\"}\").");
            }
        }
        i += 1;
    }
    if quote.is_some() {
        return fail("A quote in the custom nginx configuration is not closed.");
    }
    if depth != 0 {
        return fail("The custom nginx configuration opens a block it does not close (\"{\").");
    }
    Ok(text)
}

// ---------- the items ----------

/// The certificate fields of a host or site, in their order.
pub fn ssl_fields(input: &J) -> R<Vec<(&'static str, J)>> {
    let certificate = s(input.get("certificate"));
    if !certificate.is_empty() && !re(r"^(le|custom|npm):[A-Za-z0-9._-]{1,80}$").is_match(&certificate) {
        return fail("Unknown certificate.");
    }
    let has = !certificate.is_empty();
    let hsts = has && flag(input.get("hsts"), false);
    Ok(vec![
        ("certificate", J::Str(certificate)),
        ("forceSsl", J::Bool(has && flag(input.get("forceSsl"), false))),
        ("http2", J::Bool(has && flag(input.get("http2"), true))),
        ("hsts", J::Bool(hsts)),
        ("hstsSubdomains", J::Bool(hsts && flag(input.get("hstsSubdomains"), false))),
    ])
}

fn strs(list: &[String]) -> J {
    J::Arr(list.iter().map(|d| J::Str(d.clone())).collect())
}

pub fn normalize_host(kind: &str, input: &J, existing_id: Option<String>) -> R<J> {
    if !HOST_KINDS.contains(&kind) {
        return fail(format!("Unknown kind \"{kind}\"."));
    }
    let mut item = J::obj()
        .with("id", J::Str(existing_id.unwrap_or_else(new_id)))
        .with("kind", J::s(kind))
        .with("domains", strs(&domains(input.get("domains"), 50)?))
        .with("enabled", J::Bool(flag(input.get("enabled"), true)));
    for (k, v) in ssl_fields(input)? {
        item.set(k, v);
    }
    item.set("snippet", J::Str(snippet(input.get("snippet"))?));
    let mut lua = J::obj();
    for (key, _) in LUA_PHASES {
        let code = super::nginxconf::check_lua(&input.get("lua").get(key).text())?;
        if !code.is_empty() {
            lua.set(key, J::Str(code));
        }
    }
    if lua.has("content") && kind != "dead" {
        return fail("Lua content replaces what a host serves: use it on a 404 host (it then answers every request).");
    }
    if matches!(&lua, J::Obj(m) if !m.is_empty()) {
        item.set("lua", lua);
    }
    if kind == "static" {
        let root = s(input.get("root"));
        if !re(r"^/[A-Za-z0-9._/@+-]*$").is_match(&root) || root.contains("..") || root.len() > 300 {
            return fail(format!("\"{root}\" is not a valid folder (an absolute path such as /var/www/site)."));
        }
        let index = s(input.get("index"));
        if !re(r"^[A-Za-z0-9._ -]*$").is_match(&index) || index.len() > 200 {
            return fail("The index files are names such as index.html, separated by spaces.");
        }
        return Ok(item.with("root", J::Str(root)).with("index", J::Str(index.split_whitespace().collect::<Vec<_>>().join(" "))));
    }
    if kind == "proxy" {
        let scheme = if s(input.get("scheme")) == "https" { "https" } else { "http" };
        let access = s(input.get("accessList"));
        if !access.is_empty() && !re(r"^(npm:)?[A-Za-z0-9]{1,40}$").is_match(&access) {
            return fail("Unknown access list.");
        }
        let mut locations = Vec::new();
        for l in input.get("locations").arr().iter().take(30) {
            locations.push(
                J::obj()
                    .with("path", J::Str(location_path(l.get("path"))?))
                    .with("scheme", J::s(if s(l.get("scheme")) == "https" { "https" } else { "http" }))
                    .with("forwardHost", J::Str(forward_host(l.get("forwardHost"))?))
                    .with("forwardPort", J::n(port(l.get("forwardPort"), "forward port")? as f64))
                    .with("snippet", J::Str(snippet(l.get("snippet"))?)),
            );
        }
        let paths: Vec<&str> = locations.iter().map(|l| l.get("path").as_str()).collect();
        if paths.iter().enumerate().any(|(i, p)| paths[..i].contains(p)) {
            return fail("Two custom locations have the same path.");
        }
        if paths.contains(&"/") {
            return fail("The path / is the host itself; set its forward host above instead.");
        }
        return Ok(item
            .with("scheme", J::s(scheme))
            .with("forwardHost", J::Str(forward_host(input.get("forwardHost"))?))
            .with("forwardPort", J::n(port(input.get("forwardPort"), "forward port")? as f64))
            .with("websockets", J::Bool(flag(input.get("websockets"), true)))
            .with("blockExploits", J::Bool(flag(input.get("blockExploits"), true)))
            .with("accessList", J::Str(access))
            .with("locations", J::Arr(locations)));
    }
    if kind == "redirect" {
        let code = match input.get("code") {
            J::Null => 301.0,
            J::Num(n) => *n,
            other => number(&other.text()).unwrap_or(f64::NAN),
        };
        if ![301.0, 302.0, 307.0, 308.0].contains(&code) {
            return fail("The redirect code must be 301, 302, 307 or 308.");
        }
        let rs = s(input.get("redirectScheme"));
        let redirect_scheme = if ["auto", "http", "https"].contains(&rs.as_str()) { rs } else { "auto".into() };
        return Ok(item
            .with("redirectTo", J::Str(redirect_target(input.get("redirectTo"))?))
            .with("redirectScheme", J::Str(redirect_scheme))
            .with("code", J::n(code))
            .with("preservePath", J::Bool(flag(input.get("preservePath"), true)))
            .with("blockExploits", J::Bool(flag(input.get("blockExploits"), false))));
    }
    Ok(item)
}

pub fn normalize_stream(input: &J, existing_id: Option<String>) -> R<J> {
    let tcp = flag(input.get("tcp"), true);
    let udp = flag(input.get("udp"), false);
    if !tcp && !udp {
        return fail("Forward TCP, UDP or both.");
    }
    Ok(J::obj()
        .with("id", J::Str(existing_id.unwrap_or_else(new_id)))
        .with("kind", J::s("stream"))
        .with("enabled", J::Bool(flag(input.get("enabled"), true)))
        .with("port", J::n(port(input.get("port"), "incoming port")? as f64))
        .with("forwardHost", J::Str(forward_host(input.get("forwardHost"))?))
        .with("forwardPort", J::n(port(input.get("forwardPort"), "forward port")? as f64))
        .with("tcp", J::Bool(tcp))
        .with("udp", J::Bool(udp)))
}

/// Users keep their saved password hash when the password field is left empty.
pub fn normalize_access(input: &J, existing_id: Option<String>) -> R<J> {
    let name = s(input.get("name"));
    if name.is_empty() || name.chars().count() > 60 || name.contains(['\n', '"', '\\']) {
        return fail("Give the access list a name (no quotes).");
    }
    let mut users = Vec::new();
    for u in input.get("users").arr().iter().take(100) {
        let username = s(u.get("username"));
        if !re(r"^[A-Za-z0-9._@-]{1,64}$").is_match(&username) {
            return fail(format!("\"{username}\" is not a valid user name (letters, digits, . _ @ -)."));
        }
        let password = u.get("password").text();
        if password.chars().count() > 200 || password.contains(['\n', '\r']) {
            return fail("A password is too long or has a line break.");
        }
        users.push(J::obj().with("username", J::Str(username)).with("password", J::Str(password)));
    }
    let names: Vec<&str> = users.iter().map(|u| u.get("username").as_str()).collect();
    if names.iter().enumerate().any(|(i, n)| names[..i].contains(n)) {
        return fail("A user name is listed twice.");
    }
    let mut clients = Vec::new();
    for c in input.get("clients").arr().iter().take(200) {
        clients.push(J::obj().with("address", J::Str(client_address(c.get("address"))?)).with("directive", J::s(if s(c.get("directive")) == "deny" { "deny" } else { "allow" })));
    }
    if users.is_empty() && clients.is_empty() {
        return fail("Add a user or an IP rule.");
    }
    Ok(J::obj()
        .with("id", J::Str(existing_id.unwrap_or_else(new_id)))
        .with("kind", J::s("access"))
        .with("name", J::Str(name))
        .with("satisfyAny", J::Bool(flag(input.get("satisfyAny"), false)))
        .with("passAuth", J::Bool(flag(input.get("passAuth"), false)))
        .with("users", J::Arr(users))
        .with("clients", J::Arr(clients)))
}

// ---------- htpasswd ----------

const ITOA64: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Apache's MD5 crypt ($apr1$), which nginx reads itself (whatever the system's crypt() supports).
pub fn apr1(password: &str, salt: Option<&str>) -> String {
    let salt = salt.map(String::from).unwrap_or_else(|| {
        let b = super::b64_bytes(&super::random_bytes(6));
        b.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '/' { c } else { '.' }).take(8).collect()
    });
    let salt: String = salt.chars().take(8).collect();
    let pw = password.as_bytes();
    let s = salt.as_bytes();
    let alt = super::md5(&[pw, s, pw].concat());
    let mut buf: Vec<u8> = [pw, b"$apr1$", s].concat();
    let mut pl = pw.len() as i64;
    while pl > 0 {
        buf.extend_from_slice(&alt[..(pl.min(16)) as usize]);
        pl -= 16;
    }
    let mut i = pw.len();
    while i > 0 {
        if i & 1 == 1 {
            buf.push(0);
        } else {
            buf.push(*pw.first().unwrap_or(&0));
        }
        i >>= 1;
    }
    let mut fin = super::md5(&buf);
    for i in 0..1000 {
        let mut p: Vec<u8> = Vec::new();
        p.extend_from_slice(if i & 1 == 1 { pw } else { &fin });
        if i % 3 != 0 {
            p.extend_from_slice(s);
        }
        if i % 7 != 0 {
            p.extend_from_slice(pw);
        }
        p.extend_from_slice(if i & 1 == 1 { &fin } else { pw });
        fin = super::md5(&p);
    }
    let to64 = |mut v: u32, n: usize| {
        let mut out = String::new();
        for _ in 0..n {
            out.push(ITOA64[(v & 0x3f) as usize] as char);
            v >>= 6;
        }
        out
    };
    let f = |i: usize| fin[i] as u32;
    let enc = to64((f(0) << 16) | (f(6) << 8) | f(12), 4) + &to64((f(1) << 16) | (f(7) << 8) | f(13), 4) + &to64((f(2) << 16) | (f(8) << 8) | f(14), 4) + &to64((f(3) << 16) | (f(9) << 8) | f(15), 4) + &to64((f(4) << 16) | (f(10) << 8) | f(5), 4) + &to64(f(11), 2);
    format!("$apr1${salt}${enc}")
}

pub fn parse_htpasswd(text: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for line in text.split('\n') {
        if let Some(i) = line.find(':').filter(|i| *i > 0) {
            out.insert(line[..i].to_string(), line[i + 1..].trim().to_string());
        }
    }
    out
}

/// The htpasswd file of an access list: new passwords hashed, empty ones keep the old hash.
pub fn htpasswd(list: &J, old_text: &str) -> R<String> {
    let old = parse_htpasswd(old_text);
    let mut out = String::new();
    for u in list.get("users").arr() {
        let name = u.get("username").as_str();
        let pw = u.get("password").as_str();
        let hash = if !pw.is_empty() { Some(apr1(pw, None)) } else { old.get(name).cloned() };
        let Some(hash) = hash else { return fail(format!("Type a password for {name}.")) };
        out.push_str(&format!("{name}:{hash}\n"));
    }
    Ok(out)
}

// ---------- reading back what Neximus wrote ----------

pub fn meta_line(item: &J) -> String {
    let mut clean = item.clone();
    clean.remove("password");
    if item.get("kind").as_str() == "access" {
        let users: Vec<J> = item.get("users").arr().iter().map(|u| J::obj().with("username", u.get("username").clone())).collect();
        clean.set("users", J::Arr(users));
    }
    format!("{META}{}", b64(&clean.stringify()))
}

/// `grep -H '^# neximus-meta: ' files` -> (file, item).
pub fn parse_meta_lines(text: &str) -> Vec<(String, J)> {
    let mut out = Vec::new();
    let needle = format!(":{META}");
    let kind_re = re(r"^[a-z][a-z0-9-]{0,20}$");
    for line in text.split('\n') {
        let Some(i) = line.find(&needle) else { continue };
        let file = &line[..i];
        let Some(json) = super::unb64(line[i + needle.len()..].trim()) else { continue };
        let Some(mut item) = J::parse(&json) else { continue };
        if !matches!(item, J::Obj(_)) || !kind_re.is_match(&item.get("kind").text()) || !matches!(item.get("id"), J::Str(_)) {
            continue;
        }
        let enabled = item.get("kind").as_str() == "access" || !file.ends_with(".off");
        item.set("enabled", J::Bool(enabled));
        out.push((file.to_string(), item));
    }
    out
}

pub fn file_of(item: &J) -> R<String> {
    let kind = item.get("kind").text();
    if !re(r"^[a-z][a-z0-9-]{0,20}$").is_match(&kind) {
        return fail(format!("Unknown kind \"{kind}\"."));
    }
    Ok(format!("{ROOT}/{}/{kind}-{}.conf", dir_of_kind(&kind), item_id(&item.get("id").text())?))
}

/// Which managed item serves each domain: (kind, id, name).
pub fn domain_owners(items: &[J]) -> HashMap<String, (String, String, String)> {
    let mut owners = HashMap::new();
    for item in items {
        let J::Arr(list) = item.get("domains") else { continue };
        let first = list.first().map(|d| d.text()).unwrap_or_default();
        let name = if item.has("name") && !item.get("name").is_null() { item.get("name").text() } else { first };
        for d in list {
            owners.entry(d.text()).or_insert((item.get("kind").text(), item.get("id").text(), name.clone()));
        }
    }
    owners
}

/// Fails when one of `wanted` is served by another managed item than (kind, id).
pub fn check_domains(items: &[J], wanted: &[String], kind: &str, id: &str) -> R<()> {
    let owners = domain_owners(items);
    for d in wanted {
        if let Some((k, i, name)) = owners.get(d) {
            if !(k == kind && i == id) {
                return fail(format!("{d} is already served by {} {name}. One domain can only be configured once.", if k == "site" { "the site".to_string() } else { format!("the {k} host") }));
            }
        }
    }
    Ok(())
}

// ---------- nginx config (native mode) ----------

/// What a config needs from the server: certificate paths, access lists, the nginx version and IPv6.
pub struct Ctx<'a> {
    pub cert: &'a dyn Fn(&str) -> Option<(String, String)>,
    pub access: &'a dyn Fn(&str) -> Option<J>,
    pub http2_on: bool,
    pub ipv6: bool,
    pub brotli: bool,
}

pub fn indent(text: &str, n: usize) -> String {
    text.split('\n').map(|l| if l.is_empty() { l.to_string() } else { format!("{}{l}", " ".repeat(n)) }).collect::<Vec<_>>().join("\n")
}

pub fn listens(item: &J, ctx: &Ctx, ssl: bool) -> Vec<String> {
    let p = if ssl { 443 } else { 80 };
    let http2 = item.get("http2").is_true();
    let extra = if ssl { if ctx.http2_on || !http2 { " ssl" } else { " ssl http2" } } else { "" };
    let mut lines = vec![format!("listen {p}{extra};")];
    if ctx.ipv6 {
        lines.push(format!("listen [::]:{p}{extra};"));
    }
    if ssl && http2 && ctx.http2_on {
        lines.push("http2 on;".into());
    }
    lines
}

pub fn ssl_lines(item: &J, ctx: &Ctx) -> R<Vec<String>> {
    let Some((cert, key)) = (ctx.cert)(item.get("certificate").as_str()) else {
        return fail(format!("The certificate of {} is missing. Pick another one, or none.", item.get("domains").arr().first().map(|d| d.text()).unwrap_or_default()));
    };
    let mut lines = vec![format!("ssl_certificate {cert};"), format!("ssl_certificate_key {key};"), format!("include {ROOT}/snippets/ssl.conf;")];
    if item.get("hsts").is_true() {
        lines.push(format!("add_header Strict-Transport-Security \"max-age=63072000{}\" always;", if item.get("hstsSubdomains").is_true() { "; includeSubDomains" } else { "" }));
    }
    Ok(lines)
}

fn proxy_location(path: &str, scheme: &str, host: &str, port: &J, ws: bool, pass_auth_off: bool, extra: &str) -> String {
    let mut lines = vec![format!("location {path} {{"), format!("    proxy_pass {scheme}://{host}:{};", port.text()), format!("    include {ROOT}/snippets/proxy.conf;")];
    if ws {
        lines.push(format!("    include {ROOT}/snippets/websocket.conf;"));
    }
    if pass_auth_off {
        lines.push("    proxy_set_header Authorization \"\";".into());
    }
    if !extra.is_empty() {
        lines.push(indent(extra, 4));
    }
    lines.push("}".into());
    lines.join("\n")
}

/// `*_by_lua_block { ... }` of a host's Lua (OpenResty), all phases but content.
fn lua_lines(item: &J) -> Vec<String> {
    LUA_PHASES
        .iter()
        .filter(|(k, _)| *k != "content")
        .filter_map(|(k, d)| {
            let code = item.get("lua").get(k).text();
            if code.trim().is_empty() {
                None
            } else {
                Some(format!("{d} {{\n{}\n}}", indent(&code, 4)))
            }
        })
        .collect()
}

fn body(item: &J, ctx: &Ctx) -> R<Vec<String>> {
    let mut lines = lua_lines(item);
    let first = item.get("domains").arr().first().map(|d| d.text()).unwrap_or_default();
    match item.get("kind").as_str() {
        "static" => {
            let sn = item.get("snippet").as_str();
            if !sn.is_empty() {
                lines.push(sn.to_string());
            }
            lines.push(format!("root {};", item.get("root").text()));
            if !item.get("index").text().is_empty() {
                lines.push(format!("index {};", item.get("index").text()));
            }
            lines.extend(["location / {".to_string(), "    try_files $uri $uri/ =404;".into(), "}".into()]);
        }
        "proxy" => {
            let al = item.get("accessList").as_str();
            let list = if al.is_empty() { None } else { (ctx.access)(al) };
            if !al.is_empty() && list.is_none() {
                return fail(format!("The access list of {first} is missing."));
            }
            if let Some(l) = &list {
                lines.push(format!("include {ROOT}/access/access-{}.conf;", l.get("id").text()));
            }
            if item.get("blockExploits").is_true() {
                lines.push(format!("include {ROOT}/snippets/block-exploits.conf;"));
            }
            let sn = item.get("snippet").as_str();
            if !sn.is_empty() {
                lines.push(sn.to_string());
            }
            let ws = item.get("websockets").is_true();
            let pass_off = list.as_ref().is_some_and(|l| !l.get("users").arr().is_empty() && !l.get("passAuth").is_true());
            for l in item.get("locations").arr() {
                lines.push(proxy_location(l.get("path").as_str(), l.get("scheme").as_str(), l.get("forwardHost").as_str(), l.get("forwardPort"), ws, pass_off, l.get("snippet").as_str()));
            }
            lines.push(proxy_location("/", item.get("scheme").as_str(), item.get("forwardHost").as_str(), item.get("forwardPort"), ws, pass_off, ""));
        }
        "redirect" => {
            if item.get("blockExploits").is_true() {
                lines.push(format!("include {ROOT}/snippets/block-exploits.conf;"));
            }
            let sn = item.get("snippet").as_str();
            if !sn.is_empty() {
                lines.push(sn.to_string());
            }
            let to = item.get("redirectTo").as_str();
            let has_scheme = re(r"(?i)^https?://").is_match(to);
            let rs = item.get("redirectScheme").as_str();
            let scheme = if rs == "auto" { "$scheme" } else { rs };
            let target = if has_scheme { to.to_string() } else { format!("{scheme}://{to}") };
            let target = target.strip_suffix('/').unwrap_or(&target).to_string();
            lines.push("location / {".into());
            lines.push(format!("    return {} \"{target}{}\";", item.get("code").text(), if item.get("preservePath").is_true() { "$request_uri" } else { "" }));
            lines.push("}".into());
        }
        _ => {
            let sn = item.get("snippet").as_str();
            if !sn.is_empty() {
                lines.push(sn.to_string());
            }
            let content = item.get("lua").get("content").text();
            if content.trim().is_empty() {
                lines.extend(["location / {".to_string(), "    return 404;".into(), "}".into()]);
            } else {
                lines.extend(["location / {".to_string(), format!("    content_by_lua_block {{\n{}\n    }}", indent(&content, 8)), "}".into()]);
            }
        }
    }
    Ok(lines)
}

pub fn server_block(lines: &[String]) -> String {
    format!("server {{\n{}\n}}\n", indent(&lines.join("\n"), 4))
}

pub fn host_config(item: &J, ctx: &Ctx) -> R<String> {
    let id = item.get("id").text();
    let name = format!("server_name {};", item.get("domains").strs().join(" "));
    let logs = vec![format!("access_log /var/log/nginx/neximus-{id}.access.log;"), format!("error_log /var/log/nginx/neximus-{id}.error.log warn;")];
    let acme = format!("include {ROOT}/snippets/acme.conf;");
    let ssl = !item.get("certificate").as_str().is_empty();
    let mut blocks = Vec::new();
    let mut first = listens(item, ctx, false);
    first.push(name.clone());
    first.extend(logs.clone());
    first.push(acme.clone());
    if ssl && item.get("forceSsl").is_true() {
        first.extend(["location / {".to_string(), "    return 301 https://$host$request_uri;".into(), "}".into()]);
    } else {
        first.extend(body(item, ctx)?);
    }
    blocks.push(server_block(&first));
    if ssl {
        let mut second = listens(item, ctx, true);
        second.push(name);
        second.extend(logs);
        second.extend(ssl_lines(item, ctx)?);
        second.push(acme);
        second.extend(body(item, ctx)?);
        blocks.push(server_block(&second));
    }
    Ok(format!("{MARK}\n{}\n{}", meta_line(item), blocks.join("\n")))
}

pub fn stream_config(item: &J, ipv6: bool) -> String {
    let mut lines = Vec::new();
    let p = item.get("port").text();
    for (on, proto) in [(item.get("tcp").is_true(), ""), (item.get("udp").is_true(), " udp")] {
        if on {
            lines.push(format!("listen {p}{proto};"));
            if ipv6 {
                lines.push(format!("listen [::]:{p}{proto};"));
            }
        }
    }
    lines.push(format!("proxy_pass {}:{};", item.get("forwardHost").text(), item.get("forwardPort").text()));
    format!("{MARK}\n{}\n{}", meta_line(item), server_block(&lines))
}

pub fn access_config(list: &J) -> String {
    let id = list.get("id").text();
    let mut lines = vec![format!("satisfy {};", if list.get("satisfyAny").is_true() { "any" } else { "all" })];
    if !list.get("users").arr().is_empty() {
        lines.push("auth_basic \"Restricted\";".into());
        lines.push(format!("auth_basic_user_file {ROOT}/access/access-{id}.htpasswd;"));
    }
    let clients = list.get("clients").arr();
    for c in clients {
        lines.push(format!("{} {};", c.get("directive").text(), c.get("address").text()));
    }
    // only listed addresses get in, as in Nginx Proxy Manager
    if clients.iter().any(|c| c.get("directive").as_str() == "allow") && !clients.iter().any(|c| c.get("address").as_str() == "all") {
        lines.push("deny all;".into());
    }
    format!("{MARK}\n{}\n{}\n", meta_line(list), lines.join("\n"))
}

/// Files Neximus keeps the same on every change (the snippets the hosts include).
pub fn base_files() -> Vec<(String, String)> {
    vec![
        (format!("{ROOT}/http/00-neximus.conf"), format!("{MARK}\n# for the websocket snippet\nmap $http_upgrade $neximus_connection_upgrade {{\n    default upgrade;\n    '' close;\n}}\n")),
        (format!("{ROOT}/snippets/acme.conf"), format!("{MARK}\n# Let's Encrypt HTTP-01 challenges (certbot --webroot -w {ACME_ROOT})\nlocation ^~ /.well-known/acme-challenge/ {{\n    root {ACME_ROOT};\n    default_type \"text/plain\";\n    auth_basic off;\n    allow all;\n}}\n")),
        (format!("{ROOT}/snippets/proxy.conf"), format!("{MARK}\nproxy_http_version 1.1;\nproxy_set_header Host $host;\nproxy_set_header X-Real-IP $remote_addr;\nproxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;\nproxy_set_header X-Forwarded-Proto $scheme;\nproxy_set_header X-Forwarded-Host $host;\n")),
        (format!("{ROOT}/snippets/websocket.conf"), format!("{MARK}\nproxy_set_header Upgrade $http_upgrade;\nproxy_set_header Connection $neximus_connection_upgrade;\nproxy_read_timeout 3600s;\n")),
        (format!("{ROOT}/snippets/ssl.conf"), format!("{MARK}\nssl_protocols TLSv1.2 TLSv1.3;\nssl_prefer_server_ciphers off;\nssl_session_cache shared:neximus_ssl:10m;\nssl_session_timeout 1d;\n")),
        (
            format!("{ROOT}/snippets/block-exploits.conf"),
            format!("{MARK}\n# a few common attack patterns, like Nginx Proxy Manager's \"Block common exploits\"\nif ($query_string ~* \"(<|%3C).*script.*(>|%3E)\") {{ return 403; }}\nif ($query_string ~* \"(\\\\.\\\\./|\\\\.\\\\.\\\\\\\\)\") {{ return 403; }}\nif ($query_string ~* \"(union.*select|select.*from|insert.*into|drop.*table)\") {{ return 403; }}\nif ($request_uri ~* \"\\\\.(git|svn|hg|env|htaccess|htpasswd)(/|$)\") {{ return 403; }}\nif ($http_user_agent ~* \"(sqlmap|nikto|masscan|nmap)\") {{ return 403; }}\n"),
        ),
    ]
}

pub fn include_file_text() -> String {
    format!("{MARK}\ninclude {ROOT}/http/*.conf;\n")
}

pub fn stream_block() -> String {
    format!("\n{STREAM_BEGIN}\nstream {{\n    include {ROOT}/stream/*.conf;\n}}\n{STREAM_END}\n")
}

/// nginx 1.25.1 replaced "listen ... http2" with the http2 directive.
pub fn http2_on(version: &str) -> bool {
    let Some(m) = re(r"(\d+)\.(\d+)\.(\d+)").captures(version) else { return false };
    let n = |i: usize| m[i].parse::<u32>().unwrap_or(0);
    let (a, b, c) = (n(1), n(2), n(3));
    a > 1 || (a == 1 && (b > 25 || (b == 25 && c >= 1)))
}

// ---------- certbot / openssl output ----------

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Cert {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub domains: Vec<String>,
    pub expires: Option<i64>,
    pub managed: bool,
    pub dns: bool,
}

/// `certbot certificates`: (name, domains, expires).
pub fn parse_certbot(text: &str) -> Vec<(String, Vec<String>, Option<i64>)> {
    let mut out: Vec<(String, Vec<String>, Option<i64>)> = Vec::new();
    let expiry = re(r"^Expiry Date:\s*(\S+) (\S+?)(?:\+|\s|$)");
    for raw in text.split('\n') {
        let line = raw.trim();
        if let Some(name) = line.strip_prefix("Certificate Name:") {
            out.push((name.trim().to_string(), vec![], None));
        } else if let Some(cur) = out.last_mut() {
            if let Some(d) = line.strip_prefix("Domains:") {
                cur.1 = d.split_whitespace().map(String::from).collect();
            } else if let Some(m) = expiry.captures(line) {
                cur.2 = super::parse_utc(&m[1], &m[2]);
            }
        }
    }
    out
}

/// Lines "@@CERT <name>" followed by `openssl x509 -noout -enddate -ext subjectAltName` output.
pub fn parse_custom_certs(text: &str) -> Vec<(String, Vec<String>, Option<i64>)> {
    let mut out: Vec<(String, Vec<String>, Option<i64>)> = Vec::new();
    let dns = re(r"DNS:([^,\s]+)");
    for line in text.split('\n') {
        let l = line.trim();
        if let Some(name) = l.strip_prefix("@@CERT ").filter(|n| !n.contains(char::is_whitespace) && !n.is_empty()) {
            out.push((name.to_string(), vec![], None));
        } else if let Some(cur) = out.last_mut() {
            if let Some(d) = l.strip_prefix("notAfter=") {
                cur.2 = super::parse_openssl_date(d);
            } else if line.contains("DNS:") {
                cur.1 = dns.captures_iter(line).map(|c| c[1].to_string()).collect();
            }
        }
    }
    out
}

/// A pasted certificate and key, checked here before anything goes to the server (with this machine's openssl:
/// the key belongs to the certificate, the names and the expiry). Returns (cert, key, domains, expires).
pub fn check_custom_cert(cert_pem: &str, key_pem: &str) -> R<(String, String, Vec<String>, Option<i64>)> {
    let cert = cert_pem.trim().to_string();
    let key = key_pem.trim().to_string();
    if !re(r"-----BEGIN CERTIFICATE-----[\s\S]+-----END CERTIFICATE-----").is_match(&cert) {
        return fail("Paste the certificate (PEM, starting with -----BEGIN CERTIFICATE-----).");
    }
    if !re(r"-----BEGIN ([A-Z]+ )?PRIVATE KEY-----[\s\S]+-----END ([A-Z]+ )?PRIVATE KEY-----").is_match(&key) {
        return fail("Paste the private key (PEM, starting with -----BEGIN PRIVATE KEY-----).");
    }
    let mut domains = Vec::new();
    let mut expires = None;
    if crate::agents::which("openssl").is_some() {
        let t = Duration::from_secs(20);
        let info = host::run_local("openssl", &["x509", "-noout", "-enddate", "-ext", "subjectAltName", "-pubkey"], Some(cert.as_bytes()), t)?;
        if info.code != 0 {
            return fail(format!("The certificate could not be read: {}", last_lines(&info.stderr, 2)));
        }
        let pubkey = host::run_local("openssl", &["pkey", "-pubout", "-passin", "pass:"], Some(key.as_bytes()), t)?;
        if pubkey.code != 0 {
            return fail(format!("The private key could not be read (a key with a passphrase does not work with nginx): {}", last_lines(&pubkey.stderr, 2)));
        }
        let cert_pub = info.stdout.split("-----BEGIN PUBLIC KEY-----").nth(1).unwrap_or("").to_string();
        let key_pub = pubkey.stdout.split("-----BEGIN PUBLIC KEY-----").nth(1).unwrap_or("").to_string();
        if cert_pub.trim().is_empty() || cert_pub.trim() != key_pub.trim() {
            return fail("The private key does not belong to this certificate.");
        }
        for line in info.stdout.lines() {
            if let Some(d) = line.trim().strip_prefix("notAfter=") {
                expires = super::parse_openssl_date(d);
            }
            if line.contains("DNS:") {
                domains = re(r"DNS:([^,\s]+)").captures_iter(line).map(|c| c[1].to_string()).collect();
            }
        }
    }
    Ok((format!("{cert}\n"), format!("{key}\n"), domains, expires))
}

// ---------- install commands ----------

pub fn install_label(what: &str) -> &'static str {
    match what {
        "nginx" => "nginx",
        "certbot" => "certbot",
        "cloudflare" => "certbot Cloudflare DNS plugin",
        "stream" => "nginx stream module",
        "docker" => "Docker",
        "renew" => "automatic certificate renewal (cron)",
        "openresty" => "OpenResty",
        _ => "",
    }
}

/// OpenResty from its official repository (openresty.org/en/linux-packages.html), started when nothing else holds
/// its port.
const OPENRESTY_APT: &str = "set -e; . /etc/os-release; DEBIAN_FRONTEND=noninteractive apt-get update; DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends curl gnupg ca-certificates; d=debian; c=openresty; [ \"$ID\" = ubuntu ] && { d=ubuntu; c=main; }; a=''; [ \"$(dpkg --print-architecture)\" = arm64 ] && a=arm64/; curl -fsSL https://openresty.org/package/pubkey.gpg | gpg --dearmor --yes -o /usr/share/keyrings/openresty.gpg; echo \"deb [signed-by=/usr/share/keyrings/openresty.gpg] http://openresty.org/package/$a$d $VERSION_CODENAME $c\" > /etc/apt/sources.list.d/openresty.list; apt-get update; DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends openresty; (systemctl enable --now openresty 2>&1 || /usr/local/openresty/bin/openresty 2>&1 || echo 'OpenResty is installed but did not start (is port 80 taken by another web server?)')";
const OPENRESTY_RPM: &str = "set -e; . /etc/os-release; case \"$ID\" in fedora) d=fedora;; rhel) d=rhel;; rocky) d=rocky;; almalinux) d=almalinux;; amzn) d=amazon;; ol) d=oracle;; *) d=centos;; esac; command -v dnf >/dev/null 2>&1 && p=dnf || p=yum; $p install -y curl; curl -fsSL https://openresty.org/package/$d/openresty.repo -o /etc/yum.repos.d/openresty.repo; $p install -y openresty; (systemctl enable --now openresty 2>&1 || /usr/local/openresty/bin/openresty 2>&1 || echo 'OpenResty is installed but did not start (is port 80 taken by another web server?)')";

/// Install commands per package manager, shown to the user before they run.
pub fn install_plan(what: &str, pkg: &str) -> Option<&'static str> {
    let docker = "curl -fsSL https://get.docker.com | sh && systemctl enable --now docker";
    let cmd = match (what, pkg) {
        ("nginx", "apt-get") => "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y nginx",
        ("nginx", "dnf") => "dnf install -y nginx && systemctl enable --now nginx",
        ("nginx", "yum") => "yum install -y epel-release; yum install -y nginx && systemctl enable --now nginx",
        ("nginx", "apk") => "apk add nginx && rc-update add nginx default && rc-service nginx start",
        ("nginx", "pacman") => "pacman -Sy --noconfirm nginx && systemctl enable --now nginx",
        ("nginx", "zypper") => "zypper --non-interactive install nginx && systemctl enable --now nginx",
        ("certbot", "apt-get") => "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y certbot",
        ("certbot", "dnf") => "dnf install -y epel-release 2>/dev/null; dnf install -y certbot",
        ("certbot", "yum") => "yum install -y epel-release; yum install -y certbot",
        ("certbot", "apk") => "apk add certbot",
        ("certbot", "pacman") => "pacman -Sy --noconfirm certbot",
        ("certbot", "zypper") => "zypper --non-interactive install python3-certbot",
        ("cloudflare", "apt-get") => "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y python3-certbot-dns-cloudflare",
        ("cloudflare", "dnf") => "dnf install -y epel-release 2>/dev/null; dnf install -y python3-certbot-dns-cloudflare",
        ("cloudflare", "yum") => "yum install -y epel-release; yum install -y python3-certbot-dns-cloudflare",
        ("cloudflare", "apk") => "apk add certbot-dns-cloudflare",
        ("cloudflare", "pacman") => "pacman -Sy --noconfirm certbot-dns-cloudflare",
        ("cloudflare", "zypper") => "zypper --non-interactive install python3-certbot-dns-cloudflare",
        ("stream", "apt-get") => "apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y libnginx-mod-stream",
        ("stream", "dnf") => "dnf install -y nginx-mod-stream",
        ("stream", "yum") => "yum install -y nginx-mod-stream",
        ("stream", "apk") => "apk add nginx-mod-stream",
        ("docker", "apt-get" | "dnf" | "yum") => docker,
        ("docker", "zypper") => "zypper --non-interactive install docker && systemctl enable --now docker",
        ("docker", "apk") => "apk add docker && rc-update add docker default && service docker start",
        ("docker", "pacman") => "pacman -Sy --noconfirm docker && systemctl enable --now docker",
        ("openresty", "apt-get") => OPENRESTY_APT,
        ("openresty", "dnf" | "yum") => OPENRESTY_RPM,
        ("renew", _) => "mkdir -p /etc/cron.d && printf '%s\\n' '# added by Neximus: renew Let'\"'\"'s Encrypt certificates twice a day' '17 3,15 * * * root certbot renew -q' > /etc/cron.d/neximus-certbot && chmod 644 /etc/cron.d/neximus-certbot",
        _ => return None,
    };
    Some(cmd)
}

pub fn install_command(what: &str, pkg: &str) -> R<String> {
    if install_label(what).is_empty() {
        return fail(format!("Unknown install \"{what}\"."));
    }
    install_plan(what, pkg).map(String::from).ok_or_else(|| super::err(format!("Neximus does not know how to install {} with {}. Install it by hand.", install_label(what), if pkg.is_empty() { "this package manager" } else { pkg })))
}

// ---------- the engine ----------

const OVERVIEW_HEAD: &str = r#"
for p in apt-get dnf yum apk pacman zypper; do command -v $p >/dev/null 2>&1 && { echo "pkg=$p"; break; }; done
"#;

/// The nginx on the server itself (the Sites menu, and the Proxy menu on nginx@host).
const OVERVIEW_NGINX: &str = r#"nx_conf=/etc/nginx/nginx.conf
if command -v nginx >/dev/null 2>&1; then
  echo "nginx=$(nginx -v 2>&1 | head -n1)"
  nx_V=$(nginx -V 2>&1)
  nx_c=$(printf '%s' "$nx_V" | tr ' ' '\n' | sed -n 's/^--conf-path=//p' | head -n1)
  [ -n "$nx_c" ] && nx_conf=$nx_c
  printf '%s' "$nx_V" | tr ' ' '\n' | grep -qx -- '--with-stream' && echo stream=builtin
  printf '%s' "$nx_V" | tr ' ' '\n' | grep -qx -- '--with-stream=dynamic' && echo stream=dynamic
  for f in /usr/lib/nginx/modules/ngx_stream_module.so /usr/lib64/nginx/modules/ngx_stream_module.so /usr/share/nginx/modules/ngx_stream_module.so /etc/nginx/modules/ngx_stream_module.so; do [ -f "$f" ] && { echo streammod=1; break; }; done
  if pidof nginx >/dev/null 2>&1 || pgrep -x nginx >/dev/null 2>&1; then echo running=1; fi
fi
echo "conf=$nx_conf"
if [ -f "$nx_conf" ]; then
  echo "incpat=$(grep -Eo '^[[:space:]]*include[[:space:]]+[^;]*(conf\.d|http\.d|sites-enabled)/\*[^;]*' "$nx_conf" | head -n1 | sed 's/^[[:space:]]*include[[:space:]]*//')"
  grep -q 'neximus-stream-begin' "$nx_conf" && echo streams=1
  grep -Eq '^[[:space:]]*stream[[:space:]]*\{' "$nx_conf" && echo streamblock=1
fi
nx_d=$(dirname "$nx_conf")
for f in "$nx_d/conf.d/neximus.conf" "$nx_d/http.d/neximus.conf" "$nx_d/sites-enabled/neximus.conf"; do grep -qs 'neximus-managed' "$f" && echo "incfile=$f"; done
grep -qs 'neximus-include' "$nx_conf" && { echo "incfile=$nx_conf"; echo inline=1; }
"#;

/// What the server has around nginx: IPv6, certbot, Docker, who listens on 80/443.
const OVERVIEW_TAIL: &str = r#"[ -f /proc/net/if_inet6 ] && echo ipv6=1
if command -v certbot >/dev/null 2>&1; then
  echo "certbot=$(certbot --version 2>&1 | tail -n1)"
  (timeout 40 certbot plugins 2>/dev/null || certbot plugins 2>/dev/null) | grep -q dns-cloudflare && echo cloudflare=1
fi
for t in certbot.timer snap.certbot.renew.timer certbot-renew.timer; do systemctl is-enabled "$t" >/dev/null 2>&1 && { echo "renew=$t"; break; }; done
[ -f /etc/cron.d/certbot ] && echo renew=cron
[ -f /etc/cron.d/neximus-certbot ] && echo renew=neximus
[ -f /etc/periodic/daily/certbot ] && echo renew=periodic
if command -v docker >/dev/null 2>&1; then
  echo docker=1
  echo "npm=$(docker inspect -f '{{.State.Status}}' neximus-npm 2>/dev/null)"
  echo "npmports=$(docker inspect -f '{{range $p, $b := .HostConfig.PortBindings}}{{$p}} {{end}}' neximus-npm 2>/dev/null)"
fi
(ss -ltnpH 2>/dev/null || netstat -ltnp 2>/dev/null) | grep -E '[:.](80|443)[[:space:]]' | head -n 4 | sed 's/^/port=/'
true
"#;

/// nginx / certbot / docker on the server, the package manager and the setup state.
#[derive(Debug, Clone, Default)]
pub struct Overview {
    pub pkg: String,
    pub installed: bool,
    pub version: String,
    pub running: bool,
    pub conf: String,
    pub include_dir: String,
    pub include_file: String,
    /// the include line sits in the http block of the main config (no conf.d to put a file in)
    pub include_inline: bool,
    pub ready: bool,
    pub http2_on: bool,
    pub ipv6: bool,
    /// "builtin", "dynamic" or "" (none)
    pub stream_module: String,
    pub streams_enabled: bool,
    pub other_stream_block: bool,
    pub certbot: bool,
    pub certbot_version: String,
    pub cloudflare: bool,
    pub renew: String,
    pub docker: bool,
    pub npm: String,
    pub npm_ports: Vec<String>,
    pub ports: Vec<String>,
}

impl Overview {
    pub fn install(&self, what: &str) -> String {
        install_plan(what, &self.pkg).unwrap_or("").to_string()
    }
}

fn posix_normalize(p: &str) -> String {
    let abs = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if parts.last().is_some_and(|l| *l != "..") {
                    parts.pop();
                } else if !abs {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    let j = parts.join("/");
    if abs {
        format!("/{j}")
    } else if j.is_empty() {
        ".".into()
    } else {
        j
    }
}

pub fn dirname(p: &str) -> String {
    match p.rfind('/') {
        Some(0) => "/".into(),
        Some(i) => p[..i].to_string(),
        None => ".".into(),
    }
}

pub fn parse_overview(text: &str) -> Overview {
    let k = super::kv(text);
    let g = |key: &str| k.get(key).cloned().unwrap_or_default();
    let conf = if g("conf").is_empty() { "/etc/nginx/nginx.conf".to_string() } else { g("conf") };
    let mut include_dir = String::new();
    let pattern = g("incpat").trim().to_string();
    if !pattern.is_empty() {
        let full = if pattern.starts_with('/') { pattern.clone() } else { format!("{}/{pattern}", dirname(&conf)) };
        let dir = dirname(&posix_normalize(&full));
        if re(r"^/[A-Za-z0-9._/-]+$").is_match(&dir) {
            include_dir = dir;
        }
    }
    let version = re(r"(?:nginx|openresty)/(\S+)").captures(&g("nginx")).map(|c| c[1].to_string()).unwrap_or_default();
    Overview {
        pkg: g("pkg"),
        installed: !g("nginx").is_empty(),
        version: version.clone(),
        running: g("running") == "1",
        conf,
        include_dir,
        include_file: g("incfile").split('\n').next().unwrap_or("").to_string(),
        include_inline: g("inline") == "1",
        ready: !g("incfile").is_empty(),
        http2_on: http2_on(&version),
        ipv6: g("ipv6") == "1",
        stream_module: if g("stream") == "builtin" || g("streammod") == "1" { "builtin".into() } else if g("stream") == "dynamic" { "dynamic".into() } else { String::new() },
        streams_enabled: g("streams") == "1",
        other_stream_block: g("streamblock") == "1" && g("streams") != "1",
        certbot: !g("certbot").is_empty(),
        certbot_version: g("certbot"),
        cloudflare: g("cloudflare") == "1",
        renew: g("renew").split('\n').next().unwrap_or("").to_string(),
        docker: g("docker") == "1",
        npm: g("npm"),
        npm_ports: g("npmports").split_whitespace().map(String::from).collect(),
        ports: g("port").split('\n').filter(|l| !l.is_empty()).map(String::from).collect(),
    }
}

// ---------- which nginx: the server's own, OpenResty, or one in a container ----------

/// The nginx a transaction works on. Neximus's files live in `<conf dir>/neximus` (for the server's nginx exactly
/// /etc/nginx/neximus, as always). Config text is written with ROOT and the default log folder and moved to this
/// engine's paths when it is written; files are written on the server (through the container's mounts), and
/// `-t` / reload run where the engine runs.
#[derive(Debug, Clone)]
pub struct Eng {
    pub t: Target,
    /// Neximus's folder as the engine sees it
    pub root: String,
    /// the same folder on the server
    pub host_root: String,
    /// the main config as the engine sees it ("" for the server's nginx: the overview finds it)
    pub conf: String,
    /// the program ("nginx", "openresty", or its path on the server)
    pub bin: String,
    /// the log folder as the engine sees it
    pub logs: String,
    pub pid: String,
    /// its systemd unit on the server
    pub unit: String,
}

impl Eng {
    /// The server's own nginx (/etc/nginx): what the Sites menu and the Proxy menu always used.
    pub fn host() -> Eng {
        Eng { t: Target::default(), root: ROOT.into(), host_root: ROOT.into(), conf: String::new(), bin: "nginx".into(), logs: "/var/log/nginx".into(), pid: String::new(), unit: "nginx".into() }
    }

    pub fn of(t: &Target) -> R<Eng> {
        let openresty = match t.engine {
            Engine::Nginx => false,
            Engine::OpenResty => true,
            _ => return fail(format!("{} is not an nginx.", t.engine.label())),
        };
        let conf = if !t.conf.is_empty() {
            t.conf.clone()
        } else if openresty {
            "/usr/local/openresty/nginx/conf/nginx.conf".into()
        } else {
            "/etc/nginx/nginx.conf".into()
        };
        let root = format!("{}/neximus", dirname(&conf));
        let Some(host_root) = t.host_path(&root) else {
            return fail(format!("{} of {} is not mounted from the server, so Neximus cannot write its files there.", dirname(&conf), t.id()));
        };
        let x = |k: &str| t.extra.get(k).text();
        let logs = if !x("logs").is_empty() && x("logs") != "." {
            x("logs")
        } else if openresty {
            "/usr/local/openresty/nginx/logs".into()
        } else {
            "/var/log/nginx".into()
        };
        let bin = if !t.bin.is_empty() {
            t.bin.clone()
        } else if openresty {
            "openresty".into()
        } else {
            "nginx".into()
        };
        let unit = if !x("unit").is_empty() { x("unit") } else if openresty { "openresty".into() } else { "nginx".into() };
        let mut e = Eng { t: t.clone(), root, host_root, conf, bin, logs, pid: x("pid"), unit };
        if e.is_default() {
            // the same behaviour as ever (the Sites menu shares it)
            e.conf = String::new();
            e.bin = "nginx".into();
        }
        Ok(e)
    }

    /// The server's own nginx in /etc/nginx: the scripts Neximus always ran.
    pub fn is_default(&self) -> bool {
        !self.t.in_container() && self.t.engine == Engine::Nginx && self.root == ROOT && self.logs == "/var/log/nginx"
    }

    pub fn label(&self) -> &'static str {
        if self.t.engine == Engine::OpenResty {
            "OpenResty"
        } else {
            "nginx"
        }
    }

    fn cache_key(&self, id: &str) -> String {
        if self.is_default() {
            id.to_string()
        } else {
            format!("{id}|{}", self.t.id())
        }
    }

    /// The server path of a path in config text (ROOT, this engine's root, or anything the engine sees).
    pub fn to_host(&self, p: &str) -> R<String> {
        for r in [ROOT, self.root.as_str()] {
            if p == r {
                return Ok(self.host_root.clone());
            }
            if let Some(rest) = p.strip_prefix(&format!("{r}/")) {
                return Ok(format!("{}/{rest}", self.host_root));
            }
        }
        self.t.host_path(p).ok_or_else(|| super::err(format!("{p} is not mounted from the server, so Neximus cannot change it.")))
    }

    /// The engine's path of a server path.
    pub fn to_engine(&self, host: &str) -> String {
        if let Some(rest) = host.strip_prefix(&format!("{}/", self.host_root)) {
            return format!("{}/{rest}", self.root);
        }
        self.t.engine_path(host).unwrap_or_else(|| host.to_string())
    }

    /// Config text written for /etc/nginx/neximus and /var/log/nginx, moved to this engine's folders.
    pub fn rebase(&self, text: &str) -> String {
        let mut t = text.to_string();
        if self.root != ROOT {
            t = t.replace(ROOT, &self.root);
        }
        if self.logs != "/var/log/nginx" {
            t = t.replace("/var/log/nginx/", &format!("{}/", self.logs));
        }
        t
    }

    /// A server path Neximus may write: under the engine's config folder (and /etc/letsencrypt on the server).
    fn safe(&self, p: &str) -> R<String> {
        if self.is_default() {
            return safe_path(p);
        }
        let conf_dir = self.t.host_path(&dirname(if self.conf.is_empty() { "/etc/nginx/nginx.conf" } else { &self.conf })).unwrap_or_default();
        let ok = posix_normalize(p) == p && !p.contains("..") && re(r"^/[A-Za-z0-9._/@+-]+$").is_match(p) && ((!conf_dir.is_empty() && p.starts_with(&format!("{conf_dir}/"))) || (!self.t.in_container() && p.starts_with("/etc/letsencrypt/")));
        if !ok {
            return fail(format!("Refusing to touch {p}."));
        }
        Ok(p.to_string())
    }

    /// A shell command that runs `cmd` where the engine runs.
    pub fn wrap(&self, cmd: &str) -> String {
        self.t.wrap(cmd)
    }

    fn sh_test(&self) -> String {
        self.wrap(&format!("{} -t", self.bin))
    }

    /// `nx_running`: is this engine running (its own processes, not another nginx's)?
    fn sh_running(&self) -> String {
        if self.is_default() {
            return "nx_running() { pidof nginx >/dev/null 2>&1 || pgrep -x nginx >/dev/null 2>&1; }".into();
        }
        if self.t.in_container() {
            let pid = if self.pid.is_empty() { "/var/run/nginx.pid".to_string() } else { self.pid.clone() };
            return format!("nx_running() {{ {} >/dev/null 2>&1; }}", self.wrap(&format!("[ -s {pid} ] && kill -0 \"$(cat {pid})\"")));
        }
        format!(
            "nx_running() {{ nx_b=$(readlink -f \"$(command -v {} 2>/dev/null)\" 2>/dev/null); [ -n \"$nx_b\" ] || return 1; nx_ns=$(readlink /proc/$$/ns/mnt); for nx_p in /proc/[0-9]*; do [ \"$(readlink $nx_p/exe 2>/dev/null)\" = \"$nx_b\" ] && [ \"$(readlink $nx_p/ns/mnt 2>/dev/null)\" = \"$nx_ns\" ] && return 0; done; return 1; }}",
            shq(&self.bin)
        )
    }

    /// The reload command line (a systemd unit when it runs the engine, else `-s reload`).
    fn sh_reload(&self) -> String {
        if self.t.in_container() {
            return self.wrap(&format!("{} -s reload", self.bin));
        }
        format!("if command -v systemctl >/dev/null 2>&1 && systemctl is-active --quiet {u} 2>/dev/null; then systemctl reload {u}; else {b} -s reload; fi", u = shq(&self.unit), b = self.bin)
    }
}

fn overviews() -> &'static Mutex<HashMap<String, (Instant, Overview)>> {
    static O: OnceLock<Mutex<HashMap<String, (Instant, Overview)>>> = OnceLock::new();
    O.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Forgets the overviews of a server (all its engines).
pub fn forget(id: &str) {
    let pre = format!("{id}|");
    overviews().lock().retain(|k, _| k != id && !k.starts_with(&pre));
}

pub fn root(id: &str, script: &str, opts: Opts) -> R<Out> {
    let mut o = opts;
    o.root = true;
    if o.timeout.is_none() {
        o.timeout = Some(Duration::from_secs(60));
    }
    host::sh(id, &format!("{PATH}\n{script}"), o)
}

fn root_ok(id: &str, script: &str, opts: Opts) -> R<Out> {
    let res = root(id, script, opts)?;
    if res.code != 0 {
        let t = last_lines(if res.stderr.trim().is_empty() { &res.stdout } else { &res.stderr }, 8);
        return fail(if t.is_empty() { format!("Failed (exit code {}).", res.code) } else { t });
    }
    Ok(res)
}

/// The overview script of an engine other than the server's own nginx: the engine's facts come from where it runs,
/// its config files are read on the server.
fn engine_overview_script(e: &Eng) -> R<String> {
    let conf = e.conf.clone();
    let host_conf = e.to_host(&conf)?;
    let dir = dirname(&conf);
    let mut s = vec![
        format!("nx_V=$({} 2>&1)", e.wrap(&format!("{} -V", e.bin))),
        "printf '%s\\n' \"$nx_V\" | grep -q 'version:' && echo \"nginx=$(printf '%s\\n' \"$nx_V\" | grep 'version:' | head -n1)\"".into(),
        "printf '%s' \"$nx_V\" | tr ' ' '\\n' | grep -qx -- '--with-stream' && echo stream=builtin".into(),
        "printf '%s' \"$nx_V\" | tr ' ' '\\n' | grep -qx -- '--with-stream=dynamic' && echo stream=dynamic".into(),
        e.sh_running(),
        "nx_running && echo running=1".into(),
        format!("echo conf={}", shq(&conf)),
        format!("nx_conf={}", shq(&host_conf)),
        "if [ -f \"$nx_conf\" ]; then".into(),
        "  echo \"incpat=$(grep -Eo '^[[:space:]]*include[[:space:]]+[^;]*(conf\\.d|http\\.d|sites-enabled)/\\*[^;]*' \"$nx_conf\" | head -n1 | sed 's/^[[:space:]]*include[[:space:]]*//')\"".into(),
        "  grep -q 'neximus-stream-begin' \"$nx_conf\" && echo streams=1".into(),
        "  grep -Eq '^[[:space:]]*stream[[:space:]]*\\{' \"$nx_conf\" && echo streamblock=1".into(),
        format!("  grep -q 'neximus-include' \"$nx_conf\" && {{ echo incfile={}; echo inline=1; }}", shq(&conf)),
        "fi".into(),
    ];
    for sub in ["conf.d", "http.d", "sites-enabled"] {
        let engine_path = format!("{dir}/{sub}/neximus.conf");
        if let Some(h) = e.t.host_path(&engine_path) {
            s.push(format!("grep -qs 'neximus-managed' {} && echo incfile={}", shq(&h), shq(&engine_path)));
        }
    }
    Ok(s.join("\n"))
}

pub fn overview(id: &str, fresh: bool) -> R<Overview> {
    overview_on(id, &Eng::host(), fresh)
}

/// nginx / OpenResty and the server around it (kept 30 seconds).
pub fn overview_on(id: &str, e: &Eng, fresh: bool) -> R<Overview> {
    let key = e.cache_key(id);
    if !fresh {
        if let Some((at, data)) = overviews().lock().get(&key) {
            if at.elapsed() < Duration::from_secs(30) {
                return Ok(data.clone());
            }
        }
    }
    let middle = if e.is_default() { OVERVIEW_NGINX.to_string() } else { engine_overview_script(e)? };
    let res = root(id, &format!("{OVERVIEW_HEAD}{middle}\n{OVERVIEW_TAIL}"), Opts::default().secs(90))?;
    let data = parse_overview(&res.stdout);
    overviews().lock().insert(key, (Instant::now(), data.clone()));
    Ok(data)
}

pub fn ready(id: &str) -> R<Overview> {
    ready_on(id, &Eng::host())
}

pub fn ready_on(id: &str, e: &Eng) -> R<Overview> {
    let o = overview_on(id, e, false)?;
    if !o.installed {
        return fail(format!("{} is not installed on this server. Install it in the Setup tab.", e.label()));
    }
    if !o.ready {
        return fail(format!("Neximus is not set up in {} on this server yet. Click \"Set up\" in the Setup tab.", e.label()));
    }
    Ok(o)
}

fn safe_path(p: &str) -> R<String> {
    if posix_normalize(p) != p || !re(r"^/etc/(nginx|letsencrypt)/[A-Za-z0-9._/-]+$").is_match(p) || p.contains("..") {
        return fail(format!("Refusing to touch {p}."));
    }
    Ok(p.to_string())
}

/// A file a transaction writes: its text, or a secret (read from stdin) with a mode.
#[derive(Clone)]
pub struct Write {
    pub path: String,
    pub text: String,
    pub secret: Option<String>,
    pub mode: String,
}

impl Write {
    pub fn text(path: impl Into<String>, text: impl Into<String>) -> Write {
        Write { path: path.into(), text: text.into(), secret: None, mode: "644".into() }
    }
}

#[derive(Default)]
pub struct Change {
    pub write: Vec<Write>,
    pub remove: Vec<String>,
    pub secret: Vec<(String, String)>,
    pub main_stream: bool,
    pub include: Option<String>,
}

/// What a transaction did.
#[derive(Debug, Clone)]
pub struct Applied {
    pub running: bool,
    pub message: String,
}

/// The raw transaction: back up, write, `nginx -t`, reload; or put everything back.
pub fn apply(id: &str, ch: Change) -> R<Applied> {
    apply_on(id, &Eng::host(), ch)
}

/// The transaction on an engine. Neximus's folder is copied whole; any other file it writes (the include file, the
/// main config) is copied first and written in place, so a symlink or the file's owner stays.
pub fn apply_on(id: &str, e: &Eng, ch: Change) -> R<Applied> {
    let o = overview_on(id, e, false)?;
    let mut touched: Vec<String> = Vec::new();
    let mut lines: Vec<String> = vec![
        PATH.into(),
        "set -u".into(),
        format!("R={}", shq(&e.host_root)),
        "nx_B=$(mktemp -d /tmp/neximus-nginx.XXXXXX) || { echo \"NXFAIL\"; echo \"Could not make a backup folder in /tmp.\"; exit 2; }".into(),
        "nx_in=\"\"".into(),
        "trap 'rm -rf \"$nx_B\"; [ -n \"$nx_in\" ] && rm -f \"$nx_in\"' EXIT".into(),
    ];
    if !ch.secret.is_empty() {
        lines.extend(["nx_in=$(mktemp) && chmod 600 \"$nx_in\" || exit 2".to_string(), "while IFS= read -r nx_l; do [ \"$nx_l\" = NXSTDIN ] && break; done".into(), "cat > \"$nx_in\"".into(), "nx_secret() { sed -n \"s/^$1 //p\" \"$nx_in\" | base64 -d; }".into()]);
    }
    let in_root = |p: &str| p.starts_with(&format!("{}/", e.host_root));
    if let Some(inc) = &ch.include {
        touched.push(e.safe(&e.to_host(inc)?)?);
    }
    let host_conf = if ch.main_stream { Some(e.safe(&e.to_host(&o.conf)?)?) } else { None };
    if let Some(c) = &host_conf {
        touched.push(c.clone());
    }
    for w in &ch.write {
        let p = e.safe(&e.to_host(&w.path)?)?;
        if !in_root(&p) && !touched.contains(&p) {
            touched.push(p);
        }
    }
    // no backup, no change: the restore below deletes what is there before it copies the backup back
    let no_backup = "{ echo \"NXFAIL\"; echo \"Could not back up the current configuration to /tmp (is it full?). Nothing was changed.\"; rm -rf \"$nx_B\"; exit 2; }";
    lines.push(format!("if [ -d \"$R\" ]; then cp -a \"$R\" \"$nx_B/root\" || {no_backup}; fi"));
    for (i, f) in touched.iter().enumerate() {
        lines.push(format!("if [ -f {} ]; then cp -pL {} \"$nx_B/f{i}\" || {no_backup}; fi", shq(f), shq(f)));
    }
    lines.push("nx_restore() {".into());
    lines.push("  rm -rf \"$R\"; [ -d \"$nx_B/root\" ] && cp -a \"$nx_B/root\" \"$R\"".into());
    for (i, f) in touched.iter().enumerate() {
        lines.push(format!("  if [ -f \"$nx_B/f{i}\" ]; then cat \"$nx_B/f{i}\" > {}; else rm -f {}; fi", shq(f), shq(f)));
    }
    lines.push("  true".into());
    lines.push("}".into());
    let acme = if e.t.in_container() { String::new() } else { format!(" {}", shq(ACME_ROOT)) };
    lines.push(format!("mkdir -p \"$R/http\" \"$R/stream\" \"$R/access\" \"$R/certs\" \"$R/snippets\"{acme} || exit 2"));
    let mut files: Vec<Write> = base_files().into_iter().map(|(p, t)| Write::text(p, t)).collect();
    if let Some(inc) = &ch.include {
        files.push(Write::text(inc.clone(), include_file_text()));
    }
    files.extend(ch.write.iter().cloned());
    for f in &files {
        let p = e.safe(&e.to_host(&f.path)?)?;
        let tmp = shq(&format!("{p}.nxnew"));
        lines.push(format!("mkdir -p {}", shq(&dirname(&p))));
        if let Some(key) = &f.secret {
            if !re(r"^[a-z0-9]+$").is_match(key) || !ch.secret.iter().any(|(k, _)| k == key) {
                return fail("Missing secret.");
            }
            lines.push(format!("( umask 077; nx_secret {key} > {tmp} )"));
        } else {
            lines.push(format!("printf %s {} | base64 -d > {tmp}", shq(&b64(&e.rebase(&f.text)))));
        }
        let fail_line = format!("{{ nx_restore; echo NXFAIL; echo {}; exit 2; }}", shq(&format!("Could not write {p}.")));
        if in_root(&p) {
            lines.push(format!("chmod {} {tmp} && mv -f {tmp} {} || {fail_line}", f.mode, shq(&p)));
        } else {
            // outside Neximus's folder: written in place (a symlink, owner and mode stay)
            lines.push(format!("{{ [ -e {q} ] || {{ : > {q} && chmod {} {q}; }}; }} && cat {tmp} > {q} && rm -f {tmp} || {fail_line}", f.mode, q = shq(&p)));
        }
    }
    for p in &ch.remove {
        let hp = e.safe(&e.to_host(p)?)?;
        if !in_root(&hp) {
            return fail(format!("Refusing to remove {p}."));
        }
        lines.push(format!("rm -rf {}", shq(&hp)));
    }
    if let Some(c) = &host_conf {
        lines.push(format!("if ! grep -q 'neximus-stream-begin' {}; then printf %s {} | base64 -d >> {}; fi", shq(c), shq(&b64(&e.rebase(&stream_block()))), shq(c)));
    }
    lines.push(e.sh_running());
    lines.extend([
        format!("if ! nx_out=$({} 2>&1); then nx_restore; echo NXFAIL; printf \"%s\\n\" \"$nx_out\"; exit 3; fi", e.sh_test()),
        "if nx_running; then".into(),
        format!("  if ! nx_out=$({{ {}; }} 2>&1); then nx_restore; {{ {}; }} >/dev/null 2>&1; echo NXFAIL; echo \"{} did not reload: $nx_out\"; exit 4; fi", e.sh_reload(), e.sh_reload(), e.label()),
        "  echo NXOK reloaded".into(),
        "else echo NXOK stopped; fi".into(),
    ]);
    let secret_text = if ch.secret.is_empty() { None } else { Some(ch.secret.iter().map(|(k, v)| format!("{k} {}\n", b64(v))).collect::<String>()) };
    let mut opts = Opts::default().secs(90);
    opts.secret = secret_text;
    let res = root(id, &lines.join("\n"), opts)?;
    if ch.main_stream || ch.include.is_some() || !touched.is_empty() {
        forget(id);
    }
    if res.stdout.contains("NXOK") {
        let reloaded = res.stdout.contains("NXOK reloaded");
        return Ok(Applied { running: reloaded, message: if reloaded { "Saved, tested and reloaded.".into() } else { format!("Saved and tested. {} is not running: start it to serve this.", e.label()) } });
    }
    fail(format!("{} refused the change, so nothing was changed:\n{}", e.label(), failure_text(&res)))
}

fn failure_text(res: &Out) -> String {
    let why = res.stdout.split("NXFAIL").last().unwrap_or("").trim().to_string();
    let why = if why.is_empty() {
        let l = last_lines(&res.stderr, 12);
        if l.is_empty() { format!("exit code {}", res.code) } else { l }
    } else {
        why
    };
    last_lines(&why, 14)
}

/// The main config with one include line for Neximus's hosts in its http block (for a config without conf.d,
/// such as OpenResty's).
pub fn with_inline_include(conf_text: &str, root: &str) -> R<String> {
    let nodes = super::nginxconf::parse(conf_text).map_err(|e| super::err(format!("The main config could not be read: {e}.")))?;
    let Some(http) = nodes.iter().find(|n| n.name == "http" && n.children.is_some()) else { return fail("The main config has no http { } block.") };
    let close = http.end - 1;
    let line = format!("include {root}/http/*.conf; # neximus-include: added by Neximus for the hosts of its Proxy menu");
    let ls = conf_text[..close].rfind('\n').map(|i| i + 1).unwrap_or(0);
    Ok(if conf_text[ls..close].trim().is_empty() {
        format!("{}    {line}\n{}", &conf_text[..ls], &conf_text[ls..])
    } else {
        format!("{}\n    {line}\n{}", &conf_text[..close], &conf_text[close..])
    })
}

pub fn setup(id: &str) -> R<Applied> {
    setup_on(id, &Eng::host())
}

pub fn setup_on(id: &str, e: &Eng) -> R<Applied> {
    let o = overview_on(id, e, true)?;
    if !o.installed {
        return fail(format!("Install {} first.", e.label()));
    }
    let res = if o.include_inline {
        apply_on(id, e, Change::default())?
    } else if o.include_dir.is_empty() {
        if e.is_default() {
            return fail(format!("{} does not include a conf.d, http.d or sites-enabled folder, so Neximus has no place for its one include line. Add \"include {ROOT}/http/*.conf;\" inside the http {{ }} block of {} yourself, or add \"include /etc/nginx/conf.d/*.conf;\" there and click Set up again.", o.conf, o.conf));
        }
        // no conf.d (OpenResty's default config): one marked line in the http block of the main config
        let text = read_file_on(id, e, &o.conf)?;
        apply_on(id, e, Change { write: vec![Write::text(o.conf.clone(), with_inline_include(&text, &e.root)?)], ..Default::default() })?
    } else {
        let include = if o.include_file.is_empty() { format!("{}/neximus.conf", o.include_dir) } else { o.include_file.clone() };
        apply_on(id, e, Change { include: Some(include), ..Default::default() })?
    };
    // certbot reloads nginx after renewing a certificate (only when certbot is there; the folder is harmless)
    if !e.t.in_container() {
        let (hook, cmd) = if e.is_default() { (DEPLOY_HOOK.to_string(), "nginx -t -q && { systemctl reload nginx 2>/dev/null || nginx -s reload; }".to_string()) } else { (format!("{}/neximus-{}-reload", dirname(DEPLOY_HOOK), e.unit), format!("{b} -t -q && {{ systemctl reload {u} 2>/dev/null || {b} -s reload; }}", b = e.bin, u = e.unit)) };
        let _ = root(id, &format!("mkdir -p {} && printf '%s\\n' '#!/bin/sh' '# added by Neximus: reload {} after a certificate was renewed' {} > {} && chmod 755 {}", shq(&dirname(&hook)), e.label(), shq(&cmd), shq(&hook), shq(&hook)), Opts::default());
    }
    forget(id);
    Ok(res)
}

pub fn enable_streams(id: &str) -> R<Applied> {
    enable_streams_on(id, &Eng::host())
}

pub fn enable_streams_on(id: &str, e: &Eng) -> R<Applied> {
    let o = ready_on(id, e)?;
    if o.streams_enabled {
        return Ok(Applied { running: o.running, message: "Streams are already on.".into() });
    }
    if o.other_stream_block {
        return fail(format!("{} already has a stream {{ }} block, and nginx allows only one. Add this line inside it yourself, then reload {}:\n    include {}/stream/*.conf;", o.conf, e.label(), e.root));
    }
    if o.stream_module.is_empty() {
        return fail(format!("This {} has no stream module. Install it in the Setup tab (or use a build with --with-stream).", e.label()));
    }
    apply_on(id, e, Change { main_stream: true, ..Default::default() })
}

/// Every managed item of every kind, read back from the files (each with its `file`).
pub fn items(id: &str) -> R<Vec<J>> {
    items_on(id, &Eng::host())
}

pub fn items_on(id: &str, e: &Eng) -> R<Vec<J>> {
    let r = shq(&e.host_root);
    let res = root(id, &format!("cd {r} 2>/dev/null && grep -H '^# neximus-meta: ' http/*.conf http/*.conf.off stream/*.conf stream/*.conf.off access/*.conf 2>/dev/null; true"), Opts::default())?;
    Ok(parse_meta_lines(&res.stdout)
        .into_iter()
        .map(|(file, mut item)| {
            item.set("file", J::Str(format!("{}/{file}", e.root)));
            item
        })
        .collect())
}

pub fn read_file(id: &str, file: &str) -> R<String> {
    read_file_on(id, &Eng::host(), file)
}

pub fn read_file_on(id: &str, e: &Eng, file: &str) -> R<String> {
    let p = e.safe(&e.to_host(file)?)?;
    Ok(root(id, &format!("cat {} 2>/dev/null; true", shq(&p)), Opts::default())?.stdout)
}

pub fn save_item(id: &str, item: &J, text: &str, extra: Vec<Write>, secret: Vec<(String, String)>) -> R<Applied> {
    save_item_on(id, &Eng::host(), item, text, extra, secret)
}

pub fn save_item_on(id: &str, e: &Eng, item: &J, text: &str, extra: Vec<Write>, secret: Vec<(String, String)>) -> R<Applied> {
    ready_on(id, e)?;
    let file = file_of(item)?;
    let off = item.get("enabled") == &J::Bool(false) && item.get("kind").as_str() != "access";
    let target = if off { format!("{file}.off") } else { file.clone() };
    let other = if target == file { format!("{file}.off") } else { file.clone() };
    let mut write = vec![Write::text(target, text)];
    write.extend(extra);
    apply_on(id, e, Change { write, remove: vec![other], secret, ..Default::default() })
}

pub fn remove_item(id: &str, item: &J, extra: Vec<String>) -> R<Applied> {
    remove_item_on(id, &Eng::host(), item, extra)
}

pub fn remove_item_on(id: &str, e: &Eng, item: &J, extra: Vec<String>) -> R<Applied> {
    ready_on(id, e)?;
    let file = file_of(item)?;
    let mut remove = vec![file.clone(), format!("{file}.off")];
    remove.extend(extra);
    apply_on(id, e, Change { remove, ..Default::default() })
}

pub fn cert_paths(cert_id: &str) -> Option<(String, String)> {
    let (kind, name) = cert_id.split_once(':')?;
    if !(kind == "le" || kind == "custom") || !re(r"^[A-Za-z0-9._-]{1,80}$").is_match(name) {
        return None;
    }
    let name = cert_name(name).ok()?;
    Some(if kind == "le" { (format!("/etc/letsencrypt/live/{name}/fullchain.pem"), format!("/etc/letsencrypt/live/{name}/privkey.pem")) } else { (format!("{ROOT}/certs/{name}/fullchain.pem"), format!("{ROOT}/certs/{name}/privkey.pem")) })
}

pub fn certificates(id: &str) -> R<Vec<Cert>> {
    certificates_on(id, &Eng::host())
}

/// certbot's certificates (for an engine on the server) and the uploaded ones in Neximus's folder.
pub fn certificates_on(id: &str, e: &Eng) -> R<Vec<Cert>> {
    let certbot = if e.t.in_container() { "true".to_string() } else { "command -v certbot >/dev/null 2>&1 && certbot certificates 2>/dev/null".to_string() };
    let res = root(
        id,
        &[
            certbot,
            "echo @@CUSTOM".into(),
            format!("for d in {}/certs/*/; do [ -f \"$d/fullchain.pem\" ] || continue; echo \"@@CERT $(basename \"$d\")\"; openssl x509 -in \"$d/fullchain.pem\" -noout -enddate -ext subjectAltName 2>/dev/null || openssl x509 -in \"$d/fullchain.pem\" -noout -enddate -text 2>/dev/null | grep -E 'notAfter|DNS:'; done", shq(&e.host_root)),
            "true".into(),
        ]
        .join("\n"),
        Opts::default().secs(60),
    )?;
    let (le, custom) = res.stdout.split_once("@@CUSTOM").unwrap_or((&res.stdout, ""));
    let mut out: Vec<Cert> = parse_certbot(le).into_iter().map(|(name, domains, expires)| Cert { id: format!("le:{name}"), provider: "letsencrypt".into(), managed: name.starts_with("neximus-"), name, domains, expires, dns: false }).collect();
    out.extend(parse_custom_certs(custom).into_iter().map(|(name, domains, expires)| Cert { id: format!("custom:{name}"), provider: "custom".into(), name, domains, expires, managed: true, dns: false }));
    Ok(out)
}

/// Runs certbot for `domains`. HTTP-01: through the webroot every managed host serves (a temporary server block
/// answers for domains no host has yet); dns: Cloudflare, with the token in a 0600 file, never on a command line.
pub fn issue_certificate(id: &str, name: &str, domains: &[String], email: &str, dns: bool, cloudflare_token: &str) -> R<String> {
    issue_certificate_on(id, &Eng::host(), name, domains, email, dns, cloudflare_token)
}

pub fn issue_certificate_on(id: &str, e: &Eng, name: &str, domains: &[String], email: &str, dns: bool, cloudflare_token: &str) -> R<String> {
    if e.t.in_container() {
        return fail("Let's Encrypt through certbot works for an nginx on the server itself. For an nginx in a container, upload the certificate (or issue it inside the container).");
    }
    let o = ready_on(id, e)?;
    if !o.certbot {
        return fail("certbot is not installed on this server. Install it in the Setup tab.");
    }
    if dns && !o.cloudflare {
        return fail("certbot's Cloudflare DNS plugin is not installed. Install it in the Setup tab.");
    }
    if !dns && domains.iter().any(|d| d.starts_with("*.")) {
        return fail("A wildcard certificate (*.example.com) needs the DNS challenge.");
    }
    let cert = cert_name(name)?;
    let mut temp = None;
    if !dns {
        let enabled: Vec<J> = items_on(id, e)?.into_iter().filter(|i| i.get("enabled") != &J::Bool(false)).collect();
        let owners = domain_owners(&enabled);
        let missing: Vec<&String> = domains.iter().filter(|d| !owners.contains_key(*d)).collect();
        if !missing.is_empty() {
            let t = format!("{ROOT}/http/zz-acme-{}.conf", cert.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '-' }).collect::<String>());
            let list = missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ");
            let text = format!("{MARK}\n# temporary: answers Let's Encrypt for {list} while the certificate is issued\nserver {{\n    listen 80;\n{}    server_name {list};\n    include {ROOT}/snippets/acme.conf;\n    location / {{\n        return 404;\n    }}\n}}\n", if o.ipv6 { "    listen [::]:80;\n" } else { "" });
            apply_on(id, e, Change { write: vec![Write::text(t.clone(), text)], ..Default::default() })?;
            temp = Some(t);
        }
    }
    let mut args: Vec<String> = ["certbot", "certonly", "--non-interactive", "--agree-tos", "--keep-until-expiring", "--expand", "--email", email, "--cert-name", &cert].iter().map(|s| s.to_string()).collect();
    if dns {
        args.extend(["--dns-cloudflare".into(), "--dns-cloudflare-credentials".into(), CF_INI.into(), "--dns-cloudflare-propagation-seconds".into(), "30".into()]);
    } else {
        args.extend(["--webroot".into(), "-w".into(), ACME_ROOT.into()]);
    }
    for d in domains {
        args.push("-d".into());
        args.push(d.clone());
    }
    let mut script: Vec<String> = Vec::new();
    if dns {
        let tmp = shq(&format!("{CF_INI}.nxnew"));
        script.extend([
            "nx_in=$(mktemp) && chmod 600 \"$nx_in\" || exit 2".to_string(),
            "trap 'rm -f \"$nx_in\"' EXIT".into(),
            "while IFS= read -r nx_l; do [ \"$nx_l\" = NXSTDIN ] && break; done".into(),
            "cat > \"$nx_in\"".into(),
            format!("( umask 077; mkdir -p /etc/letsencrypt; {{ printf 'dns_cloudflare_api_token = '; sed -n 's/^cf //p' \"$nx_in\" | base64 -d; printf '\\n'; }} > {tmp} && chmod 600 {tmp} && mv -f {tmp} {} ) || exit 2", shq(CF_INI)),
        ]);
    }
    script.push(format!("{} 2>&1", args.iter().map(|a| shq(a)).collect::<Vec<_>>().join(" ")));
    let mut opts = Opts::default().secs(600);
    if dns {
        opts.secret = Some(format!("cf {}\n", b64(cloudflare_token)));
    }
    let res = root(id, &script.join("\n"), opts);
    if let Some(t) = temp {
        let _ = apply_on(id, e, Change { remove: vec![t], ..Default::default() });
    }
    let res = res?;
    let output = format!("$ {}\n{}{}", args.join(" "), res.stdout, res.stderr);
    if res.code != 0 {
        return Err(Fail::Output(format!("certbot failed:\n{}", last_lines(&format!("{}{}", res.stdout, res.stderr), 14)), output));
    }
    Ok(output)
}

pub fn renew_certificate(id: &str, cert_id: &str) -> R<String> {
    renew_certificate_on(id, &Eng::host(), cert_id)
}

pub fn renew_certificate_on(id: &str, e: &Eng, cert_id: &str) -> R<String> {
    let Some(name) = cert_id.strip_prefix("le:") else {
        return fail("Only Let's Encrypt certificates are renewed by certbot. Upload a new file for a custom certificate.");
    };
    if e.t.in_container() {
        return fail("certbot runs for an nginx on the server itself.");
    }
    let res = root(id, &format!("certbot renew --non-interactive --force-renewal --cert-name {} 2>&1 && {{ {} -q && {{ {}; }}; }}", shq(&cert_name(name)?), e.sh_test(), e.sh_reload()), Opts::default().secs(600))?;
    if res.code != 0 {
        let all = format!("{}{}", res.stdout, res.stderr);
        return Err(Fail::Output(format!("certbot failed:\n{}", last_lines(&all, 14)), all));
    }
    Ok(res.stdout)
}

pub fn upload_certificate(id: &str, name: &str, cert: &str, key: &str) -> R<Applied> {
    upload_certificate_on(id, &Eng::host(), name, cert, key)
}

pub fn upload_certificate_on(id: &str, e: &Eng, name: &str, cert: &str, key: &str) -> R<Applied> {
    let n = cert_name(name)?;
    let dir = format!("{ROOT}/certs/{n}");
    apply_on(
        id,
        e,
        Change {
            write: vec![Write::text(format!("{dir}/fullchain.pem"), cert), Write { path: format!("{dir}/privkey.pem"), text: String::new(), secret: Some("key".into()), mode: "600".into() }],
            secret: vec![("key".into(), key.to_string())],
            ..Default::default()
        },
    )
}

/// Only certificates Neximus made: certbot's "neximus-*" ones and uploaded ones.
pub fn delete_certificate(id: &str, cert_id: &str) -> R<String> {
    delete_certificate_on(id, &Eng::host(), cert_id)
}

pub fn delete_certificate_on(id: &str, e: &Eng, cert_id: &str) -> R<String> {
    let Some((kind, name)) = cert_id.split_once(':').filter(|(k, _)| *k == "le" || *k == "custom") else { return fail("Unknown certificate.") };
    let name = cert_name(name)?;
    if kind == "custom" {
        return apply_on(id, e, Change { remove: vec![format!("{ROOT}/certs/{name}")], ..Default::default() }).map(|a| a.message);
    }
    if !name.starts_with("neximus-") {
        return fail(format!("{name} was not made by Neximus, so Neximus leaves it alone. Delete it with certbot delete on the server."));
    }
    root_ok(id, &format!("certbot delete --non-interactive --cert-name {} 2>&1", shq(&name)), Opts::default().secs(120))?;
    Ok(format!("{name} was deleted."))
}

pub fn log(id: &str, which: &str, lines: u32) -> R<String> {
    log_on(id, &Eng::host(), which, lines)
}

pub fn log_on(id: &str, e: &Eng, which: &str, lines: u32) -> R<String> {
    let n = lines.clamp(20, 2000);
    // logs are read where the engine writes them (inside a container they may only be its output)
    let tail = |file: &str| {
        let inner = format!("tail -n {n} {} 2>&1", shq(file));
        match &e.t.place {
            Place::Container { runtime, name, .. } => format!("{} || {runtime} logs --tail {n} {} 2>&1", e.wrap(&inner), shq(name)),
            Place::Host => inner,
        }
    };
    let script = match which {
        "error" | "access" => tail(&format!("{}/{which}.log", e.logs)),
        "test" => format!("{} 2>&1; echo; (systemctl status {} --no-pager -n 20 2>&1 || rc-service {} status 2>&1) | head -n 40", e.sh_test(), shq(&e.unit), shq(&e.unit)),
        "certbot" => format!("tail -n {n} /var/log/letsencrypt/letsencrypt.log 2>&1"),
        w if w.starts_with("host:") => {
            let hid = item_id(&w[5..])?;
            format!("echo \"== errors\"; {}; echo; echo \"== requests\"; {}", tail(&format!("{}/neximus-{hid}.error.log", e.logs)), tail(&format!("{}/neximus-{hid}.access.log", e.logs)))
        }
        _ => return fail("Unknown log."),
    };
    let res = root(id, &script, Opts::default().secs(30))?;
    Ok(tail_chars(&format!("{}{}", res.stdout, res.stderr), 400_000))
}

// ---------- configs Neximus did not write ----------

/// A config file nginx reads (from `nginx -T`), with the block it is included in.
#[derive(Debug, Clone)]
pub struct ConfFile {
    /// as the engine sees it
    pub path: String,
    /// on the server (None: inside a container and not mounted)
    pub host: Option<String>,
    pub text: String,
    pub ctx: String,
}

/// A file Neximus leaves out of the external items: its own, the Sites menu's, Nginx Proxy Manager's.
fn is_ours(e: &Eng, path: &str, text: &str) -> bool {
    path.starts_with(&format!("{}/", e.root)) || path.starts_with(&format!("{ROOT}/")) || text.contains(MARK) || text.contains("# neximus-managed") || path.starts_with("/data/nginx/") || path.contains("/nginx-proxy-manager/")
}

/// The files of `nginx -T` with their contexts.
pub fn dump_on(id: &str, e: &Eng) -> R<Vec<ConfFile>> {
    let res = root(id, &e.wrap(&format!("{} -T", e.bin)), Opts::default().secs(60))?;
    if res.code != 0 || !res.stdout.contains("# configuration file ") {
        return fail(format!("{} -T failed, so the configuration on the server could not be read:\n{}", e.bin, last_lines(&format!("{}{}", res.stdout, res.stderr), 10)));
    }
    let files = super::nginxconf::split_dump(&res.stdout);
    let main = if e.conf.is_empty() { files.first().map(|f| f.0.clone()).unwrap_or_default() } else { e.conf.clone() };
    let ctx = super::nginxconf::contexts(&files, &main);
    Ok(files.into_iter().map(|(path, text)| ConfFile { host: e.t.host_path(&path), ctx: ctx.get(&path).cloned().unwrap_or_default(), path, text }).collect())
}

/// The server blocks of files Neximus did not write, as items (`origin: "external"`).
pub fn externals_on(id: &str, e: &Eng) -> R<Vec<J>> {
    let mut out = Vec::new();
    for f in dump_on(id, e)? {
        if !(f.ctx == "http" || f.ctx == "main") || is_ours(e, &f.path, &f.text) {
            continue;
        }
        let Ok(units) = super::nginxconf::units(&f.text, &f.ctx) else { continue };
        for u in &units {
            let mut item = super::nginxconf::item_of(&f.path, u, &e.root);
            item.set("engine", J::s(e.t.engine.key()));
            if f.host.is_none() {
                item.set("readonly", J::Bool(true));
                item.set("why", J::s(format!("{} is inside the container and not mounted from the server.", f.path)));
            }
            out.push(item);
        }
    }
    Ok(out)
}

/// What to do with an external block.
#[derive(Debug, Clone)]
pub enum ExtOp {
    /// replace it with this text (already checked to be one server block)
    Replace(String),
    Off,
    On,
    Remove,
}

/// The file and block of an external item (by its id, or by file and position).
fn find_external(id: &str, e: &Eng, item_id: &str, at: Option<(&str, usize)>) -> R<(ConfFile, super::nginxconf::Unit)> {
    for f in dump_on(id, e)? {
        if !(f.ctx == "http" || f.ctx == "main") || is_ours(e, &f.path, &f.text) {
            continue;
        }
        let Ok(units) = super::nginxconf::units(&f.text, &f.ctx) else { continue };
        for u in units {
            let hit = match at {
                Some((file, idx)) => f.path == file && u.index == idx,
                None => super::nginxconf::external_id(&f.path, u.index) == item_id,
            };
            if hit {
                return Ok((f, u));
            }
        }
    }
    fail("This block is gone from the configuration. Refresh.")
}

fn md5_hex(text: &str) -> String {
    super::md5(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// Saves a block Neximus did not write: the form (only its own directives change, in place) or the text. `original`
/// is the block as the page loaded it: when the server's differs, nothing is written.
pub fn save_external_on(id: &str, e: &Eng, item_id: &str, input: &J) -> R<String> {
    let (f, u) = find_external(id, e, item_id, None)?;
    let original = if !input.get("original").text().is_empty() { input.get("original").text() } else { input.get("raw").text() };
    if !original.is_empty() && original.trim() != u.text.trim() {
        return fail("This block was changed on the server since it was loaded. Reload and try again.");
    }
    let raw_edit = input.get("rawEdit").is_true() || input.get("editable").as_str() == "raw";
    let block = if raw_edit {
        let raw = input.get("raw").text().replace("\r\n", "\n");
        super::nginxconf::check_one_server(&raw)?;
        raw
    } else {
        let checked = external_form(input)?;
        super::nginxconf::form_edit(&u.text, &checked)?
    };
    change_external(id, e, &f, &u, ExtOp::Replace(block), false)
}

/// The form fields of an external block, checked like Neximus's own.
fn external_form(input: &J) -> R<J> {
    let kind = input.get("kind").text();
    let mut out = J::obj().with("kind", J::s(&kind)).with("domains", domains(input.get("domains"), 50)?.into());
    match kind.as_str() {
        "proxy" => {
            out.set("scheme", J::s(if s(input.get("scheme")) == "https" { "https" } else { "http" }));
            out.set("forwardHost", J::Str(forward_host(input.get("forwardHost"))?));
            out.set("forwardPort", J::n(port(input.get("forwardPort"), "forward port")? as f64));
        }
        "redirect" => {
            let n = normalize_host("redirect", input, Some("x0000".into()))?;
            for k in ["redirectTo", "redirectScheme", "code", "preservePath"] {
                out.set(k, n.get(k).clone());
            }
        }
        "static" => {
            let n = normalize_host("static", input, Some("x0000".into()))?;
            out.set("root", n.get("root").clone());
            out.set("index", n.get("index").clone());
        }
        "dead" => {}
        _ => return fail(format!("Unknown kind \"{kind}\".")),
    }
    Ok(out)
}

/// Switches an external block off (commented out between markers), on again, or removes it (a copy of the file is
/// kept in /var/backups/neximus-nginx).
pub fn external_op_on(id: &str, e: &Eng, item_id: &str, op: ExtOp) -> R<String> {
    let (f, u) = find_external(id, e, item_id, None)?;
    change_external(id, e, &f, &u, op, false)
}

/// Bulk: existing blocks to switch off, on or remove, as in-place writes for ONE `apply_on` transaction (so the
/// engine tests and reloads once for a whole bulk run). Each file is read once and its blocks are changed from the
/// end up (the earlier offsets stay right); the files are copied to /var/backups/neximus-nginx first, as one
/// change does. One result per op: Ok(what it does) when staged, Err(why) when that block cannot change.
pub fn external_writes_on(id: &str, e: &Eng, ops: &[(String, ExtOp)]) -> R<(Vec<Write>, Vec<Result<String, String>>)> {
    use super::nginxconf as nc;
    let dump = dump_on(id, e)?;
    let mut out: Vec<Result<String, String>> = vec![Err("not run".into()); ops.len()];
    // (file index in the dump, the block as the dump saw it) per op
    let mut at: Vec<Option<(usize, nc::Unit)>> = vec![None; ops.len()];
    for (i, (item_id, _)) in ops.iter().enumerate() {
        'files: for (fi, f) in dump.iter().enumerate() {
            if !(f.ctx == "http" || f.ctx == "main") || is_ours(e, &f.path, &f.text) {
                continue;
            }
            let Ok(units) = nc::units(&f.text, &f.ctx) else { continue };
            for u in units {
                if nc::external_id(&f.path, u.index) == *item_id {
                    at[i] = Some((fi, u));
                    break 'files;
                }
            }
        }
        if at[i].is_none() {
            out[i] = Err("This block is gone from the configuration. Refresh.".into());
        }
    }
    let mut files: Vec<usize> = at.iter().flatten().map(|a| a.0).collect();
    files.sort();
    files.dedup();
    let mut writes = Vec::new();
    let mut backups = Vec::new();
    for fi in files {
        let f = &dump[fi];
        let mine: Vec<usize> = (0..ops.len()).filter(|i| at[*i].as_ref().is_some_and(|a| a.0 == fi)).collect();
        let fail_all = |out: &mut Vec<Result<String, String>>, why: String| {
            for i in &mine {
                out[*i] = Err(why.clone());
            }
        };
        let Some(host) = f.host.clone() else {
            fail_all(&mut out, format!("{} is inside the container and not mounted from the server, so Neximus cannot change it.", f.path));
            continue;
        };
        if posix_normalize(&host) != host || !host.starts_with('/') || host.contains('\n') {
            fail_all(&mut out, format!("Refusing to touch {host}."));
            continue;
        }
        let res = root(id, &format!("cat {} && echo NXEOF", shq(&host)), Opts::default())?;
        let Some(text) = res.stdout.strip_suffix("NXEOF\n").map(String::from) else {
            fail_all(&mut out, format!("Could not read {host}."));
            continue;
        };
        let Ok(units) = nc::units(&text, &f.ctx) else {
            fail_all(&mut out, format!("{host} could not be read."));
            continue;
        };
        // from the last block of the file up
        let mut order = mine.clone();
        order.sort_by_key(|i| std::cmp::Reverse(at[*i].as_ref().map(|a| a.1.start).unwrap_or(0)));
        let mut next = text.clone();
        let mut staged = 0;
        for i in order {
            let u = &at[i].as_ref().map(|a| a.1.clone()).unwrap_or_else(|| unreachable!());
            let Some(now) = units.iter().find(|x| x.index == u.index && x.text == u.text) else {
                out[i] = Err("This block was changed on the server since it was loaded. Reload and try again.".into());
                continue;
            };
            let r = match &ops[i].1 {
                ExtOp::Off if !now.enabled => {
                    out[i] = Ok("It is off already.".into());
                    continue;
                }
                ExtOp::On if now.enabled => {
                    out[i] = Ok("It is on already.".into());
                    continue;
                }
                ExtOp::Off => nc::switch_off(&next, now).map(|t| (t, "Switched off")),
                ExtOp::On => Ok((nc::switch_on(&next, now), "Switched on")),
                ExtOp::Remove => nc::cut(&next, now).map(|t| (t, "Deleted")),
                ExtOp::Replace(_) => fail("Not a bulk change."),
            };
            match r {
                Ok((t, what)) => {
                    next = t;
                    staged += 1;
                    out[i] = Ok(format!("{what} in {}", f.path));
                }
                Err(err) => out[i] = Err(err.to_string()),
            }
        }
        if staged > 0 && next != text {
            backups.push(host.clone());
            writes.push(Write::text(f.path.clone(), next));
        }
    }
    if !backups.is_empty() {
        let copies: Vec<String> = backups
            .iter()
            .map(|h| {
                let base = h.rsplit('/').next().unwrap_or("file").chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect::<String>();
                format!("cp -pL {} \"/var/backups/neximus-nginx/$(date +%Y%m%d-%H%M%S)-{base}\" 2>/dev/null", shq(h))
            })
            .collect();
        let _ = root(id, &format!("mkdir -p /var/backups/neximus-nginx && {{ {}; true; }}; ls -1t /var/backups/neximus-nginx 2>/dev/null | tail -n +101 | while read -r o; do rm -f \"/var/backups/neximus-nginx/$o\"; done", copies.join("; ")), Opts::default());
    }
    Ok((writes, out))
}

/// A dry run of a block's text with the engine's own test: written in place (or as a new file of Neximus's folder),
/// tested, and put back without a reload.
pub fn raw_check_on(id: &str, e: &Eng, raw: &str, at: Option<(&str, usize)>) -> R<(bool, String)> {
    let raw = raw.replace("\r\n", "\n");
    if let Err(err) = super::nginxconf::check_one_server(&raw) {
        return Ok((false, err.to_string()));
    }
    match at {
        Some(at) => {
            let (f, u) = find_external(id, e, "", Some(at))?;
            match change_external(id, e, &f, &u, ExtOp::Replace(raw), true) {
                Ok(out) => Ok((true, out)),
                Err(Fail::Output(_, out)) => Ok((false, out)),
                Err(err) => Err(err),
            }
        }
        None => {
            ready_on(id, e)?;
            let host = format!("{}/http/zz-neximus-check-{}.conf", e.host_root, super::random_hex(4));
            let script = [
                PATH.to_string(),
                format!("F={}", shq(&host)),
                "trap 'rm -f \"$F\"' EXIT".into(),
                format!("printf %s {} | base64 -d > \"$F\" || exit 2", shq(&b64(&e.rebase(&raw)))),
                format!("nx_out=$({} 2>&1); nx_c=$?", e.sh_test()),
                "rm -f \"$F\"".into(),
                "printf '%s\\n' \"$nx_out\"; [ $nx_c = 0 ] && echo NXOK checked".into(),
            ];
            let res = root(id, &script.join("\n"), Opts::default().secs(60))?;
            let out = res.stdout.replace("NXOK checked", "").trim().to_string();
            Ok((res.stdout.contains("NXOK checked"), out))
        }
    }
}

/// One file's transaction: the file must still be what was read, a copy is kept, the new text is written in place,
/// the engine tests it, reloads, or the copy comes back. `dry`: always put back, never reload.
fn change_external(id: &str, e: &Eng, f: &ConfFile, u: &super::nginxconf::Unit, op: ExtOp, dry: bool) -> R<String> {
    use super::nginxconf as nc;
    let Some(host) = f.host.clone() else { return fail(format!("{} is inside the container and not mounted from the server, so Neximus cannot change it.", f.path)) };
    if posix_normalize(&host) != host || !host.starts_with('/') || host.contains('\n') {
        return fail(format!("Refusing to touch {host}."));
    }
    // the file as it is now (nginx -T may differ by a final line break)
    let res = root(id, &format!("cat {} && echo NXEOF", shq(&host)), Opts::default())?;
    let Some(text) = res.stdout.strip_suffix("NXEOF\n").map(String::from) else { return fail(format!("Could not read {host}.")) };
    let units = nc::units(&text, &f.ctx).map_err(|err| super::err(format!("{host} could not be read: {err}")))?;
    let Some(now) = units.iter().find(|x| x.index == u.index && x.text == u.text) else { return fail("This block was changed on the server since it was loaded. Reload and try again.") };
    let (next, what) = match &op {
        ExtOp::Replace(block) => (nc::replace(&text, now, block)?, "Saved"),
        ExtOp::Off => (nc::switch_off(&text, now)?, "Switched off"),
        ExtOp::On => (nc::switch_on(&text, now), "Switched on"),
        ExtOp::Remove => (nc::cut(&text, now)?, "Deleted"),
    };
    if next == text && !dry {
        return Ok("Nothing changed.".into());
    }
    let keep = matches!(op, ExtOp::Remove) || !dry;
    let base = host.rsplit('/').next().unwrap_or("file").chars().map(|c| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '_' }).collect::<String>();
    let mut lines = vec![
        PATH.to_string(),
        "set -u".into(),
        format!("F={}", shq(&host)),
        "nx_R=$(readlink -f \"$F\") || { echo NXFAIL; echo \"Could not find $F.\"; exit 2; }".into(),
        format!("[ \"$(md5sum < \"$nx_R\" | cut -d' ' -f1)\" = {} ] || {{ echo NXFAIL; echo NXCHANGED; exit 5; }}", md5_hex(&text)),
        "nx_B=$(mktemp /tmp/neximus-nginx-file.XXXXXX) && nx_N=$(mktemp /tmp/neximus-nginx-new.XXXXXX) || { echo NXFAIL; echo \"Could not make temporary files in /tmp.\"; exit 2; }".into(),
        "trap 'rm -f \"$nx_B\" \"$nx_N\"' EXIT".into(),
        "cat \"$nx_R\" > \"$nx_B\" || { echo NXFAIL; echo \"Could not back up the file to /tmp. Nothing was changed.\"; exit 2; }".into(),
        format!("printf %s {} | base64 -d > \"$nx_N\" || exit 2", shq(&b64(&next))),
    ];
    if keep {
        lines.push(format!("mkdir -p /var/backups/neximus-nginx && cp -p \"$nx_R\" \"/var/backups/neximus-nginx/$(date +%Y%m%d-%H%M%S)-{base}\" 2>/dev/null; ls -1t /var/backups/neximus-nginx 2>/dev/null | tail -n +101 | while read -r o; do rm -f \"/var/backups/neximus-nginx/$o\"; done"));
    }
    lines.extend([
        "nx_restore() { cat \"$nx_B\" > \"$nx_R\"; }".to_string(),
        "cat \"$nx_N\" > \"$nx_R\" || { nx_restore; echo NXFAIL; echo \"Could not write $F.\"; exit 2; }".into(),
        e.sh_running(),
        format!("if ! nx_out=$({} 2>&1); then nx_restore; echo NXFAIL; printf \"%s\\n\" \"$nx_out\"; exit 3; fi", e.sh_test()),
    ]);
    if dry {
        lines.push("nx_restore; printf '%s\\n' \"$nx_out\"; echo NXOK checked".into());
    } else {
        lines.extend([
            "if nx_running; then".to_string(),
            format!("  if ! nx_out=$({{ {}; }} 2>&1); then nx_restore; {{ {}; }} >/dev/null 2>&1; echo NXFAIL; echo \"{} did not reload: $nx_out\"; exit 4; fi", e.sh_reload(), e.sh_reload(), e.label()),
            "  echo NXOK reloaded".into(),
            "else echo NXOK stopped; fi".into(),
        ]);
    }
    let res = root(id, &lines.join("\n"), Opts::default().secs(90))?;
    if res.stdout.contains("NXCHANGED") {
        return fail("This block was changed on the server since it was loaded. Reload and try again.");
    }
    if dry {
        let out = res.stdout.replace("NXOK checked", "").replace("NXFAIL", "").trim().to_string();
        if res.stdout.contains("NXOK checked") {
            return Ok(out);
        }
        return Err(Fail::Output(format!("{} refused it.", e.label()), out));
    }
    if res.stdout.contains("NXOK") {
        let reloaded = res.stdout.contains("NXOK reloaded");
        let kept = if matches!(op, ExtOp::Remove) { " A copy of the file is in /var/backups/neximus-nginx." } else { "" };
        return Ok(format!("{what} in {}{}.{kept}", f.path, if reloaded { ", tested and reloaded" } else { " and tested (not running)" }));
    }
    let why = failure_text(&res);
    Err(Fail::Output(format!("{} refused the change, so the file was put back:\n{why}", e.label()), why))
}

/// The end of a text, at most `n` bytes (cut at a character boundary).
pub fn tail_chars(text: &str, n: usize) -> String {
    if text.len() <= n {
        return text.to_string();
    }
    let mut start = text.len() - n;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

/// A long-running install, shown to the user first.
pub fn install(id: &str, what: &str) -> R<String> {
    let o = overview(id, true)?;
    let cmd = install_command(what, &o.pkg)?;
    let res = root(id, &format!("{cmd} 2>&1"), Opts::default().secs(900))?;
    forget(id);
    let output = format!("$ {cmd}\n{}{}", res.stdout, res.stderr);
    if res.code != 0 {
        return Err(Fail::Output(format!("The install failed (exit code {}).", res.code), output));
    }
    Ok(output)
}

#[cfg(test)]
mod engine_tests {
    use super::*;
    use super::super::target::Mount;

    #[test]
    fn engines_map_paths_and_text() {
        let host = Eng::host();
        assert!(host.is_default());
        assert_eq!(host.to_host("/etc/nginx/neximus/http/a.conf").unwrap(), "/etc/nginx/neximus/http/a.conf");
        assert_eq!(host.rebase("include /etc/nginx/neximus/x; access_log /var/log/nginx/a.log;"), "include /etc/nginx/neximus/x; access_log /var/log/nginx/a.log;");
        assert!(host.safe("/etc/nginx/conf.d/neximus.conf").is_ok() && host.safe("/etc/passwd").is_err());
        // nginx@host as detection reports it is the same as the old default
        let t = Target { conf: "/etc/nginx/nginx.conf".into(), extra: J::obj().with("logs", J::s("/var/log/nginx")), ..Default::default() };
        assert!(Eng::of(&t).unwrap().is_default());
        // OpenResty on the server
        let o = Eng::of(&Target { engine: Engine::OpenResty, bin: "/usr/local/openresty/bin/openresty".into(), conf: "/usr/local/openresty/nginx/conf/nginx.conf".into(), extra: J::obj().with("logs", J::s("/usr/local/openresty/nginx/logs")), ..Default::default() }).unwrap();
        assert!(!o.is_default());
        assert_eq!(o.root, "/usr/local/openresty/nginx/conf/neximus");
        assert_eq!(o.to_host("/etc/nginx/neximus/http/a.conf").unwrap(), "/usr/local/openresty/nginx/conf/neximus/http/a.conf");
        assert_eq!(o.rebase("include /etc/nginx/neximus/snippets/acme.conf;\naccess_log /var/log/nginx/neximus-a.access.log;"), "include /usr/local/openresty/nginx/conf/neximus/snippets/acme.conf;\naccess_log /usr/local/openresty/nginx/logs/neximus-a.access.log;");
        assert!(o.safe("/usr/local/openresty/nginx/conf/nginx.conf").is_ok() && o.safe("/usr/local/openresty/nginx/sbin/nginx").is_err());
        assert_eq!(o.sh_test(), "/usr/local/openresty/bin/openresty -t");
        assert!(o.sh_reload().contains("systemctl reload 'openresty'") && o.sh_reload().ends_with("/usr/local/openresty/bin/openresty -s reload; fi"));
        // nginx in a container: files through the mount, commands through docker exec
        let c = Eng::of(&Target {
            place: Place::Container { runtime: "docker".into(), name: "web".into(), image: "nginx".into(), mounts: vec![Mount { host: "/srv/web/nginx".into(), container: "/etc/nginx".into() }] },
            conf: "/etc/nginx/nginx.conf".into(),
            bin: "nginx".into(),
            extra: J::obj().with("pid", J::s("/var/run/nginx.pid")).with("logs", J::s("/var/log/nginx")),
            ..Default::default()
        })
        .unwrap();
        assert!(!c.is_default());
        assert_eq!(c.host_root, "/srv/web/nginx/neximus");
        assert_eq!(c.to_host("/etc/nginx/neximus/http/a.conf").unwrap(), "/srv/web/nginx/neximus/http/a.conf");
        assert_eq!(c.to_host("/etc/nginx/conf.d/neximus.conf").unwrap(), "/srv/web/nginx/conf.d/neximus.conf");
        assert!(c.to_host("/etc/letsencrypt/live/a/fullchain.pem").is_err());
        assert_eq!(c.to_engine("/srv/web/nginx/neximus/http/a.conf"), "/etc/nginx/neximus/http/a.conf");
        assert!(c.safe("/srv/web/nginx/conf.d/x.conf").is_ok() && c.safe("/srv/web/other").is_err());
        assert_eq!(c.sh_test(), "docker exec 'web' sh -c 'nginx -t'");
        assert_eq!(c.sh_reload(), "docker exec 'web' sh -c 'nginx -s reload'");
        // a config folder that is not mounted cannot be an engine Neximus writes to
        let mut unmounted = Target { place: Place::Container { runtime: "docker".into(), name: "x".into(), image: "nginx".into(), mounts: vec![] }, ..Default::default() };
        unmounted.conf = "/etc/nginx/nginx.conf".into();
        assert!(Eng::of(&unmounted).is_err());
    }

    #[test]
    fn inline_include() {
        let conf = "worker_processes 1;\nhttp {\n    include mime.types;\n    server { listen 8081; }\n}\n";
        let out = with_inline_include(conf, "/usr/local/openresty/nginx/conf/neximus").unwrap();
        assert_eq!(out, "worker_processes 1;\nhttp {\n    include mime.types;\n    server { listen 8081; }\n    include /usr/local/openresty/nginx/conf/neximus/http/*.conf; # neximus-include: added by Neximus for the hosts of its Proxy menu\n}\n");
        assert!(super::super::nginxconf::parse(&out).is_ok());
        let one_line = with_inline_include("http { server { listen 1; } }", "/r").unwrap();
        assert!(one_line.contains("\n    include /r/http/*.conf;") && one_line.ends_with('}'));
        assert!(with_inline_include("events {}", "/r").is_err());
    }
}
