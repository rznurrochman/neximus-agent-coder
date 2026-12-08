//! The Proxy menu's server side (legacy/server/proxy.js), on the engine the server already has: detect.rs finds
//! nginx, OpenResty, Caddy, cloudflared and Nginx Proxy Manager on the server or in containers, and the menu works
//! on the one the user picked (settings `target`) or the one that serves 80/443. nginx and OpenResty go through
//! nginx.rs (Neximus's own files, plus the server blocks of configs it did not write, edited in place with
//! `-t` before every reload), Nginx Proxy Manager through its API (npm.rs), Caddy and Cloudflare Tunnel through
//! their own modules. The page sees the same items on every engine: proxy / redirect / dead (404) / static hosts,
//! streams, access lists, certificates. What Neximus keeps per server (target, Let's Encrypt e-mail, Cloudflare
//! token, NPM login) is in the data file's meta table ("proxy:<host id>"); the token and the NPM password are
//! encrypted. Long work (installs, certificates, the NPM deploy) runs as jobs the page follows.
use super::detect::{self, Detected};
use super::json::J;
use super::nginx::{self as ng, Cert, Overview};
use super::npm::{self, Body};
use super::target::{Engine, Target};
use super::{err, fail, Fail, R};
use parking_lot::Mutex;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const UNDECRYPTABLE: &str = "The saved password could not be decrypted here (it was saved by another user or on another machine). Save it again, or restore a Neximus backup with its passphrase.";

// ---------- jobs (shared with the Sites menu) ----------

#[derive(Debug, Clone, Default)]
pub struct Job {
    pub id: String,
    pub host: String,
    pub title: String,
    pub command: String,
    /// running | done | failed
    pub state: String,
    pub output: String,
    pub error: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub needs_sudo: bool,
    pub result: String,
}

fn jobs() -> &'static Mutex<HashMap<String, Job>> {
    static J: OnceLock<Mutex<HashMap<String, Job>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Appends to a running job's output (what a deploy prints as it goes).
#[derive(Clone)]
pub struct JobLog(Arc<String>);

impl JobLog {
    pub fn log(&self, text: &str) {
        if let Some(j) = jobs().lock().get_mut(self.0.as_str()) {
            j.output.push_str(text);
            if j.output.len() > 400_000 {
                j.output = ng::tail_chars(&j.output, 400_000);
            }
        }
    }

    pub fn output(&self) -> String {
        jobs().lock().get(self.0.as_str()).map(|j| j.output.clone()).unwrap_or_default()
    }
}

/// Starts `run` in its own thread; it returns (output, result). The job is kept 30 minutes after it ends.
pub fn start_job(host: &str, title: &str, command: &str, run: impl FnOnce(JobLog) -> R<(String, String)> + Send + 'static) -> Job {
    let job = Job { id: super::random_hex(6), host: host.into(), title: title.into(), command: command.into(), state: "running".into(), started_at: super::now_ms(), ..Default::default() };
    jobs().lock().insert(job.id.clone(), job.clone());
    let id = job.id.clone();
    std::thread::spawn(move || {
        let res = run(JobLog(Arc::new(id.clone())));
        let mut all = jobs().lock();
        if let Some(j) = all.get_mut(&id) {
            match res {
                Ok((output, result)) => {
                    j.state = "done".into();
                    if !output.is_empty() {
                        j.output = output;
                    }
                    j.result = result;
                }
                Err(e) => {
                    j.state = "failed".into();
                    j.error = e.to_string();
                    if !e.output().is_empty() {
                        j.output = e.output().to_string();
                    }
                    j.needs_sudo = matches!(e, Fail::Sudo(_));
                }
            }
            j.ended_at = Some(super::now_ms());
        }
        let now = super::now_ms();
        all.retain(|_, j| j.ended_at.is_none_or(|t| now - t < 30 * 60_000));
    });
    job
}

pub fn job(id: &str) -> Option<Job> {
    jobs().lock().get(id).cloned()
}

/// Every job kept (running, and ended in the last 30 minutes): Background tasks lists them.
pub fn jobs_list() -> Vec<Job> {
    jobs().lock().values().cloned().collect()
}

// ---------- settings ----------

pub fn settings(id: &str) -> J {
    super::get_meta(&format!("proxy:{id}"))
}

fn save_settings(id: &str, patch: &J) -> J {
    let next = settings(id).merge(patch);
    super::set_meta(&format!("proxy:{id}"), &next);
    next
}

/// What the page may see of the settings (never the token or the NPM password).
#[derive(Debug, Clone, Default)]
pub struct Public {
    /// the old name of the engine ("native" = nginx, "npm"), kept for older pages
    pub mode: String,
    /// the target the user picked ("" = chosen by itself)
    pub target: String,
    pub email: String,
    pub has_cloudflare_token: bool,
    pub npm_email: String,
    pub npm_logged_in: bool,
    pub npm_ports: Vec<String>,
}

pub fn public_settings(id: &str) -> Public {
    let s = settings(id);
    Public {
        mode: s.get("mode").text(),
        target: s.get("target").text(),
        email: s.get("email").text(),
        has_cloudflare_token: s.get("cloudflareTokenEnc").truthy(),
        npm_email: s.get("npmEmail").text(),
        npm_logged_in: s.get("npmPasswordEnc").truthy(),
        npm_ports: s.get("npmPorts").strs(),
    }
}

#[derive(Default)]
pub struct SettingsInput {
    pub mode: Option<String>,
    pub target: Option<String>,
    pub email: Option<String>,
    pub cloudflare_token: Option<String>,
    pub npm_ports: Option<String>,
    pub forget_npm: bool,
}

/// The old `mode` of a target (what older pages and the desktop Setup tab read).
pub fn mode_of(target_id: &str) -> String {
    match target_id.split('@').next().unwrap_or("") {
        "nginx" | "openresty" => "native".into(),
        "" => String::new(),
        other => other.to_string(),
    }
}

/// A target id as the page sends it: "nginx@host", "caddy@docker:web-1" (or "" for automatic).
pub fn check_target_id(t: &str) -> R<String> {
    let t = t.trim();
    if t.is_empty() {
        return Ok(String::new());
    }
    let ok = regex::Regex::new(r"^(nginx|openresty|caddy|npm|tunnel)@(host|(docker|podman):[A-Za-z0-9][A-Za-z0-9_.-]{0,127})$").unwrap().is_match(t);
    if !ok {
        return fail(format!("\"{t}\" is not an engine of this server."));
    }
    Ok(t.to_string())
}

/// The target an old `mode` stands for: native = nginx on the server; npm = an Nginx Proxy Manager, picked by
/// detection (Neximus's own container first), so "" here.
pub fn target_of_mode(m: &str) -> R<String> {
    Ok(match m {
        "native" => "nginx@host".to_string(),
        "npm" | "" => String::new(),
        other => match Engine::from_key(other) {
            Some(e) => format!("{}@host", e.key()),
            None => return fail("Unknown mode."),
        },
    })
}

pub fn update_settings(id: &str, input: SettingsInput) -> R<Public> {
    let mut patch = J::obj();
    if let Some(m) = input.mode {
        patch.set("target", J::Str(target_of_mode(&m)?));
        patch.set("mode", J::Str(m));
    }
    if let Some(t) = input.target {
        let t = check_target_id(&t)?;
        patch.set("mode", J::Str(mode_of(&t)));
        patch.set("target", J::Str(t));
    }
    if let Some(e) = input.email {
        patch.set("email", J::Str(ng::email(&J::Str(e), false)?));
    }
    if let Some(t) = input.cloudflare_token {
        let t = t.trim().to_string();
        if !t.is_empty() && !regex::Regex::new(r"^[A-Za-z0-9_-]{20,200}$").unwrap().is_match(&t) {
            return fail("That does not look like a Cloudflare API token.");
        }
        patch.set("cloudflareTokenEnc", J::Str(if t.is_empty() { String::new() } else { crate::secrets::protect(&t).map_err(err)? }));
    }
    if let Some(p) = input.npm_ports {
        patch.set("npmPorts", npm::stream_ports(&p)?.into());
    }
    if input.forget_npm {
        patch.set("npmEmail", J::s(""));
        patch.set("npmPasswordEnc", J::s(""));
    }
    save_settings(id, &patch);
    if input.forget_npm {
        npm::forget(id);
    }
    Ok(public_settings(id))
}

