//! Nginx Proxy Manager mode of the Proxy menu (legacy/server/proxy-npm.js and the NPM half of proxy-config.js): the
//! jc21/nginx-proxy-manager container on the server, driven through its API on port 81. Port 81 is published on the
//! server's loopback only and reached through the SSH connection, so the admin port is never exposed.
use super::host;
use super::json::J;
use super::{err, fail, shq, R};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::Duration;

pub const NPM_CONTAINER: &str = "neximus-npm";
pub const NPM_IMAGE: &str = "jc21/nginx-proxy-manager:latest";
pub const NPM_DIR: &str = "/opt/neximus-npm";
const API_PORT: u16 = 81;
const DEFAULT_LOGIN: (&str, &str) = ("admin@example.com", "changeme");

pub fn path_of(kind: &str) -> &'static str {
    match kind {
        "static" => "static-hosts",
        "proxy" => "proxy-hosts",
        "redirect" => "redirection-hosts",
        "dead" => "dead-hosts",
        "stream" => "streams",
        _ => "access-lists",
    }
}

/// "5432/tcp, 25565, 53/udp" -> ["5432/tcp", "25565/tcp", "53/udp"]
pub fn stream_ports(value: &str) -> R<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let re = regex::Regex::new(r"(?i)^(\d{1,5})(?:/(tcp|udp))?$").unwrap();
    for part in regex::Regex::new(r"[\s,]+").unwrap().split(value).filter(|p| !p.is_empty()) {
        let m = re.captures(part);
        let n: u32 = m.as_ref().and_then(|m| m[1].parse().ok()).unwrap_or(0);
        let Some(m) = m.filter(|_| (1..=65535).contains(&n) && ![80, 443, 81].contains(&n)) else {
            return fail(format!("\"{part}\" is not a port for streams (e.g. 5432/tcp or 53/udp; not 80, 81 or 443)."));
        };
        let proto = m.get(2).map(|p| p.as_str().to_lowercase()).unwrap_or_else(|| "tcp".into());
        let v = format!("{n}/{proto}");
        if !out.contains(&v) {
            out.push(v);
        }
    }
    Ok(out)
}

/// The commands that (re)create the container. Data stays in NPM_DIR, so a re-deploy keeps every host and certificate.
pub fn deploy_commands(ports: &[String]) -> Vec<String> {
    let mut publish = vec!["-p 80:80".to_string(), "-p 443:443".into(), format!("-p 127.0.0.1:{API_PORT}:81")];
    publish.extend(ports.iter().map(|p| format!("-p {}:{p}", p.split('/').next().unwrap_or(""))));
    vec![
        format!("mkdir -p {NPM_DIR}/data {NPM_DIR}/letsencrypt"),
        format!("docker pull {NPM_IMAGE}"),
        format!("docker rm -f {NPM_CONTAINER} >/dev/null 2>&1 || true"),
        format!("docker run -d --name {NPM_CONTAINER} --restart unless-stopped {} -v {NPM_DIR}/data:/data -v {NPM_DIR}/letsencrypt:/etc/letsencrypt {NPM_IMAGE}", publish.join(" ")),
    ]
}

pub fn deploy_script(ports: &[String]) -> String {
    format!("set -e\n{}\necho; docker ps --filter name={}", deploy_commands(ports).join("\n"), shq(NPM_CONTAINER))
}

// ---------- a small HTTP/1.1 client over one exchange ----------

fn decode_chunked(buf: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < buf.len() {
        let Some(end) = buf[i..].windows(2).position(|w| w == b"\r\n").map(|p| p + i) else { break };
        let size = usize::from_str_radix(String::from_utf8_lossy(&buf[i..end]).split(';').next().unwrap_or("").trim(), 16).unwrap_or(0);
        if size == 0 {
            break;
        }
        let start = end + 2;
        out.extend_from_slice(&buf[start..(start + size).min(buf.len())]);
        i = start + size + 2;
    }
    out
}

