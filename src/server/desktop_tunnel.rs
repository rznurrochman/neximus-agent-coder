//! The Cloudflare Tunnel of the desktop's server for paired phones (Settings > Phone, src/views/phone.rs): Neximus
//! runs cloudflared itself, as a child process of the app (no service, no sudo), while the phone server is on.
//!
//! - Quick Tunnel: `cloudflared tunnel --url http://127.0.0.1:PORT`, no account; Cloudflare gives a random
//!   https://….trycloudflare.com address that changes each time cloudflared starts (a paired phone scans the new QR,
//!   which keeps its device: devices.rs `renew`).
//! - Own hostname: a remotely-managed tunnel of its own ("neximus-desktop-<pc>"), made with the Cloudflare API token
//!   that Remote Access / the Proxy menu saved: its one ingress rule (hostname → http://127.0.0.1:PORT), a proxied
//!   CNAME, and the tunnel token, kept encrypted; cloudflared runs it with `TUNNEL_TOKEN` (never on a command line).
//!
//! cloudflared is started again when it stops (every 15 seconds) until the tunnel is switched off. It gets SIGTERM
//! when the app ends (PR_SET_PDEATHSIG), so it never outlives Neximus.
use crate::os::posix::libc;
use crate::views::access::core::cf;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::io::Read;
use crate::os::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

/// The comment on the DNS record of the own hostname.
pub const DNS_COMMENT: &str = "Neximus desktop: paired phones";
/// How long to wait before cloudflared is started again.
const RETRY: Duration = Duration::from_secs(15);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Quick,
    Named,
}

impl Kind {
    pub fn key(self) -> &'static str {
        match self {
            Kind::Quick => "quick",
            Kind::Named => "named",
        }
    }
    pub fn of(key: &str) -> Kind {
        if key == "named" { Kind::Named } else { Kind::Quick }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Off,
    Starting,
    /// the public https:// address
    Ready(String),
    /// why it is not running (it is started again shortly)
    Failed(String),
}

struct Run {
    gen: u64,
    child: Option<Child>,
    /// what runs (None: stopped)
    spec: Option<Spec>,
}

fn run_slot() -> &'static Mutex<Run> {
    static R: OnceLock<Mutex<Run>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Run { gen: 0, child: None, spec: None }))
}

fn state_slot() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(Default::default)
}

static GEN: AtomicU64 = AtomicU64::new(0);

pub fn state() -> State {
    state_slot().lock().clone()
}

pub fn cloudflared() -> Option<String> {
    crate::views::access::core::which("cloudflared")
}

/// Sets the state of run `gen` (an older run says nothing any more) and tells the tab.
fn set_state(gen: u64, s: State) {
    if GEN.load(Ordering::SeqCst) != gen {
        return;
    }
    let changed = {
        let mut cur = state_slot().lock();
        let changed = *cur != s;
        *cur = s;
        changed
    };
    if changed {
        crate::rt::post(crate::views::phone::tunnel_changed);
    }
}

/// What to run: the kind, the local port, and for an own hostname its tunnel token and https:// address.
#[derive(Clone, Debug, PartialEq)]
pub struct Spec {
    pub kind: Kind,
    pub port: u16,
    pub token: String,
    pub public: String,
}