fn cloudflare_token(id: &str) -> R<String> {
    let enc = settings(id).get("cloudflareTokenEnc").text();
    if enc.is_empty() {
        return fail("Save a Cloudflare API token first (Setup tab): it needs the Zone > DNS > Edit permission.");
    }
    crate::secrets::unprotect(&enc).map_err(|_| err(UNDECRYPTABLE))
}

fn creds(id: &str) -> R<Option<(String, String)>> {
    let s = settings(id);
    let (email, enc) = (s.get("npmEmail").text(), s.get("npmPasswordEnc").text());
    if email.is_empty() || enc.is_empty() {
        return Ok(None);
    }
    Ok(Some((email, crate::secrets::unprotect(&enc).map_err(|_| err(UNDECRYPTABLE))?)))
}

fn npm_req(id: &str, method: &str, path: &str, body: Body) -> R<J> {
    npm::request(id, creds, method, path, body, Duration::from_secs(60))
}

// ---------- the engine the menu works on ----------

/// Everything found on the server (detect.rs), kept 30 seconds.
pub fn detected(id: &str, fresh: bool) -> R<Detected> {
    detect::detect(id, fresh)
}

/// The chosen target's id: the saved one while it is there, else the one detection picks (None: nothing to pick).
pub fn chosen_id(id: &str, d: &Detected) -> Option<String> {
    let s = settings(id);
    detect::choose(d, &s.get("target").text(), &s.get("mode").text())
}

/// The engine the menu works on. Old settings with mode "native" keep working on the server's nginx even when
/// detection does not see one yet (it is being installed).
pub fn chosen(id: &str) -> R<Target> {
    let d = detected(id, false)?;
    if let Some(t) = chosen_id(id, &d).and_then(|t| d.get(&t).map(|f| f.target.clone())) {
        if t.engine == Engine::Npm {
            let (h, p) = npm::api_of(&t);
            npm::set_api(id, &h, p);
        }
        return Ok(t);
    }
    if settings(id).get("mode").as_str() == "native" {
        return Ok(Target::default());
    }
    fail("Choose how this server is managed first (Setup tab).")
}

/// The nginx to set up or install on: the chosen one when it is an nginx, else the server's own.
fn nginx_target(id: &str) -> Target {
    match chosen(id) {
        Ok(t) if matches!(t.engine, Engine::Nginx | Engine::OpenResty) => t,
        _ => detected(id, false).ok().and_then(|d| d.found.iter().find(|f| f.target.engine == Engine::Nginx && !f.target.in_container()).map(|f| f.target.clone())).unwrap_or_default(),
    }
}

fn is_nginx(t: &Target) -> bool {
    matches!(t.engine, Engine::Nginx | Engine::OpenResty)
}

/// Engines whose code the lead merges in from the other work packages (WP-P2 Caddy: super::caddy, WP-P3 Cloudflare
/// Tunnel: super::tunnel). Each body names the call that replaces it.
mod wire {
    use super::super::json::J;
    use super::super::nginx::Cert;
    use super::super::target::Target;
    use super::super::{fail, R};

    fn not_merged<T>(what: &str) -> R<T> {
        fail(format!("{what} is not merged into this build yet."))
    }

    // ----- Caddy (super::caddy) -----
    use super::super::caddy;

    pub fn caddy_overview(server: &str, t: &Target, _fresh: bool) -> R<J> {
        caddy::overview(server, t)
    }
    /// Hosts and access lists, each with its kind.
    pub fn caddy_items(server: &str, t: &Target) -> R<Vec<J>> {
        let all = caddy::items(server, t)?;
        Ok(all.hosts.into_iter().chain(all.access_lists).collect())
    }
    pub fn caddy_certificates(server: &str, t: &Target) -> R<Vec<Cert>> {
        caddy::certificates(server, t)
    }
    pub fn caddy_save(server: &str, t: &Target, kind: &str, existing: Option<&str>, input: &J) -> R<String> {
        caddy::save(server, t, kind, existing, input)
    }
    pub fn caddy_remove(server: &str, t: &Target, kind: &str, item: &str) -> R<String> {
        caddy::remove(server, t, kind, item)
    }
    pub fn caddy_set_enabled(server: &str, t: &Target, kind: &str, item: &str, enabled: bool) -> R<String> {
        caddy::set_enabled(server, t, kind, item, enabled)
    }
    pub fn caddy_bulk(server: &str, t: &Target, op: &str, items: &[(String, String)]) -> R<Vec<Result<String, String>>> {
        caddy::bulk(server, t, op, items)
    }
    /// A dry run: with the file and block of an external site, the whole Caddyfile is checked with that block replaced.
    pub fn caddy_raw_check(server: &str, t: &Target, raw: &str, at: Option<(&str, usize)>) -> R<(bool, String)> {
        let id = match at {
            Some((file, index)) => caddy::items(server, t)?
                .hosts
                .iter()
                .find(|h| h.get("file").as_str() == file && h.get("blockIndex").as_f64() == Some(index as f64))
                .map(|h| h.get("id").text()),
            None => None,
        };
        caddy::check_raw_for(server, t, id.as_deref(), raw)
    }

    // ----- Cloudflare Tunnel (super::tunnel; its item functions take Option<&Target>) -----
    use super::super::tunnel;

    pub fn tunnel_items(server: &str, t: &Target) -> R<Vec<J>> {
        tunnel::items(server, Some(t))
    }
    pub fn tunnel_save(server: &str, t: &Target, existing: Option<&str>, input: &J) -> R<String> {
        tunnel::save(server, Some(t), existing, input)
    }
    pub fn tunnel_remove(server: &str, t: &Target, item: &str) -> R<String> {
        tunnel::remove(server, Some(t), item)
    }
    pub fn tunnel_set_enabled(server: &str, t: &Target, item: &str, enabled: bool) -> R<String> {
        tunnel::set_enabled(server, Some(t), item, enabled)
    }
    /// The per-host "through Cloudflare Tunnel" option of another engine, after the host was saved.
    pub fn tunnel_route_host(server: &str, t: &Target, item: &J) -> R<String> {
        tunnel::route_host(server, t, item).map(|_| "It is reachable through the Cloudflare Tunnel too.".to_string())
    }
    /// When the host is deleted or its option goes off.
    pub fn tunnel_unroute_host(server: &str, hostname: &str) -> R<String> {
        tunnel::unroute_host(server, hostname).map(|_| String::new())
    }
    pub fn tunnel_state(server: &str, t: Option<&Target>) -> R<J> {
        tunnel::state(server, t)
    }
    pub fn tunnel_zones() -> R<Vec<J>> {
        tunnel::zones()
    }
}

pub use wire::tunnel_zones;

/// `GET …/proxy/tunnel`: cloudflared, the tunnel, the token and the hostnames (the chosen target when it is a tunnel).
pub fn tunnel_status(id: &str) -> R<J> {
    let t = chosen(id).ok().filter(|t| t.engine == Engine::Tunnel);
    wire::tunnel_state(id, t.as_ref())
}

pub fn tunnel_setup(id: &str, name: &str) -> R<Job> {
    detect::forget(id);
    super::tunnel::setup(id, Some(name).filter(|n| !n.trim().is_empty()))
}

