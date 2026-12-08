//! Cloudflare Tunnel.
//!
//! API mode (a token saved once): a remotely-managed tunnel (`cfd_tunnel`, config_src "cloudflare") with its ingress
//! config, the DNS CNAMEs to <id>.cfargotunnel.com, optional Access applications and policies, WARP private network
//! routes (teamnet) for a whole LAN, and the tunnel token for `cloudflared service install <token>` on the target.
//! The request bodies are built by pure functions (tests compare them with golden JSON); the calls go through a
//! `Transport`, the real one is HTTPS to api.cloudflare.com.
//!
//! Manual mode (no token): config.yml, the credentials-file notes and a script with
//! `cloudflared tunnel login / create / route dns / route ip / run`.
use super::{https, s};
use serde_json::{json, Value};
use std::time::Duration;

pub const API_HOST: &str = "api.cloudflare.com";
pub const API_BASE: &str = "/client/v4";

/// The permissions the API token needs: (where, permission, what for).
pub const PERMISSIONS: &[(&str, &str, &str)] = &[
    ("Account", "Cloudflare Tunnel: Edit", "create, configure, rotate and delete tunnels"),
    ("Account", "Account Settings: Read", "list your account (without it Cloudflare shows the token no account at all)"),
    ("Zone", "Zone: Read", "list your domains to choose from (pick the zones, or All zones)"),
    ("Zone", "DNS: Edit", "the CNAME records of the hostnames (the same zones)"),
    ("Account", "Access: Apps and Policies: Edit", "optional: login in front of a hostname (emails, an email domain, one-time PIN)"),
    ("Account", "Access: Organizations, Identity Providers, and Groups: Edit", "optional: turns on the one-time PIN login method once"),
    ("Account", "Zero Trust: Read", "WARP private network routes (a whole LAN through the tunnel)"),
];

/// Cloudflare lists no account for the token (it lists accounts only with Account Settings: Read).
pub const NO_ACCOUNT: &str = "Cloudflare shows this token no account. Edit the token in the Cloudflare dashboard (My Profile › API Tokens) and add Account › Account Settings › Read (and Zone › Zone › Read), then read it again.";
/// Cloudflare lists no zone for the token (listing zones needs Zone: Read).
pub const NO_ZONES: &str = "Cloudflare lists no domain for this token. Edit the token (My Profile › API Tokens) and add Zone › Zone › Read for your domains (or All zones), then read it again.";

/// The accounts of the zones of a zone list (each zone names its account).
pub fn zone_accounts(v: &Value) -> Vec<Named> {
    let mut out: Vec<Named> = Vec::new();
    for z in v.as_array().map(|a| a.as_slice()).unwrap_or(&[]) {
        let id = s(&z["account"], "id").to_string();
        if !id.is_empty() && !out.iter().any(|a| a.0 == id) {
            out.push((id, s(&z["account"], "name").to_string()));
        }
    }
    out
}

/// What a hostname of the tunnel serves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Ssh,
    Rdp,
    Vnc,
    Http,
    Tcp,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Ssh => "ssh",
            Kind::Rdp => "rdp",
            Kind::Vnc => "vnc",
            Kind::Http => "http",
            Kind::Tcp => "tcp",
        }
    }
    pub fn from_key(k: &str) -> Kind {
        match k {
            "ssh" => Kind::Ssh,
            "rdp" => Kind::Rdp,
            "vnc" => Kind::Vnc,
            "tcp" => Kind::Tcp,
            _ => Kind::Http,
        }
    }
    pub fn default_port(self) -> u16 {
        match self {
            Kind::Ssh => 22,
            Kind::Rdp => 3389,
            Kind::Vnc => 5900,
            Kind::Http => 80,
            Kind::Tcp => 0,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Kind::Ssh => "SSH",
            Kind::Rdp => "RDP",
            Kind::Vnc => "VNC",
            Kind::Http => "Web",
            Kind::Tcp => "TCP",
        }
    }
}

/// One hostname → one service on the target.
#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub kind: Kind,
    pub hostname: String,
    /// e.g. "ssh://localhost:22", "http://localhost:3000"
    pub service: String,
}