/// The arguments and environment of cloudflared for a spec.
fn command_of(spec: &Spec) -> (Vec<String>, Vec<(&'static str, String)>) {
    match spec.kind {
        Kind::Quick => (vec!["tunnel".into(), "--no-autoupdate".into(), "--url".into(), format!("http://127.0.0.1:{}", spec.port)], Vec::new()),
        Kind::Named => (vec!["tunnel".into(), "--no-autoupdate".into(), "run".into()], vec![("TUNNEL_TOKEN", spec.token.clone())]),
    }
}

/// Starts cloudflared (a tunnel already running is stopped first). Err when cloudflared is not installed.
pub fn start(spec: Spec) -> Result<(), String> {
    stop();
    let exe = cloudflared().ok_or("cloudflared is not installed: install it in Help > Dependencies.")?;
    if spec.kind == Kind::Named && spec.token.is_empty() {
        return Err("Set up the hostname first.".into());
    }
    let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    {
        let mut r = run_slot().lock();
        r.gen = gen;
        r.spec = Some(spec.clone());
    }
    set_state(gen, State::Starting);
    std::thread::Builder::new()
        .name("phone-tunnel".into())
        .spawn(move || supervise(gen, &exe, &spec))
        .map_err(|e| e.to_string())?;
    Ok(())
}

/// Starts cloudflared unless it runs already with this spec (a Quick Tunnel keeps its address).
pub fn ensure(spec: Spec) -> Result<(), String> {
    if run_slot().lock().spec.as_ref() == Some(&spec) {
        return Ok(());
    }
    start(spec)
}

/// Stops cloudflared (and its restarts).
pub fn stop() {
    let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let child = {
        let mut r = run_slot().lock();
        r.gen = gen;
        r.spec = None;
        r.child.take()
    };
    if let Some(mut c) = child {
        let _ = c.kill();
        let _ = c.wait();
    }
    set_state(gen, State::Off);
}

fn alive(gen: u64) -> bool {
    GEN.load(Ordering::SeqCst) == gen
}

/// Runs cloudflared, reads its log, and starts it again when it stops, until `gen` is not the current run.
fn supervise(gen: u64, exe: &str, spec: &Spec) {
    while alive(gen) {
        let (args, envs) = command_of(spec);
        let mut cmd = Command::new(exe);
        cmd.args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        unsafe {
            use crate::os::process::CommandExt;
            // (SIGTERM when this thread ends: the app quit or crashed)
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            });
        }
        let mut child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                set_state(gen, State::Failed(format!("cloudflared: {e}")));
                return;
            }
        };
        let err = child.stderr.take();
        {
            let mut r = run_slot().lock();
            if r.gen != gen {
                drop(r);
                let _ = child.kill();
                let _ = child.wait();
                return;
            }
            r.child = Some(child);
        }
        let last = err.map(|e| read_log(gen, spec, e)).unwrap_or_default();
        // cloudflared ended (or was stopped: then the run is no longer current)
        let child = run_slot().lock().child.take();
        if let Some(mut c) = child {
            let _ = c.wait();
        }
        if !alive(gen) {
            return;
        }
        let why = if last.is_empty() { "cloudflared stopped.".to_string() } else { format!("cloudflared stopped: {last}") };
        set_state(gen, State::Failed(format!("{why} Starting it again…")));
        for _ in 0..RETRY.as_secs() {
            if !alive(gen) {
                return;
            }
            std::thread::sleep(Duration::from_secs(1));
        }
        if alive(gen) {
            set_state(gen, State::Starting);
        }
    }
}

/// Reads cloudflared's log until it ends: Ready once the address is known (Quick) or a connection is registered
/// (own hostname). Returns the last error line.
fn read_log(gen: u64, spec: &Spec, mut err: impl Read) -> String {
    let mut buf = [0u8; 4096];
    let mut acc = String::new();
    let mut last = String::new();
    while let Ok(n) = err.read(&mut buf) {
        if n == 0 {
            break;
        }
        acc.push_str(&String::from_utf8_lossy(&buf[..n]));
        while let Some(i) = acc.find('\n') {
            let line: String = acc.drain(..=i).collect();
            match log_event(spec, &line) {
                Some(LogEvent::Ready(u)) => set_state(gen, State::Ready(u)),
                Some(LogEvent::Error(e)) => last = e,
                None => {}
            }
        }
        if acc.len() > 65536 {
            acc.clear();
        }
    }
    last
}

#[derive(Debug, PartialEq)]
enum LogEvent {
    Ready(String),
    Error(String),
}

/// What one line of cloudflared's log says.
fn log_event(spec: &Spec, line: &str) -> Option<LogEvent> {
    match spec.kind {
        Kind::Quick => {
            if let Some(u) = cf::quick_tunnel_url(line) {
                return Some(LogEvent::Ready(u));
            }
        }
        Kind::Named => {
            if line.contains("Registered tunnel connection") {
                return Some(LogEvent::Ready(spec.public.clone()));
            }
        }
    }
    let i = line.find(" ERR ")?;
    let msg = line[i + 5..].trim();
    (!msg.is_empty()).then(|| LogEvent::Error(msg.chars().take(300).collect()))
}

// ---------- the own hostname (Cloudflare API) ----------

/// The own hostname as it is saved (setting `phoneServer.named`; the token encrypted).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Named {
    pub host: String,
    pub zone: String,
    pub account: String,
    pub tunnel_id: String,
    pub dns_id: String,
    pub token_enc: String,
    /// the local port the ingress rule goes to
    pub port: u16,
}