/// Saves the Cloudflare API token where Remote Access keeps it (both menus share it): {ok, account, zones}.
pub fn tunnel_token(_id: &str, token: &str) -> R<J> {
    super::tunnel::save_token(token)
}

// ---------- overview ----------

#[derive(Debug, Clone, Default)]
pub struct NpmState {
    pub reachable: bool,
    pub version: String,
    pub error: String,
}

#[derive(Debug, Clone, Default)]
pub struct ProxyOverview {
    pub settings: Public,
    /// the nginx the Setup tab shows: the chosen one when it is an nginx, else the server's own
    pub server: Overview,
    pub npm: Option<NpmState>,
    pub npm_deploy: Vec<String>,
    /// the engine the menu works on (None: nothing chosen or found)
    pub target: Option<Target>,
    /// the chosen engine's own overview when it is not an nginx (Caddy)
    pub engine: Option<J>,
}

pub fn overview(id: &str, fresh: bool) -> R<ProxyOverview> {
    let settings = public_settings(id);
    if fresh {
        detect::forget(id);
    }
    let target = chosen(id).ok();
    let server = match &target {
        Some(t) if is_nginx(t) => ng::overview_on(id, &ng::Eng::of(t)?, fresh)?,
        _ => ng::overview(id, fresh)?,
    };
    let mut npm_state = None;
    let npm_chosen = target.as_ref().is_some_and(|t| t.engine == Engine::Npm);
    if npm_chosen || (settings.mode == "npm" && server.npm == "running") {
        npm_state = Some(match npm::status(id) {
            Ok((version, _)) => NpmState { reachable: true, version, error: String::new() },
            Err(e) => NpmState { reachable: false, version: String::new(), error: e.to_string() },
        });
    }
    let engine = match &target {
        Some(t) if t.engine == Engine::Caddy => wire::caddy_overview(id, t, fresh).ok(),
        _ => None,
    };
    let deploy = npm::deploy_commands(&settings.npm_ports);
    Ok(ProxyOverview { settings, server, npm: npm_state, npm_deploy: deploy, target, engine })
}

// ---------- items ----------

#[derive(Debug, Clone, Default)]
pub struct Items {
    pub mode: String,
    /// the chosen engine's key and target id
    pub engine: String,
    pub target: String,
    pub hosts: Vec<J>,
    pub streams: Vec<J>,
    pub access_lists: Vec<J>,
    pub certificates: Vec<Cert>,
    /// items of other menus on the same nginx (their domains are taken)
    pub others: Vec<J>,
    /// what could not be read (the external configs when `nginx -T` fails)
    pub warnings: Vec<String>,
}

fn tag(mut list: Vec<J>, engine: Engine) -> Vec<J> {
    for i in list.iter_mut() {
        if !i.has("engine") {
            i.set("engine", J::s(engine.key()));
        }
    }
    list
}

pub fn items(id: &str) -> R<Items> {
    let mut all = items_of_engine(id)?;
    if all.engine != "tunnel" {
        mark_tunnel_routes(id, &mut all.hosts);
    }
    Ok(all)
}

/// Hosts the server's Cloudflare Tunnel routes to the local engine show their per-host tunnel option as on, also
/// those whose config keeps no note of it (external nginx blocks, NPM hosts). Only when detection found cloudflared.
fn mark_tunnel_routes(id: &str, hosts: &mut [J]) {
    let has_tunnel = detect::detect(id, false).map(|d| d.found.iter().any(|f| f.target.engine == Engine::Tunnel)).unwrap_or(false);
    if !has_tunnel {
        return;
    }
    let Ok(routes) = super::tunnel::items(id, None) else { return };
    for h in hosts.iter_mut() {
        if h.get("tunnel").get("on").is_true() {
            continue;
        }
        let domains: Vec<String> = h.get("domains").arr().iter().map(|d| d.text()).collect();
        if let Some(r) = routes.iter().find(|r| r.get("route").is_true() && domains.contains(&r.get("tunnel").get("hostname").text())) {
            let rt = r.get("tunnel");
            h.set(
                "tunnel",
                J::obj()
                    .with("on", J::Bool(true))
                    .with("zoneId", rt.get("zoneId").clone())
                    .with("zone", rt.get("zone").clone())
                    .with("subdomain", rt.get("subdomain").clone())
                    .with("hostname", rt.get("hostname").clone()),
            );
        }
    }
}

fn items_of_engine(id: &str) -> R<Items> {
    let t = chosen(id)?;
    let (engine, target) = (t.engine.key().to_string(), t.id());
    let mode = mode_of(&target);
    match t.engine {
        Engine::Nginx | Engine::OpenResty => {
            let e = ng::Eng::of(&t)?;
            let all = ng::items_on(id, &e)?;
            let certificates = ng::certificates_on(id, &e).unwrap_or_default();
            let ours: Vec<J> = all.iter().filter(|i| ng::KINDS.contains(&i.get("kind").as_str())).cloned().collect();
            let mut hosts = tag(ours.iter().filter(|i| ng::HOST_KINDS.contains(&i.get("kind").as_str())).cloned().collect(), t.engine);
            let mut warnings = Vec::new();
            match ng::externals_on(id, &e) {
                Ok(ext) => hosts.extend(ext),
                Err(err) => warnings.push(err.to_string()),
            }
            Ok(Items {
                mode,
                engine,
                target,
                hosts,
                streams: tag(ours.iter().filter(|i| i.get("kind").as_str() == "stream").cloned().collect(), t.engine),
                access_lists: ours.iter().filter(|i| i.get("kind").as_str() == "access").cloned().collect(),
                certificates,
                others: all.into_iter().filter(|i| !ng::KINDS.contains(&i.get("kind").as_str())).collect(),
                warnings,
            })
        }
        Engine::Npm => {
            let mut it = npm_items(id)?;
            it.mode = mode;
            it.engine = engine;
            it.target = target;
            Ok(it)
        }
        Engine::Caddy => {
            let all = wire::caddy_items(id, &t)?;
            Ok(Items {
                mode,
                engine,
                target,
                hosts: tag(all.iter().filter(|i| ng::HOST_KINDS.contains(&i.get("kind").as_str())).cloned().collect(), t.engine),
                access_lists: all.iter().filter(|i| i.get("kind").as_str() == "access").cloned().collect(),
                certificates: wire::caddy_certificates(id, &t).unwrap_or_default(),
                ..Default::default()
            })
        }
        Engine::Tunnel => Ok(Items { mode, engine, target, hosts: tag(wire::tunnel_items(id, &t)?, t.engine), ..Default::default() }),
    }
}

fn npm_items(id: &str) -> R<Items> {
    let get = |p: &str| npm_req(id, "GET", p, Body::None);
    let (proxy, redirect, dead, streams, access, certs) = (get("/api/nginx/proxy-hosts")?, get("/api/nginx/redirection-hosts")?, get("/api/nginx/dead-hosts")?, get("/api/nginx/streams")?, get("/api/nginx/access-lists?expand=items,clients")?, get("/api/nginx/certificates")?);
    let mut hosts: Vec<J> = proxy.arr().iter().map(|o| npm::from_npm("proxy", o)).collect();
    hosts.extend(redirect.arr().iter().map(|o| npm::from_npm("redirect", o)));
    hosts.extend(dead.arr().iter().map(|o| npm::from_npm("dead", o)));
    Ok(Items {
        hosts: tag(hosts, Engine::Npm),
        streams: tag(streams.arr().iter().map(|o| npm::from_npm("stream", o)).collect(), Engine::Npm),
        access_lists: access.arr().iter().map(|o| npm::from_npm("access", o)).collect(),
        certificates: certs
            .arr()
            .iter()
            .map(|c| {
                let domains = c.get("domain_names").strs();
                let nice = c.get("nice_name").text();
                Cert {
                    id: format!("npm:{}", c.get("id").text()),
                    provider: if c.get("provider").as_str() == "letsencrypt" { "letsencrypt".into() } else { "custom".into() },
                    name: if !nice.is_empty() { nice } else { domains.first().cloned().unwrap_or_else(|| format!("#{}", c.get("id").text())) },
                    expires: npm::parse_iso(c.get("expires_on").as_str()).or_else(|| parse_npm_date(c.get("expires_on").as_str())),
                    domains,
                    managed: true,
                    dns: c.get("meta").get("dns_challenge").truthy(),
                }
            })
            .collect(),
        ..Default::default()
    })
}