impl Rule {
    pub fn new(kind: Kind, hostname: &str, port: u16) -> Rule {
        let service = match kind {
            Kind::Ssh => format!("ssh://localhost:{port}"),
            Kind::Rdp => format!("rdp://localhost:{port}"),
            Kind::Vnc | Kind::Tcp => format!("tcp://localhost:{port}"),
            Kind::Http => format!("http://localhost:{port}"),
        };
        Rule { kind, hostname: hostname.to_string(), service }
    }
    pub fn port(&self) -> u16 {
        self.service.rsplit(':').next().and_then(|p| p.trim_end_matches('/').parse().ok()).unwrap_or(self.kind.default_port())
    }
    pub fn to_json(&self) -> Value {
        json!({ "kind": self.kind.key(), "hostname": self.hostname, "service": self.service })
    }
    pub fn from_json(v: &Value) -> Rule {
        Rule { kind: Kind::from_key(s(v, "kind")), hostname: s(v, "hostname").to_string(), service: s(v, "service").to_string() }
    }
    /// The hostname and service are acceptable for cloudflared.
    pub fn check(&self) -> Result<(), String> {
        if !super::valid_hostname(&self.hostname) || !self.hostname.contains('.') {
            return Err(format!("\"{}\" is not a full hostname (such as ssh.office.example.com).", self.hostname));
        }
        let ok = ["ssh://", "rdp://", "tcp://", "http://", "https://", "unix:", "http_status:"].iter().any(|p| self.service.starts_with(p));
        if !ok {
            return Err(format!("\"{}\" is not a service cloudflared knows (ssh://, rdp://, tcp://, http://, https://).", self.service));
        }
        Ok(())
    }
}

/// How the hostnames of a PC are named.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Naming {
    /// ssh.office.example.com (a second level: the free Universal SSL certificate does not cover it)
    Nested,
    /// office-ssh.example.com (covered by the free Universal SSL certificate)
    Flat,
}

/// The hostname of a service of a PC: Nested "ssh.office.example.com", Flat "office-ssh.example.com".
/// `service` is "ssh", "rdp", "vnc" or a web label like "web3000".
pub fn hostname(naming: Naming, service: &str, pc: &str, domain: &str) -> String {
    match naming {
        Naming::Nested => format!("{service}.{pc}.{domain}"),
        Naming::Flat => format!("{pc}-{service}.{domain}"),
    }
}

/// The rules of a PC: SSH, the remote desktop (RDP or VNC), web ports.
pub fn pc_rules(naming: Naming, pc: &str, domain: &str, ssh: bool, desktop: Option<Kind>, desktop_port: u16, web: &[u16]) -> Vec<Rule> {
    let mut out = Vec::new();
    if ssh {
        out.push(Rule::new(Kind::Ssh, &hostname(naming, "ssh", pc, domain), 22));
    }
    match desktop {
        Some(Kind::Rdp) => out.push(Rule::new(Kind::Rdp, &hostname(naming, "rdp", pc, domain), if desktop_port == 0 { 3389 } else { desktop_port })),
        Some(Kind::Vnc) => out.push(Rule::new(Kind::Vnc, &hostname(naming, "vnc", pc, domain), if desktop_port == 0 { 5900 } else { desktop_port })),
        _ => {}
    }
    for p in web {
        out.push(Rule::new(Kind::Http, &hostname(naming, &format!("web{p}"), pc, domain), *p));
    }
    out
}

// ---------- request bodies (pure) ----------

pub fn tunnel_create_body(name: &str, secret_b64: &str) -> Value {
    json!({ "name": name, "config_src": "cloudflare", "tunnel_secret": secret_b64 })
}

/// The remotely-managed configuration: the ingress (with the catch-all 404 last) and WARP routing.
pub fn config_body(rules: &[Rule], warp: bool) -> Value {
    let mut ingress: Vec<Value> = rules.iter().map(|r| json!({ "hostname": r.hostname, "service": r.service, "originRequest": {} })).collect();
    ingress.push(json!({ "service": "http_status:404" }));
    let mut config = json!({ "ingress": ingress });
    if warp {
        config["warp-routing"] = json!({ "enabled": true });
    }
    json!({ "config": config })
}

/// The rules of a configuration read back from the API (the catch-all left out).
pub fn rules_of_config(result: &Value) -> Vec<Rule> {
    let ingress = result.pointer("/config/ingress").and_then(Value::as_array).cloned().unwrap_or_default();
    ingress
        .iter()
        .filter(|r| !s(r, "hostname").is_empty())
        .map(|r| {
            let service = s(r, "service").to_string();
            let kind = if service.starts_with("ssh://") {
                Kind::Ssh
            } else if service.starts_with("rdp://") {
                Kind::Rdp
            } else if service.starts_with("tcp://") && service.ends_with(":5900") {
                Kind::Vnc
            } else if service.starts_with("tcp://") {
                Kind::Tcp
            } else {
                Kind::Http
            };
            Rule { kind, hostname: s(r, "hostname").to_string(), service }
        })
        .collect()
}

pub fn dns_body(hostname: &str, tunnel_id: &str) -> Value {
    json!({ "type": "CNAME", "name": hostname, "content": format!("{tunnel_id}.cfargotunnel.com"), "proxied": true, "ttl": 1, "comment": "Neximus Remote Access tunnel" })
}

/// Who may log in through an Access application.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Allow {
    pub emails: Vec<String>,
    pub email_domain: String,
    /// the one-time PIN login method (an e-mailed code) is allowed
    pub one_time_pin: bool,
}

