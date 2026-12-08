//! Settings > Phone (ui/phone.xml): the Neximus Android app paired with this desktop. The switch starts the desktop's
//! server for paired phones (src/server/desktop.rs) and is remembered (setting `phoneServer`: {on, port, lan,
//! address}); the pairing card makes a one-time code for the address the phone should use (this PC's network
//! addresses, the Cloudflare Tunnel hostnames that point to http://localhost:PORT, or one typed in) and shows it as a
//! QR; the devices card lists the paired phones with rename and revoke. The tunnel card runs a Cloudflare Tunnel
//! with the server (src/server/desktop_tunnel.rs): a Quick Tunnel (no account) or this PC's own hostname (setting
//! `phoneServer.tunnel`, `.kind`, `.named`).
use crate::app;
use crate::rt;
use crate::server::desktop_tunnel::{self as tun, Kind, Named, State};
use crate::server::{desktop, devices};
use crate::ui::{self, esc, find};
use crate::views::access::core::qr;
use crate::views::devtoys::on_combo;
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::ffi::c_void;

const SETTING: &str = "phoneServer";

#[derive(Default)]
struct St {
    built: bool,
    filling: bool,
    /// the choices of the address list: (label, address); the last one is "Another address…" (empty address)
    addrs: Vec<(String, String)>,
    /// the Cloudflare Tunnel hostnames found for the port (None: not looked for yet)
    tunnels: Option<Vec<String>>,
    looking: bool,
    qr: Option<qr::Qr>,
    expires: i64,
    ticking: bool,
    /// the error of the last start (shown until the next one)
    error: String,
    /// the address the shown QR carries
    qr_addr: String,
    /// the zones of the Cloudflare token: (id, name) (None: not loaded yet; Err: why not)
    zones: Option<Result<Vec<(String, String)>, String>>,
    zones_loading: bool,
    /// the zone list shows the loaded zones
    zones_shown: bool,
    /// a Cloudflare API call of the tunnel card runs
    busy: bool,
    /// the tunnel's last error (setup, removal, start)
    tun_error: String,
    /// the last public address of the tunnel in this run (a new Quick Tunnel address is told)
    last_ready: Option<String>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
}

fn st<T>(f: impl FnOnce(&mut St) -> T) -> T {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

// ---------- the setting ----------

#[derive(Clone, Debug, PartialEq)]
struct Conf {
    on: bool,
    port: u16,
    lan: bool,
    address: String,
    /// also through Cloudflare Tunnel
    tunnel: bool,
    kind: Kind,
    named: Option<Named>,
}

fn conf_of(v: Option<Value>) -> Conf {
    let v = v.unwrap_or(Value::Null);
    Conf {
        on: v["on"].as_bool().unwrap_or(false),
        port: v["port"].as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0).unwrap_or(desktop::DEFAULT_PORT),
        lan: v["lan"].as_bool().unwrap_or(true),
        address: v["address"].as_str().unwrap_or("").to_string(),
        tunnel: v["tunnel"].as_bool().unwrap_or(false),
        kind: Kind::of(v["kind"].as_str().unwrap_or("")),
        named: Named::of(&v["named"]),
    }
}

fn conf() -> Conf {
    conf_of(app::with(|a| a.store.setting(SETTING)))
}

fn save_conf(c: &Conf) {
    let named = c.named.as_ref().map(|n| n.to_json()).unwrap_or(Value::Null);
    app::with(|a| a.store.set_setting(SETTING, &json!({ "on": c.on, "port": c.port, "lan": c.lan, "address": c.address, "tunnel": c.tunnel, "kind": c.kind.key(), "named": named })));
}

/// Starts (or restarts) the server as the setting says; the error is kept for the status line.
fn apply_conf(c: &Conf) -> Result<(), String> {
    let r = if c.on { desktop::start(c.port, c.lan).map(|_| ()) } else {
        desktop::stop();
        Ok(())
    };
    st(|s| s.error = r.as_ref().err().cloned().unwrap_or_default());
    apply_tunnel(c);
    r
}

/// Runs the tunnel when the server and the tunnel are on (a running Quick Tunnel keeps its address), else stops it.
fn apply_tunnel(c: &Conf) {
    let r = match tunnel_spec(c) {
        Ok(Some(spec)) if desktop::running().is_some() => tun::ensure(spec),
        Ok(_) => {
            tun::stop();
            Ok(())
        }
        Err(e) => {
            tun::stop();
            Err(e)
        }
    };
    st(|s| s.tun_error = r.err().unwrap_or_default());
}

/// What cloudflared should run (None: the tunnel is off; Err: it cannot run).
fn tunnel_spec(c: &Conf) -> Result<Option<tun::Spec>, String> {
    if !c.on || !c.tunnel {
        return Ok(None);
    }
    match c.kind {
        Kind::Quick => Ok(Some(tun::Spec { kind: Kind::Quick, port: c.port, token: String::new(), public: String::new() })),
        Kind::Named => {
            let Some(n) = &c.named else {
                return Ok(None);
            };
            let token = crate::secrets::unprotect(&n.token_enc).map_err(|_| "The tunnel token could not be decrypted here: set up the hostname again.".to_string())?;
            Ok(Some(tun::Spec { kind: Kind::Named, port: c.port, token, public: n.url() }))
        }
    }
}