/// NPM's "2025-03-01 12:00:00" dates.
fn parse_npm_date(t: &str) -> Option<i64> {
    let (d, time) = t.split_once(' ')?;
    super::parse_utc(d, time)
}

fn normalize(kind: &str, input: &J, existing: Option<String>) -> R<J> {
    match kind {
        k if ng::HOST_KINDS.contains(&k) => ng::normalize_host(k, input, existing),
        "stream" => ng::normalize_stream(input, existing),
        "access" => ng::normalize_access(input, existing),
        _ => fail(format!("Unknown kind \"{kind}\".")),
    }
}

/// A block of a config Neximus did not write (an "x…" id from items()).
fn is_external(item_id: &str, input: Option<&J>) -> bool {
    input.is_some_and(|i| i.get("origin").as_str() == "external") || (item_id.len() == 13 && item_id.starts_with('x') && item_id[1..].chars().all(|c| c.is_ascii_hexdigit()))
}

/// The per-host "through Cloudflare Tunnel" option, after the host itself was saved: its note for the message.
fn tunnel_option(id: &str, t: &Target, item: &J) -> String {
    let on = item.get("tunnel").get("on").is_true();
    let hostname = item.get("tunnel").get("hostname").text();
    let res = if on { wire::tunnel_route_host(id, t, item) } else if item.get("tunnel").is_null() || hostname.is_empty() { return String::new() } else { wire::tunnel_unroute_host(id, &hostname) };
    match res {
        Ok(m) if m.is_empty() => String::new(),
        Ok(m) => format!(" {m}"),
        Err(e) => format!(" (Cloudflare Tunnel: {e})"),
    }
}

/// Adds (existing None) or saves an item; the message tells what happened.
pub fn save(id: &str, kind: &str, existing: Option<&str>, input: &J) -> R<String> {
    let t = chosen(id)?;
    match t.engine {
        Engine::Caddy => {
            let msg = wire::caddy_save(id, &t, kind, existing, input)?;
            // the per-host tunnel option, as for the nginx engines (Caddy's automatic HTTPS counts as SSL there)
            return Ok(if super::nginx::HOST_KINDS.contains(&kind) || kind == "static" { format!("{msg}{}", tunnel_option(id, &t, &input.clone().with("engine", J::s("caddy")))) } else { msg });
        }
        Engine::Tunnel => return wire::tunnel_save(id, &t, existing, input),
        _ => {}
    }
    let has_lua = matches!(input.get("lua"), J::Obj(m) if m.iter().any(|(_, v)| !v.text().trim().is_empty()));
    if has_lua && t.engine != Engine::OpenResty {
        return fail("Lua blocks need OpenResty. This server's proxy is another engine.");
    }
    if t.engine == Engine::Npm {
        if kind == "static" {
            return fail("Nginx Proxy Manager has no static hosts. Serve the folder from a container and add a proxy host for it.");
        }
        let item = normalize(kind, input, Some(existing.unwrap_or("new0").to_string()))?;
        if let Some(e) = existing {
            if !e.chars().all(|c| c.is_ascii_digit()) || e.is_empty() {
                return fail("Unknown item.");
            }
        }
        let published = public_settings(id).npm_ports;
        let port = item.get("port").text();
        let ours = matches!(&t.place, super::target::Place::Container { name, .. } if name == npm::NPM_CONTAINER);
        if ours && kind == "stream" && ((item.get("tcp").is_true() && !published.contains(&format!("{port}/tcp"))) || (item.get("udp").is_true() && !published.contains(&format!("{port}/udp")))) {
            // NPM listens inside its container: the port must be published (Setup tab > stream ports, then re-deploy)
            return fail(format!("Port {port} is not published by the Nginx Proxy Manager container. Add it to \"Stream ports\" in the Setup tab and re-deploy, then add the stream."));
        }
        let body = npm::to_npm(&item)?;
        let base = format!("/api/nginx/{}", npm::path_of(kind));
        let saved = match existing {
            Some(e) => npm_req(id, "PUT", &format!("{base}/{e}"), Body::Json(body))?,
            None => npm_req(id, "POST", &base, Body::Json(body))?,
        };
        if item.get("enabled") == &J::Bool(false) && saved.get("id").truthy() {
            let _ = npm_req(id, "POST", &format!("{base}/{}/disable", saved.get("id").text()), Body::None);
        }
        return Ok(format!("Saved in Nginx Proxy Manager.{}", tunnel_option(id, &t, &input.clone().with("domains", item.get("domains").clone()))));
    }
    let e = ng::Eng::of(&t)?;
    if let Some(x) = existing.filter(|x| is_external(x, Some(input))) {
        let msg = ng::save_external_on(id, &e, x, input)?;
        return Ok(format!("{msg}{}", tunnel_option(id, &t, input)));
    }
    let existing_id = match existing {
        Some(e) => Some(ng::item_id(e)?),
        None => None,
    };
    let mut item = normalize(kind, input, existing_id.clone())?;
    if let J::Obj(_) = input.get("tunnel") {
        item.set("tunnel", tunnel_field(input.get("tunnel")));
    }
    let all = ng::items_on(id, &e)?;
    let item_id = item.get("id").text();
    if existing_id.is_some() && !all.iter().any(|i| i.get("kind").as_str() == kind && i.get("id").text() == item_id) {
        return fail("This item is gone. Refresh.");
    }
    if ng::HOST_KINDS.contains(&kind) {
        let ext = ng::externals_on(id, &e).unwrap_or_default();
        let o = ng::overview_on(id, &e, false)?;
        let text = host_text(&all, &ext, &o, &|| ng::certificates_on(id, &e), &item, kind)?;
        let msg = ng::save_item_on(id, &e, &item, &text, vec![], vec![])?.message;
        // "Replace the DNS record" is a one-time choice of this save: it reaches the routing, not the stored item
        let mut routed = item.clone();
        if input.get("tunnel").get("overwriteDns").is_true() {
            let mut tf = routed.get("tunnel").clone();
            tf.set("overwriteDns", J::Bool(true));
            routed.set("tunnel", tf);
        }
        return Ok(format!("{msg}{}", tunnel_option(id, &t, &routed)));
    }
    if kind == "stream" {
        let o = ng::overview_on(id, &e, false)?;
        let text = stream_text(&all, &o, &item)?;
        return Ok(ng::save_item_on(id, &e, &item, &text, vec![], vec![])?.message);
    }
    // access list: new passwords are hashed here; empty ones keep the hash on the server
    let hp = format!("{}/access/access-{item_id}.htpasswd", ng::ROOT);
    let old = if existing.is_some() { ng::read_file_on(id, &e, &hp)? } else { String::new() };
    let has_users = !item.get("users").arr().is_empty();
    let extra = if has_users { vec![ng::Write::text(hp.clone(), ng::htpasswd(&item, &old)?)] } else { vec![] };
    let res = ng::save_item_on(id, &e, &item, &ng::access_config(&item), extra, vec![])?;
    if !has_users && !old.is_empty() {
        ng::apply_on(id, &e, ng::Change { remove: vec![hp], ..Default::default() })?;
    }
    Ok(res.message)
}