impl Allow {
    pub fn is_empty(&self) -> bool {
        self.emails.is_empty() && self.email_domain.is_empty()
    }
    pub fn to_json(&self) -> Value {
        json!({ "emails": self.emails, "emailDomain": self.email_domain, "otp": self.one_time_pin })
    }
    pub fn from_json(v: &Value) -> Allow {
        Allow {
            emails: v["emails"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            email_domain: s(v, "emailDomain").to_string(),
            one_time_pin: super::b(v, "otp"),
        }
    }
}

pub fn access_app_body(name: &str, hostname: &str, idps: &[String]) -> Value {
    let mut app = json!({
        "name": name,
        "domain": hostname,
        "type": "self_hosted",
        "session_duration": "24h",
        "app_launcher_visible": false,
        "auto_redirect_to_identity": idps.len() == 1,
    });
    if !idps.is_empty() {
        app["allowed_idps"] = json!(idps);
    }
    app
}

pub fn access_policy_body(name: &str, allow: &Allow) -> Value {
    let mut include: Vec<Value> = allow.emails.iter().map(|e| json!({ "email": { "email": e } })).collect();
    if !allow.email_domain.is_empty() {
        include.push(json!({ "email_domain": { "domain": allow.email_domain } }));
    }
    json!({ "name": name, "decision": "allow", "include": include, "precedence": 1 })
}

pub fn otp_idp_body() -> Value {
    json!({ "name": "One-time PIN", "type": "onetimepin", "config": {} })
}

pub fn route_body(network: &str, tunnel_id: &str, comment: &str) -> Value {
    json!({ "network": network, "tunnel_id": tunnel_id, "comment": comment })
}

pub fn rotate_body(secret_b64: &str) -> Value {
    json!({ "tunnel_secret": secret_b64 })
}

/// A new 32-byte tunnel secret, base64.
pub fn new_secret() -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(super::random(32))
}

// ---------- the calls ----------

/// Sends one API call and returns the `result` of the Cloudflare envelope.
pub trait Transport: Send + Sync {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String>;
}

/// HTTPS to api.cloudflare.com with a bearer token.
pub struct Live {
    pub token: String,
}

/// The message of a failed envelope: "Authentication error (10000)".
pub fn envelope_error(v: &Value, status: u16) -> String {
    let errs: Vec<String> = v["errors"]
        .as_array()
        .map(|a| a.iter().map(|e| format!("{} ({})", s(e, "message"), e["code"].as_i64().unwrap_or(0))).collect())
        .unwrap_or_default();
    if errs.is_empty() { format!("Cloudflare answered HTTP {status}.") } else { errs.join("; ") }
}

impl Transport for Live {
    fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let data = body.map(|b| b.to_string().into_bytes());
        let mut headers = vec![("Authorization", format!("Bearer {}", self.token))];
        if data.is_some() {
            headers.push(("Content-Type", "application/json".into()));
        }
        let r = https::request(method, API_HOST, &format!("{API_BASE}{path}"), &headers, data.as_deref(), Duration::from_secs(25))?;
        let v = r.json()?;
        if r.status >= 400 || v["success"] == json!(false) {
            return Err(envelope_error(&v, r.status));
        }
        Ok(v["result"].clone())
    }
}

pub struct Api<'a> {
    pub t: &'a dyn Transport,
}

/// An account or a zone: (id, name).
pub type Named = (String, String);

/// A tunnel as the list shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TunnelInfo {
    pub id: String,
    pub name: String,
    /// healthy, degraded, down, inactive
    pub status: String,
    pub created: String,
    pub connections: usize,
    pub colos: Vec<String>,
    pub versions: Vec<String>,
    pub origin_ips: Vec<String>,
}

pub fn tunnel_info(v: &Value) -> TunnelInfo {
    let conns = v["connections"].as_array().cloned().unwrap_or_default();
    let mut colos: Vec<String> = Vec::new();
    let mut versions: Vec<String> = Vec::new();
    let mut ips: Vec<String> = Vec::new();
    for c in &conns {
        let colo = s(c, "colo_name").to_string();
        if !colo.is_empty() && !colos.contains(&colo) {
            colos.push(colo);
        }
        let ver = s(c, "client_version").to_string();
        if !ver.is_empty() && !versions.contains(&ver) {
            versions.push(ver);
        }
        let ip = s(c, "origin_ip").to_string();
        if !ip.is_empty() && !ips.contains(&ip) {
            ips.push(ip);
        }
    }
    TunnelInfo {
        id: s(v, "id").to_string(),
        name: s(v, "name").to_string(),
        status: s(v, "status").to_string(),
        created: s(v, "created_at").to_string(),
        connections: conns.iter().filter(|c| !super::b(c, "is_pending_reconnect")).count(),
        colos,
        versions,
        origin_ips: ips,
    }
}