/// Once at the start of the app: the action that opens the tab, and (`start`: the desktop app, not `--serve`) the
/// server again when it was left on.
pub fn init(start: bool) {
    rt::on("phone.open", open_tab);
    let c = conf();
    if start && c.on {
        if let Err(e) = apply_conf(&c) {
            crate::views::toast_error(&format!("Phone: {e}"));
        }
    }
}

// ---------- the tab ----------

/// Settings, on its Phone tab.
pub fn open_tab() {
    crate::show_view("settings");
    let tabs = w("set.tabs");
    if tabs != R_INVALID_ID {
        ui::select_tab(tabs, 2);
        refresh();
    }
}

/// Builds the tab into `host` (Settings builds it the first time it shows).
pub fn build(host: Rid) {
    if host == R_INVALID_ID || st(|s| s.built) {
        return;
    }
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("phone.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.built = true);
    // (the Android app: this phone's own settings first)
    #[cfg(all(target_os = "android", nx_mobile))]
    crate::mobile::device_card(root);
    unsafe { Rcustom_set_paint_callback(w("phone.qr"), Some(qr_paint), std::ptr::null_mut()) };
    rt::on("phone.on", switched);
    rt::on("phone.lan", || {});
    rt::on("phone.apply", apply_form);
    rt::on("phone.addrs", || look_for_tunnels(true));
    rt::on("phone.code", make_code);
    rt::on("phone.proxy", || crate::show_view("proxy"));
    rt::on("phone.revoke-all", revoke_all);
    rt::on_arg("phone.rename", |id, _| rename(id));
    rt::on_arg("phone.revoke", |id, _| revoke(id));
    rt::on("phone.tun-on", tunnel_switched);
    rt::on("phone.named-setup", named_setup);
    rt::on("phone.named-remove", named_remove);
    rt::on("phone.access", || crate::show_view("access"));
    rt::on("phone.deps", || crate::views::help::open("dep:cloudflared"));
    on_combo(w("phone.tun-kind"), |_| {
        if !st(|s| s.filling) {
            kind_chosen();
        }
    });
    on_combo(w("phone.addr"), |_| {
        if !st(|s| s.filling) {
            address_chosen();
        }
    });
    let c = conf();
    st(|s| s.filling = true);
    unsafe {
        Rcheckbox_set_checked(w("phone.on"), c.on as i32);
        Rcheckbox_set_checked(w("phone.lan"), c.lan as i32);
        Rcheckbox_set_checked(w("phone.tun-on"), c.tunnel as i32);
        let kinds = w("phone.tun-kind");
        Rcombo_box_add_item(kinds, cstr("Quick Tunnel: no account, the address changes").as_ptr());
        Rcombo_box_add_item(kinds, cstr("My own hostname (Cloudflare account)").as_ptr());
        Rcombo_box_set_selected(kinds, (c.kind == Kind::Named) as i32);
    }
    ui::set_input_text(w("phone.port"), &c.port.to_string());
    ui::set_input_text(w("phone.sub"), &c.named.as_ref().and_then(|n| n.host.split('.').next().map(String::from)).unwrap_or_else(default_label));
    st(|s| s.filling = false);
    refresh();
}

/// What the tab shows, again (when Settings opens on it, and after a change).
pub fn refresh() {
    if !st(|s| s.built) {
        return;
    }
    // (a token fixed in the meantime: the domains are read again)
    st(|s| {
        if matches!(s.zones, Some(Err(_))) {
            s.zones = None;
        }
    });
    render_status();
    render_tunnel();
    fill_addresses();
    render_devices();
    if st(|s| s.tunnels.is_none()) {
        look_for_tunnels(false);
    }
}

/// The devices changed (a phone paired, a revoke): the list again, when the tab is built.
pub fn devices_changed() {
    if st(|s| s.built) {
        render_devices();
    }
}

fn render_status() {
    let c = conf();
    let err = st(|s| s.error.clone());
    let text = match desktop::running() {
        Some(addr) if c.lan => format!("\u{f058}  Serving paired phones on port {} of every network of this PC.", addr.port()),
        Some(addr) => format!("\u{f058}  Serving paired phones on 127.0.0.1:{} only (through a Cloudflare Tunnel).", addr.port()),
        None if !err.is_empty() => "Not running.".to_string(),
        None => "Off: the phones cannot reach this PC.".to_string(),
    };
    ui::set_text(w("phone.status"), &text);
    ui::set_text(w("phone.error"), &err);
    let on = desktop::running().is_some();
    unsafe { Rwidget_set_enabled(w("phone.code"), on as i32) };
    if !on {
        clear_code();
        ui::set_text(w("phone.expires"), "Switch on Serve paired phones first.");
    } else if st(|s| s.qr.is_none()) {
        ui::set_text(w("phone.expires"), "");
    }
}

fn switched() {
    if st(|s| s.filling) {
        return;
    }
    let on = unsafe { Rcheckbox_is_checked(w("phone.on")) != 0 };
    let mut c = read_form().unwrap_or_else(|_| conf());
    c.on = on;
    save_conf(&c);
    match apply_conf(&c) {
        Ok(()) if on => crate::views::toast("Phone: Neximus now serves paired phones."),
        Ok(()) => crate::views::toast("Phone: stopped; the phones cannot reach this PC."),
        Err(e) => crate::views::toast_error(&format!("Phone: {e}")),
    }
    st(|s| s.tunnels = None);
    refresh();
}

/// The port and network choice of the form.
fn read_form() -> Result<Conf, String> {
    let mut c = conf();
    let p = ui::input_text(w("phone.port"));
    let port: u16 = p.trim().parse().ok().filter(|p| *p >= 1024).ok_or_else(|| format!("\"{}\" is not a port: use a number from 1024 to 65535.", p.trim()))?;
    c.port = port;
    c.lan = unsafe { Rcheckbox_is_checked(w("phone.lan")) != 0 };
    Ok(c)
}

fn apply_form() {
    let c = match read_form() {
        Ok(c) => c,
        Err(e) => {
            ui::set_text(w("phone.error"), &e);
            return;
        }
    };
    save_conf(&c);
    if c.on {
        match apply_conf(&c) {
            Ok(()) => crate::views::toast(&format!("Phone: serving on port {}.", c.port)),
            Err(e) => crate::views::toast_error(&format!("Phone: {e}")),
        }
    }
    // the own hostname goes to the new port too
    if let Some(n) = c.named.clone().filter(|n| n.port != c.port) {
        let port = c.port;
        cf_call(
            move || {
                let (live, _) = tun::saved_api()?;
                tun::set_port(&live, &n, port)
            },
            move |r: Result<(), String>| match r {
                Ok(()) => {
                    let mut c = conf();
                    if let Some(n) = c.named.as_mut() {
                        n.port = port;
                    }
                    save_conf(&c);
                }
                Err(e) => st(|s| s.tun_error = format!("The hostname still goes to the old port: {e}")),
            },
        );
    }
    st(|s| s.tunnels = None);
    refresh();
}

// ---------- the address for the phone ----------

/// The choices: the address of Neximus's own tunnel (when it runs), this PC's network addresses (when reachable on
/// the network), the hostnames of the Proxy's tunnel, another address.
fn address_choices(c: &Conf, own: Option<&str>, lan_ips: &[String], tunnels: &[String]) -> Vec<(String, String)> {
    let mut v = Vec::new();
    if let Some(u) = own {
        let what = if c.kind == Kind::Quick { "Quick Tunnel" } else { "Cloudflare Tunnel" };
        v.push((format!("{what}: {u}"), u.to_string()));
    }
    if c.lan {
        for ip in lan_ips {
            v.push((format!("Wi-Fi / LAN: http://{ip}:{}", c.port), format!("http://{ip}:{}", c.port)));
        }
    }
    for h in tunnels {
        let u = format!("https://{h}");
        if own != Some(u.as_str()) {
            v.push((format!("Cloudflare Tunnel: {u}"), u));
        }
    }
    v.push(("Another address…".to_string(), String::new()));
    v
}

fn fill_addresses() {
    let c = conf();
    let tunnels = st(|s| s.tunnels.clone()).unwrap_or_default();
    let own = match tun::state() {
        State::Ready(u) => Some(u),
        _ => None,
    };
    let choices = address_choices(&c, own.as_deref(), &desktop::lan_addresses(), &tunnels);
    // the one chosen before, else the first
    let custom = !c.address.is_empty() && !choices.iter().any(|(_, a)| *a == c.address);
    let sel = if custom { choices.len() - 1 } else { choices.iter().position(|(_, a)| !a.is_empty() && *a == c.address).unwrap_or(0) };
    let combo = w("phone.addr");
    st(|s| s.filling = true);
    unsafe {
        Rcombo_box_clear_items(combo);
        for (label, _) in &choices {
            Rcombo_box_add_item(combo, cstr(label).as_ptr());
        }
        Rcombo_box_set_selected(combo, sel as i32);
    }
    if custom {
        ui::set_input_text(w("phone.custom"), &c.address);
    }
    st(|s| {
        s.addrs = choices;
        s.filling = false;
    });
    // (a QR for an address that is gone, an old Quick Tunnel, is not shown any more)
    if st(|s| s.qr.is_some() && s.qr_addr != chosen_address()) {
        clear_code();
        ui::set_text(w("phone.expires"), "The address changed: make a new code.");
    }
    address_hints();
}

fn address_chosen() {
    let mut c = conf();
    let a = chosen_address();
    if !a.is_empty() {
        c.address = a;
        save_conf(&c);
    }
    clear_code();
    address_hints();
}

/// The address of the list, or the one typed in for "Another address…".
fn chosen_address() -> String {
    let i = unsafe { Rcombo_box_get_selected(w("phone.addr")) };
    let a = st(|s| s.addrs.get(i.max(0) as usize).map(|x| x.1.clone())).unwrap_or_default();
    if a.is_empty() {
        ui::input_text(w("phone.custom")).trim().to_string()
    } else {
        a
    }
}

fn address_hints() {
    let c = conf();
    let i = unsafe { Rcombo_box_get_selected(w("phone.addr")) };
    let a = st(|s| s.addrs.get(i.max(0) as usize).map(|x| x.1.clone())).unwrap_or_default();
    let custom = a.is_empty();
    ui::visible(w("phone.custom"), custom);
    let hint = if custom {
        "An address where the phone reaches this PC, such as a Tailscale address or a hostname of another tunnel.".to_string()
    } else if a.ends_with(".trycloudflare.com") {
        "Works from anywhere, over HTTPS, while the Quick Tunnel runs. Its address changes when cloudflared or Neximus starts again: then make a new code and scan it (Settings > Mobile app > Scan a new QR code in the app); the phone stays paired.".to_string()
    } else if a.starts_with("https://") {
        "Works from anywhere, over HTTPS, as long as cloudflared runs.".to_string()
    } else {
        format!("The phone must be on the same network as this PC. The connection is plain HTTP: use it on a network you trust (a tunnel is HTTPS). If the phone cannot connect, allow TCP port {} in the Firewall menu.", c.port)
    };
    ui::set_text(w("phone.addr-hint"), &hint);
    let tunnels = st(|s| s.tunnels.clone());
    let looking = st(|s| s.looking);
    let t = match tunnels {
        _ if looking => "Looking for Cloudflare Tunnel hostnames…".to_string(),
        Some(l) if !l.is_empty() => format!("Cloudflare Tunnel: {} point to this server.", l.join(", ")),
        _ if c.tunnel => String::new(),
        _ => format!("For outside your network: switch on Cloudflare Tunnel above, or add a hostname to http://localhost:{} in the Proxy menu (Tunnel engine) and look again.", c.port),
    };
    ui::visible(w("phone.tunnel-hint"), !t.is_empty());
    ui::set_text(w("phone.tunnel-hint"), &t);
    ui::visible(w("phone.proxy-row"), !c.tunnel);
}

/// The hostnames of this PC's Cloudflare Tunnel that go to http://localhost:PORT (off the UI thread: it runs
/// cloudflared's detection, as the Proxy menu does).
fn look_for_tunnels(told: bool) {
    if st(|s| s.looking) {
        return;
    }
    st(|s| s.looking = true);
    address_hints();
    let port = conf().port;
    std::thread::spawn(move || {
        let found = tunnel_hostnames(port);
        rt::post(move || {
            st(|s| {
                s.looking = false;
                s.tunnels = Some(found.clone().unwrap_or_default());
            });
            if told {
                match &found {
                    Ok(l) if l.is_empty() => crate::views::toast("No Cloudflare Tunnel hostname points to this server yet."),
                    Ok(l) => crate::views::toast(&format!("Found {} tunnel hostname(s).", l.len())),
                    Err(e) => crate::views::toast_error(&format!("Cloudflare Tunnel: {e}")),
                }
            }
            if st(|s| s.built) {
                fill_addresses();
            }
        });
    });
}

fn tunnel_hostnames(port: u16) -> Result<Vec<String>, String> {
    use crate::views::firewall::netops::{host, tunnel};
    host::connect(host::LOCAL, None, None).map_err(|e| e.to_string())?;
    let items = tunnel::items(host::LOCAL, None).map_err(|e| e.to_string())?;
    let items: Vec<Value> = items.iter().filter_map(|i| serde_json::from_str(&i.stringify()).ok()).collect();
    Ok(tunnel_matches(&items, port))
}

/// The hostnames of tunnel items (the Proxy's JSON) whose service is http(s)://localhost:PORT.
fn tunnel_matches(items: &[Value], port: u16) -> Vec<String> {
    let local = |h: &str| matches!(h, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0");
    let mut out: Vec<String> = items
        .iter()
        .filter(|i| i["enabled"].as_bool() != Some(false) && i["path"].as_str().unwrap_or("").is_empty())
        .filter(|i| i["scheme"].as_str() == Some("http") && local(i["forwardHost"].as_str().unwrap_or("")) && i["forwardPort"].as_u64() == Some(port as u64))
        .filter_map(|i| i["tunnel"]["hostname"].as_str().map(String::from))
        .filter(|h| !h.is_empty())
        .collect();
    out.sort();
    out.dedup();
    out
}

// ---------- the tunnel ----------

fn is_quick(url: &str) -> bool {
    url.ends_with(".trycloudflare.com")
}

/// "nx-<this PC's name>", the first label offered for the own hostname.
fn default_label() -> String {
    let n = tun::tunnel_name();
    let pc = n.trim_start_matches("neximus-desktop").trim_start_matches('-');
    let l: String = format!("nx-{pc}").trim_end_matches('-').chars().take(63).collect();
    if tun::valid_label(&l) { l } else { "nx".into() }
}

/// The tunnel's state changed (cloudflared started, a new address, a failure): the address follows, the tab shows it.
pub fn tunnel_changed() {
    if let State::Ready(url) = tun::state() {
        let mut c = conf();
        // the address for the QR follows the tunnel's (a Quick Tunnel's changes on each start)
        if c.tunnel && (c.address.is_empty() || (is_quick(&c.address) && c.address != url)) {
            c.address = url.clone();
            save_conf(&c);
        }
        let before = st(|s| s.last_ready.replace(url.clone()));
        if before.is_some_and(|b| b != url && is_quick(&b)) && !devices::all().is_empty() {
            crate::tray::notify("Quick Tunnel: new address", "Phones away from this network need a new code: Settings > Phone, then in the app Scan a new QR code (they stay paired).");
        }
    }
    if st(|s| s.built) {
        render_tunnel();
        fill_addresses();
        render_status();
    }
}

fn tunnel_switched() {
    if st(|s| s.filling) {
        return;
    }
    let mut c = conf();
    c.tunnel = unsafe { Rcheckbox_is_checked(w("phone.tun-on")) != 0 };
    save_conf(&c);
    apply_tunnel(&c);
    if c.tunnel && !c.on {
        crate::views::toast("Phone: the tunnel starts with Serve paired phones.");
    }
    refresh();
}

fn kind_chosen() {
    let mut c = conf();
    c.kind = if unsafe { Rcombo_box_get_selected(w("phone.tun-kind")) } == 1 { Kind::Named } else { Kind::Quick };
    save_conf(&c);
    apply_tunnel(&c);
    refresh();
}

fn render_tunnel() {
    let c = conf();
    let named = c.kind == Kind::Named;
    let installed = tun::cloudflared().is_some();
    let (busy, err) = st(|s| (s.busy, s.tun_error.clone()));
    ui::visible(w("phone.named-box"), named);
    ui::visible(w("phone.deps"), !installed);
    if named {
        let has_token = tun::has_token();
        ui::visible(w("phone.access"), !has_token);
        ui::visible(w("phone.named-form"), has_token);
        ui::visible(w("phone.named-remove"), c.named.is_some());
        let info = match (&c.named, has_token) {
            (Some(n), _) => format!("This PC's hostname: {} (its own tunnel in your Cloudflare account). Set it up again to change the name.", n.url()),
            (None, false) => "Neximus uses the Cloudflare API token of Remote Access to make this PC a tunnel and a hostname (a fixed address: the phone pairs once). Save a token first.".into(),
            (None, true) => "Choose a name and one of your domains: Neximus makes this PC's tunnel, the DNS record and its token. The phone pairs once and keeps the address.".into(),
        };
        ui::set_text(w("phone.named-info"), &info);
        unsafe {
            Rwidget_set_enabled(w("phone.named-setup"), (has_token && !busy) as i32);
            Rwidget_set_enabled(w("phone.named-remove"), (!busy) as i32);
        }
        if has_token && st(|s| s.zones.is_none() && !s.zones_loading) {
            load_zones();
        }
        // (once the zones are known: a refresh keeps the domain being chosen)
        if !st(|s| s.zones_shown) {
            fill_zones(c.named.as_ref().map(|n| n.zone.as_str()));
        }
    }
    let text = if !err.is_empty() {
        err
    } else if busy {
        "Talking to Cloudflare…".into()
    } else if !installed {
        "cloudflared is not installed on this PC: install it (Help > Dependencies), then switch the tunnel on.".into()
    } else if !c.tunnel {
        "Off.".into()
    } else if named && c.named.is_none() {
        "Set up the hostname to start the tunnel.".into()
    } else if desktop::running().is_none() {
        "Starts with Serve paired phones.".into()
    } else {
        match tun::state() {
            State::Off => "Not running.".into(),
            State::Starting => "Starting cloudflared…".into(),
            State::Ready(u) => format!("\u{f058}  Phones reach this PC at {u}"),
            State::Failed(e) => e,
        }
    };
    ui::set_text(w("phone.tun-status"), &text);
}

// ---------- from a paired phone (/api/devices/tunnel) ----------

/// The tunnel as a paired phone sees it: whether it can be controlled (this is the desktop app's server), on, kind,
/// state, the public address, why it does not run.
pub fn remote_state() -> Value {
    let c = conf();
    let (state, url) = match tun::state() {
        State::Off => ("off", String::new()),
        State::Starting => ("starting", String::new()),
        State::Ready(u) => ("ready", u),
        State::Failed(_) => ("failed", String::new()),
    };
    let error = match tun::state() {
        State::Failed(e) => e,
        _ => st(|s| s.tun_error.clone()),
    };
    json!({
        "available": desktop::running().is_some(),
        "installed": tun::cloudflared().is_some(),
        "on": c.tunnel, "kind": c.kind.key(), "state": state, "url": url, "error": error,
        "named": c.named.as_ref().map(|n| n.url()), "hasToken": tun::has_token(),
        "address": c.address,
    })
}

/// Switches the tunnel on or off and/or chooses its kind, as the tab's switch and list do. The own hostname must have
/// been set up on the PC (it talks to Cloudflare with the PC's token).
pub fn remote_set(on: Option<bool>, kind: Option<&str>) -> Result<Value, String> {
    if desktop::running().is_none() {
        return Err("This server is not the desktop app's phone server: its tunnel is set in Settings > Phone there.".into());
    }
    let mut c = conf();
    if let Some(k) = kind {
        let k = Kind::of(k);
        if k == Kind::Named && c.named.is_none() {
            return Err("Set up this PC's own hostname on the PC first (Settings > Phone).".into());
        }
        c.kind = k;
    }
    if let Some(on) = on {
        if on && tun::cloudflared().is_none() {
            return Err("cloudflared is not installed on the PC: install it there (Help > Dependencies).".into());
        }
        c.tunnel = on;
    }
    save_conf(&c);
    apply_tunnel(&c);
    if st(|s| s.built) {
        refresh();
    }
    Ok(remote_state())
}

/// The zones of the token, off the UI thread.
fn load_zones() {
    st(|s| s.zones_loading = true);
    std::thread::spawn(|| {
        let r = tun::saved_api().and_then(|(live, account)| match (crate::views::access::core::cf::Api { t: &live }).zones_or_why(&account) {
            (_, Some(why)) => Err(why),
            (zones, None) => Ok(zones),
        });
        rt::post(move || {
            st(|s| {
                s.zones_loading = false;
                s.zones = Some(r);
                s.zones_shown = false;
            });
            if st(|s| s.built) {
                render_tunnel();
            }
        });
    });
}

fn fill_zones(saved: Option<&str>) {
    let combo = w("phone.zone");
    let zones = st(|s| s.zones.clone());
    st(|s| s.filling = true);
    unsafe { Rcombo_box_clear_items(combo) };
    match &zones {
        Some(Ok(list)) if !list.is_empty() => {
            let mut sel = 0;
            if let Some(z) = saved {
                if let Some(i) = list.iter().position(|x| x.0 == z) {
                    sel = i;
                }
            }
            for (_, name) in list {
                unsafe { Rcombo_box_add_item(combo, cstr(name).as_ptr()) };
            }
            unsafe { Rcombo_box_set_selected(combo, sel.min(list.len() - 1) as i32) };
        }
        Some(Ok(_)) => unsafe {
            Rcombo_box_add_item(combo, cstr("(the token sees no domain)").as_ptr());
        },
        Some(Err(e)) => unsafe {
            Rcombo_box_add_item(combo, cstr(&format!("(cannot list domains: {e})")).as_ptr());
        },
        None => unsafe {
            Rcombo_box_add_item(combo, cstr("Loading…").as_ptr());
        },
    }
    st(|s| {
        s.filling = false;
        s.zones_shown = zones.is_some();
    });
}

/// Runs a Cloudflare call off the UI thread (one at a time), then `done` on it.
fn cf_call<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static, done: impl FnOnce(Result<T, String>) + Send + 'static) {
    if st(|s| std::mem::replace(&mut s.busy, true)) {
        return;
    }
    st(|s| s.tun_error.clear());
    if st(|s| s.built) {
        render_tunnel();
    }
    std::thread::spawn(move || {
        let r = work();
        rt::post(move || {
            st(|s| s.busy = false);
            done(r);
            if st(|s| s.built) {
                refresh();
            }
        });
    });
}

fn named_setup() {
    let label = ui::input_text(w("phone.sub")).trim().to_ascii_lowercase();
    if !tun::valid_label(&label) {
        st(|s| s.tun_error = format!("\"{label}\" cannot be a name: use letters, digits and dashes (not at the start or the end)."));
        render_tunnel();
        return;
    }
    let i = unsafe { Rcombo_box_get_selected(w("phone.zone")) };
    let Some((zone, zone_name)) = st(|s| match &s.zones {
        Some(Ok(l)) => l.get(i.max(0) as usize).cloned(),
        _ => None,
    }) else {
        st(|s| s.tun_error = "Choose one of your domains first.".into());
        render_tunnel();
        return;
    };
    let host = format!("{label}.{zone_name}");
    let c = conf();
    let before = c.named.clone();
    let port = c.port;
    cf_call(
        move || {
            let (live, account) = tun::saved_api()?;
            let (mut n, token) = tun::setup_named(&live, &account, &zone, &host, port, before.as_ref())?;
            n.token_enc = crate::secrets::protect(&token).map_err(|e| e.to_string())?;
            Ok(n)
        },
        |r: Result<Named, String>| match r {
            Ok(n) => {
                let mut c = conf();
                let url = n.url();
                c.named = Some(n);
                c.kind = Kind::Named;
                c.tunnel = true;
                c.address = url.clone();
                save_conf(&c);
                st(|s| s.filling = true);
                unsafe { Rcheckbox_set_checked(w("phone.tun-on"), 1) };
                st(|s| s.filling = false);
                // (a new token: cloudflared starts again with it)
                tun::stop();
                apply_tunnel(&c);
                crate::views::toast(&format!("Phone: {url} is set up. It works in a minute or two (DNS)."));
            }
            Err(e) => st(|s| s.tun_error = format!("Cloudflare: {e}")),
        },
    );
}

fn named_remove() {
    let Some(n) = conf().named else {
        return;
    };
    if !ui::confirm(app::window(), "Remove hostname", &format!("Delete {} and this PC's tunnel in Cloudflare? Phones paired through it cannot connect until they scan a new code.", n.host)) {
        return;
    }
    cf_call(
        move || {
            let (live, _) = tun::saved_api()?;
            tun::remove_named(&live, &n)
        },
        |r: Result<Vec<String>, String>| match r {
            Ok(warnings) => {
                let mut c = conf();
                let url = c.named.take().map(|n| n.url()).unwrap_or_default();
                if c.address == url {
                    c.address.clear();
                }
                save_conf(&c);
                apply_tunnel(&c);
                if warnings.is_empty() {
                    crate::views::toast("Phone: the hostname is removed.");
                } else {
                    st(|s| s.tun_error = format!("Removed, but: {}", warnings.join("; ")));
                }
            }
            Err(e) => st(|s| s.tun_error = format!("Cloudflare: {e}")),
        },
    );
}

// ---------- the code ----------

fn make_code() {
    if desktop::running().is_none() {
        ui::set_text(w("phone.expires"), "Switch on Serve paired phones first.");
        return;
    }
    let addr = chosen_address();
    if addr.is_empty() {
        ui::set_text(w("phone.expires"), "Type the address the phone should use.");
        return;
    }
    let (_, uri, expires) = match devices::new_pair_code(&addr) {
        Ok(x) => x,
        Err(e) => {
            ui::set_text(w("phone.expires"), &e);
            return;
        }
    };
    let mut c = conf();
    c.address = addr.clone();
    save_conf(&c);
    st(|s| {
        s.qr = qr::encode(&uri).ok();
        s.qr_addr = addr;
        s.expires = expires;
    });
    unsafe { Rwidget_invalidate(w("phone.qr")) };
    tick();
    if !st(|s| std::mem::replace(&mut s.ticking, true)) {
        rt::every(1.0, || {
            let go = st(|s| s.qr.is_some() && s.built);
            if go {
                tick();
            }
            st(|s| s.ticking = go);
            go
        });
    }
}

fn tick() {
    let left = (st(|s| s.expires) - now_ms()) / 1000;
    if left <= 0 {
        clear_code();
        ui::set_text(w("phone.expires"), "The code expired: make a new one.");
        return;
    }
    ui::set_text(w("phone.expires"), &format!("Scan it with the Neximus app (Scan QR). Valid for {}:{:02}, once.", left / 60, left % 60));
}

fn clear_code() {
    if st(|s| s.qr.take().is_some()) {
        unsafe { Rwidget_invalidate(w("phone.qr")) };
    }
}

unsafe extern "C" fn qr_paint(_w: Rid, painter: *mut RPainter, width: f32, height: f32, _d: *mut c_void) {
    ST.with(|s| {
        let s = s.borrow();
        let side = width.min(height);
        // black on white in both themes (scanners need the contrast)
        Rdraw_rect(painter, 0.0, 0.0, side, side, 8.0, 1.0, 1.0, 1.0, 1.0);
        let Some(q) = &s.qr else {
            let msg = cstr("The pairing QR shows here");
            Rdraw_text(painter, R_INVALID_ID, 0.0, 22.0, side / 2.0 - 8.0, msg.as_ptr(), 0.28, 0.33, 0.41, 1.0);
            return;
        };
        let m = (side / (q.size as f32 + 8.0)).floor().max(1.0);
        let off = ((side - m * q.size as f32) / 2.0).floor();
        for y in 0..q.size {
            for x in 0..q.size {
                if q.dark(x, y) {
                    Rdraw_rect(painter, off + x as f32 * m, off + y as f32 * m, m, m, 0.0, 0.0, 0.0, 0.0, 1.0);
                }
            }
        }
    });
}

// ---------- the paired phones ----------

fn render_devices() {
    let list = w("phone.devices");
    ui::clear(list);
    let all = devices::all();
    let now = now_ms();
    ui::set_text(w("phone.devices-title"), &if all.is_empty() { "Paired phones".to_string() } else { format!("Paired phones ({})", all.len()) });
    ui::visible(w("phone.revoke-all"), !all.is_empty());
    if all.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Text="No phone is paired yet."/>"#);
        return;
    }
    for d in &all {
        let seen = if d.last_seen > 0 { crate::tasks::ago(d.last_seen, now) } else { "never".into() };
        let ip = if d.last_ip.is_empty() { String::new() } else { format!(" from {}", d.last_ip) };
        let id = esc(&d.id);
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="10"><WrapBox Spacing="8"><Label Text="&#xf10b;" TextSize="16" Slot.VAlign="Center"/><VBox Spacing="2" MinWidth="200" Slot.Fill="1"><TextInput Name="phone.name:{id}" Text="{}" MaxLength="64" Tooltip="The name of this phone (Rename saves it)"/><Label Class="muted" Wrap="true" Text="Paired {}, last seen {seen}{}"/></VBox><Button Text="Rename" Slot.VAlign="Center" OnClicked="phone.rename:{id}"/><Button Text="Revoke" Class="danger" Slot.VAlign="Center" Tooltip="Unpair this phone: it cannot connect any more" OnClicked="phone.revoke:{id}"/></WrapBox></Border>"#,
                esc(&d.name),
                esc(&crate::tasks::ago(d.created, now)),
                esc(&ip),
            ),
        );
    }
}