/// The config of one of Neximus's hosts (nginx, OpenResty) after the checks of a save: no domain served twice (by
/// another host, or an enabled block of a config Neximus did not write), its certificate on the server.
fn host_text(all: &[J], ext: &[J], o: &Overview, certs: &dyn Fn() -> R<Vec<Cert>>, item: &J, kind: &str) -> R<String> {
    let item_id = item.get("id").text();
    ng::check_domains(all, &item.get("domains").strs(), kind, &item_id)?;
    for d in item.get("domains").strs() {
        if let Some(x) = ext.iter().find(|x| x.get("enabled").is_true() && x.get("domains").strs().contains(&d)) {
            return fail(format!("{d} is already served by a server block in {} (line {}). Edit that one, or switch it off first.", x.get("file").text(), x.get("line").text()));
        }
    }
    let cert = item.get("certificate").text();
    if !cert.is_empty() && !certs()?.iter().any(|c| c.id == cert) {
        return fail("That certificate is not on the server (any more). Pick another one.");
    }
    let lists: Vec<J> = all.iter().filter(|i| i.get("kind").as_str() == "access").cloned().collect();
    let access = |a: &str| lists.iter().find(|l| l.get("id").as_str() == a).cloned();
    let ctx = ng::Ctx { cert: &ng::cert_paths, access: &access, http2_on: o.http2_on, ipv6: o.ipv6, brotli: false };
    ng::host_config(item, &ctx)
}

/// The config of a stream after the checks of a save: streams switched on, its port not used by another stream.
fn stream_text(all: &[J], o: &Overview, item: &J) -> R<String> {
    if !o.streams_enabled {
        return fail("Switch streams on first (Setup tab): nginx needs a stream { } block for them.");
    }
    let item_id = item.get("id").text();
    let clash = all.iter().any(|i| i.get("kind").as_str() == "stream" && i.get("id").text() != item_id && i.get("port").text() == item.get("port").text() && ((i.get("tcp").is_true() && item.get("tcp").is_true()) || (i.get("udp").is_true() && item.get("udp").is_true())));
    if clash {
        return fail(format!("Port {} is already used by another stream.", item.get("port").text()));
    }
    Ok(ng::stream_config(item, o.ipv6))
}

/// What a bulk run does to each item.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BulkOp {
    On,
    Off,
    Delete,
}

impl BulkOp {
    pub fn of(name: &str) -> Option<BulkOp> {
        match name {
            "enable" | "on" => Some(BulkOp::On),
            "disable" | "off" => Some(BulkOp::Off),
            "delete" => Some(BulkOp::Delete),
            _ => None,
        }
    }
    fn key(self) -> &'static str {
        match self {
            BulkOp::On => "on",
            BulkOp::Off => "off",
            BulkOp::Delete => "delete",
        }
    }
    fn done(self) -> &'static str {
        match self {
            BulkOp::On => "Switched on",
            BulkOp::Off => "Switched off",
            BulkOp::Delete => "Deleted",
        }
    }
}

/// Bulk switch on / off / delete of hosts and streams `items` ((kind, item id) as the page lists them). nginx,
/// OpenResty and Caddy change every file in ONE transaction: backed up, tested once, reloaded once, or all put back
/// (each item's own checks first: an item that cannot change fails alone and the others still go). Nginx Proxy
/// Manager and a Cloudflare Tunnel apply each change themselves, so their items go one after the other through the
/// single-item calls. One result per item, in the order given.
pub fn bulk(id: &str, op: BulkOp, items: &[(String, String)]) -> R<Vec<Result<String, String>>> {
    let t = chosen(id)?;
    let one = |(kind, item): &(String, String)| -> Result<String, String> {
        match op {
            BulkOp::Delete => remove(id, kind, item),
            _ => set_enabled(id, kind, item, op == BulkOp::On),
        }
        .map_err(|e| e.to_string())
    };
    match t.engine {
        Engine::Caddy => return wire::caddy_bulk(id, &t, op.key(), items),
        Engine::Tunnel | Engine::Npm => return Ok(items.iter().map(one).collect()),
        _ => {}
    }
    let e = ng::Eng::of(&t)?;
    let o = ng::ready_on(id, &e)?;
    let mut all = ng::items_on(id, &e)?;
    let ext = ng::externals_on(id, &e).unwrap_or_default();
    let certs = std::cell::OnceCell::new();
    let certs_of = || -> R<Vec<Cert>> {
        if let Some(c) = certs.get() {
            return Ok(Vec::clone(c));
        }
        let c = ng::certificates_on(id, &e)?;
        let _ = certs.set(c.clone());
        Ok(c)
    };
    let mut out: Vec<Result<String, String>> = vec![Err("not run".into()); items.len()];
    let mut ch = ng::Change::default();
    let mut staged: Vec<usize> = Vec::new();
    // after the reload: hosts whose Cloudflare Tunnel route follows them (route again, or unroute when deleted)
    let mut routes: Vec<(usize, J)> = Vec::new();
    let mut externals: Vec<(usize, String, ng::ExtOp)> = Vec::new();
    for (i, (kind, item_id)) in items.iter().enumerate() {
        let kind = kind.as_str();
        if !ng::HOST_KINDS.contains(&kind) && kind != "stream" {
            out[i] = Err("Only hosts and streams are changed in bulk.".into());
            continue;
        }
        if is_external(item_id, None) {
            externals.push((i, item_id.clone(), match op {
                BulkOp::On => ng::ExtOp::On,
                BulkOp::Off => ng::ExtOp::Off,
                BulkOp::Delete => ng::ExtOp::Remove,
            }));
            continue;
        }
        let r: R<Option<String>> = (|| {
            let wanted = ng::item_id(item_id)?;
            let Some(item) = all.iter().find(|x| x.get("kind").as_str() == kind && x.get("id").text() == wanted).cloned() else { return fail("This item is gone. Refresh.") };
            let file = ng::file_of(&item)?;
            if op == BulkOp::Delete {
                ch.remove.push(file.clone());
                ch.remove.push(format!("{file}.off"));
                if item.get("tunnel").get("on").is_true() {
                    routes.push((i, item.clone()));
                }
                return Ok(None);
            }
            let on = op == BulkOp::On;
            if item.get("enabled").is_true() == on {
                return Ok(Some(if on { "It is on already.".into() } else { "It is off already.".into() }));
            }
            let mut input = item.clone();
            input.remove("file");
            input.set("enabled", J::Bool(on));
            let mut n = normalize(kind, &input, Some(wanted.clone()))?;
            if let J::Obj(_) = input.get("tunnel") {
                n.set("tunnel", tunnel_field(input.get("tunnel")));
            }
            let text = if kind == "stream" { stream_text(&all, &o, &n)? } else { host_text(&all, &ext, &o, &certs_of, &n, kind)? };
            let (target, other) = if on { (file.clone(), format!("{file}.off")) } else { (format!("{file}.off"), file.clone()) };
            ch.write.push(ng::Write::text(target, text));
            ch.remove.push(other);
            if n.get("tunnel").get("on").is_true() {
                routes.push((i, n.clone()));
            }
            // the next items see this one as it will be
            if let Some(x) = all.iter_mut().find(|x| x.get("kind").as_str() == kind && x.get("id").text() == wanted) {
                *x = n;
            }
            Ok(None)
        })();
        match r {
            Ok(None) => staged.push(i),
            Ok(Some(same)) => out[i] = Ok(same),
            Err(err) => out[i] = Err(err.to_string()),
        }
    }
    if !externals.is_empty() {
        let ops: Vec<(String, ng::ExtOp)> = externals.iter().map(|x| (x.1.clone(), x.2.clone())).collect();
        let (writes, res) = ng::external_writes_on(id, &e, &ops)?;
        for ((i, _, _), r) in externals.iter().zip(res) {
            match r {
                Ok(what) if what.ends_with("already.") => out[*i] = Ok(what),
                Ok(what) => {
                    out[*i] = Ok(what);
                    staged.push(*i);
                }
                Err(why) => out[*i] = Err(why),
            }
        }
        ch.write.extend(writes);
    }
    if staged.is_empty() {
        return Ok(out);
    }
    match ng::apply_on(id, &e, ch) {
        Ok(applied) => {
            let how = if applied.running { "tested and reloaded once".to_string() } else { format!("tested ({} is not running)", e.label()) };
            for i in &staged {
                out[*i] = Ok(match &out[*i] {
                    Ok(what) if !what.is_empty() && what != "not run" => format!("{what}; {how}."),
                    _ => format!("{}; {how}.", op.done()),
                });
            }
            for (i, item) in routes {
                if !staged.contains(&i) {
                    continue;
                }
                let note = if op == BulkOp::Delete { wire::tunnel_unroute_host(id, &item.get("tunnel").get("hostname").text()).map(|_| String::new()) } else { wire::tunnel_route_host(id, &t, &item) };
                if let (Err(err), Ok(m)) = (note, &out[i]) {
                    out[i] = Ok(format!("{m} (Cloudflare Tunnel: {err})"));
                }
            }
        }
        Err(err) => {
            for i in &staged {
                out[*i] = Err(err.to_string());
            }
        }
    }
    Ok(out)
}