fn named_list(v: &Value) -> Vec<Named> {
    v.as_array().map(|a| a.iter().map(|x| (s(x, "id").to_string(), s(x, "name").to_string())).collect()).unwrap_or_default()
}

/// What `provision` made, to save with the tunnel (so Delete can remove it again).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Made {
    pub tunnel_id: String,
    pub token: String,
    /// (hostname, DNS record id)
    pub dns: Vec<(String, String)>,
    /// (hostname, Access app id)
    pub apps: Vec<(String, String)>,
    /// (network, route id)
    pub routes: Vec<(String, String)>,
    /// what did not work but did not stop the rest
    pub warnings: Vec<String>,
}

impl Made {
    pub fn to_json(&self) -> Value {
        let pairs = |v: &Vec<(String, String)>, a: &str, b: &str| -> Value { Value::Array(v.iter().map(|(x, y)| json!({ a: x, b: y })).collect()) };
        json!({
            "tunnelId": self.tunnel_id,
            "dns": pairs(&self.dns, "hostname", "id"),
            "apps": pairs(&self.apps, "hostname", "id"),
            "routes": pairs(&self.routes, "network", "id"),
        })
    }
    pub fn from_json(v: &Value) -> Made {
        let pairs = |key: &str, a: &str| -> Vec<(String, String)> { v[key].as_array().map(|x| x.iter().map(|p| (s(p, a).to_string(), s(p, "id").to_string())).collect()).unwrap_or_default() };
        Made { tunnel_id: s(v, "tunnelId").to_string(), token: String::new(), dns: pairs("dns", "hostname"), apps: pairs("apps", "hostname"), routes: pairs("routes", "network"), warnings: Vec::new() }
    }
}

/// What to make.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub account: String,
    pub zone: String,
    pub name: String,
    pub rules: Vec<Rule>,
    /// WARP private network routes (LAN subnets)
    pub networks: Vec<String>,
    /// an Access application in front of each hostname
    pub access: Option<Allow>,
}

impl<'a> Api<'a> {
    pub fn verify(&self) -> Result<String, String> {
        let r = self.t.call("GET", "/user/tokens/verify", None)?;
        Ok(s(&r, "status").to_string())
    }
    pub fn accounts(&self) -> Result<Vec<Named>, String> {
        Ok(named_list(&self.t.call("GET", "/accounts?per_page=50", None)?))
    }
    /// The accounts of the token, never empty: Cloudflare lists accounts only to a token with Account Settings:
    /// Read, so without it the accounts of its zones count (with Zone: Read); Err (NO_ACCOUNT) when neither works.
    pub fn usable_accounts(&self) -> Result<Vec<Named>, String> {
        let list = self.accounts()?;
        if !list.is_empty() {
            return Ok(list);
        }
        let from_zones = self.t.call("GET", "/zones?per_page=50", None).map(|v| zone_accounts(&v)).unwrap_or_default();
        if from_zones.is_empty() {
            return Err(NO_ACCOUNT.into());
        }
        Ok(from_zones)
    }
    /// The zones of an account, and why there are none (a failed call or an empty list: Zone: Read is missing).
    pub fn zones_or_why(&self, account: &str) -> (Vec<Named>, Option<String>) {
        match self.all_zones(account) {
            Ok(l) if l.is_empty() => (l, Some(NO_ZONES.to_string())),
            Ok(l) => (l, None),
            Err(e) => (Vec::new(), Some(format!("{NO_ZONES} ({e})"))),
        }
    }
    pub fn zones(&self, account: &str) -> Result<Vec<Named>, String> {
        Ok(named_list(&self.t.call("GET", &format!("/zones?per_page=50&account.id={account}"), None)?))
    }
    pub fn tunnels(&self, account: &str) -> Result<Vec<TunnelInfo>, String> {
        let r = self.t.call("GET", &format!("/accounts/{account}/cfd_tunnel?is_deleted=false&per_page=100"), None)?;
        Ok(r.as_array().map(|a| a.iter().map(tunnel_info).collect()).unwrap_or_default())
    }
    pub fn tunnel(&self, account: &str, id: &str) -> Result<TunnelInfo, String> {
        Ok(tunnel_info(&self.t.call("GET", &format!("/accounts/{account}/cfd_tunnel/{id}"), None)?))
    }
    pub fn token(&self, account: &str, id: &str) -> Result<String, String> {
        let r = self.t.call("GET", &format!("/accounts/{account}/cfd_tunnel/{id}/token"), None)?;
        r.as_str().map(String::from).ok_or_else(|| "Cloudflare gave no tunnel token.".into())
    }
    pub fn config(&self, account: &str, id: &str) -> Result<Vec<Rule>, String> {
        Ok(rules_of_config(&self.t.call("GET", &format!("/accounts/{account}/cfd_tunnel/{id}/configurations"), None)?))
    }
    pub fn put_config(&self, account: &str, id: &str, rules: &[Rule], warp: bool) -> Result<(), String> {
        self.t.call("PUT", &format!("/accounts/{account}/cfd_tunnel/{id}/configurations"), Some(&config_body(rules, warp))).map(|_| ())
    }
    pub fn add_dns(&self, zone: &str, hostname: &str, tunnel_id: &str) -> Result<String, String> {
        let r = self.t.call("POST", &format!("/zones/{zone}/dns_records"), Some(&dns_body(hostname, tunnel_id)))?;
        Ok(s(&r, "id").to_string())
    }
    /// The id of the one-time PIN login method, made when the account has none.
    pub fn otp_idp(&self, account: &str) -> Result<String, String> {
        let list = self.t.call("GET", &format!("/accounts/{account}/access/identity_providers"), None)?;
        if let Some(found) = list.as_array().and_then(|a| a.iter().find(|x| s(x, "type") == "onetimepin")) {
            return Ok(s(found, "id").to_string());
        }
        let r = self.t.call("POST", &format!("/accounts/{account}/access/identity_providers"), Some(&otp_idp_body()))?;
        Ok(s(&r, "id").to_string())
    }
    pub fn add_access_app(&self, account: &str, name: &str, rule: &Rule, allow: &Allow, idps: &[String]) -> Result<String, String> {
        let app = self.t.call("POST", &format!("/accounts/{account}/access/apps"), Some(&access_app_body(name, &rule.hostname, idps)))?;
        let id = s(&app, "id").to_string();
        self.t.call("POST", &format!("/accounts/{account}/access/apps/{id}/policies"), Some(&access_policy_body(&format!("{name}: allowed people"), allow)))?;
        Ok(id)
    }
    pub fn add_route(&self, account: &str, network: &str, tunnel_id: &str, comment: &str) -> Result<String, String> {
        let r = self.t.call("POST", &format!("/accounts/{account}/teamnet/routes"), Some(&route_body(network, tunnel_id, comment)))?;
        Ok(s(&r, "id").to_string())
    }