impl Named {
    pub fn of(v: &Value) -> Option<Named> {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let n = Named { host: s("host"), zone: s("zone"), account: s("account"), tunnel_id: s("tunnelId"), dns_id: s("dnsId"), token_enc: s("tokenEnc"), port: v["port"].as_u64().unwrap_or(0) as u16 };
        (!n.host.is_empty() && !n.tunnel_id.is_empty()).then_some(n)
    }
    pub fn to_json(&self) -> Value {
        json!({ "host": self.host, "zone": self.zone, "account": self.account, "tunnelId": self.tunnel_id, "dnsId": self.dns_id, "tokenEnc": self.token_enc, "port": self.port })
    }
    pub fn url(&self) -> String {
        format!("https://{}", self.host)
    }
}

/// The Cloudflare API with the token Remote Access / the Proxy saved, and the account to work in (the one chosen
/// there, else the token's first). Err without a token.
pub fn saved_api() -> Result<(cf::Live, String), String> {
    use crate::views::firewall::netops::tunnel;
    let token = tunnel::saved_token().map_err(|e| e.to_string())?.ok_or("Save a Cloudflare API token first (Remote Access, Cloudflare): it needs Account › Cloudflare Tunnel › Edit, Account › Account Settings › Read, Zone › Zone › Read and Zone › DNS › Edit.")?;
    let live = cf::Live { token };
    let store = crate::store::Store::open().map_err(|e| e.to_string())?;
    let mut account = store.setting(crate::views::access::core::CF_ACCOUNT).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
    if account.is_empty() {
        account = cf::Api { t: &live }.usable_accounts()?.into_iter().next().map(|a| a.0).ok_or(cf::NO_ACCOUNT)?;
    }
    Ok((live, account))
}

/// Whether a Cloudflare API token is saved (without decrypting it).
pub fn has_token() -> bool {
    crate::store::Store::open().ok().and_then(|s| s.setting(crate::views::access::core::CF_TOKEN)).and_then(|v| v.as_str().map(|t| !t.is_empty())).unwrap_or(false)
}

/// The name of this PC's tunnel: "neximus-desktop-<hostname>".
pub fn tunnel_name() -> String {
    let h = crate::os::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    let h: String = h.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' }).collect();
    if h.is_empty() { "neximus-desktop".into() } else { format!("neximus-desktop-{h}") }
}

/// A valid first label for the hostname ("nx-laptop"): letters, digits and dashes, 1 to 63, no dash at the ends.
pub fn valid_label(l: &str) -> bool {
    !l.is_empty() && l.len() <= 63 && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') && !l.starts_with('-') && !l.ends_with('-')
}

/// The config of the tunnel: the hostname to the local server, everything else 404.
fn ingress(host: &str, port: u16) -> Value {
    json!({ "ingress": [
        { "hostname": host, "service": format!("http://127.0.0.1:{port}"), "originRequest": {} },
        { "service": "http_status:404" },
    ] })
}

/// Makes (or updates) the own hostname: the tunnel (the one made before when it still exists), its config, the DNS
/// record and the token. `before`: what was saved, to reuse its tunnel and replace its old DNS record.
pub fn setup_named(t: &dyn cf::Transport, account: &str, zone: &str, host: &str, port: u16, before: Option<&Named>) -> Result<(Named, String), String> {
    let api = cf::Api { t };
    let host = host.trim().trim_end_matches('.').to_ascii_lowercase();
    // the tunnel: the saved one when Cloudflare still has it
    let reuse = before.filter(|b| b.account == account).and_then(|b| api.tunnel(account, &b.tunnel_id).ok().filter(|i| !i.id.is_empty()).map(|_| b.tunnel_id.clone()));
    let tunnel_id = match reuse {
        Some(id) => id,
        None => api.create_tunnel(account, &tunnel_name())?,
    };
    api.put_config_raw(account, &tunnel_id, &ingress(&host, port))?;
    // the DNS record: ours already, someone else's (refused), or a new one
    let target = cf::tunnel_cname(&tunnel_id);
    let records = api.dns_records(zone, &host)?;
    let mut dns_id = String::new();
    for r in &records {
        let same = r["type"].as_str() == Some("CNAME") && r["content"].as_str() == Some(target.as_str());
        let ours_before = before.is_some_and(|b| !b.dns_id.is_empty() && r["id"].as_str() == Some(b.dns_id.as_str()));
        if same {
            dns_id = r["id"].as_str().unwrap_or("").to_string();
        } else if ours_before {
            let id = r["id"].as_str().unwrap_or("");
            api.update_dns(zone, id, &cf::dns_body_for(&host, &tunnel_id, DNS_COMMENT))?;
            dns_id = id.to_string();
        } else {
            return Err(format!("{host} has a DNS record already ({} {}): choose another name, or delete that record in Cloudflare.", r["type"].as_str().unwrap_or("?"), r["content"].as_str().unwrap_or("")));
        }
    }
    if dns_id.is_empty() {
        dns_id = api.add_dns_body(zone, &cf::dns_body_for(&host, &tunnel_id, DNS_COMMENT))?;
    }
    // the record of another hostname made before goes
    if let Some(b) = before.filter(|b| b.host != host && !b.dns_id.is_empty() && b.dns_id != dns_id) {
        let _ = api.delete_dns(&b.zone, &b.dns_id);
    }
    let token = api.token(account, &tunnel_id)?;
    Ok((Named { host, zone: zone.to_string(), account: account.to_string(), tunnel_id, dns_id, token_enc: String::new(), port }, token))
}