/// The per-host tunnel option as it is kept with a host.
fn tunnel_field(v: &J) -> J {
    let s = |k: &str| J::Str(v.get(k).text().chars().filter(|c| !c.is_control()).take(253).collect());
    J::obj().with("on", J::Bool(v.get("on").is_true())).with("zoneId", s("zoneId")).with("zone", s("zone")).with("subdomain", s("subdomain")).with("hostname", s("hostname"))
}

pub fn remove(id: &str, kind: &str, item_id_value: &str) -> R<String> {
    let t = chosen(id)?;
    match t.engine {
        Engine::Caddy => {
            let routed = wire::caddy_items(id, &t)?.into_iter().find(|i| i.get("id").text() == item_id_value && i.get("tunnel").get("on").is_true());
            let msg = wire::caddy_remove(id, &t, kind, item_id_value)?;
            if let Some(i) = routed {
                let _ = wire::tunnel_unroute_host(id, &i.get("tunnel").get("hostname").text());
            }
            return Ok(msg);
        }
        Engine::Tunnel => return wire::tunnel_remove(id, &t, item_id_value),
        _ => {}
    }
    if !ng::KINDS.contains(&kind) {
        return fail(format!("Unknown kind \"{kind}\"."));
    }
    if t.engine == Engine::Npm {
        if item_id_value.is_empty() || !item_id_value.chars().all(|c| c.is_ascii_digit()) {
            return fail("Unknown item.");
        }
        npm_req(id, "DELETE", &format!("/api/nginx/{}/{item_id_value}", npm::path_of(kind)), Body::None)?;
        return Ok("Deleted.".into());
    }
    let e = ng::Eng::of(&t)?;
    if is_external(item_id_value, None) {
        return ng::external_op_on(id, &e, item_id_value, ng::ExtOp::Remove);
    }
    let wanted = ng::item_id(item_id_value)?;
    let all = ng::items_on(id, &e)?;
    let Some(item) = all.iter().find(|i| i.get("kind").as_str() == kind && i.get("id").text() == wanted).cloned() else { return fail("This item is gone. Refresh.") };
    if kind == "access" {
        let users: Vec<String> = all.iter().filter(|i| i.get("accessList").text() == wanted).map(|u| u.get("domains").arr().first().map(|d| d.text()).unwrap_or_else(|| u.get("id").text())).collect();
        if !users.is_empty() {
            return fail(format!("{} is used by {}. Pick another access list there first.", item.get("name").text(), users.join(", ")));
        }
        return Ok(ng::remove_item_on(id, &e, &item, vec![format!("{}/access/access-{wanted}.htpasswd", ng::ROOT)])?.message);
    }
    let msg = ng::remove_item_on(id, &e, &item, vec![])?.message;
    if item.get("tunnel").get("on").is_true() {
        let _ = wire::tunnel_unroute_host(id, &item.get("tunnel").get("hostname").text());
    }
    Ok(msg)
}

pub fn set_enabled(id: &str, kind: &str, item_id_value: &str, enabled: bool) -> R<String> {
    let t = chosen(id)?;
    match t.engine {
        Engine::Caddy => return wire::caddy_set_enabled(id, &t, kind, item_id_value, enabled),
        Engine::Tunnel => return wire::tunnel_set_enabled(id, &t, item_id_value, enabled),
        _ => {}
    }
    if !ng::HOST_KINDS.contains(&kind) && kind != "stream" {
        return fail("Only hosts and streams can be switched off.");
    }
    if t.engine == Engine::Npm {
        if item_id_value.is_empty() || !item_id_value.chars().all(|c| c.is_ascii_digit()) {
            return fail("Unknown item.");
        }
        npm_req(id, "POST", &format!("/api/nginx/{}/{item_id_value}/{}", npm::path_of(kind), if enabled { "enable" } else { "disable" }), Body::None)?;
        return Ok(if enabled { "Switched on.".into() } else { "Switched off.".into() });
    }
    let e = ng::Eng::of(&t)?;
    if is_external(item_id_value, None) {
        return ng::external_op_on(id, &e, item_id_value, if enabled { ng::ExtOp::On } else { ng::ExtOp::Off });
    }
    let wanted = ng::item_id(item_id_value)?;
    let all = ng::items_on(id, &e)?;
    let Some(mut item) = all.into_iter().find(|i| i.get("kind").as_str() == kind && i.get("id").text() == wanted) else { return fail("This item is gone. Refresh.") };
    item.remove("file");
    item.set("enabled", J::Bool(enabled));
    save(id, kind, Some(&wanted), &item)
}

/// `POST …/proxy/raw/check`: the engine's own test of a block's text, without reloading. `at`: the external
/// block it replaces (file as the engine sees it, position); None: a new block.
pub fn raw_check(id: &str, raw: &str, at: Option<(&str, usize)>) -> R<(bool, String)> {
    let t = chosen(id)?;
    match t.engine {
        Engine::Nginx | Engine::OpenResty => ng::raw_check_on(id, &ng::Eng::of(&t)?, raw, at),
        Engine::Caddy => wire::caddy_raw_check(id, &t, raw, at),
        _ => fail(format!("{} has no configuration text to check.", t.engine.label())),
    }
}

// ---------- certificates ----------

#[derive(Clone)]
pub struct CertInput {
    pub kind: String,
    pub domains: J,
    pub email: String,
    pub name: String,
    pub cert: String,
    pub key: String,
}

/// An upload is done at once (Ok(Err(message))); a Let's Encrypt certificate is a job.
/// The body of an NPM Let's Encrypt certificate. NPM up to 2.12 reads the e-mail and the agreement from `meta`; newer
/// ones take the account's e-mail and refuse any field `meta` does not list ("must NOT have additional properties").
pub fn npm_letsencrypt_body(list: &[String], mail: &str, dns: bool, token: &str, legacy: bool) -> J {
    let mut meta = J::obj().with("dns_challenge", J::Bool(dns));
    if legacy {
        meta.set("letsencrypt_email", J::s(mail));
        meta.set("letsencrypt_agree", J::Bool(true));
    }
    if dns {
        meta.set("dns_provider", J::s("cloudflare"));
        meta.set("dns_provider_credentials", J::Str(format!("dns_cloudflare_api_token = {token}")));
        meta.set("propagation_seconds", J::n(30));
    }
    J::obj().with("provider", J::s("letsencrypt")).with("domain_names", list.to_vec().into()).with("meta", meta)
}