fn rename(id: &str) {
    let name = ui::input_text(w(&format!("phone.name:{id}")));
    if name.trim().is_empty() {
        crate::views::toast_error("Type a name first.");
        return;
    }
    match devices::rename_device(id, &name) {
        Ok(true) => crate::views::toast("Renamed."),
        Ok(false) => crate::views::toast_error("This phone is not paired any more."),
        Err(e) => crate::views::toast_error(&e),
    }
    render_devices();
}

fn revoke(id: &str) {
    let name = devices::name_of(id).unwrap_or_else(|| "this phone".into());
    if !ui::confirm(app::window(), "Revoke phone", &format!("Unpair {name}? It cannot connect to this PC any more until it is paired again.")) {
        return;
    }
    if devices::revoke_device(id) {
        crate::views::toast(&format!("{name} is unpaired."));
    }
    render_devices();
}

fn revoke_all() {
    let all = devices::all();
    if all.is_empty() {
        return;
    }
    if !ui::confirm(app::window(), "Revoke all phones", &format!("Unpair all {} phones? None of them can connect until it is paired again.", all.len())) {
        return;
    }
    let n = all.iter().filter(|d| devices::revoke_device(&d.id)).count();
    crate::views::toast(&format!("{n} phone(s) unpaired."));
    render_devices();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_setting_has_defaults() {
        let c = conf_of(None);
        assert_eq!(c, Conf { on: false, port: desktop::DEFAULT_PORT, lan: true, address: String::new(), tunnel: false, kind: Kind::Quick, named: None });
        let c = conf_of(Some(json!({ "on": true, "port": 5000, "lan": false, "address": "https://nx.example.com" })));
        assert!(c.on && c.port == 5000 && !c.lan && c.address == "https://nx.example.com");
        assert_eq!(conf_of(Some(json!({ "port": 0 }))).port, desktop::DEFAULT_PORT);
        let c = conf_of(Some(json!({ "tunnel": true, "kind": "named", "named": { "host": "nx.example.com", "tunnelId": "t1", "zone": "z", "account": "a", "dnsId": "d", "tokenEnc": "e", "port": 4779 } })));
        assert!(c.tunnel && c.kind == Kind::Named && c.named.as_ref().unwrap().host == "nx.example.com");
        assert_eq!(conf_of(Some(json!({ "kind": "named", "named": {} }))).named, None);
    }

    #[test]
    fn choices_follow_the_network_choice() {
        let c = Conf { on: true, port: 4779, lan: true, address: String::new(), tunnel: false, kind: Kind::Quick, named: None };
        let v = address_choices(&c, None, &["192.168.1.20".into()], &["nx.example.com".into()]);
        let a: Vec<&str> = v.iter().map(|x| x.1.as_str()).collect();
        assert_eq!(a, ["http://192.168.1.20:4779", "https://nx.example.com", ""]);
        let v = address_choices(&Conf { lan: false, ..c.clone() }, None, &["192.168.1.20".into()], &[]);
        assert_eq!(v.len(), 1, "only another address when it is not on the network and has no tunnel");
        // Neximus's own tunnel first, not twice when the Proxy lists the same hostname
        let v = address_choices(&c, Some("https://nx.example.com"), &["192.168.1.20".into()], &["nx.example.com".into()]);
        let a: Vec<&str> = v.iter().map(|x| x.1.as_str()).collect();
        assert_eq!(a, ["https://nx.example.com", "http://192.168.1.20:4779", ""]);
        assert!(v[0].0.starts_with("Quick Tunnel: "));
    }

    #[test]
    fn tunnel_hostnames_of_the_port() {
        let item = |host: &str, fh: &str, port: u64, scheme: &str, path: &str| json!({ "enabled": true, "scheme": scheme, "forwardHost": fh, "forwardPort": port, "path": path, "tunnel": { "hostname": host } });
        let items = [
            item("nx.example.com", "localhost", 4779, "http", ""),
            item("b.example.com", "127.0.0.1", 4779, "http", ""),
            item("other.example.com", "localhost", 3000, "http", ""),
            item("lan.example.com", "192.168.1.5", 4779, "http", ""),
            item("api.example.com", "localhost", 4779, "http", "^/api"),
            item("tls.example.com", "localhost", 4779, "https", ""),
        ];
        assert_eq!(tunnel_matches(&items, 4779), ["b.example.com", "nx.example.com"]);
    }
}