/// (status, body) of a raw HTTP answer.
pub fn parse_response(buf: &[u8]) -> R<(u16, Vec<u8>)> {
    let Some(head) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { return fail("Nginx Proxy Manager sent no complete answer.") };
    let text = String::from_utf8_lossy(&buf[..head]).into_owned();
    let mut lines = text.split("\r\n");
    let status: u16 = lines.next().and_then(|l| l.split_whitespace().nth(1)).and_then(|s| s.parse().ok()).unwrap_or(0);
    let chunked = lines.any(|l| l.split_once(':').is_some_and(|(k, v)| k.trim().eq_ignore_ascii_case("transfer-encoding") && v.to_lowercase().contains("chunked")));
    let body = &buf[head + 4..];
    Ok((status, if chunked { decode_chunked(body) } else { body.to_vec() }))
}

pub fn multipart(fields: &[(&str, &str, &str)]) -> (String, Vec<u8>) {
    let boundary = format!("----neximus{}", super::random_hex(12));
    let mut body = Vec::new();
    for (name, filename, content) in fields {
        body.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: application/x-pem-file\r\n\r\n").as_bytes());
        body.extend_from_slice(content.as_bytes());
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// The body of a request: none, JSON, or raw bytes with their content type.
#[derive(Clone)]
pub enum Body {
    None,
    Json(J),
    Raw(String, Vec<u8>),
}

fn apis() -> &'static Mutex<HashMap<String, (String, u16)>> {
    static A: OnceLock<Mutex<HashMap<String, (String, u16)>>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Where the API of the server's NPM is, as the server reaches it: the published admin port (127.0.0.1:81 for
/// Neximus's own container) or the container's IP and port 81 when it is not published. A new address drops the
/// login token of the old one.
pub fn set_api(id: &str, host: &str, port: u16) {
    let host = if host.is_empty() { "127.0.0.1" } else { host };
    let mut a = apis().lock();
    if a.get(id).is_none_or(|(h, p)| h != host || *p != port) {
        a.insert(id.to_string(), (host.to_string(), port));
        tokens().lock().remove(id);
    }
}

pub fn api(id: &str) -> (String, u16) {
    apis().lock().get(id).cloned().unwrap_or_else(|| ("127.0.0.1".into(), API_PORT))
}

/// The API address of a detected NPM target (from its published port 81, else its IP).
pub fn api_of(t: &super::target::Target) -> (String, u16) {
    let host = t.extra.get("apiHost").text();
    let port = t.extra.get("apiPort").text().parse::<u16>().unwrap_or(API_PORT);
    (if host.is_empty() { "127.0.0.1".into() } else { host }, port)
}

fn raw(id: &str, method: &str, path: &str, body: &Body, token: Option<&str>, timeout: Duration) -> R<(u16, J)> {
    let (api_host, api_port) = api(id);
    let (ctype, data): (Option<String>, Option<Vec<u8>>) = match body {
        Body::None => (None, None),
        Body::Json(j) => (Some("application/json".into()), Some(j.stringify().into_bytes())),
        Body::Raw(t, d) => (Some(t.clone()), Some(d.clone())),
    };
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {api_host}:{api_port}\r\nConnection: close\r\nAccept: application/json\r\n");
    if let Some(t) = token {
        head.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    if let Some(c) = &ctype {
        head.push_str(&format!("Content-Type: {c}\r\n"));
    }
    if let Some(d) = &data {
        head.push_str(&format!("Content-Length: {}\r\n", d.len()));
    }
    head.push_str("\r\n");
    let mut req = head.into_bytes();
    if let Some(d) = data {
        req.extend_from_slice(&d);
    }
    let answer = host::tunnel_exchange_to(id, &api_host, api_port, &req, timeout).map_err(|e| err(format!("Nginx Proxy Manager is not reachable at {api_host}:{api_port} from the server ({e}). Is the container running?")))?;
    let (status, body) = parse_response(&answer)?;
    let text = String::from_utf8_lossy(&body).into_owned();
    let data = if text.is_empty() { J::Null } else { J::parse(&text).unwrap_or(J::Str(text)) };
    Ok((status, data))
}

fn error_of(status: u16, data: &J) -> String {
    let msg = [data.get("error").get("message"), data.get("message")].iter().find(|v| !v.is_null()).map(|v| v.text()).unwrap_or_else(|| if let J::Str(s) = data { s.chars().take(300).collect() } else { String::new() });
    format!("Nginx Proxy Manager: {}", if msg.is_empty() { format!("HTTP {status}") } else { msg })
}

fn tokens() -> &'static Mutex<HashMap<String, (String, i64)>> {
    static T: OnceLock<Mutex<HashMap<String, (String, i64)>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn forget(id: &str) {
    tokens().lock().remove(id);
}

/// The version of NPM and whether it has a user yet.
pub fn status(id: &str) -> R<(String, bool)> {
    let (st, data) = raw(id, "GET", "/api/", &Body::None, None, Duration::from_secs(15))?;
    if st != 200 {
        return fail(error_of(st, &data));
    }
    let v = data.get("version");
    let version = if v.is_null() { String::new() } else { format!("{}.{}.{}", v.get("major").text(), v.get("minor").text(), v.get("revision").text()) };
    Ok((version, data.get("setup") != &J::Bool(false)))
}

fn login_token(id: &str, identity: &str, secret: &str) -> R<Option<String>> {
    let body = J::obj().with("identity", J::s(identity)).with("secret", J::s(secret));
    let (st, data) = raw(id, "POST", "/api/tokens", &Body::Json(body), None, Duration::from_secs(60))?;
    let token = data.get("token").as_str().to_string();
    if st != 200 || token.is_empty() {
        return Ok(None);
    }
    let expires = parse_iso(data.get("expires").as_str()).unwrap_or(super::now_ms() + 3_600_000);
    tokens().lock().insert(id.to_string(), (token.clone(), expires));
    Ok(Some(token))
}

/// "2025-03-01T12:00:00.000Z" as ms.
pub fn parse_iso(text: &str) -> Option<i64> {
    let (date, rest) = text.split_once('T')?;
    let time: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == ':').collect();
    super::parse_utc(date, &time)
}

/// The saved login (from the Proxy settings of this server): (email, password).
pub type Creds = fn(&str) -> R<Option<(String, String)>>;

fn token(id: &str, creds: Creds) -> R<String> {
    if let Some((t, exp)) = tokens().lock().get(id).cloned() {
        if exp - super::now_ms() > 60_000 {
            return Ok(t);
        }
    }
    let Some((email, password)) = creds(id)? else { return fail("Log in to Nginx Proxy Manager first (Setup tab).") };
    login_token(id, &email, &password)?.ok_or_else(|| err("The saved Nginx Proxy Manager login did not work. Log in again (Setup tab)."))
}

pub fn request(id: &str, creds: Creds, method: &str, path: &str, body: Body, timeout: Duration) -> R<J> {
    let mut res = raw(id, method, path, &body, Some(&token(id, creds)?), timeout)?;
    if res.0 == 401 {
        forget(id);
        res = raw(id, method, path, &body, Some(&token(id, creds)?), timeout)?;
    }
    if !(200..300).contains(&res.0) {
        return fail(error_of(res.0, &res.1));
    }
    Ok(res.1)
}

pub enum Login {
    /// logged in: the e-mail and password to save
    Ok(String, String),
    /// a new e-mail and password are needed first (the message says why)
    NeedNew(String),
}

/// Logs in (and on a first run sets the e-mail and password the user chose).
pub fn login(id: &str, email: &str, password: &str, new_email: &str, new_password: &str) -> R<Login> {
    let name = "Neximus";
    let (_, setup) = status(id)?;
    let (mut email, mut password) = (email.to_string(), password.to_string());
    if !setup {
        if new_email.is_empty() || new_password.is_empty() {
            return Ok(Login::NeedNew("Nginx Proxy Manager has no user yet: choose the e-mail and password of its first administrator.".into()));
        }
        let user = J::obj()
            .with("name", J::s(name))
            .with("nickname", J::s(name))
            .with("email", J::s(new_email))
            .with("roles", J::Arr(vec![J::s("admin")]))
            .with("is_disabled", J::Bool(false))
            .with("auth", J::obj().with("type", J::s("password")).with("secret", J::s(new_password)));
        let (st, data) = raw(id, "POST", "/api/users", &Body::Json(user), None, Duration::from_secs(60))?;
        if st >= 300 {
            return fail(error_of(st, &data));
        }
        email = new_email.into();
        password = new_password.into();
    } else if email.is_empty() || password.is_empty() {
        // first run of an older NPM: the default login works until it is changed
        if login_token(id, DEFAULT_LOGIN.0, DEFAULT_LOGIN.1)?.is_none() {
            return fail("Type the e-mail and password of Nginx Proxy Manager.");
        }
        email = DEFAULT_LOGIN.0.into();
        password = DEFAULT_LOGIN.1.into();
    }
    let Some(token) = login_token(id, &email, &password)? else { return fail("Nginx Proxy Manager did not accept this e-mail and password.") };
    if email == DEFAULT_LOGIN.0 || password == DEFAULT_LOGIN.1 {
        if new_email.is_empty() || new_password.is_empty() || new_password == DEFAULT_LOGIN.1 || new_email == DEFAULT_LOGIN.0 {
            return Ok(Login::NeedNew("This is the default login of Nginx Proxy Manager, which anyone knows. Choose a new e-mail and password now.".into()));
        }
        if new_password.chars().count() < 8 {
            return fail("Choose a password of at least 8 characters.");
        }
        let t = Duration::from_secs(60);
        let (st, me) = raw(id, "GET", "/api/users/me", &Body::None, Some(&token), t)?;
        if !(200..300).contains(&st) {
            return fail(error_of(st, &me));
        }
        let uid = me.get("id").text();
        let pick = |v: &J| if v.truthy() { v.text() } else { name.to_string() };
        let upd = J::obj().with("email", J::s(new_email)).with("name", J::s(pick(me.get("name")))).with("nickname", J::s(pick(me.get("nickname"))));
        let (st, d) = raw(id, "PUT", &format!("/api/users/{uid}"), &Body::Json(upd), Some(&token), t)?;
        if !(200..300).contains(&st) {
            return fail(error_of(st, &d));
        }
        let auth = J::obj().with("type", J::s("password")).with("current", J::s(&password)).with("secret", J::s(new_password));
        let (st, d) = raw(id, "PUT", &format!("/api/users/{uid}/auth"), &Body::Json(auth), Some(&token), t)?;
        if !(200..300).contains(&st) {
            return fail(error_of(st, &d));
        }
        forget(id);
        email = new_email.into();
        password = new_password.into();
        if login_token(id, &email, &password)?.is_none() {
            return fail("The new login was saved in Nginx Proxy Manager but did not work right after. Log in again.");
        }
    }
    Ok(Login::Ok(email, password))
}

// ---------- the API objects ----------

fn npm_id(v: &J) -> f64 {
    v.as_str().strip_prefix("npm:").and_then(|n| n.parse::<f64>().ok()).unwrap_or(0.0)
}

fn yes(v: &J) -> bool {
    matches!(v, J::Bool(true)) || matches!(v, J::Num(n) if *n == 1.0)
}

fn unbracket(h: &str) -> String {
    let h = h.strip_prefix('[').unwrap_or(h);
    h.strip_suffix(']').unwrap_or(h).to_string()
}

fn npm_ssl(item: &J, o: &mut J) {
    o.set("certificate_id", J::n(npm_id(item.get("certificate"))));
    o.set("ssl_forced", item.get("forceSsl").clone());
    o.set("http2_support", item.get("http2").clone());
    o.set("hsts_enabled", item.get("hsts").clone());
    o.set("hsts_subdomains", item.get("hstsSubdomains").clone());
}

pub fn to_npm(item: &J) -> R<J> {
    let kind = item.get("kind").as_str();
    let mut o = J::obj();
    match kind {
        "proxy" => {
            o.set("domain_names", item.get("domains").clone());
            o.set("forward_scheme", item.get("scheme").clone());
            o.set("forward_host", J::s(unbracket(item.get("forwardHost").as_str())));
            o.set("forward_port", item.get("forwardPort").clone());
            o.set("access_list_id", J::n(npm_id(item.get("accessList"))));
            npm_ssl(item, &mut o);
            o.set("caching_enabled", J::Bool(false));
            o.set("block_exploits", item.get("blockExploits").clone());
            o.set("allow_websocket_upgrade", item.get("websockets").clone());
            o.set("advanced_config", item.get("snippet").clone());
            let locs = item.get("locations").arr().iter().map(|l| J::obj().with("path", l.get("path").clone()).with("forward_scheme", l.get("scheme").clone()).with("forward_host", J::s(unbracket(l.get("forwardHost").as_str()))).with("forward_port", l.get("forwardPort").clone()).with("advanced_config", l.get("snippet").clone())).collect();
            o.set("locations", J::Arr(locs));
            o.set("meta", J::obj().with("letsencrypt_agree", J::Bool(false)).with("dns_challenge", J::Bool(false)));
        }
        "redirect" => {
            o.set("domain_names", item.get("domains").clone());
            o.set("forward_scheme", item.get("redirectScheme").clone());
            let to = regex::Regex::new(r"(?i)^https?://").unwrap().replace(item.get("redirectTo").as_str(), "").into_owned();
            o.set("forward_domain_name", J::s(to));
            o.set("forward_http_code", item.get("code").clone());
            o.set("preserve_path", item.get("preservePath").clone());
            o.set("block_exploits", item.get("blockExploits").clone());
            npm_ssl(item, &mut o);
            o.set("advanced_config", item.get("snippet").clone());
            o.set("meta", J::obj());
        }
        "dead" => {
            o.set("domain_names", item.get("domains").clone());
            npm_ssl(item, &mut o);
            o.set("advanced_config", item.get("snippet").clone());
            o.set("meta", J::obj());
        }
        "stream" => {
            o.set("incoming_port", item.get("port").clone());
            o.set("forwarding_host", J::s(unbracket(item.get("forwardHost").as_str())));
            o.set("forwarding_port", item.get("forwardPort").clone());
            o.set("tcp_forwarding", item.get("tcp").clone());
            o.set("udp_forwarding", item.get("udp").clone());
            o.set("meta", J::obj());
        }
        "access" => {
            o.set("name", item.get("name").clone());
            o.set("satisfy_any", item.get("satisfyAny").clone());
            o.set("pass_auth", item.get("passAuth").clone());
            o.set("items", J::Arr(item.get("users").arr().iter().map(|u| J::obj().with("username", u.get("username").clone()).with("password", u.get("password").clone())).collect()));
            o.set("clients", J::Arr(item.get("clients").arr().iter().map(|c| J::obj().with("address", c.get("address").clone()).with("directive", c.get("directive").clone())).collect()));
        }
        _ => return fail(format!("Unknown kind \"{kind}\".")),
    }
    Ok(o)
}

fn ssl_from(o: &J, item: &mut J) {
    let cid = o.get("certificate_id");
    item.set("certificate", J::s(if cid.truthy() { format!("npm:{}", cid.text()) } else { String::new() }));
    item.set("forceSsl", J::Bool(yes(o.get("ssl_forced"))));
    item.set("http2", J::Bool(yes(o.get("http2_support"))));
    item.set("hsts", J::Bool(yes(o.get("hsts_enabled"))));
    item.set("hstsSubdomains", J::Bool(yes(o.get("hsts_subdomains"))));
}

fn or_empty(v: &J) -> J {
    if v.is_null() { J::s("") } else { v.clone() }
}

fn or_arr(v: &J) -> J {
    if v.is_null() { J::Arr(vec![]) } else { v.clone() }
}

pub fn from_npm(kind: &str, o: &J) -> J {
    if kind == "access" {
        return J::obj()
            .with("id", J::s(o.get("id").text()))
            .with("kind", J::s(kind))
            .with("name", or_empty(o.get("name")))
            .with("satisfyAny", J::Bool(yes(o.get("satisfy_any"))))
            .with("passAuth", J::Bool(yes(o.get("pass_auth"))))
            .with("users", J::Arr(o.get("items").arr().iter().map(|u| J::obj().with("username", u.get("username").clone())).collect()))
            .with("clients", J::Arr(o.get("clients").arr().iter().map(|c| J::obj().with("address", c.get("address").clone()).with("directive", c.get("directive").clone())).collect()));
    }
    let mut item = J::obj().with("id", J::s(o.get("id").text())).with("kind", J::s(kind)).with("enabled", J::Bool(o.get("enabled").is_null() || yes(o.get("enabled"))));
    match kind {
        "proxy" => {
            item.set("domains", or_arr(o.get("domain_names")));
            ssl_from(o, &mut item);
            item.set("scheme", J::s(if o.get("forward_scheme").as_str() == "https" { "https" } else { "http" }));
            item.set("forwardHost", or_empty(o.get("forward_host")));
            item.set("forwardPort", o.get("forward_port").clone());
            item.set("websockets", J::Bool(yes(o.get("allow_websocket_upgrade"))));
            item.set("blockExploits", J::Bool(yes(o.get("block_exploits"))));
            let al = o.get("access_list_id");
            item.set("accessList", J::s(if al.truthy() { format!("npm:{}", al.text()) } else { String::new() }));
            item.set("locations", J::Arr(o.get("locations").arr().iter().map(|l| J::obj().with("path", l.get("path").clone()).with("scheme", l.get("forward_scheme").clone()).with("forwardHost", l.get("forward_host").clone()).with("forwardPort", l.get("forward_port").clone()).with("snippet", or_empty(l.get("advanced_config")))).collect()));
            item.set("snippet", or_empty(o.get("advanced_config")));
        }
        "redirect" => {
            item.set("domains", or_arr(o.get("domain_names")));
            ssl_from(o, &mut item);
            item.set("redirectTo", or_empty(o.get("forward_domain_name")));
            item.set("redirectScheme", if o.get("forward_scheme").is_null() { J::s("auto") } else { o.get("forward_scheme").clone() });
            item.set("code", if o.get("forward_http_code").is_null() { J::n(301) } else { o.get("forward_http_code").clone() });
            item.set("preservePath", J::Bool(yes(o.get("preserve_path"))));
            item.set("blockExploits", J::Bool(yes(o.get("block_exploits"))));
            item.set("snippet", or_empty(o.get("advanced_config")));
        }
        "dead" => {
            item.set("domains", or_arr(o.get("domain_names")));
            ssl_from(o, &mut item);
            item.set("snippet", or_empty(o.get("advanced_config")));
        }
        "stream" => {
            item.set("port", o.get("incoming_port").clone());
            item.set("forwardHost", o.get("forwarding_host").clone());
            item.set("forwardPort", o.get("forwarding_port").clone());
            item.set("tcp", J::Bool(yes(o.get("tcp_forwarding"))));
            item.set("udp", J::Bool(yes(o.get("udp_forwarding"))));
        }
        _ => {}
    }
    item
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ports_and_http() {
        assert_eq!(stream_ports("5432/tcp, 25565 53/UDP 5432").unwrap(), vec!["5432/tcp", "25565/tcp", "53/udp"]);
        assert!(stream_ports("80").is_err());
        let (st, body) = parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n").unwrap();
        assert_eq!(st, 200);
        assert_eq!(body, b"{\"a\":1}");
        assert_eq!(deploy_commands(&["5432/tcp".into()])[3], "docker run -d --name neximus-npm --restart unless-stopped -p 80:80 -p 443:443 -p 127.0.0.1:81:81 -p 5432:5432/tcp -v /opt/neximus-npm/data:/data -v /opt/neximus-npm/letsencrypt:/etc/letsencrypt jc21/nginx-proxy-manager:latest");
        assert_eq!(parse_iso("2025-03-01T12:00:00.000Z"), Some(1740830400000));
    }
}