/// Asks NPM for the certificate in the old shape first (an old NPM would otherwise run certbot without an e-mail), and
/// in the new one when NPM refuses the old fields.
fn npm_letsencrypt(host: &str, list: &[String], mail: &str, dns: bool, token: &str) -> R<J> {
    let post = |legacy: bool| npm::request(host, creds, "POST", "/api/nginx/certificates", Body::Json(npm_letsencrypt_body(list, mail, dns, token, legacy)), Duration::from_secs(600));
    match post(true) {
        Err(e) if e.to_string().to_lowercase().contains("additional propert") => post(false),
        other => other,
    }
}

pub fn create_certificate(id: &str, input: CertInput) -> R<Result<Job, String>> {
    let t = chosen(id)?;
    if t.engine == Engine::Caddy {
        // Caddy gets its own certificates; an uploaded one is the only kind added here
        if input.kind != "custom" {
            return fail("Caddy gets Let's Encrypt certificates by itself: pick Automatic (or Cloudflare DNS) in the host's SSL instead.");
        }
        return Ok(Err(super::caddy::upload_certificate(id, &t, &ng::cert_name(&input.name)?, &input.cert, &input.key)?));
    }
    if !is_nginx(&t) && t.engine != Engine::Npm {
        return fail(format!("{} manages its certificates itself.", t.engine.label()));
    }
    let npm_mode = t.engine == Engine::Npm;
    let kind = if ["http", "dns", "custom"].contains(&input.kind.as_str()) { input.kind.clone() } else { "http".into() };
    if kind == "custom" {
        let name = ng::cert_name(&input.name)?;
        let (cert, key, _domains, expires) = ng::check_custom_cert(&input.cert, &input.key)?;
        if npm_mode {
            let created = npm_req(id, "POST", "/api/nginx/certificates", Body::Json(J::obj().with("provider", J::s("other")).with("nice_name", J::s(&name))))?;
            let (ty, body) = npm::multipart(&[("certificate", "fullchain.pem", &cert), ("certificate_key", "privkey.pem", &key)]);
            npm_req(id, "POST", &format!("/api/nginx/certificates/{}/upload", created.get("id").text()), Body::Raw(ty, body))?;
            return Ok(Err(format!("Uploaded {name}.")));
        }
        let e = ng::Eng::of(&t)?;
        if ng::certificates_on(id, &e)?.iter().any(|c| c.id == format!("custom:{name}")) {
            return fail(format!("A certificate named {name} exists. Pick another name."));
        }
        ng::upload_certificate_on(id, &e, &name, &cert, &key)?;
        let until = expires.map(|t| {
            let (y, mo, d, ..) = super::utc_parts(t);
            format!(", valid until {y:04}-{mo:02}-{d:02}")
        });
        return Ok(Err(format!("Uploaded {name}{}.", until.unwrap_or_default())));
    }
    let list = ng::domains(&input.domains, 100)?;
    let email_in = if input.email.trim().is_empty() { settings(id).get("email").text() } else { input.email.clone() };
    let mail = ng::email(&J::Str(email_in), true)?;
    save_settings(id, &J::obj().with("email", J::Str(mail.clone())));
    let dns = kind == "dns";
    let token = if dns { cloudflare_token(id)? } else { String::new() };
    if !dns && list.iter().any(|d| d.starts_with("*.")) {
        return fail("A wildcard certificate (*.example.com) needs the DNS challenge.");
    }
    let title = format!("Let's Encrypt certificate for {}", list.join(", "));
    let host = id.to_string();
    if npm_mode {
        let command = format!("Nginx Proxy Manager asks Let's Encrypt ({})", if dns { "DNS challenge via Cloudflare" } else { "HTTP challenge" });
        return Ok(Ok(start_job(id, &title, &command, move |_| {
            let created = npm_letsencrypt(&host, &list, &mail, dns, &token)?;
            Ok((format!("Certificate #{} for {} was issued.", created.get("id").text(), list.join(", ")), String::new()))
        })));
    }
    let e = ng::Eng::of(&t)?;
    let name = format!("neximus-{}", list[0].strip_prefix("*.").map(|r| format!("wildcard.{r}")).unwrap_or_else(|| list[0].clone()));
    let command = format!("certbot certonly {} --cert-name {name} -d {}", if dns { "--dns-cloudflare".to_string() } else { format!("--webroot -w {}", ng::ACME_ROOT) }, list.join(" -d "));
    Ok(Ok(start_job(id, &title, &command, move |_| Ok((ng::issue_certificate_on(&host, &e, &name, &list, &mail, dns, &token)?, String::new())))))
}

pub fn renew_certificate(id: &str, cert_id: &str) -> R<Job> {
    let t = chosen(id)?;
    let host = id.to_string();
    if t.engine == Engine::Npm {
        let Some(n) = cert_id.strip_prefix("npm:").filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map(String::from) else { return fail("Unknown certificate.") };
        return Ok(start_job(id, &format!("Renew certificate #{n}"), "Nginx Proxy Manager renews it", move |_| {
            npm::request(&host, creds, "POST", &format!("/api/nginx/certificates/{n}/renew"), Body::None, Duration::from_secs(600))?;
            Ok(("Renewed.".into(), String::new()))
        }));
    }
    if !is_nginx(&t) {
        return fail(format!("{} renews its certificates itself.", t.engine.label()));
    }
    let e = ng::Eng::of(&t)?;
    let name = cert_id.strip_prefix("le:").unwrap_or(cert_id).to_string();
    let cid = cert_id.to_string();
    Ok(start_job(id, &format!("Renew {name}"), &format!("certbot renew --force-renewal --cert-name {name}"), move |_| Ok((ng::renew_certificate_on(&host, &e, &cid)?, String::new()))))
}

pub fn delete_certificate(id: &str, cert_id: &str) -> R<String> {
    let t = chosen(id)?;
    if t.engine == Engine::Caddy {
        return super::caddy::delete_certificate(id, &t, cert_id);
    }
    if !is_nginx(&t) && t.engine != Engine::Npm {
        return fail(format!("{} manages its certificates itself.", t.engine.label()));
    }
    let data = items(id)?;
    // hosts, and the items of other menus on the same nginx (sites of the Sites menu)
    let users: Vec<String> = data.hosts.iter().chain(data.others.iter()).filter(|h| h.get("certificate").as_str() == cert_id).map(|u| if u.get("kind").as_str() == "site" { format!("the site {}", u.get("name").text()) } else { u.get("domains").arr().first().map(|d| d.text()).unwrap_or_else(|| u.get("id").text()) }).collect();
    if !users.is_empty() {
        return fail(format!("This certificate is used by {}. Pick another one there first.", users.join(", ")));
    }
    if t.engine == Engine::Npm {
        let Some(n) = cert_id.strip_prefix("npm:").filter(|n| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())) else { return fail("Unknown certificate.") };
        npm_req(id, "DELETE", &format!("/api/nginx/certificates/{n}"), Body::None)?;
        return Ok("Deleted.".into());
    }
    ng::delete_certificate_on(id, &ng::Eng::of(&t)?, cert_id)
}

// ---------- setup ----------

/// Sets Neximus up in the chosen nginx / OpenResty (or the server's own nginx) and keeps that choice.
pub fn setup(id: &str) -> R<String> {
    let t = nginx_target(id);
    let res = ng::setup_on(id, &ng::Eng::of(&t)?)?;
    save_settings(id, &J::obj().with("mode", J::s("native")).with("target", J::Str(t.id())));
    detect::forget(id);
    Ok(res.message)
}

pub fn enable_streams(id: &str) -> R<String> {
    let t = nginx_target(id);
    Ok(ng::enable_streams_on(id, &ng::Eng::of(&t)?)?.message)
}