/// The ingress rule to another local port (after the port of the phone server changed).
pub fn set_port(t: &dyn cf::Transport, n: &Named, port: u16) -> Result<(), String> {
    cf::Api { t }.put_config_raw(&n.account, &n.tunnel_id, &ingress(&n.host, port))
}

/// Removes the own hostname: its DNS record and the tunnel (what is gone already is no error). Warnings back.
pub fn remove_named(t: &dyn cf::Transport, n: &Named) -> Result<Vec<String>, String> {
    let api = cf::Api { t };
    let mut warnings = Vec::new();
    if !n.dns_id.is_empty() {
        if let Err(e) = api.delete_dns(&n.zone, &n.dns_id) {
            warnings.push(format!("DNS {}: {e}", n.host));
        }
    }
    let _ = t.call("DELETE", &format!("/accounts/{}/cfd_tunnel/{}/connections", n.account, n.tunnel_id), None);
    if let Err(e) = t.call("DELETE", &format!("/accounts/{}/cfd_tunnel/{}", n.account, n.tunnel_id), None) {
        warnings.push(format!("Tunnel: {e}"));
    }
    Ok(warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex as StdMutex;

    fn spec(kind: Kind) -> Spec {
        Spec { kind, port: 4779, token: "eyJ0b2tlbg".into(), public: "https://nx.example.com".into() }
    }

    #[test]
    fn the_commands_of_both_kinds() {
        let (a, e) = command_of(&spec(Kind::Quick));
        assert_eq!(a, ["tunnel", "--no-autoupdate", "--url", "http://127.0.0.1:4779"]);
        assert!(e.is_empty());
        let (a, e) = command_of(&spec(Kind::Named));
        assert_eq!(a, ["tunnel", "--no-autoupdate", "run"]);
        // (the token in the environment, never on the command line)
        assert!(!a.iter().any(|x| x.contains("eyJ")));
        assert_eq!(e, [("TUNNEL_TOKEN", "eyJ0b2tlbg".to_string())]);
    }

    #[test]
    fn the_log_says_when_it_is_ready() {
        let q = spec(Kind::Quick);
        assert_eq!(log_event(&q, "2026-11-30T10:00:00Z INF |  https://brave-cat-1234.trycloudflare.com  |"), Some(LogEvent::Ready("https://brave-cat-1234.trycloudflare.com".into())));
        assert_eq!(log_event(&q, "2026-11-30T10:00:00Z INF Starting tunnel"), None);
        assert_eq!(log_event(&q, "2026-11-30T10:00:01Z ERR failed to request quick Tunnel: 429 Too Many Requests"), Some(LogEvent::Error("failed to request quick Tunnel: 429 Too Many Requests".into())));
        let n = spec(Kind::Named);
        assert_eq!(log_event(&n, "2026-11-30T10:00:02Z INF Registered tunnel connection connIndex=0 location=sin01"), Some(LogEvent::Ready("https://nx.example.com".into())));
        assert_eq!(log_event(&n, "x https://a-b.trycloudflare.com"), None);
    }

    #[test]
    fn labels_and_names() {
        assert!(valid_label("nx-laptop") && valid_label("a1"));
        for l in ["", "-a", "a-", "a.b", "a_b", &"x".repeat(64)] {
            assert!(!valid_label(l), "{l}");
        }
        assert!(tunnel_name().starts_with("neximus-desktop"));
        let n = Named { host: "nx.example.com".into(), zone: "z".into(), account: "a".into(), tunnel_id: "t".into(), dns_id: "d".into(), token_enc: "e".into(), port: 4779 };
        assert_eq!(Named::of(&n.to_json()), Some(n.clone()));
        assert_eq!(Named::of(&json!({})), None);
        assert_eq!(n.url(), "https://nx.example.com");
    }

    /// The Cloudflare API, recorded: (method, path, body) of each call, answers by the first matching rule.
    struct Mock {
        calls: StdMutex<Vec<(String, String, Option<Value>)>>,
        answers: Vec<(&'static str, &'static str, Result<Value, String>)>,
    }

    impl cf::Transport for Mock {
        fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
            self.calls.lock().unwrap().push((method.into(), path.into(), body.cloned()));
            self.answers.iter().find(|(m, p, _)| *m == method && path.contains(p)).map(|x| x.2.clone()).unwrap_or(Ok(json!({})))
        }
    }

    fn mock(answers: Vec<(&'static str, &'static str, Result<Value, String>)>) -> Mock {
        Mock { calls: StdMutex::new(Vec::new()), answers }
    }

    #[test]
    fn a_new_hostname_makes_tunnel_config_dns_and_token() {
        let m = mock(vec![
            ("POST", "/cfd_tunnel", Ok(json!({ "id": "tun1" }))),
            ("GET", "/dns_records?name=", Ok(json!([]))),
            ("POST", "/dns_records", Ok(json!({ "id": "dns1" }))),
            ("GET", "/token", Ok(json!("TOKEN1"))),
        ]);
        let (n, token) = setup_named(&m, "acc", "zone1", "NX-Laptop.example.com.", 4779, None).unwrap();
        assert_eq!(token, "TOKEN1");
        assert_eq!((n.host.as_str(), n.tunnel_id.as_str(), n.dns_id.as_str(), n.port), ("nx-laptop.example.com", "tun1", "dns1", 4779));
        let calls = m.calls.lock().unwrap();
        let put = calls.iter().find(|c| c.0 == "PUT").unwrap();
        assert_eq!(put.1, "/accounts/acc/cfd_tunnel/tun1/configurations");
        assert_eq!(put.2.as_ref().unwrap()["config"]["ingress"][0], json!({ "hostname": "nx-laptop.example.com", "service": "http://127.0.0.1:4779", "originRequest": {} }));
        assert_eq!(put.2.as_ref().unwrap()["config"]["ingress"][1]["service"], "http_status:404");
        let dns = calls.iter().find(|c| c.0 == "POST" && c.1.contains("dns_records")).unwrap();
        assert_eq!(dns.2.as_ref().unwrap()["content"], "tun1.cfargotunnel.com");
        assert_eq!(dns.2.as_ref().unwrap()["proxied"], true);
    }

    #[test]
    fn someone_elses_dns_record_is_not_taken() {
        let m = mock(vec![
            ("POST", "/cfd_tunnel", Ok(json!({ "id": "tun1" }))),
            ("GET", "/dns_records?name=", Ok(json!([{ "id": "r9", "type": "A", "content": "203.0.113.5" }]))),
        ]);
        let e = setup_named(&m, "acc", "zone1", "www.example.com", 4779, None).unwrap_err();
        assert!(e.contains("has a DNS record already") && e.contains("203.0.113.5"), "{e}");
        assert!(!m.calls.lock().unwrap().iter().any(|c| c.0 == "PUT" && c.1.contains("dns_records")));
    }

    #[test]
    fn setting_up_again_reuses_the_tunnel_and_moves_the_record() {
        let before = Named { host: "old.example.com".into(), zone: "zone1".into(), account: "acc".into(), tunnel_id: "tun1".into(), dns_id: "dns-old".into(), token_enc: "x".into(), port: 4779 };
        let m = mock(vec![
            ("GET", "/cfd_tunnel/tun1/token", Ok(json!("TOKEN2"))),
            ("GET", "/cfd_tunnel/tun1", Ok(json!({ "id": "tun1", "name": "neximus-desktop-pc" }))),
            ("GET", "/dns_records?name=", Ok(json!([]))),
            ("POST", "/dns_records", Ok(json!({ "id": "dns-new" }))),
        ]);
        let (n, token) = setup_named(&m, "acc", "zone1", "new.example.com", 5000, Some(&before)).unwrap();
        assert_eq!((n.tunnel_id.as_str(), n.dns_id.as_str(), n.port, token.as_str()), ("tun1", "dns-new", 5000, "TOKEN2"));
        let calls = m.calls.lock().unwrap();
        assert!(!calls.iter().any(|c| c.0 == "POST" && c.1.ends_with("/cfd_tunnel")), "no second tunnel");
        assert!(calls.iter().any(|c| c.0 == "DELETE" && c.1 == "/zones/zone1/dns_records/dns-old"), "the old record goes");
    }

    #[test]
    fn accounts_and_zones_without_the_listing_permissions() {
        // a token without Account Settings: Read: Cloudflare lists no account, the zones name it
        let m = mock(vec![
            ("GET", "/accounts?", Ok(json!([]))),
            ("GET", "/zones?per_page=50", Ok(json!([{ "id": "z1", "name": "example.com", "account": { "id": "acc1", "name": "My account" } }]))),
        ]);
        let api = cf::Api { t: &m };
        assert_eq!(api.usable_accounts().unwrap(), vec![("acc1".to_string(), "My account".to_string())]);
        // neither: the message names the permissions
        let m = mock(vec![("GET", "/accounts?", Ok(json!([]))), ("GET", "/zones?", Ok(json!([])))]);
        let api = cf::Api { t: &m };
        let e = api.usable_accounts().unwrap_err();
        assert!(e.contains("Account Settings › Read"), "{e}");
        let (zones, why) = api.zones_or_why("acc1");
        assert!(zones.is_empty() && why.unwrap().contains("Zone › Zone › Read"));
        // a refused call says so too
        let m = mock(vec![("GET", "/zones?", Err("Authentication error (10000)".into()))]);
        let (_, why) = cf::Api { t: &m }.zones_or_why("acc1");
        assert!(why.unwrap().contains("Authentication error"));
        // a token that lists them: no message
        let m = mock(vec![("GET", "/accounts?", Ok(json!([{ "id": "acc1", "name": "A" }]))), ("GET", "/zones?", Ok(json!([{ "id": "z1", "name": "example.com" }])))]);
        let api = cf::Api { t: &m };
        assert_eq!(api.usable_accounts().unwrap().len(), 1);
        assert_eq!(api.zones_or_why("acc1"), (vec![("z1".to_string(), "example.com".to_string())], None));
    }

    #[test]
    fn removing_deletes_the_record_and_the_tunnel() {
        let n = Named { host: "nx.example.com".into(), zone: "zone1".into(), account: "acc".into(), tunnel_id: "tun1".into(), dns_id: "dns1".into(), token_enc: String::new(), port: 4779 };
        let m = mock(vec![]);
        assert!(remove_named(&m, &n).unwrap().is_empty());
        let paths: Vec<String> = m.calls.lock().unwrap().iter().filter(|c| c.0 == "DELETE").map(|c| c.1.clone()).collect();
        assert_eq!(paths, ["/zones/zone1/dns_records/dns1", "/accounts/acc/cfd_tunnel/tun1/connections", "/accounts/acc/cfd_tunnel/tun1"]);
        let m = mock(vec![]);
        set_port(&m, &n, 5001).unwrap();
        assert_eq!(m.calls.lock().unwrap()[0].2.as_ref().unwrap()["config"]["ingress"][0]["service"], "http://127.0.0.1:5001");
    }

    #[test]
    fn a_fake_cloudflared_runs_and_stops() {
        // (a script in place of cloudflared, on PATH for this test: prints a quick-tunnel address, then waits)
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-fake-cfd-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("cloudflared");
        crate::os::fs::write(&bin, "#!/bin/sh\necho \"INF |  https://fake-name-1234.trycloudflare.com  |\" >&2\nexec sleep 30\n").unwrap();
        use crate::os::posix::fs::PermissionsExt;
        crate::os::fs::set_permissions(&bin, crate::os::fs::Permissions::from_mode(0o755)).unwrap();
        let old = std::env::var_os("PATH").unwrap_or_default();
        std::env::set_var("PATH", format!("{}:{}", dir.display(), old.to_string_lossy()));
        start(spec(Kind::Quick)).unwrap();
        let mut ready = State::Off;
        for _ in 0..50 {
            ready = state();
            if matches!(ready, State::Ready(_)) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        std::env::set_var("PATH", old);
        assert_eq!(ready, State::Ready("https://fake-name-1234.trycloudflare.com".into()));
        stop();
        assert_eq!(state(), State::Off);
        assert!(run_slot().lock().child.is_none());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