    /// Creates the tunnel, its config, the DNS records, the Access apps and the routes, and fetches the token.
    /// `progress` is told each step. Steps after the tunnel that fail become warnings.
    pub fn provision(&self, plan: &Plan, progress: &dyn Fn(&str)) -> Result<Made, String> {
        let mut made = Made::default();
        progress("Creating the tunnel…");
        let r = self.t.call("POST", &format!("/accounts/{}/cfd_tunnel", plan.account), Some(&tunnel_create_body(&plan.name, &new_secret())))?;
        made.tunnel_id = s(&r, "id").to_string();
        if made.tunnel_id.is_empty() {
            return Err("Cloudflare made no tunnel id.".into());
        }
        progress("Writing the ingress rules…");
        self.put_config(&plan.account, &made.tunnel_id, &plan.rules, !plan.networks.is_empty())?;
        for rule in &plan.rules {
            progress(&format!("DNS: {}…", rule.hostname));
            match self.add_dns(&plan.zone, &rule.hostname, &made.tunnel_id) {
                Ok(id) => made.dns.push((rule.hostname.clone(), id)),
                Err(e) => made.warnings.push(format!("DNS {}: {e}", rule.hostname)),
            }
        }
        if let Some(allow) = plan.access.as_ref().filter(|a| !a.is_empty()) {
            let idps = if allow.one_time_pin {
                match self.otp_idp(&plan.account) {
                    Ok(id) => vec![id],
                    Err(e) => {
                        made.warnings.push(format!("One-time PIN: {e}"));
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            for rule in &plan.rules {
                progress(&format!("Access: {}…", rule.hostname));
                match self.add_access_app(&plan.account, &format!("{} {}", plan.name, rule.kind.label()), rule, allow, &idps) {
                    Ok(id) => made.apps.push((rule.hostname.clone(), id)),
                    Err(e) => made.warnings.push(format!("Access {}: {e}", rule.hostname)),
                }
            }
        }
        for net in &plan.networks {
            progress(&format!("WARP route {net}…"));
            match self.add_route(&plan.account, net, &made.tunnel_id, &format!("Neximus: LAN of {}", plan.name)) {
                Ok(id) => made.routes.push((net.clone(), id)),
                Err(e) => made.warnings.push(format!("Route {net}: {e}")),
            }
        }
        progress("Getting the tunnel token…");
        made.token = self.token(&plan.account, &made.tunnel_id)?;
        Ok(made)
    }

    /// A new secret for the tunnel (the old token stops working) and the new token.
    pub fn rotate(&self, account: &str, id: &str) -> Result<String, String> {
        self.t.call("PATCH", &format!("/accounts/{account}/cfd_tunnel/{id}"), Some(&rotate_body(&new_secret())))?;
        self.token(account, id)
    }

    /// Removes what `provision` made (what is already gone is not an error), then the tunnel.
    pub fn remove(&self, account: &str, zone: &str, made: &Made) -> Result<Vec<String>, String> {
        let mut warnings = Vec::new();
        for (net, id) in &made.routes {
            if let Err(e) = self.t.call("DELETE", &format!("/accounts/{account}/teamnet/routes/{id}"), None) {
                warnings.push(format!("Route {net}: {e}"));
            }
        }
        for (host, id) in &made.apps {
            if let Err(e) = self.t.call("DELETE", &format!("/accounts/{account}/access/apps/{id}"), None) {
                warnings.push(format!("Access {host}: {e}"));
            }
        }
        for (host, id) in &made.dns {
            if let Err(e) = self.t.call("DELETE", &format!("/zones/{zone}/dns_records/{id}"), None) {
                warnings.push(format!("DNS {host}: {e}"));
            }
        }
        let _ = self.t.call("DELETE", &format!("/accounts/{account}/cfd_tunnel/{}/connections", made.tunnel_id), None);
        self.t.call("DELETE", &format!("/accounts/{account}/cfd_tunnel/{}", made.tunnel_id), None)?;
        Ok(warnings)
    }

    /// Changes the hostnames of a tunnel: the new config, DNS records for the new hostnames, and (when
    /// `drop_old_dns`) removes the records of hostnames that are gone. Returns the updated `made`.
    ///
    /// The tunnel may be shared with the Proxy menu (src/netops/tunnel.rs) or edited in the dashboard: only the
    /// hostnames of `made` and of `rules` are replaced, the other rules (with their origin settings) and the
    /// catch-all stay as they are.
    pub fn edit_ingress(&self, account: &str, zone: &str, mut made: Made, rules: &[Rule], warp: bool) -> Result<Made, String> {
        let mut config = self.config_raw(account, &made.tunnel_id)?;
        let current: Vec<Value> = config["ingress"].as_array().cloned().unwrap_or_default();
        let ours: Vec<String> = made.dns.iter().map(|d| d.0.clone()).collect();
        let wanted: Vec<&str> = rules.iter().map(|r| r.hostname.as_str()).collect();
        // hostnames another menu routed already: their DNS records exist
        let elsewhere: Vec<String> = current.iter().map(|r| s(r, "hostname").to_string()).filter(|h| !h.is_empty() && !ours.contains(h)).collect();
        let add: Vec<Value> = rules
            .iter()
            .map(|r| {
                current
                    .iter()
                    .find(|c| s(c, "hostname") == r.hostname && s(c, "service") == r.service && s(c, "path").is_empty())
                    .cloned()
                    .unwrap_or_else(|| json!({ "hostname": r.hostname, "service": r.service, "originRequest": {} }))
            })
            .collect();
        let ingress = merge_ingress(&current, |c| {
            let h = s(c, "hostname");
            !h.is_empty() && (ours.iter().any(|o| o == h) || wanted.contains(&h))
        }, add);
        if !config.is_object() {
            config = json!({});
        }
        config["ingress"] = Value::Array(ingress);
        if warp {
            config["warp-routing"] = json!({ "enabled": true });
        } else if let Some(o) = config.as_object_mut() {
            o.remove("warp-routing");
        }
        self.put_config_raw(account, &made.tunnel_id, &config)?;
        let keep: Vec<&str> = rules.iter().map(|r| r.hostname.as_str()).collect();
        let mut dns = Vec::new();
        for (host, id) in made.dns.drain(..) {
            if keep.contains(&host.as_str()) {
                dns.push((host, id));
            } else if let Err(e) = self.t.call("DELETE", &format!("/zones/{zone}/dns_records/{id}"), None) {
                made.warnings.push(format!("DNS {host}: {e}"));
            }
        }
        for r in rules {
            if !dns.iter().any(|(h, _)| *h == r.hostname) && !elsewhere.contains(&r.hostname) {
                match self.add_dns(zone, &r.hostname, &made.tunnel_id) {
                    Ok(id) => dns.push((r.hostname.clone(), id)),
                    Err(e) => made.warnings.push(format!("DNS {}: {e}", r.hostname)),
                }
            }
        }
        made.dns = dns;
        Ok(made)
    }

    // ---------- shared with the Proxy menu (src/netops/tunnel.rs) ----------

    /// The remotely-managed configuration as Cloudflare keeps it (the `config` object, `{}` when there is none).
    pub fn config_raw(&self, account: &str, id: &str) -> Result<Value, String> {
        let r = self.t.call("GET", &format!("/accounts/{account}/cfd_tunnel/{id}/configurations"), None)?;
        Ok(match r.get("config") {
            Some(c) if c.is_object() => c.clone(),
            _ => json!({}),
        })
    }

    pub fn put_config_raw(&self, account: &str, id: &str, config: &Value) -> Result<(), String> {
        self.t.call("PUT", &format!("/accounts/{account}/cfd_tunnel/{id}/configurations"), Some(&json!({ "config": config }))).map(|_| ())
    }

    /// A new remotely-managed tunnel (its config and token are separate calls): its id.
    pub fn create_tunnel(&self, account: &str, name: &str) -> Result<String, String> {
        let r = self.t.call("POST", &format!("/accounts/{account}/cfd_tunnel"), Some(&tunnel_create_body(name, &new_secret())))?;
        let id = s(&r, "id").to_string();
        if id.is_empty() {
            return Err("Cloudflare made no tunnel id.".into());
        }
        Ok(id)
    }

    /// The zones of the token (of one account when `account` is given).
    pub fn all_zones(&self, account: &str) -> Result<Vec<Named>, String> {
        let filter = if account.is_empty() { String::new() } else { format!("&account.id={account}") };
        Ok(named_list(&self.t.call("GET", &format!("/zones?per_page=50{filter}"), None)?))
    }

    /// The DNS records of one name in a zone.
    pub fn dns_records(&self, zone: &str, name: &str) -> Result<Vec<Value>, String> {
        let r = self.t.call("GET", &format!("/zones/{zone}/dns_records?name={name}"), None)?;
        Ok(r.as_array().cloned().unwrap_or_default())
    }

    pub fn add_dns_body(&self, zone: &str, body: &Value) -> Result<String, String> {
        let r = self.t.call("POST", &format!("/zones/{zone}/dns_records"), Some(body))?;
        Ok(s(&r, "id").to_string())
    }

    pub fn update_dns(&self, zone: &str, record_id: &str, body: &Value) -> Result<(), String> {
        self.t.call("PUT", &format!("/zones/{zone}/dns_records/{record_id}"), Some(body)).map(|_| ())
    }

    pub fn delete_dns(&self, zone: &str, record_id: &str) -> Result<(), String> {
        self.t.call("DELETE", &format!("/zones/{zone}/dns_records/{record_id}"), None).map(|_| ())
    }
}

/// What a tunnel's CNAME records point to.
pub fn tunnel_cname(tunnel_id: &str) -> String {
    format!("{tunnel_id}.cfargotunnel.com")
}

/// The proxied CNAME of a hostname to a tunnel, with the comment that says who made it.
pub fn dns_body_for(hostname: &str, tunnel_id: &str, comment: &str) -> Value {
    json!({ "type": "CNAME", "name": hostname, "content": tunnel_cname(tunnel_id), "proxied": true, "ttl": 1, "comment": comment })
}

/// The final catch-all of an ingress list: a rule for every hostname and path.
pub fn is_catch_all(rule: &Value) -> bool {
    s(rule, "hostname").is_empty() && s(rule, "path").is_empty()
}

/// An ingress list changed by one menu without touching the rules of the others: the rules `drop` picks are left
/// out, `add` goes after the rest, and the catch-all stays last (`http_status:404` when there was none).
pub fn merge_ingress(current: &[Value], drop: impl Fn(&Value) -> bool, add: Vec<Value>) -> Vec<Value> {
    let catch_all = current.iter().rev().find(|r| is_catch_all(r)).cloned().unwrap_or_else(|| json!({ "service": "http_status:404" }));
    let mut out: Vec<Value> = current.iter().filter(|r| !is_catch_all(r) && !drop(r)).cloned().collect();
    out.extend(add);
    out.push(catch_all);
    out
}

// ---------- the client side ----------

/// `cloudflared access …` that makes a remote service a local port: (args).
pub fn access_args(kind: Kind, hostname: &str, local_port: u16) -> Vec<String> {
    match kind {
        Kind::Rdp => vec!["access".into(), "rdp".into(), "--hostname".into(), hostname.into(), "--url".into(), format!("rdp://localhost:{local_port}")],
        _ => vec!["access".into(), "tcp".into(), "--hostname".into(), hostname.into(), "--url".into(), format!("localhost:{local_port}")],
    }
}

/// The ProxyCommand of an SSH server reached through the tunnel.
pub fn ssh_proxy_args() -> String {
    "-o ProxyCommand=\"cloudflared access ssh --hostname %h\"".into()
}

/// The trycloudflare.com address a quick tunnel prints.
pub fn quick_tunnel_url(line: &str) -> Option<String> {
    let re = regex::Regex::new(r"https://[a-z0-9-]+\.trycloudflare\.com").ok()?;
    re.find(line).map(|m| m.as_str().to_string())
}

// ---------- manual mode ----------

/// config.yml of a locally-managed tunnel.
pub fn config_yml(tunnel: &str, credentials_file: &str, rules: &[Rule], warp: bool) -> String {
    let mut out = format!("# Cloudflare Tunnel made by Neximus Remote Access\ntunnel: {tunnel}\ncredentials-file: {credentials_file}\n\ningress:\n");
    for r in rules {
        out.push_str(&format!("  - hostname: {}\n    service: {}\n", r.hostname, r.service));
    }
    out.push_str("  - service: http_status:404\n");
    if warp {
        out.push_str("\nwarp-routing:\n  enabled: true\n");
    }
    out
}

/// A bash script for a tunnel made by hand on the target (Linux / macOS): log in, create, route, write the
/// config and run it as a service.
pub fn manual_script(name: &str, rules: &[Rule], networks: &[String]) -> String {
    let q = super::sq;
    let mut s = String::new();
    s.push_str("#!/usr/bin/env bash\n# Cloudflare Tunnel made by hand (no API token): run this on the target PC as your user.\nset -euo pipefail\n\n");
    s.push_str(&format!("NAME={}\nDIR=\"$HOME/.cloudflared\"\nmkdir -p \"$DIR\"\n\n", q(name)));
    s.push_str("command -v cloudflared >/dev/null || { echo 'Install cloudflared first (see the README).'; exit 1; }\n\n");
    s.push_str("echo '1/5 Log in to Cloudflare: a browser opens; pick the zone (domain) of the hostnames.'\n");
    s.push_str("[ -f \"$DIR/cert.pem\" ] || cloudflared tunnel login\n\n");
    s.push_str("echo '2/5 Create the tunnel (once).'\n");
    s.push_str("cloudflared tunnel list --name \"$NAME\" --output json 2>/dev/null | grep -q '\"id\"' || cloudflared tunnel create \"$NAME\"\n");
    s.push_str("TUNNEL_ID=$(cloudflared tunnel list --name \"$NAME\" --output json | grep -o '\"id\":\"[^\"]*\"' | head -1 | cut -d'\"' -f4)\n");
    s.push_str("[ -n \"$TUNNEL_ID\" ] || { echo 'The tunnel id was not found.'; exit 1; }\necho \"   tunnel id: $TUNNEL_ID\"\n\n");
    s.push_str("echo '3/5 Route the hostnames to the tunnel (CNAME records).'\n");
    for r in rules {
        s.push_str(&format!("cloudflared tunnel route dns --overwrite-dns \"$NAME\" {}\n", q(&r.hostname)));
    }
    for n in networks {
        s.push_str(&format!("cloudflared tunnel route ip add {} \"$NAME\" || true\n", q(n)));
    }
    s.push_str("\necho '4/5 Write the configuration.'\ncat > \"$DIR/config.yml\" <<EOF\n");
    s.push_str(&config_yml("$TUNNEL_ID", "$DIR/$TUNNEL_ID.json", rules, !networks.is_empty()));
    s.push_str("EOF\n\n");
    s.push_str("echo '5/5 Run it as a service (asks for your password once).'\n");
    s.push_str("if [ \"$(uname)\" = Darwin ]; then\n  sudo cloudflared --config \"$DIR/config.yml\" service install\nelse\n  sudo mkdir -p /etc/cloudflared\n  sudo cp \"$DIR/config.yml\" /etc/cloudflared/config.yml\n  sudo cp \"$DIR/$TUNNEL_ID.json\" /etc/cloudflared/\n  sudo sed -i \"s#$DIR/$TUNNEL_ID.json#/etc/cloudflared/$TUNNEL_ID.json#\" /etc/cloudflared/config.yml\n  sudo cloudflared service install || true\n  sudo systemctl enable --now cloudflared\nfi\n");
    s.push_str("echo 'Done. Check with: cloudflared tunnel info \"$NAME\"'\n");
    s
}

/// What to know about the credentials file of a tunnel made by hand.
pub const CREDENTIALS_NOTE: &str = "`cloudflared tunnel create` writes the credentials file ~/.cloudflared/<TUNNEL-ID>.json: it is the secret of the tunnel (anyone with it can run the tunnel). Keep it on the target PC only, readable by its owner (chmod 600). `cloudflared tunnel login` writes ~/.cloudflared/cert.pem, the right to create tunnels and DNS records in that zone: delete it once the tunnel exists if nobody else should create tunnels from that PC.";

/// The note about WARP on the viewer side, for a whole LAN through the tunnel.
pub const WARP_NOTE: &str = "To reach a whole LAN through the tunnel, the viewer's machine runs the Cloudflare WARP client (warp-cli or the Cloudflare One app), enrolled in your Zero Trust organisation (warp-cli registration new <team>). In Zero Trust > Settings > WARP Client > Device settings > Split Tunnels, remove the LAN range (such as 192.168.0.0/16) from the Exclude list, or switch to Include mode with only that range: by default WARP leaves private ranges out of the tunnel.";