/// Installs run as jobs: nginx, OpenResty, certbot, the Cloudflare plugin, the stream module, Docker, cron renewal
/// (nginx.rs), Caddy (WP-P2) and cloudflared (WP-P3).
pub fn install(id: &str, what: &str) -> R<Job> {
    let host = id.to_string();
    let w = what.to_string();
    match what {
        "caddy" | "caddy-cloudflare" => {
            detect::forget(id);
            super::caddy::install(id, what)
        }
        "cloudflared" | "tunnel" => {
            detect::forget(id);
            super::tunnel::install(id)
        }
        "npm" => deploy_npm(id),
        _ => {
            let o = ng::overview(id, true)?;
            let cmd = ng::install_command(what, &o.pkg)?;
            Ok(start_job(id, &format!("Install {}", ng::install_label(what)), &cmd, move |_| {
                let out = ng::install(&host, &w)?;
                detect::forget(&host);
                Ok((out, String::new()))
            }))
        }
    }
}

pub fn deploy_npm(id: &str) -> R<Job> {
    let o = ng::overview(id, true)?;
    if !o.docker {
        return fail("Docker is not installed on this server. Install it first.");
    }
    let ports = public_settings(id).npm_ports;
    let busy = if o.running { " A native nginx is running on this server and holds ports 80/443: stop it first, or the container cannot start." } else { "" };
    let host = id.to_string();
    Ok(start_job(id, "Deploy Nginx Proxy Manager", &npm::deploy_commands(&ports).join("\n"), move |_| {
        let res = ng::root(&host, &format!("{} 2>&1", npm::deploy_script(&ports)), super::host::Opts::default().secs(900))?;
        ng::forget(&host);
        detect::forget(&host);
        if res.code != 0 {
            return Err(Fail::Output(format!("The deploy failed.{busy}"), format!("{}{}", res.stdout, res.stderr)));
        }
        npm::set_api(&host, "127.0.0.1", 81);
        save_settings(&host, &J::obj().with("mode", J::s("npm")).with("target", J::Str(format!("npm@docker:{}", npm::NPM_CONTAINER))));
        Ok((format!("{}\nNginx Proxy Manager is starting. Its admin port 81 is only reachable from the server itself; Neximus talks to it through SSH. Log in next.", res.stdout), String::new()))
    }))
}

fn save_login(id: &str, email: &str, password: &str) -> R<()> {
    let enc = crate::secrets::protect(password).map_err(err)?;
    save_settings(id, &J::obj().with("npmEmail", J::s(email)).with("npmPasswordEnc", J::Str(enc)));
    Ok(())
}

/// Logs in to NPM and saves the login (encrypted). Err(message) of the Ok side: a new login is needed first.
pub fn npm_login(id: &str, email: &str, password: &str, new_email: &str, new_password: &str) -> R<Result<String, String>> {
    if let Ok(t) = chosen(id) {
        if t.engine == Engine::Npm {
            let (h, p) = npm::api_of(&t);
            npm::set_api(id, &h, p);
        }
    }
    match npm::login(id, email, password, new_email, new_password)? {
        npm::Login::NeedNew(m) => Ok(Err(m)),
        npm::Login::Ok(email, password) => {
            save_login(id, &email, &password)?;
            Ok(Ok(email))
        }
    }
}

/// `POST …/proxy/npm/connect`: connects to an Nginx Proxy Manager the user installed (found by detection, any
/// container name; its API through the published admin port or the container's IP) and makes it the chosen engine.
pub fn npm_connect(id: &str, email: &str, password: &str, target: &str) -> R<Result<String, String>> {
    let d = detected(id, true)?;
    let npms: Vec<&detect::Found> = d.found.iter().filter(|f| f.target.engine == Engine::Npm).collect();
    let pick = if !target.is_empty() {
        npms.iter().find(|f| f.target.id() == target).copied()
    } else {
        let chosen = chosen_id(id, &d).unwrap_or_default();
        npms.iter().find(|f| f.target.id() == chosen).or_else(|| npms.iter().find(|f| f.target.running)).or(npms.first()).copied()
    };
    let Some(f) = pick else { return fail("No Nginx Proxy Manager container was found on this server.") };
    if !f.target.running {
        return fail(format!("{} is stopped. Start it first.", f.target.id()));
    }
    let (h, p) = npm::api_of(&f.target);
    if h.is_empty() {
        return fail(f.why.clone());
    }
    npm::set_api(id, &h, p);
    npm::forget(id);
    if email.trim().is_empty() || password.is_empty() {
        return fail("Type the e-mail and password of Nginx Proxy Manager.");
    }
    match npm::login(id, email.trim(), password, "", "")? {
        npm::Login::NeedNew(m) => Ok(Err(m)),
        npm::Login::Ok(email, password) => {
            save_login(id, &email, &password)?;
            save_settings(id, &J::obj().with("mode", J::s("npm")).with("target", J::Str(f.target.id())));
            Ok(Ok(email))
        }
    }
}

pub fn log(id: &str, which: &str, lines: u32) -> R<String> {
    let t = chosen(id).unwrap_or_default();
    match (&t.engine, &t.place) {
        (Engine::Npm, super::target::Place::Container { runtime, name, .. }) => {
            let n = lines.clamp(20, 2000);
            Ok(ng::root(id, &format!("{runtime} logs --tail {n} {} 2>&1", super::shq(name)), super::host::Opts::default().secs(30))?.stdout)
        }
        (Engine::Nginx | Engine::OpenResty, _) => ng::log_on(id, &ng::Eng::of(&t)?, which, lines),
        _ => ng::log(id, which, lines),
    }
}

pub fn set_mode(id: &str, m: &str) -> R<Public> {
    update_settings(id, SettingsInput { mode: Some(m.to_string()), ..Default::default() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_and_targets() {
        assert_eq!(mode_of("nginx@host"), "native");
        assert_eq!(mode_of("openresty@docker:web"), "native");
        assert_eq!(mode_of("npm@docker:my-npm"), "npm");
        assert_eq!(mode_of("caddy@host"), "caddy");
        assert_eq!(mode_of(""), "");
        assert!(check_target_id("nginx@host").is_ok());
        assert!(check_target_id("npm@podman:npm_1").is_ok());
        assert!(check_target_id("nginx@docker:a b").is_err());
        assert!(check_target_id("apache@host").is_err());
        assert_eq!(target_of_mode("native").unwrap(), "nginx@host");
        assert_eq!(target_of_mode("npm").unwrap(), "");
        assert_eq!(target_of_mode("openresty").unwrap(), "openresty@host");
        assert!(target_of_mode("apache").is_err());
        assert!(is_external("x0123456789ab", None));
        assert!(!is_external("a0123456789ab", None));
        assert!(!is_external("abcd1", None));
        let t = tunnel_field(&J::parse(r#"{"on":true,"zone":"example.com","subdomain":"app","hostname":"app.example.com","x":1}"#).unwrap());
        assert_eq!(t.stringify(), r#"{"on":true,"zoneId":"","zone":"example.com","subdomain":"app","hostname":"app.example.com"}"#);
    }
}

#[cfg(test)]
mod npm_cert_tests {
    use super::*;

    #[test]
    fn letsencrypt_body_old_and_new() {
        let list = vec!["a.example.com".to_string()];
        let old = npm_letsencrypt_body(&list, "me@example.com", false, "", true);
        assert_eq!(old.get("meta").get("letsencrypt_email").as_str(), "me@example.com");
        let new = npm_letsencrypt_body(&list, "me@example.com", true, "tok", false);
        let m = new.get("meta");
        assert!(m.get("letsencrypt_email").is_null() && m.get("letsencrypt_agree").is_null());
        assert_eq!(m.get("dns_provider").as_str(), "cloudflare");
        assert_eq!(new.get("provider").as_str(), "letsencrypt");
        assert_eq!(new.get("domain_names").arr().len(), 1);
    }
}
