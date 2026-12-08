//! The Proxy menu (like Nginx Proxy Manager), ported from legacy/public/js/proxy.js and server/proxy.js, on the host
//! picked in the bar (shared with the Firewall and Sites menus). It works on the engine the server already runs,
//! found by detection (netops::detect): nginx or OpenResty (Neximus's own files plus the server blocks it finds in
//! the others), Caddy (the Caddyfile), an Nginx Proxy Manager container (its API) or a Cloudflare Tunnel (its
//! hostnames). Hosts from configs Neximus did not write open in the form when they map onto it, else as text with a
//! dry-run Check. Missing engines install as jobs.
use super::firewall::netops;
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use super::rowfx;
use crate::views::bulk::{self, Action, Commit, List, Worker};
use crate::views::sort::{self, Mode};
use netops::bar::{self, check, field, input, opts, row, select, tone};
use netops::json::J;
use netops::nginx as ng;
use netops::proxy::{self as px, Items, Job, ProxyOverview};
use netops::target::Engine;
use raven::*;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Every tab: key, title, the label of its "+" button. `tabs()` keeps the ones of the chosen engine.
const TABS: &[(&str, &str, &str)] = &[
    ("proxy", "Proxy hosts", "+ Proxy host"),
    ("redirect", "Redirections", "+ Redirection"),
    ("dead", "404 hosts", "+ 404 host"),
    ("static", "Static sites", "+ Static site"),
    ("stream", "Streams", "+ Stream"),
    ("access", "Access lists", "+ Access list"),
    ("certs", "Certificates", "+ Certificate"),
    ("log", "Log", ""),
    ("setup", "Setup", ""),
];

const HOST_KINDS: &[&str] = &["proxy", "redirect", "dead", "static"];

/// The tabs of the chosen engine: Caddy has no streams (and no log here), Nginx Proxy Manager no static sites, a
/// Cloudflare Tunnel only its hostnames.
fn tabs() -> Vec<(&'static str, &'static str, &'static str)> {
    let e = engine();
    if e == "tunnel" {
        return vec![("proxy", "Hostnames", "+ Hostname"), ("setup", "Setup", "")];
    }
    let skip: &[&str] = match e.as_str() {
        "caddy" => &["stream", "log"],
        "npm" => &["static"],
        _ => &[],
    };
    TABS.iter().filter(|t| !skip.contains(&t.0)).copied().collect()
}

fn kind_label(kind: &str) -> &'static str {
    match kind {
        "proxy" if engine() == "tunnel" => "hostname",
        "proxy" => "proxy host",
        "redirect" => "redirection",
        "dead" => "404 host",
        "static" => "static site",
        "stream" => "stream",
        _ => "access list",
    }
}

#[derive(Default)]
struct Px {
    built: bool,
    key: Option<String>,
    tab: String,
    overview: Option<ProxyOverview>,
    data: Option<Items>,
    /// what detection found (Detected::to_json with the chosen target)
    detect: Option<J>,
    /// the Cloudflare Tunnel of the server (px::tunnel_status), read after the rest
    tunnel: Option<J>,
    tunnel_error: String,
    query: String,
    armed: Option<String>,
    loading: bool,
    error: String,
    jobs: Vec<Job>,
    log_which: String,
    log_lines: u32,
    log_text: String,
    gen: u64,
}

thread_local! {
    static PX: RefCell<Px> = RefCell::new(Px { tab: "proxy".into(), log_which: "error".into(), log_lines: 200, ..Default::default() });
}

fn st<R>(f: impl FnOnce(&mut Px) -> R) -> R {
    PX.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    if !st(|s| s.built) {
        let view = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("proxy.xml").to_string_lossy()).as_ptr()) };
        unsafe { Rwidget_add_child(host, view) };
        ui::add_xml(find(view, "px.barhost"), &bar::bar_xml("px"));
        st(|s| s.built = true);
        bar::register("px", || refresh(false), render);
        wire();
    }
    if bar::demo() && st(|s| s.key.is_none()) {
        demo();
    }
    render();
    let key = bar::connected();
    if key.is_some() && st(|s| s.key != key && !s.loading) {
        refresh(false);
    }
}

/// The "+ ..." button of the top bar: a new item of the open tab.
pub fn action() {
    new_item();
}

fn new_item() {
    let tab = st(|s| s.tab.clone());
    if !ready() {
        return;
    }
    if !can_add() && tab != "certs" {
        return crate::views::toast_error("Set up Neximus in this engine first (Setup tab): new hosts go to its own files.");
    }
    match tab.as_str() {
        "certs" => open_cert_dialog(J::obj()),
        "proxy" | "redirect" | "dead" | "static" | "stream" | "access" => open_dialog(&tab, None),
        _ => {}
    }
}

fn wire() {
    rt::on_arg("px.tab", |tab, _| {
        let off = !ready() && !["setup", "log"].contains(&tab);
        if off {
            return;
        }
        st(|s| {
            s.tab = tab.to_string();
            s.query.clear();
            s.armed = None;
        });
        ui::set_input_text(w("px.search"), "");
        render();
        if tab == "log" {
            load_log();
        }
    });
    rt::on("px.refresh", || refresh(true));
    rt::on("px.detect", || refresh(true));
    rt::on("px.new", new_item);
    rt::on_arg("px.ctx", |key, _| rowfx::menu_at_pointer(&row_menu(key)));
    register_bulk("proxy");
    rowfx::row_click("px.r:", |key, e| match key.split_once(':') {
        Some((kind, _)) if BULK_KINDS.contains(&kind) => bulk::card_click(BULK, key)(e),
        _ => false,
    });
    bulk::keys(BULK, w("px.main"));
    // the cards change their layout at the phone width
    let phone = std::cell::Cell::new(crate::views::responsive::narrow());
    crate::views::responsive::on_width(move |_| {
        let now = crate::views::responsive::narrow();
        if phone.replace(now) != now && app::with(|a| a.view == "proxy") {
            render_body();
        }
    });
    rt::on_arg("px.row", |arg, _| {
        let (act, key) = arg.split_once(':').unwrap_or((arg, ""));
        row_action(act, key);
    });
    rt::on_arg("px.toggle", |key, sender| {
        let on = bar::checked(sender);
        let Some((kind, item)) = find_item(key) else { return };
        if item.get("enabled").is_true() == on {
            return;
        }
        let (k, id_) = (kind.clone(), item.get("id").text());
        act(move |id| px::set_enabled(id, &k, &id_, on), if on { "Switched on." } else { "Switched off." });
    });
    rt::on_arg("px.setup", |a, _| setup_action(a));
    rt::on_arg("px.install", |what, _| install(what));
    rt::on_arg("px.target", |t, _| switch_target(t));
    rt::on_arg("px.tun", |a, _| tunnel_action(a));
    rt::on_arg("px.logwhich", |_, sender| {
        let i = bar::combo_index(sender);
        let list = log_options();
        if let Some((v, _)) = list.get(i) {
            if st(|s| s.log_which != *v) {
                st(|s| s.log_which = v.clone());
                load_log();
            }
        }
    });
    rt::on_arg("px.loglines", |_, sender| {
        let n = [100, 200, 500, 2000][bar::combo_index(sender).min(3)];
        if st(|s| s.log_lines != n) {
            st(|s| s.log_lines = n);
            load_log();
        }
    });
    rt::on("px.logrefresh", load_log);
    sort::add_to_with(w("px.sortbox"), SORT_KEY, &SORT_MODES, &[(Mode::Status, "On first")], render_body);
    ui::on_text_changed(w("px.search"), |q| {
        st(|s| s.query = q);
        render_body();
    });
}

/// The key of the chosen engine ("nginx", "openresty", "caddy", "npm", "tunnel"; "" when there is none).
fn engine() -> String {
    st(|s| s.overview.as_ref().and_then(|o| o.target.as_ref()).map(|t| t.engine.key().to_string()).unwrap_or_default())
}

fn native() -> bool {
    matches!(engine().as_str(), "nginx" | "openresty")
}

/// The id of the chosen target ("nginx@host", "caddy@docker:web").
fn target_id() -> String {
    st(|s| s.overview.as_ref().and_then(|o| o.target.as_ref()).map(|t| t.id()).unwrap_or_default())
}

/// The engine's own test, named in the notes.
fn test_name() -> &'static str {
    match engine().as_str() {
        "openresty" => "openresty -t",
        "caddy" => "caddy validate",
        _ => "nginx -t",
    }
}

/// The chosen engine can show and change its items (the rest waits for the Setup tab).
fn ready_of(o: &ProxyOverview) -> bool {
    match o.target.as_ref().map(|t| t.engine) {
        // the server blocks it already has show (and can be edited) before Neximus is set up in it
        Some(Engine::Nginx | Engine::OpenResty) => o.server.ready || o.server.installed,
        Some(Engine::Npm) => o.target.as_ref().is_some_and(|t| t.running) && o.settings.npm_logged_in && o.npm.as_ref().is_none_or(|n| n.reachable),
        Some(Engine::Caddy) => o.engine.as_ref().is_some_and(|e| e.get("installed").is_true()),
        Some(Engine::Tunnel) => true,
        None => false,
    }
}

fn ready() -> bool {
    st(|s| s.overview.as_ref().is_some_and(ready_of))
}

/// New items can be added: on nginx / OpenResty only once Neximus is set up in it (its include line).
fn can_add() -> bool {
    ready() && (!native() || st(|s| s.overview.as_ref().is_some_and(|o| o.server.ready)))
}

// ---------- reading ----------

fn refresh(fresh: bool) {
    let Some(id) = bar::connected() else {
        st(|s| {
            s.overview = None;
            s.data = None;
            s.detect = None;
            s.tunnel = None;
            s.key = None;
            s.error.clear();
        });
        return render();
    };
    if bar::demo() {
        return render();
    }
    if st(|s| s.key.as_deref() != Some(&id)) {
        st(|s| {
            s.overview = None;
            s.data = None;
            s.detect = None;
            s.tunnel = None;
            s.log_text.clear();
            s.error.clear();
        });
    }
    st(|s| {
        s.loading = true;
        s.gen += 1;
    });
    rowfx::spin(app::window(), "px.refreshbtn", "");
    let gen = st(|s| s.gen);
    render();
    let id2 = id.clone();
    bar::task(
        id.clone(),
        move || {
            let o = px::overview(&id2, fresh)?;
            let found = px::detected(&id2, false).map(|d| d.to_json(px::chosen_id(&id2, &d).as_deref())).ok();
            let data = if ready_of(&o) { Some(px::items(&id2)) } else { None };
            Ok((o, found, data))
        },
        move |res| {
            if st(|s| s.gen != gen) {
                return;
            }
            rowfx::spun("px.refreshbtn", res.is_ok());
            st(|s| {
                s.loading = false;
                s.key = Some(id.clone());
            });
            match res {
                Ok((o, found, data)) => {
                    st(|s| {
                        s.overview = Some(o);
                        s.detect = found;
                        s.error.clear();
                    });
                    match data {
                        Some(Ok(d)) => st(|s| s.data = Some(d)),
                        Some(Err(e)) => {
                            let m = e.to_string();
                            st(|s| {
                                s.data = None;
                                if m.contains("Log in to Nginx Proxy Manager") || m.contains("saved Nginx Proxy Manager login") {
                                    s.tab = "setup".into();
                                }
                                s.error = m;
                            });
                        }
                        None => st(|s| s.data = None),
                    }
                    if !ready() && !st(|s| ["setup", "log"].contains(&s.tab.as_str())) {
                        st(|s| s.tab = "setup".into());
                    }
                }
                Err(e) => st(|s| s.error = e.to_string()),
            }
            render();
            if st(|s| s.tab == "log") && ready() {
                load_log();
            }
            load_tunnel();
        },
    );
}

/// The server's Cloudflare Tunnel (cloudflared, the tunnel, the token, the zones of the domain picker), read after
/// the rest: its own engine lists the hostnames from it, the others use it for the per-host tunnel option.
fn load_tunnel() {
    let Some(id) = bar::connected() else { return };
    if bar::demo() {
        return;
    }
    let gen = st(|s| s.gen);
    let id2 = id.clone();
    bar::task(id, move || px::tunnel_status(&id2), move |res| {
        if st(|s| s.gen != gen) {
            return;
        }
        match res {
            Ok(t) => st(|s| {
                s.tunnel = Some(t);
                s.tunnel_error.clear();
            }),
            Err(e) => st(|s| {
                s.tunnel = None;
                s.tunnel_error = e.to_string();
            }),
        }
        // only its own part of the Setup tab: what is typed in the other fields stays
        let bx = w("px.tunbox");
        if st(|s| s.tab == "setup") && bx != R_INVALID_ID {
            ui::clear(bx);
            ui::add_xml(bx, &format!(r#"<VBox Spacing="6">{}</VBox>"#, tunnel_setup()));
        }
    });
}

/// The zones (domains) of the saved Cloudflare token: (id, name).
fn zones() -> Vec<(String, String)> {
    st(|s| s.tunnel.as_ref().map(|t| t.get("zones").arr().iter().map(|z| (z.get("id").text(), z.get("name").text())).filter(|z| !z.1.is_empty()).collect()).unwrap_or_default())
}

fn log_options() -> Vec<(String, String)> {
    if native() {
        let n = if engine() == "openresty" { "openresty" } else { "nginx" };
        let mut v = vec![("error".to_string(), format!("{n} error.log")), ("access".into(), format!("{n} access.log")), ("test".into(), format!("{n} -t and status")), ("certbot".into(), "certbot log".into())];
        let hosts = st(|s| s.data.as_ref().map(|d| d.hosts.clone()).unwrap_or_default());
        v.extend(hosts.iter().filter(|h| h.get("origin").as_str() != "external").map(|h| (format!("host:{}", h.get("id").text()), format!("host {}", h.get("domains").arr().first().map(|d| d.text()).unwrap_or_default()))));
        v
    } else {
        opts(&[("npm", "Nginx Proxy Manager container")])
    }
}

fn load_log() {
    let Some(id) = bar::connected() else { return };
    let (which, lines) = st(|s| (s.log_which.clone(), s.log_lines));
    let id2 = id.clone();
    rowfx::spin(app::window(), "px.logrefreshbtn", "");
    bar::task(id, move || px::log(&id2, &which, lines), |res| {
        rowfx::spun("px.logrefreshbtn", res.is_ok());
        let text = match res {
            Ok(t) if t.is_empty() => "(empty)".to_string(),
            Ok(t) => t,
            Err(e) => e.to_string(),
        };
        st(|s| s.log_text = text.clone());
        if st(|s| s.tab == "log") {
            let ed = w("px.logtext");
            if ed != R_INVALID_ID {
                unsafe { Rtext_editor_set_text(ed, cstr(&text).as_ptr()) };
                let n = unsafe { Rtext_editor_get_line_count(ed) };
                unsafe { Rtext_editor_scroll_to_line(ed, n.max(1) - 1) };
            } else {
                render_body();
            }
        }
    });
}

// ---------- drawing ----------

fn render() {
    if !st(|s| s.built) {
        return;
    }
    // what was read belongs to the host it was read from
    let k = bar::connected();
    if st(|s| s.key.is_some() && s.key != k) {
        st(|s| {
            s.overview = None;
            s.data = None;
            s.detect = None;
            s.tunnel = None;
        });
    }
    let shown = bar::render("px", w("px.offline"), w("px.main"));
    if !shown {
        bar::top_action("proxy", "");
        return;
    }
    let list = tabs();
    // a tab the chosen engine does not have (another engine was picked)
    if !list.iter().any(|t| st(|s| s.tab == t.0)) {
        st(|s| s.tab = if list.iter().any(|t| t.0 == "proxy") { "proxy".into() } else { "setup".into() });
    }
    let engines = w("px.engines");
    ui::clear(engines);
    let ex = engines_xml();
    ui::visible(engines, !ex.is_empty());
    if !ex.is_empty() {
        ui::add_xml(engines, &format!(r#"<VBox Spacing="4">{ex}</VBox>"#));
    }
    let ready = ready();
    let (tab, data) = st(|s| (s.tab.clone(), s.data.clone()));
    let tabs_box = w("px.tabs");
    ui::clear(tabs_box);
    for (k, label, _) in &list {
        let off = !ready && !["setup", "log"].contains(k);
        let count = data.as_ref().filter(|_| ready).and_then(|d| match *k {
            "proxy" | "redirect" | "dead" | "static" => Some(d.hosts.iter().filter(|h| h.get("kind").as_str() == *k).count()),
            "stream" => Some(d.streams.len()),
            "access" => Some(d.access_lists.len()),
            "certs" => Some(d.certificates.len()),
            _ => None,
        });
        let text = match count {
            Some(n) if n > 0 => format!("{label}  {n}"),
            _ => label.to_string(),
        };
        ui::add_xml(tabs_box, &format!(r#"<Button Text="{}" Style="{}" OnClicked="px.tab:{k}"{}{}/>"#, esc(&text), if tab == *k { "Primary" } else { "Flat" }, if off { r#" Enabled="false""# } else { "" }, if off { r#" Tooltip="Finish the Setup tab first""# } else { "" }));
    }
    let add = list.iter().find(|t| t.0 == tab).map(|t| t.2).unwrap_or("");
    let new = w("px.new");
    ui::set_text(new, add);
    ui::set_attr(new, "Tooltip", &format!("{} (Ctrl+N)", add.trim_start_matches("+ ")));
    let addable = ready && (can_add() || tab == "certs");
    ui::visible(new, !add.is_empty() && addable);
    bar::top_action("proxy", if addable { add } else { "" });
    ui::visible(w("px.search"), !["log", "setup"].contains(&tab.as_str()));
    ui::visible(w("px.sortbox"), !["log", "setup"].contains(&tab.as_str()));
    render_note();
    render_body();
}

/// Where a found engine runs, short: "host" or the container's name.
fn place_short(t: &J) -> String {
    let p = t.get("place");
    if p.get("kind").as_str() == "container" { p.get("name").text() } else { "host".into() }
}

/// Where a found engine runs, in words.
fn place_text(t: &J) -> String {
    let p = t.get("place");
    if p.get("kind").as_str() == "container" {
        let image = p.get("image").text();
        format!("{} container {}{}", p.get("runtime").text(), p.get("name").text(), if image.is_empty() { String::new() } else { format!(" ({image})") })
    } else {
        "on the server".into()
    }
}

/// "Caddy (web-1)" for a target id of the detection.
fn target_name(id: &str) -> String {
    let d = st(|s| s.detect.clone());
    if let Some(t) = d.as_ref().and_then(|d| d.get("targets").arr().iter().find(|t| t.get("id").as_str() == id).cloned()) {
        return format!("{} ({})", t.get("label").text(), place_short(&t));
    }
    id.to_string()
}

/// The engines found on the server, side by side: the chosen one is highlighted, a click picks another (saved in
/// the settings); a warning when two of them claim the same port; "Detect again".
fn engines_xml() -> String {
    let d = st(|s| s.detect.clone());
    let Some(d) = d else { return String::new() };
    let targets = d.get("targets").arr();
    let chosen = d.get("chosen").text();
    let mut x = String::from(r#"<WrapBox Spacing="4"><Label Class="dim" Text="Engine" Slot.VAlign="Center"/>"#);
    if targets.is_empty() {
        x.push_str(r#"<Label Class="muted" Text="none found: install one in the Setup tab" Slot.VAlign="Center"/>"#);
    }
    for t in targets {
        let id = t.get("id").text();
        let on = id == chosen;
        let usable = t.get("usable").is_true();
        let dot = match t.get("state").as_str() {
            "running" => "●",
            "stopped" => "○",
            _ => "◌",
        };
        let tip = if !usable && !t.get("why").text().is_empty() {
            t.get("why").text()
        } else {
            format!("{} {} · {}{}", t.get("label").text(), t.get("version").text(), t.get("state").text(), if on { " · in use" } else { ": click to use this one" })
        };
        x.push_str(&format!(
            r#"<Button Name="px.eng:{}" Text="{} {} · {}" Style="{}" Tooltip="{}" OnClicked="px.target:{}"{}/>"#,
            esc(&id),
            dot,
            esc(&t.get("label").text()),
            esc(&place_short(t)),
            if on { "Primary" } else { "Default" },
            esc(&tip),
            esc(&id),
            if usable || on { "" } else { r#" Enabled="false""# }
        ));
    }
    x.push_str(r#"<Button Name="px.detectbtn" Text="&#xf002;  Detect again" Style="Flat" Tooltip="Look again for engines on the server and in its containers" OnClicked="px.detect"/></WrapBox>"#);
    let mut fights: Vec<String> = Vec::new();
    for t in targets {
        for c in t.get("conflicts").strs() {
            let (a, b) = (t.get("id").text(), c);
            let pair = if a < b { format!("{a}|{b}") } else { format!("{b}|{a}") };
            if !fights.contains(&pair) {
                fights.push(pair);
            }
        }
    }
    for f in &fights {
        let (a, b) = f.split_once('|').unwrap_or((f, ""));
        x.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="{}"/>"#, tone("warn"), esc(&format!("⚠ {} and {} both want port 80/443: only one of them can serve it. Stop the other one, or move it to other ports.", target_name(a), target_name(b)))));
    }
    let who = |p: &str| {
        let v = d.get("ports").get(p).text();
        if v.is_empty() { "free".to_string() } else if v.contains('@') { target_name(&v) } else { v }
    };
    if !targets.is_empty() {
        x.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&format!("Port 80: {} · Port 443: {}", who("80"), who("443")))));
    }
    x
}

fn render_note() {
    let note = w("px.note");
    let mut parts: Vec<String> = Vec::new();
    let (loading, error, jobs, tab, warnings) = st(|s| (s.loading, s.error.clone(), s.jobs.clone(), s.tab.clone(), s.data.as_ref().map(|d| d.warnings.clone()).unwrap_or_default()));
    if loading {
        parts.push("Reading the server...".into());
    }
    if !error.is_empty() {
        parts.push(error.clone());
    }
    for j in jobs.iter().filter(|j| j.state == "running") {
        parts.push(format!("⏳ {}: running for {} s...", j.title, (netops::now_ms() - j.started_at) / 1000));
    }
    let e = engine();
    if ready() && ["proxy", "redirect", "dead", "static", "stream", "access"].contains(&tab.as_str()) {
        if native() && !can_add() {
            parts.push(format!("Neximus is not set up in this {} yet: the server blocks it has show and can be edited; set it up in the Setup tab to add new ones.", if e == "openresty" { "OpenResty" } else { "nginx" }));
        }
        if native() {
            parts.push(format!("Every change is tested with {} before the reload; if the test fails nothing changes.", test_name()));
        } else if e == "caddy" {
            parts.push("Every change is checked with caddy validate before Caddy reloads; if it fails nothing changes.".into());
        }
    }
    for wn in &warnings {
        parts.push(format!("⚠ {wn}"));
    }
    ui::visible(note, !parts.is_empty());
    ui::set_text(note, &parts.join("\n"));
    ui::set_attr(note, "Color", tone(if !error.is_empty() { "bad" } else if !jobs.is_empty() || !warnings.is_empty() { "warn" } else { "" }));
}

fn matches(q: &str, text: &str) -> bool {
    let q = q.trim().to_lowercase();
    q.is_empty() || text.to_lowercase().contains(&q)
}

fn empty(text: &str, button: &str) -> String {
    let b = if button.is_empty() || !can_add() { String::new() } else { format!(r#"<Button Text="{}" Style="Primary" OnClicked="px.new" Slot.HAlign="Left"/>"#, esc(button)) };
    format!(r#"<Border Class="card" Padding="18"><VBox Spacing="8"><Label Class="dim" Wrap="true" Text="{}"/>{b}</VBox></Border>"#, esc(text))
}

fn cert_name(id: &str) -> String {
    if id.is_empty() {
        return String::new();
    }
    st(|s| s.data.as_ref().and_then(|d| d.certificates.iter().find(|c| c.id == id).map(|c| c.name.clone()))).unwrap_or_else(|| regex::Regex::new(r"^(le|custom|npm|caddy):").unwrap().replace(id, "").into_owned())
}

fn delete_button(key: &str) -> String {
    let armed = st(|s| s.armed.as_deref() == Some(key));
    format!(r#"<Button Text="{}" Class="danger" Style="{}" Tooltip="{}" OnClicked="px.row:delete:{}"/>"#, if armed { "Sure?" } else { "\u{f1f8}" }, if armed { "Primary" } else { "Flat" }, if armed { "Sure? Click again to delete" } else { "Delete" }, esc(key))
}

fn toggle(key: &str, on: bool) -> String {
    format!(r#"<Checkbox Style="Switch" Text="{}" Checked="{on}" OnChanged="px.toggle:{}" Tooltip="{}"/>"#, if on { "ON" } else { "OFF" }, esc(key), if on { "On: click to switch off" } else { "Off: click to switch on" })
}

/// A small tag on a row (its colour from `tone`).
fn badge(text: &str, kind: &str, tip: &str) -> String {
    let t = if tip.is_empty() { String::new() } else { format!(r#" Tooltip="{}""#, esc(tip)) };
    format!(r#"<Border Class="chip" Padding="7,1"><Label Text="{}" Color="{}"{t}/></Border>"#, esc(text), tone(kind))
}

/// The tags of a host: where it was found, how it is edited, off, read-only, Lua, the tunnel.
fn host_badges(h: &J) -> String {
    let mut b = String::new();
    let external = h.get("origin").as_str() == "external";
    if external {
        let (file, line) = (h.get("file").text(), h.get("line").text());
        let at = if line.is_empty() || line == "0" { file.clone() } else { format!("{file}:{line}") };
        if at.is_empty() {
            // a tunnel's hostname made elsewhere (its config.yml or the Cloudflare dashboard)
            b.push_str(&badge("existing", "info", "Not made by Neximus: it was already in this tunnel"));
        } else {
            let how = if h.get("editable").as_str() == "raw" { "It is edited as text (with a dry-run Check)." } else { "The form changes only its fields; the rest of the block stays as it is." };
            b.push_str(&badge(&format!("existing: {at}"), "info", &format!("Found in {at}, a config Neximus did not write. {how}")));
        }
        if h.get("editable").as_str() == "raw" {
            b.push_str(&badge("text", "", "Too complex for the form: it opens as text"));
        }
    }
    if !h.get("enabled").is_true() && !h.get("enabled").is_null() {
        b.push_str(&badge("off", "", if external { "Switched off: commented out in its file" } else { "Switched off" }));
    }
    if h.get("readonly").is_true() {
        let mut why = h.get("why").text();
        if why.is_empty() && engine() == "tunnel" {
            why = "Only http:// and https:// services can be changed here.".into();
        }
        b.push_str(&badge("read-only", "warn", if why.is_empty() { "Read-only here" } else { &why }));
    }
    if matches!(h.get("lua"), J::Obj(m) if m.iter().any(|(_, v)| !v.text().trim().is_empty())) {
        let phases: Vec<String> = h.get("lua").entries().iter().filter(|(_, v)| !v.text().trim().is_empty()).map(|(k, _)| k.clone()).collect();
        b.push_str(&badge("Lua", "violet", &format!("Lua blocks: {}", phases.join(", "))));
    }
    if h.get("tunnel").get("on").is_true() && engine() != "tunnel" {
        b.push_str(&badge(&format!("tunnel: {}", h.get("tunnel").get("hostname").text()), "cyan", "Also reachable through the server's Cloudflare Tunnel"));
    }
    match h.get("owner").as_str() {
        "remote-access" => b.push_str(&badge("Remote Access", "violet", "Made in the Remote Access menu: change it there")),
        "neximus" if engine() == "tunnel" => b.push_str(&badge("Neximus", "", "Added by Neximus")),
        _ => {}
    }
    b
}

/// A row of a list: `key` names it (right-click: its menu; its quick actions show under the pointer). `tags` go
/// above its cells.
fn card(key: &str, tags: &str, left: &str, right: &str, on: bool) -> String {
    let mut quick = rowfx::quick_button("\u{f0c5}", "Copy", &format!("px.row:copy:{key}"));
    if let Some(url) = row_url(key) {
        quick.insert_str(0, &rowfx::quick_button("\u{f08e}", &format!("Open {url}"), &format!("open:{url}")));
    }
    quick.push_str(&rowfx::quick_button("\u{22ef}", "More actions (or right-click the row)", &format!("px.ctx:{key}")));
    let cells = if tags.is_empty() { format!(r#"<WrapBox Spacing="10" Slot.Fill="1">{left}</WrapBox>"#) } else { format!(r#"<VBox Spacing="6" Slot.Fill="1"><WrapBox Spacing="4">{tags}</WrapBox><WrapBox Spacing="10">{left}</WrapBox></VBox>"#) };
    // hosts and streams can be selected for the bulk bar
    let (cls, check) = match key.split_once(':') {
        Some((kind, _)) if BULK_KINDS.contains(&kind) => (bulk::card_class(BULK, key), bulk::check_xml(BULK, key)),
        _ => ("card", String::new()),
    };
    if crate::views::responsive::narrow() {
        // a phone: the buttons go under the row's text (side by side they would overlap)
        return format!(
            r#"<Border Name="px.r:{k}" Class="{cls}" Padding="10,8"><VBox Spacing="8"><HBox Spacing="8">{check}<Label Text="●" Color="{}" Slot.VAlign="Top"/>{cells}</HBox><WrapBox Spacing="4">{right}</WrapBox></VBox></Border>"#,
            tone(if on { "good" } else { "" }),
            k = esc(key),
        );
    }
    format!(
        r#"<Border Name="px.r:{k}" Class="{cls}" Padding="10,8"><HBox Spacing="8">{check}<Label Text="●" Color="{}" Slot.VAlign="Center"/>{cells}{q}<WrapBox Spacing="4">{right}</WrapBox></HBox></Border>"#,
        tone(if on { "good" } else { "" }),
        k = esc(key),
        q = rowfx::quick_xml_at("px.r:", key, &quick, "Top"),
    )
}

fn cell(label: &str, text: &str, class: &str) -> String {
    format!(r#"<VBox Spacing="1" MinWidth="120"><Label Class="muted" Text="{}"/><Label Class="{class}" Text="{}" Wrap="true" Selectable="true"/></VBox>"#, esc(label), esc(text))
}

/// The domains as buttons that open them in the browser (Raven's own `open:` action).
fn links(label: &str, domains: &[String], scheme: &str) -> String {
    let mut x = format!(r#"<VBox Spacing="0" MinWidth="140"><Label Class="muted" Text="{}"/>"#, esc(label));
    for d in domains {
        let host = d.strip_prefix("*.").unwrap_or(d);
        x.push_str(&format!(r#"<Button Text="{}" Style="Flat" Tooltip="Open {scheme}://{} in the browser" OnClicked="open:{scheme}://{}" Slot.HAlign="Left"/>"#, esc(d), esc(host), esc(host)));
    }
    x.push_str("</VBox>");
    x
}

/// The SSL of a host in words, its tone, and the scheme its links open with.
fn ssl_text(h: &J) -> (String, &'static str, &'static str) {
    if engine() == "caddy" || h.get("engine").as_str() == "caddy" {
        let cert = h.get("certificate").text();
        return match h.get("tls").as_str() {
            "off" => ("HTTP only".into(), "muted", "http"),
            "internal" => ("Caddy's internal CA".into(), "good", "https"),
            "email" => (format!("automatic · {}", h.get("tlsEmail").text()), "good", "https"),
            "dns" => ("automatic · Cloudflare DNS".into(), "good", "https"),
            "custom" => (format!("{} (uploaded)", cert_name(&cert)), "good", "https"),
            "files" => (format!("files: {}", h.get("tlsCert").text()), "good", "https"),
            _ => ("automatic (Caddy)".into(), "good", "https"),
        };
    }
    let c = h.get("certificate").as_str();
    if c.is_empty() {
        if h.get("ssl").is_true() {
            return (format!("{} (its own)", h.get("sslCertificate").text()), "good", "https");
        }
        return ("HTTP only".into(), "muted", "http");
    }
    (format!("{}{}", cert_name(c), if h.get("forceSsl").is_true() { "  (forced)" } else { "" }), "good", "https")
}

fn render_body() {
    let body = w("px.body");
    if body == R_INVALID_ID {
        return;
    }
    ui::clear(body);
    let tab = st(|s| s.tab.clone());
    let xml = match tab.as_str() {
        "setup" => setup_xml(),
        "log" => log_xml(),
        _ => list_xml(&tab),
    };
    let bulk_tab = BULK_KINDS.contains(&tab.as_str()) && st(|s| s.data.is_some());
    let host = if bulk_tab { r#"<VBox Name="px.bulk"/>"# } else { "" };
    ui::add_xml(body, &format!(r#"<VBox Spacing="6">{host}{xml}</VBox>"#));
    rowfx::wire_rows(body, "px.r:", row_menu);
    if bulk_tab {
        // every row of the tab (another tab's rows leave the selection), and the ones the search shows in their
        // order (outside any borrow of PX)
        register_bulk(&tab);
        let (all, shown) = bulk_rows(&tab);
        bulk::update(BULK, all, shown);
        bulk::draw_bar(BULK, find(body, "px.bulk"));
    }
    if tab == "log" {
        let ed = find(body, "px.logtext");
        let text = st(|s| s.log_text.clone());
        unsafe { Rtext_editor_set_text(ed, cstr(if text.is_empty() { "Loading..." } else { &text }).as_ptr()) };
    }
}

/// The sort dropdown of the lists of the tabs (src/views/sort.rs): hosts by their first domain, streams by port,
/// access lists and certificates by name; Status puts what is on first (certificates: the soonest to expire).
const SORT_KEY: &str = "proxy.hosts";
const SORT_MODES: [Mode; 3] = [Mode::NameAsc, Mode::NameDesc, Mode::Status];

fn sort_mode() -> Mode {
    sort::mode(SORT_KEY, &SORT_MODES)
}

fn on_rank(on: bool) -> String {
    if on { "0".into() } else { "1".into() }
}

/// The buttons of a host row: the switch, Edit (or why it cannot be), the log, Delete.
fn host_buttons(key: &str, h: &J) -> String {
    if h.get("readonly").is_true() {
        let why = h.get("why").text();
        return format!(r#"<Button Text="Edit" Enabled="false" Tooltip="{}"/>"#, esc(if why.is_empty() { "Read-only here" } else { &why }));
    }
    let external = h.get("origin").as_str() == "external";
    let mut right = toggle(key, h.get("enabled").is_true());
    let raw = external && h.get("editable").as_str() == "raw";
    right.push_str(&format!(r#"<Button Text="{}" OnClicked="px.row:edit:{}"/>"#, if raw { "Edit text" } else { "Edit" }, esc(key)));
    if native() && !external {
        right.push_str(&format!(r#"<Button Text="Log" Style="Flat" Tooltip="This host's log" OnClicked="px.row:log:{}"/>"#, esc(key)));
    }
    right.push_str(&delete_button(key));
    right
}

fn list_xml(tab: &str) -> String {
    let (data, query, loading) = st(|s| (s.data.clone(), s.query.clone(), s.loading));
    let Some(d) = data else {
        return if loading { crate::views::motion::skeleton_xml(4) } else { empty("Nothing to show yet.", "") };
    };
    let list = tabs();
    let add = list.iter().find(|t| t.0 == tab).map(|t| t.2).unwrap_or("");
    let label = list.iter().find(|t| t.0 == tab).map(|t| t.1).unwrap_or("");
    let e = engine();
    let mut xml = String::new();
    match tab {
        "proxy" if e == "tunnel" => {
            let mut rows: Vec<&J> = d.hosts.iter().filter(|h| matches(&query, &format!("{} {} {}", h.get("domains").strs().join(" "), h.get("forwardHost").text(), h.get("forwardPort").text()))).collect();
            sort::apply(&mut rows, sort_mode(), &sort::Keys::new(|h: &&J| h.get("domains").strs().first().cloned().unwrap_or_default()).status(|h: &&J| on_rank(h.get("enabled").is_true())));
            if rows.is_empty() {
                let has_tunnel = st(|s| s.tunnel.as_ref().is_some_and(|t| !t.get("tunnel").is_null()));
                if !query.is_empty() {
                    return empty("No match.", "");
                }
                return if has_tunnel { empty("This tunnel has no public hostnames yet.", add) } else { empty("This server has no Cloudflare Tunnel yet. Set it up in the Setup tab.", "") };
            }
            for h in rows {
                let key = format!("proxy:{}", h.get("id").text());
                let mut left = links("Hostname", &h.get("domains").strs(), "https");
                let path = h.get("path").text();
                let svc = if h.get("forwardHost").text().is_empty() { h.get("service").text() } else { format!("{}://{}:{}", h.get("scheme").text(), h.get("forwardHost").text(), h.get("forwardPort").text()) };
                left.push_str(&cell("Goes to", &format!("{svc}{}", if path.is_empty() { String::new() } else { format!("  (path {path})") }), "mono"));
                let mut extra: Vec<String> = Vec::new();
                if h.get("noTLSVerify").is_true() {
                    extra.push("no TLS verify".into());
                }
                for (k, l) in [("httpHostHeader", "Host"), ("originServerName", "SNI")] {
                    let v = h.get(k).text();
                    if !v.is_empty() {
                        extra.push(format!("{l} {v}"));
                    }
                }
                if !extra.is_empty() {
                    left.push_str(&cell("Options", &extra.join(" · "), ""));
                }
                let right = if h.get("readonly").is_true() {
                    let why = if h.get("owner").as_str() == "remote-access" { "This hostname belongs to the Remote Access menu: change it there." } else { "Only http:// and https:// services can be changed here." };
                    format!(r#"<Button Text="Edit" Enabled="false" Tooltip="{}"/>"#, esc(why))
                } else {
                    format!(r#"{}<Button Text="Edit" OnClicked="px.row:edit:{k}"/>{}"#, toggle(&key, h.get("enabled").is_true()), delete_button(&key), k = esc(&key))
                };
                xml.push_str(&card(&key, &host_badges(h), &left, &right, h.get("enabled").is_true()));
            }
        }
        "proxy" | "redirect" | "dead" | "static" => {
            let mut rows: Vec<&J> = d.hosts.iter().filter(|h| h.get("kind").as_str() == tab && matches(&query, &format!("{} {} {} {} {}", h.get("domains").strs().join(" "), h.get("forwardHost").text(), h.get("redirectTo").text(), h.get("root").text(), h.get("file").text()))).collect();
            sort::apply(&mut rows, sort_mode(), &sort::Keys::new(|h: &&J| h.get("domains").strs().first().cloned().unwrap_or_default()).status(|h: &&J| on_rank(h.get("enabled").is_true())));
            if rows.is_empty() {
                return if query.is_empty() { empty(&format!("No {} yet.", label.to_lowercase()), add) } else { empty("No match.", "") };
            }
            for h in rows {
                let key = format!("{}:{}", tab, h.get("id").text());
                let (ssl, ssl_class, scheme) = ssl_text(h);
                let domains = h.get("domains").strs();
                // a catch-all block (server_name _ or none) has no domain to open
                let mut left = if domains.is_empty() { cell("Domains", "any name (default server)", "muted") } else { links("Domains", &domains, scheme) };
                match tab {
                    "proxy" => {
                        let mut fwd = format!("{}://{}:{}", h.get("scheme").text(), h.get("forwardHost").text(), h.get("forwardPort").text());
                        if h.get("forwardHost").text().is_empty() {
                            fwd = "(see the text)".into();
                        }
                        let n = h.get("locations").arr().len();
                        if n > 0 {
                            fwd.push_str(&format!("  +{n} locations"));
                        }
                        if h.get("websockets").is_true() && e != "caddy" {
                            fwd.push_str("  ws");
                        }
                        left.push_str(&cell("Forwards to", &fwd, "mono"));
                    }
                    "redirect" => left.push_str(&cell("Redirects to", &format!("{} → {}{}", h.get("code").text(), h.get("redirectTo").text(), if h.get("preservePath").is_true() { "  +path" } else { "" }), "mono")),
                    "static" => {
                        left.push_str(&cell("Folder", &h.get("root").text(), "mono"));
                        let idx = h.get("index").text();
                        left.push_str(&cell("Index", if idx.is_empty() { "default" } else { &idx }, if idx.is_empty() { "muted" } else { "" }));
                    }
                    _ => {}
                }
                left.push_str(&cell("SSL", &ssl, ssl_class));
                if tab == "proxy" {
                    let al = h.get("accessList").as_str();
                    let access = if al.is_empty() { "public".to_string() } else { d.access_lists.iter().find(|a| a.get("id").as_str() == al || format!("npm:{}", a.get("id").text()) == al).map(|a| a.get("name").text()).unwrap_or_else(|| "?".into()) };
                    left.push_str(&cell("Access", &access, if al.is_empty() { "muted" } else { "" }));
                }
                xml.push_str(&card(&key, &host_badges(h), &left, &host_buttons(&key, h), h.get("enabled").is_true()));
            }
        }
        "stream" => {
            xml.push_str(&streams_hint());
            let mut rows: Vec<&J> = d.streams.iter().filter(|s| matches(&query, &format!("{} {} {}", s.get("port").text(), s.get("forwardHost").text(), s.get("forwardPort").text()))).collect();
            sort::apply(&mut rows, sort_mode(), &sort::Keys::new(|s: &&J| s.get("port").text()).status(|s: &&J| on_rank(s.get("enabled").is_true())));
            if rows.is_empty() {
                xml.push_str(&if query.is_empty() { empty("No streams yet.", add) } else { empty("No match.", "") });
                return xml;
            }
            for s in rows {
                let key = format!("stream:{}", s.get("id").text());
                let protos = [(s.get("tcp").is_true(), "TCP"), (s.get("udp").is_true(), "UDP")].iter().filter(|p| p.0).map(|p| p.1).collect::<Vec<_>>().join(" + ");
                let left = format!("{}{}{}", cell("Incoming port", &s.get("port").text(), ""), cell("Forwards to", &format!("{}:{}", s.get("forwardHost").text(), s.get("forwardPort").text()), "mono"), cell("Protocol", &protos, ""));
                let right = format!(r#"{}<Button Text="Edit" OnClicked="px.row:edit:{}"/>{}"#, toggle(&key, s.get("enabled").is_true()), esc(&key), delete_button(&key));
                xml.push_str(&card(&key, "", &left, &right, s.get("enabled").is_true()));
            }
        }
        "access" => {
            let mut rows: Vec<&J> = d.access_lists.iter().filter(|a| matches(&query, &format!("{} {} {}", a.get("name").text(), a.get("users").arr().iter().map(|u| u.get("username").text()).collect::<Vec<_>>().join(" "), a.get("clients").arr().iter().map(|c| c.get("address").text()).collect::<Vec<_>>().join(" ")))).collect();
            sort::apply(&mut rows, sort_mode(), &sort::Keys::new(|a: &&J| a.get("name").text()));
            if rows.is_empty() {
                return if query.is_empty() { empty("No access lists yet.", add) } else { empty("No match.", "") };
            }
            for a in rows {
                let id = a.get("id").text();
                let key = format!("access:{id}");
                let used: Vec<String> = d.hosts.iter().filter(|h| h.get("accessList").text() == id || h.get("accessList").text() == format!("npm:{id}") || h.get("id").text() == a.get("host").text()).map(|h| h.get("domains").arr().first().map(|x| x.text()).unwrap_or_default()).collect();
                let users = a.get("users").arr().iter().map(|u| u.get("username").text()).collect::<Vec<_>>().join(", ");
                let clients = a.get("clients").arr().iter().map(|c| format!("{} {}", c.get("directive").text(), c.get("address").text())).collect::<Vec<_>>().join("  ");
                let left = format!(
                    "{}{}{}{}",
                    cell("Name", &format!("{}{}", a.get("name").text(), if a.get("satisfyAny").is_true() { "  (any of)" } else { "" }), ""),
                    cell("Users", if users.is_empty() { "none" } else { &users }, if users.is_empty() { "muted" } else { "" }),
                    cell("IP rules", if clients.is_empty() { "none" } else { &clients }, if clients.is_empty() { "muted" } else { "mono" }),
                    cell("Used by", &if used.is_empty() { "nothing".to_string() } else { used.join(", ") }, if used.is_empty() { "muted" } else { "" })
                );
                let tags = if id.starts_with('y') { badge("existing basic_auth", "info", "The basic_auth of a site block Neximus did not write: its users can be changed here") } else { String::new() };
                let right = format!(r#"<Button Text="Edit" OnClicked="px.row:edit:{}"/>{}"#, esc(&key), delete_button(&key));
                xml.push_str(&card(&key, &tags, &left, &right, true));
            }
        }
        _ => {
            let renew = st(|s| s.overview.as_ref().map(|o| o.server.renew.clone()).unwrap_or_default());
            if native() {
                let hint = if renew.is_empty() { "No automatic renewal was found for certbot on this server. Add it in the Setup tab.".to_string() } else { format!("Let's Encrypt certificates renew on their own ({renew}); the engine reloads after each renewal.") };
                xml.push_str(&format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&hint)));
            } else if e == "caddy" {
                xml.push_str(r#"<Label Class="dim" Wrap="true" Text="Caddy gets and renews its certificates by itself: they are listed here read-only. Upload your own certificate to use it on a host (HTTPS: an uploaded certificate)."/>"#);
            }
            let mut rows: Vec<&ng::Cert> = d.certificates.iter().filter(|c| matches(&query, &format!("{} {}", c.name, c.domains.join(" ")))).collect();
            // Status: the soonest expiry first (natural order compares the numbers), unknown last
            sort::apply(&mut rows, sort_mode(), &sort::Keys::new(|c: &&ng::Cert| c.name.clone()).status(|c: &&ng::Cert| c.expires.map(|t| format!("{:020}", t.max(0))).unwrap_or_else(|| "~".into())));
            if rows.is_empty() {
                xml.push_str(&if query.is_empty() { empty("No certificates yet.", add) } else { empty("No match.", "") });
                return xml;
            }
            for c in rows {
                let key = format!("cert:{}", c.id);
                let by_caddy = c.id.starts_with("caddy:");
                let used: Vec<String> = d.hosts.iter().filter(|h| h.get("certificate").as_str() == c.id).map(|h| h.get("domains").arr().first().map(|x| x.text()).unwrap_or_default()).collect();
                let (exp, kind) = bar::expiry(c.expires);
                let ty = if by_caddy { format!("Caddy · {}", c.id.trim_start_matches("caddy:").split('/').next().unwrap_or("")) } else { format!("{}{}", if c.provider == "letsencrypt" { "Let's Encrypt" } else { "uploaded" }, if c.dns { " (DNS)" } else { "" }) };
                let left = format!(
                    r#"{}{}{}<VBox Spacing="1" MinWidth="120"><Label Class="muted" Text="Expires"/><Label Text="{}" Color="{}"/></VBox>{}"#,
                    cell("Name", &format!("{}{}", c.name, if c.managed || by_caddy { "" } else { "  (external)" }), ""),
                    cell("Domains", &c.domains.join("\n"), ""),
                    cell("Type", &ty, ""),
                    esc(&exp),
                    tone(kind),
                    cell("Used by", &if used.is_empty() { "nothing".to_string() } else { used.join(", ") }, if used.is_empty() { "muted" } else { "" })
                );
                let tags = if by_caddy { badge("managed by Caddy", "", "Caddy renews and removes it by itself") } else { String::new() };
                let mut right = String::new();
                if c.provider == "letsencrypt" && !by_caddy {
                    right.push_str(&format!(r#"<Button Name="px.renew:{k}" Text="Renew now" OnClicked="px.row:renew:{k}"/>"#, k = esc(&key)));
                }
                if c.managed {
                    right.push_str(&delete_button(&key));
                }
                let soon = c.expires.is_some_and(|t| t - netops::now_ms() < 14 * 86_400_000);
                xml.push_str(&card(&key, &tags, &left, &right, !soon));
            }
        }
    }
    xml
}

fn streams_hint() -> String {
    let o = st(|s| s.overview.clone());
    let Some(o) = o else { return String::new() };
    if engine() == "npm" {
        let ports = if o.settings.npm_ports.is_empty() { "none".to_string() } else { o.settings.npm_ports.join(" ") };
        return format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&format!("Nginx Proxy Manager runs in a container: a stream port must be published by it. Published: {ports} (change them in the Setup tab, then re-deploy).")));
    }
    if !o.server.streams_enabled {
        return format!(r#"<Border Class="card" Padding="10"><WrapBox Spacing="8"><Label Class="dim" Wrap="true" Text="{}"/><Button Text="Switch streams on" OnClicked="px.setup:setup-streams"/></WrapBox></Border>"#, esc(&format!("Streams are off on this server. Switching them on adds one marked stream {{ include ...; }} block to {}, tested before the reload.", o.server.conf)));
    }
    String::new()
}

fn install_button(o: &ProxyOverview, what: &str, label: &str) -> String {
    if o.server.install(what).is_empty() {
        r#"<Label Class="muted" Text="install it by hand" Slot.VAlign="Center"/>"#.to_string()
    } else {
        format!(r#"<Button Name="px.install.{what}" Text="{}" OnClicked="px.install:{what}" Slot.VAlign="Center"/>"#, esc(label))
    }
}

/// The title of a part of the Setup tab, with some room above it.
fn section(title: &str) -> String {
    format!(r#"<Spacer Height="6"/><Label Text="{}" TextSize="15"/>"#, esc(title))
}

/// One card per engine found: where it runs, its version, its state and ports, a fight over a port, why it cannot
/// be used; "Use this" picks it.
fn engines_cards() -> String {
    let d = st(|s| s.detect.clone());
    let Some(d) = d else { return String::new() };
    let chosen = d.get("chosen").text();
    let targets = d.get("targets").arr();
    let mut x = section("Engines on this server");
    if targets.is_empty() {
        x.push_str(r#"<Label Class="dim" Wrap="true" Text="No proxy engine was found on this server or in its containers. Install one below."/>"#);
        return x;
    }
    x.push_str(r#"<WrapBox Spacing="10">"#);
    for t in targets {
        let id = t.get("id").text();
        let on = id == chosen;
        let state = t.get("state").text();
        let (state_tone, state_text) = match state.as_str() {
            "running" => ("good", "running"),
            "stopped" => ("warn", "stopped"),
            _ => ("", "installed, not running"),
        };
        let mut lines = vec![place_text(t)];
        let v = t.get("version").text();
        if !v.is_empty() {
            lines.push(format!("version {v}"));
        }
        let conf = t.get("conf").text();
        if !conf.is_empty() {
            lines.push(conf);
        }
        let ports: Vec<String> = t.get("ports").arr().iter().map(|p| p.text()).collect();
        if !ports.is_empty() {
            lines.push(format!("listens on {}", ports.join(", ")));
        }
        let mut notes = String::new();
        for c in t.get("conflicts").strs() {
            notes.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="{}"/>"#, tone("warn"), esc(&format!("⚠ wants the same port as {}", target_name(&c)))));
        }
        let why = t.get("why").text();
        if !why.is_empty() {
            notes.push_str(&format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(&why)));
        }
        let button = if on {
            r#"<Button Text="In use" Enabled="false" Slot.HAlign="Left"/>"#.to_string()
        } else {
            format!(r#"<Button Text="Use this" Style="Primary" OnClicked="px.target:{}" Slot.HAlign="Left"{}/>"#, esc(&id), if t.get("usable").is_true() { "" } else { r#" Enabled="false""# })
        };
        x.push_str(&format!(
            r#"<Border Class="{}" Padding="12" MinWidth="250" MaxWidth="420"><VBox Spacing="6"><WrapBox Spacing="6"><Label Text="{}" TextSize="15" Slot.VAlign="Center"/>{}{}</WrapBox><Label Class="dim" Wrap="true" Selectable="true" Text="{}"/>{notes}{button}</VBox></Border>"#,
            if on { "card selected" } else { "card" },
            esc(&t.get("label").text()),
            badge(state_text, state_tone, ""),
            if on { badge("in use", "info", "The engine this menu works on") } else { String::new() },
            esc(&lines.join("\n"))
        ));
    }
    x.push_str("</WrapBox>");
    x
}

/// Install buttons for the engines that are missing (as jobs; the command shows before it runs).
fn install_cards() -> String {
    let d = st(|s| s.detect.clone());
    let Some(d) = d else { return String::new() };
    let can = d.get("installable").strs();
    let mut buttons = String::new();
    for (key, what, label, tip) in [
        ("nginx", "nginx", "Nginx", "nginx from the server's packages"),
        ("openresty", "openresty", "OpenResty", "OpenResty (nginx with Lua) from its official repository"),
        ("caddy", "caddy", "Caddy", "Caddy from its official repository, else its static binary"),
        ("caddy", "caddy-cloudflare", "Caddy with Cloudflare DNS", "Caddy with the caddy-dns/cloudflare module, from caddyserver.com"),
        ("npm", "npm", "Nginx Proxy Manager", "The jc21/nginx-proxy-manager container (Docker)"),
        ("tunnel", "cloudflared", "cloudflared", "cloudflared (Cloudflare Tunnel) from its GitHub release"),
    ] {
        if can.iter().any(|c| c == key) {
            buttons.push_str(&format!(r#"<Button Name="px.install.{what}" Text="+ {}" Tooltip="{}" OnClicked="px.install:{what}"/>"#, esc(label), esc(tip)));
        }
    }
    if buttons.is_empty() {
        return String::new();
    }
    format!(
        r#"{}<Border Class="card" Padding="12"><VBox Spacing="8"><Label Class="dim" Wrap="true" Text="Installs run as root on the server, as a job you can follow. The commands show before they run."/><WrapBox Spacing="6">{buttons}</WrapBox></VBox></Border>"#,
        section("Install an engine")
    )
}

fn setup_xml() -> String {
    let (o, loading) = st(|s| (s.overview.clone(), s.loading));
    let Some(o) = o else {
        return if loading { crate::views::motion::skeleton_xml(3) } else { empty("Could not read the server.", "") };
    };
    let e = engine();
    let mut x = engines_cards();
    match e.as_str() {
        "nginx" | "openresty" => x.push_str(&nginx_setup(&o)),
        "npm" => x.push_str(&npm_setup(&o)),
        "caddy" => x.push_str(&caddy_setup(&o)),
        "tunnel" => {}
        _ => x.push_str(r#"<Label Class="dim" Wrap="true" Text="Pick an engine above, or install one below."/>"#),
    }
    x.push_str(&format!(r#"<VBox Name="px.tunbox" Spacing="6">{}</VBox>"#, tunnel_setup()));
    if ["nginx", "openresty", "npm", "caddy"].contains(&e.as_str()) {
        x.push_str(&cert_settings(&o));
    }
    x.push_str(&install_cards());
    x
}

fn nginx_setup(o: &ProxyOverview) -> String {
    let s = &o.server;
    let line = bar::check_line;
    let name = if engine() == "openresty" { "OpenResty" } else { "nginx" };
    let mut x = section(if engine() == "openresty" { "OpenResty" } else { "Nginx" });
    x.push_str(&line(if s.installed { "ok" } else { "off" }, name, &if s.installed { format!("{} · {} · {}", s.version, if s.running { "running" } else { "not running" }, s.conf) } else { "not installed".into() }, &if s.installed { String::new() } else { install_button(o, if engine() == "openresty" { "openresty" } else { "nginx" }, &format!("Install {name}")) }));
    let ready_detail = if s.ready { format!("include line in {}; Neximus's own files in their folder", s.include_file) } else if !s.include_dir.is_empty() { format!("adds {}/neximus.conf (one include line) and Neximus's own folder", s.include_dir) } else { "no conf.d / http.d / sites-enabled include found in its main config".into() };
    let setup_btn = if s.installed { format!(r#"<Button Name="px.setup.setup" Text="{}" Style="{}" OnClicked="px.setup:setup" Slot.VAlign="Center"/>"#, if s.ready { "Set up again" } else { "Set up" }, if s.ready { "Default" } else { "Primary" }) } else { String::new() };
    x.push_str(&line(if s.ready { "ok" } else { "off" }, &format!("Neximus in {name}"), &ready_detail, &setup_btn));
    x.push_str(&line(if s.certbot { "ok" } else { "off" }, "certbot", &if s.certbot { s.certbot_version.clone() } else { "not installed: needed for Let's Encrypt certificates".into() }, &if s.certbot { String::new() } else { install_button(o, "certbot", "Install certbot") }));
    x.push_str(&line(if s.cloudflare { "ok" } else { "off" }, "Cloudflare DNS plugin", if s.cloudflare { "installed: wildcard certificates and servers without port 80 work" } else { "for the DNS challenge (wildcards)" }, &if s.cloudflare || !s.certbot { String::new() } else { install_button(o, "cloudflare", "Install plugin") }));
    if s.certbot {
        x.push_str(&line(if s.renew.is_empty() { "warn" } else { "ok" }, "Automatic renewal", if s.renew.is_empty() { "no certbot timer or cron job found" } else { &s.renew }, &if s.renew.is_empty() { install_button(o, "renew", "Add cron job") } else { String::new() }));
    }
    x.push_str(&line(if s.stream_module.is_empty() { "warn" } else { "ok" }, "Stream module (TCP/UDP)", match s.stream_module.as_str() { "dynamic" => "dynamic module", "" => "not found in this build", _ => "available" }, &if !s.stream_module.is_empty() || !s.installed || engine() == "openresty" { String::new() } else { install_button(o, "stream", "Install module") }));
    if s.ready {
        let detail = if s.streams_enabled { "on: Neximus's stream files are included in a stream { } block" } else if s.other_stream_block { "the main config has its own stream { } block: add the include line inside it by hand" } else { "off" };
        let btn = if s.streams_enabled { String::new() } else { r#"<Button Name="px.setup.setup-streams" Text="Switch on" OnClicked="px.setup:setup-streams" Slot.VAlign="Center"/>"#.to_string() };
        x.push_str(&line(if s.streams_enabled { "ok" } else if s.other_stream_block { "warn" } else { "off" }, "Streams", detail, &btn));
    }
    if !s.ports.is_empty() {
        x.push_str(&format!(r#"<Label Class="muted" Text="Listening on 80 / 443:"/><Label Class="mono" Selectable="true" Wrap="true" Text="{}"/>"#, esc(&s.ports.join("\n"))));
    }
    x
}

/// Nginx Proxy Manager: Neximus's own container (deploy, login, stream ports), or one the user runs (connect with
/// its admin login).
fn npm_setup(o: &ProxyOverview) -> String {
    let s = &o.server;
    let line = bar::check_line;
    let t = o.target.clone().unwrap_or_default();
    let (name, image) = match &t.place {
        netops::target::Place::Container { name, image, .. } => (name.clone(), image.clone()),
        _ => (String::new(), String::new()),
    };
    let ours = name.is_empty() || name == netops::npm::NPM_CONTAINER;
    let mut x = section("Nginx Proxy Manager");
    if !ours {
        let n = o.npm.clone().unwrap_or_default();
        let api = format!("{}:{}", t.extra.get("apiHost").text(), t.extra.get("apiPort").text());
        let status = if !t.running {
            ("warn", "the container is stopped: start it first".to_string())
        } else if o.npm.as_ref().is_some_and(|n| !n.reachable) {
            ("warn", format!("its API is not reachable: {}", n.error))
        } else if o.settings.npm_logged_in {
            ("ok", format!("logged in as {}{}", o.settings.npm_email, if n.version.is_empty() { String::new() } else { format!(" · NPM {}", n.version) }))
        } else {
            ("off", "not logged in".into())
        };
        x.push_str(&line(status.0, &format!("Container {name}"), &format!("{image} · API {api} (reached over SSH) · {}", status.1), ""));
        x.push_str(&format!(
            r#"<Border Class="card" Padding="12"><VBox Spacing="8"><Label Text="{}"/><Label Class="dim" Wrap="true" Text="Log in with its admin e-mail and password: Neximus then shows and edits every host, certificate and access list it has. The password is stored encrypted on this PC."/>{}<Label Name="px.npm.msg" Class="bad" Wrap="true" Text="" Visibility="Collapsed"/></VBox></Border>"#,
            esc(if o.settings.npm_logged_in { "Connected to your Nginx Proxy Manager" } else { "Connect to your Nginx Proxy Manager" }),
            row(&[
                field("E-mail", &input("px.npm.email", &o.settings.npm_email, "admin@example.com"), ""),
                field("Password", &bar::password("px.npm.pw", if o.settings.npm_logged_in { "saved (type to log in again)" } else { "" }), ""),
                format!(r#"<Button Name="px.setup.npm-connect" Text="{}" Style="Primary" OnClicked="px.setup:npm-connect" Slot.VAlign="Bottom"/>"#, if o.settings.npm_logged_in { "Log in again" } else { "Connect" }),
            ])
        ));
        return x;
    }
    x.push_str(&line(if s.docker { "ok" } else { "off" }, "Docker", if s.docker { "installed" } else { "not installed" }, &if s.docker { String::new() } else { install_button(o, "docker", "Install Docker") }));
    let state = if s.npm == "running" { "ok" } else if !s.npm.is_empty() { "warn" } else { "off" };
    let detail = if s.npm.is_empty() { "not deployed".to_string() } else { format!("{}{}", s.npm, if s.npm_ports.is_empty() { String::new() } else { format!(" · {}", s.npm_ports.join(" ")) }) };
    let deploy = if s.docker { format!(r#"<Button Name="px.setup.npm-deploy" Text="{}" Style="{}" OnClicked="px.setup:npm-deploy" Slot.VAlign="Center"/>"#, if s.npm.is_empty() { "Deploy" } else { "Re-deploy" }, if s.npm.is_empty() { "Primary" } else { "Default" }) } else { String::new() };
    x.push_str(&line(state, "Container neximus-npm", &detail, &deploy));
    if s.npm == "running" || t.running {
        let n = o.npm.clone().unwrap_or_default();
        let ok = n.reachable && o.settings.npm_logged_in;
        let detail = if o.npm.as_ref().is_some_and(|n| !n.reachable) { format!("not reachable yet: {}", n.error) } else if o.settings.npm_logged_in { format!("as {}{}", o.settings.npm_email, if n.version.is_empty() { String::new() } else { format!(" · NPM {}", n.version) }) } else { "not logged in".into() };
        let btn = format!(r#"<Button Text="{}" Style="{}" OnClicked="px.setup:npm-login" Slot.VAlign="Center"/>"#, if o.settings.npm_logged_in { "Log in again" } else { "Log in" }, if o.settings.npm_logged_in { "Default" } else { "Primary" });
        x.push_str(&line(if ok { "ok" } else { "warn" }, "Login", &detail, &btn));
    }
    x.push_str(&row(&[field("Stream ports", &input("px.npmports", &o.settings.npm_ports.join(", "), "e.g. 5432/tcp, 53/udp"), "published by the container; re-deploy after a change"), r#"<Button Name="px.setup.save-ports" Text="Save ports" OnClicked="px.setup:save-ports" Slot.VAlign="Bottom"/>"#.to_string()]));
    x.push_str(&format!(r#"<Label Class="muted" Text="Deploy runs:"/><Label Class="mono" Selectable="true" Wrap="true" Text="{}"/>"#, esc(&o.npm_deploy.join("\n"))));
    x
}

/// Caddy: the binary, the Caddyfile and Neximus's import line, the Cloudflare DNS module, what went wrong reading it.
fn caddy_setup(o: &ProxyOverview) -> String {
    let line = bar::check_line;
    let c = o.engine.clone().unwrap_or_else(J::obj);
    let mut x = section("Caddy");
    let installed = c.get("installed").is_true();
    let conf = if c.get("confHost").text().is_empty() || c.get("confHost").text() == c.get("conf").text() { c.get("conf").text() } else { format!("{} (on the server: {})", c.get("conf").text(), c.get("confHost").text()) };
    x.push_str(&line(
        if installed { "ok" } else { "off" },
        "caddy",
        &if installed { format!("{} · {} · {}", c.get("version").text(), if c.get("running").is_true() { "running" } else { "not running" }, conf) } else { "not installed".into() },
        &if installed { String::new() } else { r#"<Button Name="px.install.caddy" Text="Install Caddy" OnClicked="px.install:caddy" Slot.VAlign="Center"/>"#.to_string() },
    ));
    let detail = if c.get("importLine").is_true() { format!("the Caddyfile imports Neximus's own sites from {}", c.get("ourDir").text()) } else { format!("one import line is added to the Caddyfile with the first host Neximus saves; its sites go to {}", c.get("ourDir").text()) };
    x.push_str(&line(if c.get("importLine").is_true() { "ok" } else { "off" }, "Neximus in Caddy", &detail, ""));
    let cf = c.get("cloudflare").is_true();
    let token = o.settings.has_cloudflare_token;
    let cf_detail = if cf { if token { "installed: tls { dns cloudflare } works with the saved token" } else { "installed: save a Cloudflare API token below for the DNS challenge" } } else { "not in this caddy: needed for the Cloudflare DNS challenge (wildcards, servers without port 80)" };
    let cf_btn = if cf || !installed { String::new() } else { r#"<Button Name="px.install.caddy-cloudflare" Text="Install Caddy with Cloudflare DNS" OnClicked="px.install:caddy-cloudflare" Slot.VAlign="Center"/>"#.to_string() };
    x.push_str(&line(if cf { "ok" } else { "off" }, "Cloudflare DNS module", cf_detail, &cf_btn));
    let storage = c.get("storage").strs();
    if !storage.is_empty() {
        x.push_str(&line("ok", "Certificates", &format!("Caddy keeps them in {}", storage.join(", ")), ""));
    }
    for e in c.get("errors").strs() {
        x.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="{}"/>"#, tone("warn"), esc(&format!("⚠ {e}"))));
    }
    x
}

/// The Cloudflare Tunnel of the server: cloudflared, the tunnel (or setting one up), the API token Remote Access
/// shares, the domains of the account.
fn tunnel_setup() -> String {
    let (t, err, loading) = st(|s| (s.tunnel.clone(), s.tunnel_error.clone(), s.loading));
    let line = bar::check_line;
    let own = engine() == "tunnel";
    let mut x = section(if own { "Cloudflare Tunnel" } else { "Cloudflare Tunnel (optional)" });
    if !own {
        x.push_str(r#"<Label Class="dim" Wrap="true" Text="With a tunnel, a host can also be reachable through Cloudflare (its option &quot;Also through Cloudflare Tunnel&quot;): ports 80/443 need not be open."/>"#);
    }
    let Some(t) = t else {
        x.push_str(&if !err.is_empty() { format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(&err)) } else if loading || st(|s| s.overview.is_some()) { r#"<Label Class="muted" Text="Reading the tunnel..."/>"#.to_string() } else { String::new() });
        return x;
    };
    let cfd = t.get("cloudflared");
    let installed = cfd.get("installed").is_true();
    let place = cfd.get("place").text();
    x.push_str(&line(
        if cfd.get("running").is_true() { "ok" } else if installed { "warn" } else { "off" },
        "cloudflared",
        &if installed { format!("{} · {} · {}", cfd.get("version").text(), if cfd.get("running").is_true() { "running" } else { "not running" }, if place == "host" || place.is_empty() { "on the server".to_string() } else { place }) } else { "not installed".into() },
        &if installed { String::new() } else { r#"<Button Name="px.install.cloudflared" Text="Install cloudflared" OnClicked="px.install:cloudflared" Slot.VAlign="Center"/>"#.to_string() },
    ));
    let has_token = t.get("token").is_true();
    let tun = t.get("tunnel");
    if tun.is_null() {
        let btn = format!(
            r#"<Button Name="px.tun.setupbtn" Text="Set up the tunnel" Style="Primary" OnClicked="px.tun:setup" Slot.VAlign="Center"{}/>"#,
            if has_token { String::new() } else { r#" Enabled="false" Tooltip="Save the API token first""#.to_string() }
        );
        x.push_str(&line("off", "Tunnel", "none on this server yet: Neximus creates one with the API token (or adopts the one Remote Access made for this server), installs cloudflared as a service and starts it", ""));
        x.push_str(&row(&[field("Tunnel name", &input("px.tunname", "", "this server's name"), "optional"), btn]));
    } else {
        let managed = if tun.get("managed").as_str() == "remote" { "managed in the Cloudflare dashboard (token)" } else { "managed by its config.yml" };
        let status = tun.get("status").text();
        let conns = tun.get("connections").as_i64();
        let mut parts: Vec<String> = vec![tun.get("name").text(), managed.to_string(), status.clone()];
        if conns > 0 {
            parts.push(format!("{conns} connections"));
        }
        parts.retain(|p| !p.is_empty());
        let detail = format!("{}\n{}", parts.join(" · "), tun.get("id").text());
        x.push_str(&line(if status == "healthy" || status == "running" { "ok" } else { "warn" }, "Tunnel", &detail, ""));
    }
    let account = t.get("account").text();
    let hint = "Create it in the Cloudflare dashboard (My Profile › API Tokens) with Account › Cloudflare Tunnel › Edit, Account › Account Settings › Read, Zone › Zone › Read and Zone › DNS › Edit. It is stored encrypted and shared with the Remote Access menu.";
    x.push_str(&line(if has_token { "ok" } else { "off" }, "API token", &if has_token { format!("saved{} (shared with Remote Access)", if account.is_empty() { String::new() } else { format!(" · account {account}") }) } else { "not saved: needed to create the tunnel, list your domains and add DNS records".into() }, ""));
    x.push_str(&row(&[
        field(if has_token { "Replace the API token" } else { "Cloudflare API token" }, &bar::password("px.tuntoken", if has_token { "saved (type to replace)" } else { "token" }), ""),
        r#"<Button Name="px.tun.savetoken" Text="Save token" OnClicked="px.tun:save-token" Slot.VAlign="Bottom"/>"#.to_string(),
    ]));
    x.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(hint)));
    let zones = zones();
    if !zones.is_empty() {
        let chips: String = zones.iter().map(|z| badge(&z.1, "", "")).collect();
        x.push_str(&format!(r#"<Label Class="muted" Text="Domains of the account:"/><WrapBox Spacing="4">{chips}</WrapBox>"#));
    }
    for wn in t.get("warnings").strs() {
        x.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="{}"/>"#, tone("warn"), esc(&format!("⚠ {wn}"))));
    }
    x
}

fn cert_settings(o: &ProxyOverview) -> String {
    let mut x = section("Certificates");
    let token_ph = if o.settings.has_cloudflare_token { "saved (type to replace)" } else { "Zone > DNS > Edit" };
    let mut cells = vec![
        field("Let's Encrypt e-mail", &input("px.email", &o.settings.email, "you@example.com"), "for expiry notices"),
        field("Cloudflare API token", &bar::password("px.cftoken", token_ph), "for the DNS challenge; stored encrypted"),
        r#"<Button Name="px.setup.save-cert-settings" Text="Save" OnClicked="px.setup:save-cert-settings" Slot.VAlign="Bottom"/>"#.to_string(),
    ];
    if o.settings.has_cloudflare_token {
        cells.push(r#"<Button Text="Forget token" OnClicked="px.setup:forget-token" Slot.VAlign="Bottom"/>"#.to_string());
    }
    x.push_str(&row(&cells));
    x
}

fn log_xml() -> String {
    if !ready() {
        return empty("Finish the Setup tab first.", "");
    }
    let list = log_options();
    let (which, lines) = st(|s| (s.log_which.clone(), s.log_lines));
    let which = if list.iter().any(|o| o.0 == which) { which } else { list[0].0.clone() };
    st(|s| s.log_which = which.clone());
    let line_opts = opts(&[("100", "100 lines"), ("200", "200 lines"), ("500", "500 lines"), ("2000", "2000 lines")]);
    format!(
        r#"<WrapBox Spacing="8">{}{}<Button Name="px.logrefreshbtn" Text="&#xf021;" Tooltip="Read the log again" OnClicked="px.logrefresh"/></WrapBox><TextEditor Name="px.logtext" ReadOnly="true" LineNumbers="false" Wrap="false" Language="None" Height="480"/>"#,
        select("px.logpick", &list, &which, "px.logwhich"),
        select("px.linespick", &line_opts, &lines.to_string(), "px.loglines")
    )
}

// ---------- actions ----------

/// Runs a change on the server; a toast tells how it went (an error of several lines in a dialog), then a fresh read.
fn act(work: impl Fn(&str) -> netops::R<String> + Send + Sync + 'static, ok: &'static str) {
    let button = rowfx::take_next();
    let Some(id) = bar::connected() else { return rowfx::not_started(button) };
    let id2 = id.clone();
    bar::task(id, move || work(&id2), move |res| {
        if let Some(b) = &button {
            rowfx::spun(b, res.is_ok());
        }
        match res {
            Ok(m) => crate::views::toast(if m.is_empty() { ok } else { &m }),
            Err(e) => error(&e.to_string()),
        }
        refresh(true);
    });
}

fn error(e: &str) {
    if e.contains('\n') {
        bar::show_text("Not changed", "", e, &[]);
    } else {
        crate::views::toast_error(e);
    }
}

/// Follows a job until it ends: the note shows it running, its output is shown at the end.
fn follow(job: Job, on_done: Option<Box<dyn FnOnce()>>) {
    crate::views::toast(&format!("{}: started", job.title));
    st(|s| s.jobs.push(job.clone()));
    render_note();
    let id = job.id.clone();
    let mut on_done = on_done;
    rt::every(1.0, move || {
        let Some(j) = px::job(&id) else {
            st(|s| s.jobs.retain(|x| x.id != id));
            rowfx::job_ended(&id, false);
            render_note();
            return false;
        };
        if j.state == "running" {
            st(|s| {
                if let Some(x) = s.jobs.iter_mut().find(|x| x.id == id) {
                    *x = j.clone();
                }
            });
            render_note();
            return true;
        }
        st(|s| s.jobs.retain(|x| x.id != id));
        rowfx::job_ended(&id, j.state == "done");
        render_note();
        if j.state == "done" {
            crate::views::toast(&format!("{}: done", j.title));
        } else {
            crate::views::toast_error(&format!("{}: {}", j.title, j.error));
        }
        if !j.output.is_empty() || j.state == "failed" {
            bar::show_text(&j.title, if j.state == "failed" { &j.error } else { "" }, &j.output, &[]);
        }
        refresh(true);
        if j.state == "done" {
            if let Some(f) = on_done.take() {
                f();
            }
        }
        false
    });
}

/// Starts a job after a quick root command (so a missing sudo password is asked for before, not inside the job).
fn start(work: impl Fn(&str) -> netops::R<Job> + Send + Sync + 'static, on_done: Option<Box<dyn FnOnce()>>) {
    let button = rowfx::take_next();
    let Some(id) = bar::connected() else { return rowfx::not_started(button) };
    let id2 = id.clone();
    bar::task(
        id,
        move || {
            ng::root(&id2, "true", netops::host::Opts::default())?;
            work(&id2)
        },
        move |res| match res {
            Ok(job) => {
                rowfx::bind_job(&job.id, button);
                follow(job, on_done)
            }
            Err(e) => {
                rowfx::not_started(button);
                error(&e.to_string())
            }
        },
    );
}

fn confirm_run(title: &str, intro: &str, command: &str) -> bool {
    bar::show_text(title, intro, command, &[("Run", "run", "Primary")]).as_deref() == Some("run")
}

fn install(what: &str) {
    let Some(o) = st(|s| s.overview.clone()) else { return };
    if what == "npm" {
        if !o.server.docker {
            if bar::ask("Docker is needed", "Nginx Proxy Manager runs as a Docker container, and Docker is not installed on this server. Install Docker first?", &[("Install Docker", "ok", "Primary")]).is_some() {
                install("docker");
            }
            return;
        }
        return setup_action("npm-deploy");
    }
    let (title, command) = match what {
        "caddy" => ("Install Caddy".to_string(), netops::caddy::install_script()),
        "caddy-cloudflare" => ("Install Caddy with the Cloudflare DNS module".to_string(), netops::caddy::cloudflare_script()),
        "cloudflared" | "tunnel" => ("Install cloudflared".to_string(), netops::tunnel::INSTALL_SCRIPT.to_string()),
        _ => (format!("Install {}", ng::install_label(what)), o.server.install(what)),
    };
    if command.trim().is_empty() {
        return crate::views::toast_error("Neximus does not know how to install it with this server's package manager. Install it by hand.");
    }
    if !confirm_run(&title, "Neximus runs this on the server as root:", &command) {
        return;
    }
    let w = what.to_string();
    rowfx::arm_next(&format!("px.install.{what}"), "Installing…");
    start(move |id| px::install(id, &w), None);
}

/// Picks another engine found on the server (saved in its settings); nothing on the server changes.
fn switch_target(t: &str) {
    if t == target_id() {
        return;
    }
    let usable = st(|s| s.detect.as_ref().and_then(|d| d.get("targets").arr().iter().find(|x| x.get("id").as_str() == t).map(|x| (x.get("usable").is_true(), x.get("why").text()))));
    if let Some((false, why)) = usable {
        return crate::views::toast_error(if why.is_empty() { "This engine cannot be used now." } else { &why });
    }
    let Some(id) = bar::connected() else { return };
    let (t2, id2) = (t.to_string(), id.clone());
    let name = target_name(t);
    st(|s| {
        s.data = None;
        s.armed = None;
    });
    bar::task(id, move || px::update_settings(&id2, px::SettingsInput { target: Some(t2.clone()), ..Default::default() }), move |res| match res {
        Ok(_) => {
            crate::views::toast(&format!("Working on {name}."));
            refresh(false);
        }
        Err(e) => error(&e.to_string()),
    });
}

fn setup_action(a: &str) {
    let Some(o) = st(|s| s.overview.clone()) else { return };
    let body = w("px.body");
    match a {
        "setup" => {
            let file = if o.server.include_file.is_empty() { format!("{}/neximus.conf", o.server.include_dir) } else { o.server.include_file.clone() };
            let msg = format!("Neximus adds one file with one include line to {file} and its own folder (snippets, hosts, streams, access lists). Nothing else in your config is changed. It is tested with {} before the reload.", test_name());
            if bar::ask("Set up Neximus", &msg, &[("Set up", "ok", "Primary")]).is_some() {
                rowfx::arm_next("px.setup.setup", "Setting up…");
                act(px::setup, "Done.");
            }
        }
        "setup-streams" => {
            let msg = format!("TCP/UDP streams live in the stream {{ }} context, at the top level of {}, so this once adds a marked block at its end:\n\n# neximus-stream-begin ...\nstream {{\n    include .../neximus/stream/*.conf;\n}}\n# neximus-stream-end\n\nIt is tested with {}; if the test fails (e.g. no stream module), the file is put back as it was.", o.server.conf, test_name());
            if bar::ask("Switch streams on", &msg, &[("Switch on", "ok", "Primary")]).is_some() {
                rowfx::arm_next("px.setup.setup-streams", "Testing…");
                act(px::enable_streams, "Done.");
            }
        }
        "npm-deploy" => {
            let warn = if o.server.running { "A native nginx is running here and holds ports 80/443: stop it first, or the container cannot start.\n\n" } else { "" };
            let intro = format!("{warn}Neximus runs this on the server as root. Hosts, certificates and the login are kept in /opt/neximus-npm, so a re-deploy keeps them. The admin port 81 is published on 127.0.0.1 only. Neximus reaches it through SSH.");
            let title = if o.server.npm.is_empty() { "Deploy Nginx Proxy Manager" } else { "Re-deploy Nginx Proxy Manager" };
            if bar::show_text(title, &intro, &o.npm_deploy.join("\n"), &[("Deploy", "ok", "Primary")]).is_some() {
                rowfx::arm_next("px.setup.npm-deploy", "Deploying…");
                rowfx::arm_next("px.install.npm", "Deploying…");
                start(px::deploy_npm, Some(Box::new(|| {
                    rt::later(4.0, || open_npm_login(""));
                })));
            }
        }
        "npm-login" => open_npm_login(""),
        "npm-connect" => {
            let (email, password) = (bar::value(body, "px.npm.email").trim().to_string(), bar::value(body, "px.npm.pw"));
            let Some(id) = bar::connected() else { return };
            let target = target_id();
            let id2 = id.clone();
            let msg = find(body, "px.npm.msg");
            ui::visible(msg, false);
            rowfx::spin(body, "px.setup.npm-connect", "Connecting…");
            let e2 = email.clone();
            bar::task(id, move || px::npm_connect(&id2, &e2, &password, &target), move |res| {
                rowfx::spun("px.setup.npm-connect", matches!(res, Ok(Ok(_))));
                match res {
                    Ok(Ok(who)) => {
                        crate::views::toast(&format!("Connected to Nginx Proxy Manager as {who}"));
                        refresh(true);
                    }
                    // its default login must be changed first: the login dialog with the new e-mail and password
                    Ok(Err(m)) => open_npm_login(&m),
                    Err(e) => {
                        let m = e.to_string();
                        if alive(msg) {
                            ui::set_text(msg, &m);
                            ui::visible(msg, true);
                        } else {
                            error(&m);
                        }
                    }
                }
            });
            let _ = email;
        }
        "save-ports" => {
            let ports = bar::value(body, "px.npmports");
            rowfx::arm_next("px.setup.save-ports", "Saving…");
            act(move |id| px::update_settings(id, px::SettingsInput { npm_ports: Some(ports.clone()), ..Default::default() }).map(|_| "Stream ports saved. Re-deploy to publish them.".to_string()), "Saved.");
        }
        "save-cert-settings" => {
            let email = bar::value(body, "px.email");
            let token = bar::value(body, "px.cftoken").trim().to_string();
            rowfx::arm_next("px.setup.save-cert-settings", "Saving…");
            act(move |id| px::update_settings(id, px::SettingsInput { email: Some(email.clone()), cloudflare_token: if token.is_empty() { None } else { Some(token.clone()) }, ..Default::default() }).map(|_| "Saved.".to_string()), "Saved.");
        }
        "forget-token" => act(|id| px::update_settings(id, px::SettingsInput { cloudflare_token: Some(String::new()), ..Default::default() }).map(|_| "Token forgotten.".to_string()), "Token forgotten."),
        _ => {}
    }
}

/// The widget is still there (a dialog may have closed while the server answered).
fn alive(w: Rid) -> bool {
    w != R_INVALID_ID && unsafe { Rwidget_is_valid(w) != 0 }
}

/// The buttons of the Cloudflare Tunnel card: save the API token (shared with Remote Access), set up the tunnel.
fn tunnel_action(a: &str) {
    let body = w("px.body");
    let Some(id) = bar::connected() else { return };
    match a {
        "save-token" => {
            let token = bar::value(body, "px.tuntoken").trim().to_string();
            if token.is_empty() {
                return crate::views::toast_error("Paste the Cloudflare API token first.");
            }
            rowfx::spin(body, "px.tun.savetoken", "Checking…");
            let id2 = id.clone();
            bar::task(id, move || px::tunnel_token(&id2, &token), |res| {
                rowfx::spun("px.tun.savetoken", res.is_ok());
                match res {
                    Ok(j) => {
                        let n = j.get("zones").arr().len();
                        crate::views::toast(&format!("Token saved: {n} domain{} in the account.", if n == 1 { "" } else { "s" }));
                        load_tunnel();
                    }
                    Err(e) => error(&e.to_string()),
                }
            });
        }
        "setup" => {
            let name = bar::value(body, "px.tunname").trim().to_string();
            let msg = "Neximus creates the tunnel in your Cloudflare account (or adopts the one Remote Access made for this server: never two tunnels for one server), installs cloudflared when it is missing, and runs it as a service with the tunnel's token.";
            if bar::ask("Set up the Cloudflare Tunnel", msg, &[("Set up", "ok", "Primary")]).is_some() {
                rowfx::arm_next("px.tun.setupbtn", "Setting up…");
                start(move |id| px::tunnel_setup(id, &name), None);
            }
        }
        _ => {}
    }
}

fn find_item(key: &str) -> Option<(String, J)> {
    let (kind, id) = key.split_once(':')?;
    let d = st(|s| s.data.clone())?;
    // "#N": the Nth item of the kind as it was read (scripted checks: NEXIMUS_INPUT "action:px.row:edit:proxy:#0")
    if let Some(n) = id.strip_prefix('#').and_then(|n| n.parse::<usize>().ok()) {
        let list: Vec<&J> = match kind {
            "stream" => d.streams.iter().collect(),
            "access" => d.access_lists.iter().collect(),
            _ => d.hosts.iter().filter(|h| h.get("kind").as_str() == kind || engine() == "tunnel").collect(),
        };
        return list.get(n).map(|i| (kind.to_string(), (*i).clone()));
    }
    let item = match kind {
        "stream" => d.streams.iter().find(|s| s.get("id").text() == id).cloned(),
        "access" => d.access_lists.iter().find(|a| a.get("id").text() == id).cloned(),
        _ => d.hosts.iter().find(|h| (h.get("kind").as_str() == kind || engine() == "tunnel") && h.get("id").text() == id).cloned(),
    }?;
    Some((kind.to_string(), item))
}

fn arm(key: &str) -> bool {
    if st(|s| s.armed.as_deref() == Some(key)) {
        st(|s| s.armed = None);
        return true;
    }
    st(|s| s.armed = Some(key.to_string()));
    let k = key.to_string();
    rt::later(3.0, move || {
        if st(|s| s.armed.as_deref() == Some(&k)) {
            st(|s| s.armed = None);
            render_body();
        }
    });
    render_body();
    false
}

/// The address a row opens in the browser (a host's first domain).
fn row_url(key: &str) -> Option<String> {
    let (kind, _) = key.split_once(':')?;
    if !HOST_KINDS.contains(&kind) {
        return None;
    }
    let (_, h) = find_item(key)?;
    let d = h.get("domains").strs().into_iter().next()?;
    let host = d.strip_prefix("*.").unwrap_or(&d).to_string();
    Some(format!("{}://{host}", ssl_text(&h).2))
}

/// What Copy puts on the clipboard for a row.
fn row_text(key: &str) -> String {
    if let Some(cid) = key.strip_prefix("cert:") {
        return st(|s| s.data.as_ref().and_then(|d| d.certificates.iter().find(|c| c.id == cid).map(|c| c.domains.join(" ")))).unwrap_or_default();
    }
    let Some((kind, it)) = find_item(key) else { return String::new() };
    match kind.as_str() {
        "stream" => format!("{} → {}:{}", it.get("port").text(), it.get("forwardHost").text(), it.get("forwardPort").text()),
        "access" => it.get("name").text(),
        _ => it.get("domains").strs().join(" "),
    }
}

/// The right-click menu of a row: the actions of its buttons, and Open / Copy.
fn row_menu(key: &str) -> rowfx::Items {
    let a = |act: &str| format!("px.row:{act}:{key}");
    if let Some(cid) = key.strip_prefix("cert:") {
        let Some(c) = st(|s| s.data.as_ref().and_then(|d| d.certificates.iter().find(|c| c.id == cid).cloned())) else { return Vec::new() };
        let mut items = vec![rowfx::item(&c.name, String::new()), rowfx::sep()];
        if c.provider == "letsencrypt" && !c.id.starts_with("caddy:") {
            items.push(rowfx::item("Renew now", a("renew")));
        }
        items.push(rowfx::item("Copy the domains", a("copy")));
        if c.managed {
            items.push(rowfx::sep());
            items.push(rowfx::item("\u{f1f8}  Delete…", a("delete-ask")));
        }
        return items;
    }
    let Some((kind, it)) = find_item(key) else { return Vec::new() };
    let on = it.get("enabled").is_true();
    let title = match kind.as_str() {
        "stream" => format!("Stream :{}", it.get("port").text()),
        "access" => it.get("name").text(),
        _ => it.get("domains").strs().first().cloned().unwrap_or_default(),
    };
    let readonly = it.get("readonly").is_true();
    let mut items = vec![rowfx::item(&title, String::new()), rowfx::sep()];
    if !readonly {
        let raw = it.get("origin").as_str() == "external" && it.get("editable").as_str() == "raw";
        items.push(rowfx::item(if raw { "\u{f040}  Edit the text…" } else { "\u{f040}  Edit…" }, a("edit")));
        if it.get("origin").as_str() == "external" && it.get("editable").as_str() == "form" {
            items.push(rowfx::item("Edit the text…", a("edit-text")));
        }
        if kind != "access" {
            items.push(rowfx::item(if on { "Switch off" } else { "Switch on" }, a("onoff")));
        }
    }
    if HOST_KINDS.contains(&kind.as_str()) && native() && it.get("origin").as_str() != "external" {
        items.push(rowfx::item("Log", a("log")));
    }
    if let Some(url) = row_url(key) {
        items.push(rowfx::item(&format!("Open {url}"), format!("open:{url}")));
    }
    items.push(rowfx::item(if kind == "access" { "Copy the name" } else { "Copy" }, a("copy")));
    if !readonly {
        items.push(rowfx::sep());
        items.push(rowfx::item("\u{f1f8}  Delete…", a("delete-ask")));
    }
    items
}

fn row_action(a: &str, key: &str) {
    if a == "copy" {
        let t = row_text(key);
        if !t.is_empty() {
            ui::clipboard_set(&t);
            crate::views::toast(&format!("Copied {t}"));
        }
        return;
    }
    // from the right-click menu: one question instead of the button's second click
    if a == "delete-ask" {
        let what = row_text(key);
        if bar::ask("Delete this?", &format!("{what}\n\nIt is removed from the server now."), &[("Delete", "yes", "danger")]).is_some() {
            st(|s| s.armed = Some(key.to_string()));
            row_action("delete", key);
        }
        return;
    }
    if a == "onoff" {
        let Some((kind, item)) = find_item(key) else { return };
        let on = !item.get("enabled").is_true();
        let (k, id_) = (kind.clone(), item.get("id").text());
        act(move |id| px::set_enabled(id, &k, &id_, on), if on { "Switched on." } else { "Switched off." });
        return;
    }
    if let Some(cert_id) = key.strip_prefix("cert:") {
        let cid = cert_id.to_string();
        match a {
            "renew" => {
                rowfx::arm_next(&format!("px.renew:{key}"), "Renewing…");
                start(move |id| px::renew_certificate(id, &cid), None)
            }
            "delete" if arm(key) => {
                act(move |id| px::delete_certificate(id, &cid), "Deleted.")
            }
            _ => {}
        }
        return;
    }
    let Some((kind, item)) = find_item(key) else { return };
    match a {
        "edit" => open_dialog(&kind, Some(item)),
        "edit-text" => open_raw_dialog(&kind, item),
        "log" => {
            st(|s| {
                s.log_which = format!("host:{}", item.get("id").text());
                s.tab = "log".into();
            });
            render();
            load_log();
        }
        "delete" if arm(key) => {
            let iid = item.get("id").text();
            act(move |id| px::remove(id, &kind, &iid), "Deleted.");
        }
        _ => {}
    }
}

// ---------- bulk: switch on / off / delete the selected hosts in one transaction ----------

/// The tabs whose rows the bulk bar acts on: one list, the open tab's rows ("kind:id" as the rows are named).
const BULK_KINDS: &[&str] = &["proxy", "redirect", "dead", "static", "stream"];
const BULK: &str = "proxy.items";

/// The rows of a tab: all (key, label) and the keys the search shows, in the order of the list.
fn bulk_rows(tab: &str) -> (Vec<(String, String)>, Vec<String>) {
    let Some(d) = st(|s| s.data.clone()) else { return (Vec::new(), Vec::new()) };
    let query = st(|s| s.query.clone());
    let tunnel = engine() == "tunnel";
    let label = |j: &J| if tab == "stream" { format!(":{} → {}:{}", j.get("port").text(), j.get("forwardHost").text(), j.get("forwardPort").text()) } else { j.get("domains").strs().first().cloned().unwrap_or_else(|| "(default server)".into()) };
    let mut rows: Vec<&J> = if tab == "stream" { d.streams.iter().collect() } else { d.hosts.iter().filter(|h| tunnel || h.get("kind").as_str() == tab).collect() };
    let all: Vec<(String, String)> = rows.iter().map(|j| (format!("{tab}:{}", j.get("id").text()), label(j))).collect();
    rows.retain(|h| {
        let hay = if tab == "stream" {
            format!("{} {} {}", h.get("port").text(), h.get("forwardHost").text(), h.get("forwardPort").text())
        } else if tunnel {
            format!("{} {} {}", h.get("domains").strs().join(" "), h.get("forwardHost").text(), h.get("forwardPort").text())
        } else {
            format!("{} {} {} {} {}", h.get("domains").strs().join(" "), h.get("forwardHost").text(), h.get("redirectTo").text(), h.get("root").text(), h.get("file").text())
        };
        matches(&query, &hay)
    });
    let keys = |j: &&J| if tab == "stream" { j.get("port").text() } else { j.get("domains").strs().first().cloned().unwrap_or_default() };
    sort::apply(&mut rows, sort_mode(), &sort::Keys::new(keys).status(|h: &&J| on_rank(h.get("enabled").is_true())));
    (all, rows.iter().map(|j| format!("{tab}:{}", j.get("id").text())).collect())
}

/// Why a row cannot change in bulk (read-only, made by another menu), or None.
fn bulk_blocked(it: &J) -> Option<String> {
    if it.get("readonly").is_true() || it.get("owner").as_str() == "remote-access" {
        let why = it.get("why").text();
        return Some(if it.get("owner").as_str() == "remote-access" { "made in the Remote Access menu: change it there".into() } else if why.is_empty() { "read-only here".into() } else { format!("read-only: {why}") });
    }
    None
}

fn bulk_notes() -> Vec<String> {
    match engine().as_str() {
        "npm" => vec!["Nginx Proxy Manager applies each change itself, one after the other.".into()],
        "tunnel" => vec!["Each hostname is changed at Cloudflare, one after the other.".into()],
        "caddy" => vec!["One transaction: every file is changed, caddy validates once and reloads once; if it refuses, everything is put back.".into()],
        e => vec![format!("One transaction: every file is changed, {} -t tests once and it reloads once; if the test fails, everything is put back.", if e == "openresty" { "openresty" } else { "nginx" })],
    }
}

thread_local! {
    static PX_SUDO: Arc<AtomicBool> = Arc::new(AtomicBool::new(false));
    static BULK_TAB: RefCell<String> = const { RefCell::new(String::new()) };
}

/// The list's actions, named for the open tab ("Delete 3 streams?"); again only when the tab changed.
fn register_bulk(tab: &str) {
    let sig = format!("{tab}|{}", engine());
    if BULK_TAB.with(|t| t.replace(sig.clone())) == sig {
        return;
    }
    {
        let k = if tab == "proxy" && engine() == "tunnel" { "hostname".to_string() } else { tab.to_string() };
        let toggle = |name: &str, label: &str, verb: &str, on: bool| {
            Action::new(name, label)
                .verb(verb)
                .applies(move |key, _| match find_item(key) {
                    None => Err("gone".into()),
                    Some((_, it)) => match bulk_blocked(&it) {
                        Some(why) => Err(why),
                        None if it.get("enabled").is_true() == on => Err(if on { "already on".into() } else { "already off".into() }),
                        None => Ok(()),
                    },
                })
                .warn(|key, _| find_item(key).filter(|(_, it)| it.get("origin").as_str() == "external").map(|(_, it)| format!("existing block: changed in place in {}", it.get("file").text())))
                .notes(|_, _| bulk_notes())
                .run_batch(move |_| batch(if on { px::BulkOp::On } else { px::BulkOp::Off }))
        };
        let delete = Action::new("delete", "Delete")
            .danger()
            .verb("Deleting")
            .subtitle("They are removed from the server's configuration.")
            .applies(|key, _| match find_item(key) {
                None => Err("gone".into()),
                Some((_, it)) => bulk_blocked(&it).map_or(Ok(()), Err),
            })
            .warn(|key, _| {
                let (_, it) = find_item(key)?;
                let mut w = Vec::new();
                if it.get("origin").as_str() == "external" && !it.get("file").text().is_empty() {
                    w.push(format!("existing block: cut from {} (a copy of the file is kept in /var/backups/neximus-nginx)", it.get("file").text()));
                }
                if it.get("tunnel").get("on").is_true() && engine() != "tunnel" {
                    w.push(format!("its Cloudflare Tunnel route {} goes too", it.get("tunnel").get("hostname").text()));
                }
                (!w.is_empty()).then(|| w.join("; "))
            })
            .notes(|_, _| bulk_notes())
            .run_batch(|_| batch(px::BulkOp::Delete));
        let flag = PX_SUDO.with(|f| f.clone());
        let (one, many) = match k.as_str() {
            "stream" => ("stream", "streams"),
            "hostname" => ("hostname", "hostnames"),
            "redirect" => ("redirection", "redirections"),
            "dead" => ("404 host", "404 hosts"),
            "static" => ("static site", "static sites"),
            _ => ("proxy host", "proxy hosts"),
        };
        let list = List::new(one, many)
            .action(toggle("enable", "Switch on", "Switching on", true))
            .action(toggle("disable", "Switch off", "Switching off", false))
            .action(delete)
            .redraw(render_body)
            .done(move |s| {
                if flag.swap(false, Ordering::Relaxed) && !s.failed().is_empty() {
                    if let Some(id) = bar::connected() {
                        bar::ask_sudo(&id, "These changes need root.", |ok| {
                            if ok {
                                crate::views::toast("sudo password set: click Retry failed to run them again.");
                            }
                        });
                    }
                }
                refresh(true);
            });
        bulk::register(BULK, list);
    }
}

/// The worker stages each row (kind, id), the commit runs the one transaction (px::bulk) for all of them.
fn batch(op: px::BulkOp) -> Result<(Worker, Commit), String> {
    let Some(server) = bar::connected() else { return Err("Not connected. Click Connect first.".into()) };
    let staged: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let st2 = staged.clone();
    // the items as the list has them now (the worker runs in another thread)
    let known: std::collections::HashSet<String> = st(|s| s.data.as_ref().map(|d| d.hosts.iter().map(|h| h.get("id").text()).chain(d.streams.iter().map(|x| x.get("id").text())).collect())).unwrap_or_default();
    let worker: Worker = Box::new(move |key: &str, _: &bulk::Opts| {
        let (kind, id) = key.split_once(':').ok_or_else(|| "unknown row".to_string())?;
        if !known.contains(id) {
            return Err("gone: refresh".into());
        }
        st2.lock().map_err(|_| "busy".to_string())?.push((kind.to_string(), id.to_string()));
        Ok(String::new())
    });
    let flag = PX_SUDO.with(|f| f.clone());
    let commit: Commit = Box::new(move |s: &mut bulk::Summary| {
        let items = staged.lock().map(|v| v.clone()).unwrap_or_default();
        if items.is_empty() {
            return;
        }
        let by: std::collections::HashMap<String, Result<String, String>> = match px::bulk(&server, op, &items) {
            Ok(list) => items.iter().map(|(k, i)| format!("{k}:{i}")).zip(list).collect(),
            Err(e) => {
                if matches!(e, netops::Fail::Sudo(_)) {
                    flag.store(true, Ordering::Relaxed);
                }
                items.iter().map(|(k, i)| (format!("{k}:{i}"), Err(e.to_string()))).collect()
            }
        };
        for o in s.outcomes.iter_mut().filter(|o| o.ok) {
            match by.get(&o.id) {
                Some(Ok(m)) => o.text = m.clone(),
                Some(Err(e)) => {
                    o.ok = false;
                    o.text = e.clone();
                }
                None => {}
            }
        }
    });
    Ok((worker, commit))
}

// ---------- dialogs ----------

struct Dlg {
    kind: String,
    item: Option<J>,
    next: usize,
    locs: Vec<usize>,
    users: Vec<usize>,
    clients: Vec<usize>,
}

/// The languages of the text editors here: nginx and Caddy configs, Lua (Raven has none of them built in).
fn register_languages() {
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let langs: [(&str, &str, &str, &str, &str, &str); 3] = [
        ("Nginx", "conf", "server location listen server_name proxy_pass proxy_set_header proxy_http_version proxy_read_timeout return root index try_files include ssl_certificate ssl_certificate_key ssl_protocols add_header rewrite if set upstream http events stream error_page access_log error_log allow deny auth_basic auth_basic_user_file client_max_body_size map limit_req resolver alias default_type gzip http2 access_by_lua_block rewrite_by_lua_block content_by_lua_block header_filter_by_lua_block body_filter_by_lua_block log_by_lua_block", "on off default_server ssl", "#", "'\""),
        ("Caddyfile", "caddy", "reverse_proxy redir respond file_server root tls encode header handle handle_path route import basic_auth basicauth log php_fastcgi rewrite uri try_files abort error request_body transport header_up header_down dns lb_policy health_uri", "internal off on", "#", "\"`"),
        ("Lua", "lua", "and break do else elseif end for function goto if in local not or repeat return then until while ngx", "true false nil", "--", "'\""),
    ];
    for (name, ext, kw, consts, line, quotes) in langs {
        let (n, e, k, t, c, l, q) = (cstr(name), cstr(ext), cstr(kw), cstr(""), cstr(consts), cstr(line), cstr(quotes));
        unsafe {
            let mut desc: RLanguageDesc = std::mem::zeroed();
            desc.name = n.as_ptr();
            desc.extensions = e.as_ptr();
            desc.keywords = k.as_ptr();
            desc.types = t.as_ptr();
            desc.constants = c.as_ptr();
            desc.line_comment = l.as_ptr();
            desc.string_quotes = q.as_ptr();
            Rlanguage_register(&desc);
        }
    }
}

/// A code editor (monospace, line numbers) in the language given; its text is set after the dialog is built
/// (multi-line text does not survive an XML attribute).
fn code_editor(name: &str, lang: &str, height: u32, lines: bool, placeholder: &str) -> String {
    format!(r#"<TextEditor Name="{name}" Height="{height}" Wrap="false" LineNumbers="{lines}" Language="{lang}" Placeholder="{}"/>"#, esc(placeholder))
}

fn cert_options(value: &str) -> Vec<(String, String)> {
    let certs = st(|s| s.data.as_ref().map(|d| d.certificates.clone()).unwrap_or_default());
    let caddy = engine() == "caddy";
    let mut v = vec![(String::new(), if caddy { "Pick an uploaded certificate".to_string() } else { "None (HTTP only)".to_string() })];
    for c in certs.iter().filter(|c| !caddy || c.id.starts_with("custom:")) {
        let more = if c.domains.len() > 3 { ", ..." } else { "" };
        let days = c.expires.map(|t| format!(" · {} d", (t - netops::now_ms()).div_euclid(86_400_000))).unwrap_or_default();
        v.push((c.id.clone(), format!("{}  ({}{more}{days})", c.name, c.domains.iter().take(3).cloned().collect::<Vec<_>>().join(", "))));
    }
    if !value.is_empty() && !v.iter().any(|c| c.0 == value) {
        v.push((value.to_string(), format!("{value} (missing)")));
    }
    v
}

fn flag_or(it: &J, k: &str, d: bool) -> bool {
    if it.get(k).is_null() { d } else { it.get(k).is_true() }
}

fn ssl_section(it: &J) -> String {
    let cert = it.get("certificate").text();
    format!(
        r#"<VBox Slot.Title="SSL" Spacing="8">{}<Button Text="Request a new certificate for these domains" Style="Flat" OnClicked="nx.btn:newcert" Slot.HAlign="Left"/><WrapBox Spacing="12">{}{}{}{}</WrapBox><Label Class="dim" Wrap="true" Text="Without a certificate the host answers on port 80 only. Certificates come from the Certificates tab: Let's Encrypt (HTTP or Cloudflare DNS) or your own."/></VBox>"#,
        field("Certificate", &select("pxd.certificate", &cert_options(&cert), &cert, ""), ""),
        check("pxd.forceSsl", "Force HTTPS", flag_or(it, "forceSsl", true), ""),
        check("pxd.http2", "HTTP/2", flag_or(it, "http2", true), ""),
        check("pxd.hsts", "HSTS", it.get("hsts").is_true(), "Browsers only use HTTPS for this domain for 2 years. Hard to undo!"),
        check("pxd.hstsSubdomains", "HSTS for subdomains", it.get("hstsSubdomains").is_true(), "")
    )
}

const TLS_MODES: &[(&str, &str)] = &[
    ("auto", "Automatic (Caddy gets and renews it)"),
    ("email", "Automatic, with my e-mail for the CA"),
    ("dns", "Automatic, Cloudflare DNS challenge (wildcards)"),
    ("internal", "Caddy's internal CA (self-signed)"),
    ("custom", "An uploaded certificate"),
    ("files", "Certificate files on the server"),
    ("off", "Off (HTTP only)"),
];

/// Caddy's HTTPS: its own certificates by default, or the other `tls` settings.
fn caddy_tls_section(it: &J) -> String {
    let cert = it.get("certificate").text();
    let tls = match it.get("tls").as_str() {
        "" if cert.starts_with("custom:") => "custom".to_string(),
        "" => "auto".into(),
        t => t.to_string(),
    };
    let modes = opts(TLS_MODES);
    let (module, token) = st(|s| s.overview.as_ref().map(|o| (o.engine.as_ref().is_some_and(|e| e.get("cloudflare").is_true()), o.settings.has_cloudflare_token)).unwrap_or_default());
    let dns_note = match (module, token) {
        (true, true) => "Uses the saved Cloudflare API token (Setup tab).".to_string(),
        (false, _) => "This caddy has no Cloudflare DNS module: install \"Caddy with Cloudflare DNS\" in the Setup tab first.".to_string(),
        (true, false) => "Save a Cloudflare API token in the Setup tab first.".to_string(),
    };
    format!(
        r#"<VBox Slot.Title="HTTPS" Spacing="8">{}<VBox Name="pxd.tls.email" Spacing="6">{}</VBox><Label Name="pxd.tls.dns" Wrap="true" Text="{}" Color="{}"/><VBox Name="pxd.tls.custom" Spacing="6">{}</VBox><VBox Name="pxd.tls.files" Spacing="6">{}</VBox><WrapBox Name="pxd.tls.hsts" Spacing="12">{}{}</WrapBox><Label Class="dim" Wrap="true" Text="Caddy redirects HTTP to HTTPS and speaks HTTP/2 by itself. The domains must point to this server for the automatic certificates (except with the DNS challenge)."/></VBox>"#,
        field("Certificate", &select("pxd.tls", &modes, &tls, "nx.btn:tls"), ""),
        field("E-mail", &input("pxd.tlsEmail", &it.get("tlsEmail").text(), "you@example.com"), "the CA sends expiry notices here"),
        esc(&dns_note),
        tone(if module && token { "" } else { "warn" }),
        field("Uploaded certificate", &select("pxd.certificate", &cert_options(&cert), &cert, ""), "upload it in the Certificates tab"),
        row(&[field("Certificate file", &input("pxd.tlsCert", &it.get("tlsCert").text(), "/etc/ssl/site.crt"), "as caddy sees it"), field("Key file", &input("pxd.tlsKey", &it.get("tlsKey").text(), "/etc/ssl/site.key"), "")]),
        check("pxd.hsts", "HSTS", it.get("hsts").is_true(), "Browsers only use HTTPS for this domain for 2 years. Hard to undo!"),
        check("pxd.hstsSubdomains", "HSTS for subdomains", it.get("hstsSubdomains").is_true(), "")
    )
}

/// Shows the fields of the picked Caddy HTTPS setting.
fn caddy_tls_sync(content: Rid) {
    if find(content, "pxd.tls") == R_INVALID_ID {
        return;
    }
    let t = bar::picked(content, "pxd.tls", &opts(TLS_MODES));
    ui::visible(find(content, "pxd.tls.email"), t == "email");
    ui::visible(find(content, "pxd.tls.dns"), t == "dns");
    ui::visible(find(content, "pxd.tls.custom"), t == "custom");
    ui::visible(find(content, "pxd.tls.files"), t == "files");
    ui::visible(find(content, "pxd.tls.hsts"), t != "off");
}

fn advanced_section(it: &J) -> String {
    let caddy = engine() == "caddy";
    format!(
        r#"<VBox Slot.Title="Advanced" Spacing="8">{}<Label Class="dim" Wrap="true" Text="{}"/></VBox>"#,
        field(if caddy { "Custom Caddy directives" } else { "Custom nginx configuration" }, &bar::area("pxd.snippet", &it.get("snippet").text(), 200, if caddy { "encode gzip" } else { "client_max_body_size 100m;" }), ""),
        if caddy { "These lines go into the site block as they are. Braces must be balanced; caddy validate checks the rest, and a failing check changes nothing." } else { "These lines go into the server block as they are. Braces must be balanced; the engine's test checks the rest, and a failing test changes nothing. Only add what you understand." }
    )
}

/// OpenResty's Lua blocks of a host (`*_by_lua_block`); content only on a 404 host (it then answers every request).
fn lua_section(kind: &str) -> String {
    let mut x = String::from(r#"<VBox Slot.Title="Lua" Spacing="8"><Label Class="dim" Wrap="true" Text="OpenResty runs these Lua blocks for this host. Each becomes a *_by_lua_block { ... }; openresty -t checks them before the reload. Leave a block empty to leave it out."/>"#);
    for (key, directive) in ng::LUA_PHASES {
        if *key == "content" && kind != "dead" {
            x.push_str(r#"<Label Class="muted" Wrap="true" Text="content_by_lua_block: only on a 404 host (it then answers every request instead of the 404)."/>"#);
            continue;
        }
        x.push_str(&field(directive, &code_editor(&format!("pxd.lua.{key}"), "Lua", 90, false, if *key == "access" { "if ngx.var.remote_addr == \"203.0.113.7\" then return ngx.exit(403) end" } else { "" }), ""));
    }
    x.push_str("</VBox>");
    x
}

fn domains_field(it: &J) -> String {
    field("Domain names", &bar::area("pxd.domains", &it.get("domains").strs().join(", "), 56, "example.com, www.example.com"), "comma or space separated; *.example.com needs a DNS certificate")
}

/// (zone id, subdomain) of a hostname: the longest zone it ends with.
fn split_hostname(hostname: &str, zones: &[(String, String)]) -> Option<(String, String)> {
    let h = hostname.trim().to_lowercase();
    zones.iter().filter(|z| h == z.1 || h.ends_with(&format!(".{}", z.1))).max_by_key(|z| z.1.len()).map(|z| (z.0.clone(), h.strip_suffix(&z.1).unwrap_or("").trim_end_matches('.').to_string()))
}

/// The hostname of the tunnel fields: a Domain picked from the account's zones plus a Subdomain, else typed.
fn tunnel_fields(it: &J, per_host: bool) -> String {
    let t = it.get("tunnel");
    let zones = zones();
    let first = it.get("domains").strs().first().cloned().unwrap_or_default();
    let hostname = if !t.get("hostname").text().is_empty() { t.get("hostname").text() } else { first.strip_prefix("*.").unwrap_or(&first).to_string() };
    let tun = st(|s| s.tunnel.clone());
    let mut x = String::new();
    if per_host {
        x.push_str(&format!(
            r#"<Checkbox Name="pxd.tun.on" Text="Also through Cloudflare Tunnel" Checked="{}" OnChanged="nx.btn:tunon" Tooltip="The hostname goes through this server's tunnel to the engine"/><Label Class="dim" Wrap="true" Text="{}"/>"#,
            t.get("on").is_true(),
            esc(&format!("The hostname goes through this server's Cloudflare Tunnel to {} here (port 80, or 443 when the host has SSL), so ports 80/443 need not be open. Neximus adds the tunnel's rule and the DNS record (a CNAME to the tunnel).", target_name(&target_id())))
        ));
    }
    if zones.is_empty() {
        x.push_str(&field("Hostname", &input("pxd.tun.host", &hostname, "app.example.com"), "a full name in one of your Cloudflare domains"));
        let has_token = tun.as_ref().is_some_and(|t| t.get("token").is_true());
        if !has_token {
            x.push_str(r#"<Label Class="muted" Wrap="true" Text="Save a Cloudflare API token in the Setup tab to pick the domain from your account (and to add the DNS record)."/>"#);
        }
    } else {
        let (zid, sub) = if !t.get("zoneId").text().is_empty() && zones.iter().any(|z| z.0 == t.get("zoneId").text()) {
            (t.get("zoneId").text(), t.get("subdomain").text())
        } else {
            split_hostname(&hostname, &zones).unwrap_or_else(|| (zones[0].0.clone(), String::new()))
        };
        let zone_opts: Vec<(String, String)> = zones.iter().map(|z| (z.0.clone(), z.1.clone())).collect();
        x.push_str(&row(&[
            field("Subdomain", &input("pxd.tun.sub", &sub, "app (empty: the domain itself)"), ""),
            field("Domain", &select("pxd.tun.zone", &zone_opts, &zid, "nx.btn:tunprev"), "a domain of your Cloudflare account"),
        ]));
        x.push_str(r#"<Label Name="pxd.tun.preview" Class="mono" Wrap="true" Text=""/>"#);
    }
    x.push_str(&check("pxd.tun.overwrite", "Replace the DNS record", false, "Only when the name already has another DNS record"));
    x.push_str(r#"<Label Class="muted" Wrap="true" Text="Only needed when the name already has another DNS record (an A record, or a CNAME elsewhere): it is then replaced by the CNAME to the tunnel."/>"#);
    let has_tunnel = tun.as_ref().is_some_and(|t| !t.get("tunnel").is_null());
    if !has_tunnel {
        x.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="This server has no Cloudflare Tunnel yet: set it up in the Setup tab first."/>"#, tone("warn")));
    }
    x
}

/// The hostname the tunnel fields stand for now.
fn tunnel_hostname(content: Rid) -> String {
    let zones = zones();
    if zones.is_empty() || find(content, "pxd.tun.zone") == R_INVALID_ID {
        return bar::value(content, "pxd.tun.host").trim().to_lowercase();
    }
    let zone_opts: Vec<(String, String)> = zones.iter().map(|z| (z.0.clone(), z.1.clone())).collect();
    let zid = bar::picked(content, "pxd.tun.zone", &zone_opts);
    let zone = zones.iter().find(|z| z.0 == zid).map(|z| z.1.clone()).unwrap_or_default();
    let sub = bar::value(content, "pxd.tun.sub").trim().trim_matches('.').to_lowercase();
    if sub.is_empty() || sub == "@" { zone } else { format!("{sub}.{zone}") }
}

fn tunnel_preview(content: Rid) {
    let p = find(content, "pxd.tun.preview");
    if p != R_INVALID_ID {
        let h = tunnel_hostname(content);
        ui::set_text(p, &if h.is_empty() { String::new() } else { format!("→ https://{h}") });
    }
}

/// Live preview of the hostname while the subdomain is typed.
fn tunnel_wire(content: Rid) {
    let sub = find(content, "pxd.tun.sub");
    if sub != R_INVALID_ID {
        ui::on_text_changed(sub, move |_| tunnel_preview(content));
    }
    tunnel_preview(content);
}

/// The option switched on with an empty subdomain: the host's first domain goes in.
fn tunnel_on(content: Rid) {
    if !bar::is_checked(content, "pxd.tun.on") {
        return;
    }
    let domains: Vec<String> = regex::Regex::new(r"[\s,]+").unwrap().split(&bar::editor_value(content, "pxd.domains")).filter(|d| !d.is_empty()).map(|d| d.trim_start_matches("*.").to_lowercase()).collect();
    let Some(first) = domains.first() else { return };
    let sub = find(content, "pxd.tun.sub");
    if sub != R_INVALID_ID && ui::input_text(sub).trim().is_empty() {
        let zones = zones();
        if let Some((zid, s)) = split_hostname(first, &zones) {
            ui::set_input_text(sub, &s);
            if let Some(i) = zones.iter().position(|z| z.0 == zid) {
                unsafe { Rcombo_box_set_selected(find(content, "pxd.tun.zone"), i as i32) };
            }
        }
    }
    let host = find(content, "pxd.tun.host");
    if host != R_INVALID_ID && ui::input_text(host).trim().is_empty() {
        ui::set_input_text(host, first);
    }
    tunnel_preview(content);
}

/// The tunnel option as it is saved with a host (Null: it was never on and still is not).
fn tunnel_values(content: Rid, old: &J, per_host: bool) -> J {
    let on = !per_host || bar::is_checked(content, "pxd.tun.on");
    let was = old.get("tunnel").get("on").is_true();
    if per_host && !on && !was {
        return J::Null;
    }
    let mut t = J::obj().with("on", J::Bool(on));
    let zones = zones();
    if !zones.is_empty() && find(content, "pxd.tun.zone") != R_INVALID_ID {
        let zone_opts: Vec<(String, String)> = zones.iter().map(|z| (z.0.clone(), z.1.clone())).collect();
        let zid = bar::picked(content, "pxd.tun.zone", &zone_opts);
        let zone = zones.iter().find(|z| z.0 == zid).map(|z| z.1.clone()).unwrap_or_default();
        t.set("zoneId", J::Str(zid));
        t.set("zone", J::Str(zone));
        t.set("subdomain", J::Str(bar::value(content, "pxd.tun.sub").trim().trim_matches('.').to_lowercase()));
    }
    // switched off: the old hostname is taken out of the tunnel
    let hostname = if on { tunnel_hostname(content) } else { old.get("tunnel").get("hostname").text() };
    t.set("hostname", J::Str(hostname));
    t.set("overwriteDns", J::Bool(bar::is_checked(content, "pxd.tun.overwrite")));
    t
}

/// The engines whose hosts can also go through the server's tunnel.
fn tunnel_option_here(kind: &str) -> bool {
    HOST_KINDS.contains(&kind) && ["nginx", "openresty", "caddy", "npm"].contains(&engine().as_str())
}

fn loc_row(n: usize, l: &J) -> String {
    let schemes = opts(&[("http", "http"), ("https", "https")]);
    format!(
        r#"<Border Name="pxd.loc.{n}" Class="card" Padding="8"><VBox Spacing="6"><WrapBox Spacing="8">{}{}{}{}<Button Text="✕" Class="danger" Style="Flat" OnClicked="nx.btn:rmloc:{n}"/></WrapBox>{}</VBox></Border>"#,
        input(&format!("pxd.loc.{n}.path"), &l.get("path").text(), "/api/"),
        select(&format!("pxd.loc.{n}.scheme"), &schemes, if l.get("scheme").as_str() == "https" { "https" } else { "http" }, ""),
        input(&format!("pxd.loc.{n}.host"), &l.get("forwardHost").text(), "127.0.0.1"),
        input(&format!("pxd.loc.{n}.port"), &l.get("forwardPort").text(), "8080"),
        bar::area(&format!("pxd.loc.{n}.snippet"), &l.get("snippet").text(), 44, if engine() == "caddy" { "extra Caddy directives for this path (optional)" } else { "extra nginx lines for this location (optional)" })
    )
}

fn user_row(n: usize, u: &J) -> String {
    let name = u.get("username").text();
    format!(r#"<Border Name="pxd.user.{n}" Class="card" Padding="8"><WrapBox Spacing="8">{}{}<Button Text="✕" Class="danger" Style="Flat" OnClicked="nx.btn:rmuser:{n}"/></WrapBox></Border>"#, input(&format!("pxd.user.{n}.name"), &name, "user name"), bar::password(&format!("pxd.user.{n}.pw"), if name.is_empty() { "password" } else { "unchanged" }))
}

fn client_row(n: usize, c: &J) -> String {
    let dirs = opts(&[("allow", "allow"), ("deny", "deny")]);
    format!(r#"<Border Name="pxd.client.{n}" Class="card" Padding="8"><WrapBox Spacing="8">{}{}<Button Text="✕" Class="danger" Style="Flat" OnClicked="nx.btn:rmclient:{n}"/></WrapBox></Border>"#, select(&format!("pxd.client.{n}.dir"), &dirs, if c.get("directive").as_str() == "deny" { "deny" } else { "allow" }, ""), input(&format!("pxd.client.{n}.addr"), &c.get("address").text(), "10.0.0.0/8 or 203.0.113.7 or all"))
}

/// A dialog: title, a scrolled body, an error line (with "Refresh" when the block changed on the server), the
/// buttons (`extra` ones on the left).
fn dialog_shell(title: &str, body: &str, ok: &str, extra: &str) -> String {
    let narrow = crate::views::responsive::narrow();
    // as wide as the window allows (up to 820): the code editors and the tabs need the room
    let width = (crate::views::responsive::width() - 40.0).clamp(300.0, 820.0) as i32;
    format!(
        r#"<Border Class="dialog panel" Padding="{}" Width="{width}">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16" Wrap="true"/>
    <ComboBox Name="pxd.tabpick" Visibility="Collapsed" Tooltip="The part of the dialog shown"/>
    <ScrollBox Height="{}">{body}</ScrollBox>
    <Label Name="pxd.error" Class="bad" Wrap="true" Text=""/>
    <HBox Spacing="8">{extra}<Button Name="pxd.refresh" Text="Refresh" Visibility="Collapsed" OnClicked="nx.btn:refresh" Tooltip="Read the server again (this dialog closes)"/><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="nx.btn:cancel"/><Button Name="pxd.save" Text="{}" Style="Primary" OnClicked="nx.btn:save"/></HBox>
  </VBox>
</Border>"#,
        if narrow { 12 } else { 18 },
        esc(title),
        if narrow { 420 } else { 480 },
        esc(ok)
    )
}

/// On a phone the tab strip of a dialog does not fit: a dropdown of its tab titles stands for it.
fn wire_tab_picker(content: Rid, body: &str) {
    let titles: Vec<String> = regex::Regex::new(r#"Slot\.Title="([^"]+)""#).unwrap().captures_iter(body).map(|c| c[1].to_string()).collect();
    if titles.len() > 1 {
        let refs: Vec<&str> = titles.iter().map(|t| t.as_str()).collect();
        crate::views::responsive::tab_picker(find(content, "pxd.tabpick"), find(content, "pxd.tabs"), &refs, crate::views::responsive::PHONE);
    }
}

/// After a failed save: the message, and "Refresh" when the block was changed on the server since it was read.
fn save_failed(content: Rid, msg: &str) {
    ui::set_text(find(content, "pxd.error"), msg);
    if msg.contains("changed on the server") || msg.contains("is gone") {
        ui::visible(find(content, "pxd.refresh"), true);
    }
}

fn open_dialog(kind: &str, item: Option<J>) {
    let e = engine();
    if let Some(it) = &item {
        if it.get("readonly").is_true() {
            return crate::views::toast_error(&if it.get("why").text().is_empty() { "This one is read-only here.".to_string() } else { it.get("why").text() });
        }
        if it.get("origin").as_str() == "external" && it.get("editable").as_str() == "raw" && kind != "access" {
            return open_raw_dialog(kind, it.clone());
        }
    }
    if e == "tunnel" {
        return open_tunnel_dialog(item);
    }
    let it = item.clone().unwrap_or_else(J::obj);
    let external = it.get("origin").as_str() == "external";
    let caddy = e == "caddy";
    let nginx_external = external && native();
    let title = format!(
        "{} {}{}",
        if item.is_some() { "Edit" } else { "New" },
        kind_label(kind),
        if external { format!(" ({}:{})", it.get("file").text(), it.get("line").text()) } else { String::new() }
    );
    let mut dlg = Dlg { kind: kind.to_string(), item: item.clone(), next: 0, locs: vec![], users: vec![], clients: vec![] };
    let ext_note = if nginx_external {
        format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&format!("A block of {}, a file Neximus did not write. The form changes only these fields in place (comments and everything else stay); a backup is taken, {} runs before the reload, and the file comes back when it fails. Use Edit as text for the rest.", it.get("file").text(), test_name())))
    } else if external {
        format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&format!("A site block of {}, a file Neximus did not write: it is saved in place, checked with caddy validate first.", it.get("file").text())))
    } else {
        String::new()
    };
    let tls = |it: &J| if caddy { caddy_tls_section(it) } else if nginx_external { String::new() } else { ssl_section(it) };
    let lua = if e == "openresty" && HOST_KINDS.contains(&kind) && !nginx_external { lua_section(kind) } else { String::new() };
    let tunnel = if tunnel_option_here(kind) { format!(r#"<VBox Slot.Title="Cloudflare Tunnel" Spacing="8">{}</VBox>"#, tunnel_fields(&it, true)) } else { String::new() };
    let adv = |it: &J| if nginx_external { String::new() } else { advanced_section(it) };
    let enabled = |it: &J| if external { String::new() } else { check("pxd.enabled", "On", flag_or(it, "enabled", true), "") };
    let body = match kind {
        "proxy" => {
            let lists = st(|s| s.data.as_ref().map(|d| d.access_lists.clone()).unwrap_or_default());
            let npm_mode = e == "npm";
            let mut list_opts = vec![(String::new(), "Public (no access list)".to_string())];
            list_opts.extend(lists.iter().filter(|a| !a.get("id").text().starts_with('y') || a.get("host").text() == it.get("id").text()).map(|a| (if npm_mode { format!("npm:{}", a.get("id").text()) } else { a.get("id").text() }, a.get("name").text())));
            let mut locs = String::new();
            for l in it.get("locations").arr() {
                locs.push_str(&loc_row(dlg.next, l));
                dlg.locs.push(dlg.next);
                dlg.next += 1;
            }
            let options = if caddy {
                format!(
                    "{}{}{}",
                    check("pxd.hostHeader", "Send the app's own address as Host", it.get("hostHeader").is_true(), "header_up Host {upstream_hostport}: for apps that only answer to their own name"),
                    check("pxd.insecureSkipVerify", "Do not verify the app's HTTPS certificate", it.get("insecureSkipVerify").is_true(), "Only with the https scheme (a self-signed app)"),
                    enabled(&it)
                )
            } else if nginx_external {
                String::new()
            } else {
                format!("{}{}{}", check("pxd.websockets", "Websockets", flag_or(&it, "websockets", true), ""), check("pxd.blockExploits", "Block common exploits", flag_or(&it, "blockExploits", true), ""), enabled(&it))
            };
            let access = if nginx_external { String::new() } else { field("Access list", &select("pxd.accessList", &list_opts, &it.get("accessList").text(), ""), "") };
            let locations = if nginx_external { String::new() } else { format!(r#"<VBox Slot.Title="Custom locations" Spacing="8"><Label Class="dim" Wrap="true" Text="Send a path to another place, e.g. /api/ to 127.0.0.1:8080."/><VBox Name="pxd.locs" Spacing="6">{locs}</VBox><Button Text="+ Location" OnClicked="nx.btn:addloc" Slot.HAlign="Left"/></VBox>"#) };
            format!(
                r#"<TabView Name="pxd.tabs"><VBox Slot.Title="Details" Spacing="8">{ext_note}{}{}{access}<WrapBox Spacing="12">{options}</WrapBox></VBox>{locations}{}{lua}{tunnel}{}</TabView>"#,
                domains_field(&it),
                row(&[field("Scheme", &select("pxd.scheme", &opts(&[("http", "http"), ("https", "https")]), if it.get("scheme").as_str() == "https" { "https" } else { "http" }, ""), ""), field("Forward host / IP", &input("pxd.forwardHost", &it.get("forwardHost").text(), "127.0.0.1"), ""), field("Forward port", &input("pxd.forwardPort", &it.get("forwardPort").text(), "3000"), "")]),
                tls(&it),
                adv(&it)
            )
        }
        "redirect" => {
            let schemes = opts(&[("auto", "auto (same as the request)"), ("https", "https"), ("http", "http")]);
            let codes = opts(&[("301", "301 permanent"), ("302", "302 temporary"), ("307", "307 temporary (keeps method)"), ("308", "308 permanent (keeps method)")]);
            let code = if it.get("code").is_null() { "301".to_string() } else { it.get("code").text() };
            let exploits = if caddy || nginx_external { String::new() } else { check("pxd.blockExploits", "Block common exploits", it.get("blockExploits").is_true(), "") };
            format!(
                r#"<TabView Name="pxd.tabs"><VBox Slot.Title="Details" Spacing="8">{ext_note}{}{}<WrapBox Spacing="12">{}{exploits}{}</WrapBox></VBox>{}{lua}{tunnel}{}</TabView>"#,
                domains_field(&it),
                row(&[field("Scheme", &select("pxd.redirectScheme", &schemes, if it.get("redirectScheme").is_null() { "auto" } else { it.get("redirectScheme").as_str() }, ""), ""), field("Redirect to", &input("pxd.redirectTo", &it.get("redirectTo").text(), "new.example.com/path"), ""), field("Code", &select("pxd.code", &codes, &code, ""), "")]),
                check("pxd.preservePath", "Keep the path", flag_or(&it, "preservePath", true), "example.com/a?b goes to new.example.com/a?b"),
                enabled(&it),
                tls(&it),
                adv(&it)
            )
        }
        "dead" => format!(
            r#"<TabView Name="pxd.tabs"><VBox Slot.Title="Details" Spacing="8">{ext_note}{}<Label Class="dim" Wrap="true" Text="These domains answer 404 Not Found (handy for domains that point here but should not show anything)."/>{}</VBox>{}{lua}{tunnel}{}</TabView>"#,
            domains_field(&it),
            enabled(&it),
            tls(&it),
            adv(&it)
        ),
        "static" => format!(
            r#"<TabView Name="pxd.tabs"><VBox Slot.Title="Details" Spacing="8">{ext_note}{}{}<Label Class="dim" Wrap="true" Text="{}"/>{}</VBox>{}{lua}{tunnel}{}</TabView>"#,
            domains_field(&it),
            row(&[field("Folder (root)", &input("pxd.root", &it.get("root").text(), "/var/www/site"), "an absolute path on the server"), field("Index files", &input("pxd.index", &it.get("index").text(), "index.html index.htm"), "space separated; empty: the default")]),
            if caddy { "Caddy serves the files of the folder (file_server); a missing file answers 404." } else { "The engine serves the files of the folder; a missing file answers 404 (try_files $uri $uri/ =404)." },
            enabled(&it),
            tls(&it),
            adv(&it)
        ),
        "stream" => format!(
            r#"<VBox Spacing="8">{}<WrapBox Spacing="12">{}{}{}</WrapBox><Label Class="dim" Wrap="true" Text="Raw TCP/UDP forwarding (databases, game servers, ...). The port must be open in the firewall."/></VBox>"#,
            row(&[field("Incoming port", &input("pxd.port", &it.get("port").text(), "5432"), ""), field("Forward host / IP", &input("pxd.forwardHost", &it.get("forwardHost").text(), "10.0.0.5"), ""), field("Forward port", &input("pxd.forwardPort", &it.get("forwardPort").text(), ""), "")]),
            check("pxd.tcp", "TCP", flag_or(&it, "tcp", true), ""),
            check("pxd.udp", "UDP", it.get("udp").is_true(), ""),
            check("pxd.enabled", "On", flag_or(&it, "enabled", true), "")
        ),
        _ => {
            let mut users = String::new();
            for u in it.get("users").arr() {
                users.push_str(&user_row(dlg.next, u));
                dlg.users.push(dlg.next);
                dlg.next += 1;
            }
            let mut clients = String::new();
            for c in it.get("clients").arr() {
                clients.push_str(&client_row(dlg.next, c));
                dlg.clients.push(dlg.next);
                dlg.next += 1;
            }
            let users_tab = format!(r#"<VBox Slot.Title="Users" Spacing="8"><Label Class="dim" Wrap="true" Text="HTTP basic auth. Leave a password empty to keep the saved one."/><VBox Name="pxd.users" Spacing="6">{users}</VBox><Button Text="+ User" OnClicked="nx.btn:adduser" Slot.HAlign="Left"/></VBox>"#);
            if it.get("id").text().starts_with('y') {
                // the basic_auth of a Caddy site block Neximus did not write: only its users
                format!(r#"<TabView Name="pxd.tabs">{users_tab}</TabView>"#)
            } else {
                format!(
                    r#"<TabView Name="pxd.tabs"><VBox Slot.Title="Details" Spacing="8">{}{}{}</VBox>{users_tab}<VBox Slot.Title="IP rules" Spacing="8"><Label Class="dim" Wrap="true" Text="Checked in order. When there is an &quot;allow&quot; rule, every other address is denied at the end."/><VBox Name="pxd.clients" Spacing="6">{clients}</VBox><Button Text="+ Rule" OnClicked="nx.btn:addclient" Slot.HAlign="Left"/></VBox></TabView>"#,
                    field("Name", &input("pxd.name", &it.get("name").text(), "Team"), ""),
                    check("pxd.satisfyAny", "Either a login or an allowed IP is enough", it.get("satisfyAny").is_true(), "Off: an allowed IP AND a login are both needed (when both are set)"),
                    check("pxd.passAuth", "Pass the login on to the app", it.get("passAuth").is_true(), "Off: the Authorization header is removed before the request reaches the app")
                )
            }
        }
    };
    let extra = if external && kind != "access" { r#"<Button Text="Edit as text" Style="Flat" OnClicked="nx.btn:astext" Tooltip="The whole block as text, with a dry-run Check"/>"#.to_string() } else { String::new() };
    register_languages();
    let content = bar::dialog_content(&dialog_shell(&title, &body, "Save", &extra));
    wire_tab_picker(content, &body);
    for (key, _) in ng::LUA_PHASES {
        let ed = find(content, &format!("pxd.lua.{key}"));
        if ed != R_INVALID_ID {
            ui::set_editor_text(ed, &it.get("lua").get(key).text());
        }
    }
    let snip = find(content, "pxd.snippet");
    if snip != R_INVALID_ID {
        ui::set_editor_text(snip, &it.get("snippet").text());
    }
    caddy_tls_sync(content);
    tunnel_wire(content);
    let state = Rc::new(RefCell::new(dlg));
    let s2 = state.clone();
    let newcert: Rc<RefCell<Option<J>>> = Rc::new(RefCell::new(None));
    let nc = newcert.clone();
    let as_text: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
    let at = as_text.clone();
    bar::run_dialog(content, move |value, content| {
        let (cmd, n) = value.split_once(':').map(|(a, b)| (a, b.parse::<usize>().ok())).unwrap_or((value, None));
        match cmd {
            "cancel" => bar::close(content, 0),
            "save" => save_item(content, &s2.borrow()),
            "refresh" => {
                bar::close(content, 0);
                refresh(true);
            }
            "astext" => {
                *at.borrow_mut() = true;
                bar::close(content, 0);
            }
            "tls" => caddy_tls_sync(content),
            "tunprev" => tunnel_preview(content),
            "tunon" => tunnel_on(content),
            "addloc" | "adduser" | "addclient" => {
                let mut d = s2.borrow_mut();
                let k = d.next;
                d.next += 1;
                let (host_name, xml) = match cmd {
                    "addloc" => {
                        d.locs.push(k);
                        ("pxd.locs", loc_row(k, &J::obj()))
                    }
                    "adduser" => {
                        d.users.push(k);
                        ("pxd.users", user_row(k, &J::obj()))
                    }
                    _ => {
                        d.clients.push(k);
                        ("pxd.clients", client_row(k, &J::obj()))
                    }
                };
                ui::add_xml(find(content, host_name), &xml);
            }
            "rmloc" | "rmuser" | "rmclient" => {
                let Some(k) = n else { return };
                let name = match cmd {
                    "rmloc" => format!("pxd.loc.{k}"),
                    "rmuser" => format!("pxd.user.{k}"),
                    _ => format!("pxd.client.{k}"),
                };
                {
                    let mut d = s2.borrow_mut();
                    d.locs.retain(|x| *x != k);
                    d.users.retain(|x| *x != k);
                    d.clients.retain(|x| *x != k);
                }
                let row = find(content, &name);
                rt::later(0.0, move || unsafe {
                    if Rwidget_is_valid(row) != 0 {
                        Rwidget_remove_child(Rwidget_get_parent(row), row);
                        Rwidget_destroy(row);
                    }
                });
            }
            "newcert" => {
                let list: Vec<String> = regex::Regex::new(r"[\s,]+").unwrap().split(&bar::editor_value(content, "pxd.domains")).filter(|d| !d.is_empty()).map(String::from).collect();
                let dns = list.iter().any(|d| d.starts_with("*."));
                *nc.borrow_mut() = Some(J::obj().with("domains", list.into()).with("type", J::s(if dns { "dns" } else { "http" })));
                bar::close(content, 0);
            }
            _ => {}
        }
    });
    let next = newcert.borrow_mut().take();
    if let Some(seed) = next {
        rt::later(0.05, move || open_cert_dialog(seed));
    }
    if *as_text.borrow() {
        if let Some(it) = item {
            let k = kind.to_string();
            rt::later(0.05, move || open_raw_dialog(&k, it));
        }
    }
}

fn form_values(content: Rid, d: &Dlg) -> J {
    let v = |n: &str| bar::value(content, n);
    let c = |n: &str| bar::is_checked(content, n);
    let e = engine();
    let caddy = e == "caddy";
    let old = d.item.clone().unwrap_or_else(J::obj);
    let external = old.get("origin").as_str() == "external";
    let domains: Vec<String> = regex::Regex::new(r"[\s,]+").unwrap().split(&bar::editor_value(content, "pxd.domains")).filter(|x| !x.is_empty()).map(String::from).collect();
    let ssl = |o: J| {
        let certs = cert_options(&old.get("certificate").text());
        let mut o = o
            .with("certificate", J::Str(bar::picked(content, "pxd.certificate", &certs)))
            .with("hsts", J::Bool(c("pxd.hsts")))
            .with("hstsSubdomains", J::Bool(c("pxd.hstsSubdomains")))
            .with("snippet", J::Str(bar::editor_value(content, "pxd.snippet")));
        if caddy {
            let tls = bar::picked(content, "pxd.tls", &opts(TLS_MODES));
            o = o.with("tls", J::Str(tls)).with("tlsEmail", J::Str(v("pxd.tlsEmail").trim().to_string())).with("tlsCert", J::Str(v("pxd.tlsCert").trim().to_string())).with("tlsKey", J::Str(v("pxd.tlsKey").trim().to_string()));
        } else {
            o = o.with("forceSsl", J::Bool(c("pxd.forceSsl"))).with("http2", J::Bool(c("pxd.http2")));
        }
        o
    };
    // Lua and the tunnel option go with every host kind (Lua only where OpenResty runs it)
    let extras = |mut o: J| {
        if e == "openresty" && find(content, "pxd.lua.access") != R_INVALID_ID {
            let mut lua = J::obj();
            for (key, _) in ng::LUA_PHASES {
                if find(content, &format!("pxd.lua.{key}")) != R_INVALID_ID {
                    lua.set(key, J::Str(bar::editor_value(content, &format!("pxd.lua.{key}"))));
                }
            }
            o.set("lua", lua);
        }
        if tunnel_option_here(&d.kind) {
            let t = tunnel_values(content, &old, true);
            if !t.is_null() {
                o.set("tunnel", t);
            }
        }
        o.set("kind", J::Str(d.kind.clone()));
        if external {
            // an edit in place: the block as it was loaded (the server refuses when it changed since)
            o.set("origin", J::s("external"));
            o.set("original", old.get("raw").clone());
            o.set("editable", J::s("form"));
            if c("pxd.enabled") || find(content, "pxd.enabled") == R_INVALID_ID {
                o.set("enabled", J::Bool(old.get("enabled").is_true() || old.get("enabled").is_null()));
            }
        }
        o
    };
    let enabled = if find(content, "pxd.enabled") == R_INVALID_ID { old.get("enabled").is_true() || old.get("enabled").is_null() } else { c("pxd.enabled") };
    match d.kind.as_str() {
        "proxy" => {
            let lists = st(|s| s.data.as_ref().map(|x| x.access_lists.clone()).unwrap_or_default());
            let npm_mode = e == "npm";
            let mut list_opts = vec![(String::new(), String::new())];
            list_opts.extend(lists.iter().filter(|a| !a.get("id").text().starts_with('y') || a.get("host").text() == old.get("id").text()).map(|a| (if npm_mode { format!("npm:{}", a.get("id").text()) } else { a.get("id").text() }, a.get("name").text())));
            let schemes = opts(&[("http", "http"), ("https", "https")]);
            let locations: Vec<J> = d
                .locs
                .iter()
                .map(|k| {
                    J::obj()
                        .with("path", J::Str(v(&format!("pxd.loc.{k}.path"))))
                        .with("scheme", J::Str(bar::picked(content, &format!("pxd.loc.{k}.scheme"), &schemes)))
                        .with("forwardHost", J::Str(v(&format!("pxd.loc.{k}.host"))))
                        .with("forwardPort", J::Str(v(&format!("pxd.loc.{k}.port"))))
                        .with("snippet", J::Str(bar::editor_value(content, &format!("pxd.loc.{k}.snippet"))))
                })
                .filter(|l| !l.get("path").as_str().is_empty() || !l.get("forwardHost").as_str().is_empty())
                .collect();
            let mut o = J::obj()
                .with("domains", domains.into())
                .with("scheme", J::Str(bar::picked(content, "pxd.scheme", &schemes)))
                .with("forwardHost", J::Str(v("pxd.forwardHost")))
                .with("forwardPort", J::Str(v("pxd.forwardPort")))
                .with("accessList", J::Str(if find(content, "pxd.accessList") == R_INVALID_ID { old.get("accessList").text() } else { bar::picked(content, "pxd.accessList", &list_opts) }))
                .with("enabled", J::Bool(enabled))
                .with("locations", J::Arr(locations));
            if caddy {
                o = o.with("hostHeader", J::Bool(c("pxd.hostHeader"))).with("insecureSkipVerify", J::Bool(c("pxd.insecureSkipVerify")));
            } else {
                o = o.with("websockets", J::Bool(c("pxd.websockets"))).with("blockExploits", J::Bool(c("pxd.blockExploits")));
            }
            extras(ssl(o))
        }
        "redirect" => {
            let schemes = opts(&[("auto", ""), ("https", ""), ("http", "")]);
            let codes = opts(&[("301", ""), ("302", ""), ("307", ""), ("308", "")]);
            extras(ssl(J::obj()
                .with("domains", domains.into())
                .with("redirectScheme", J::Str(bar::picked(content, "pxd.redirectScheme", &schemes)))
                .with("redirectTo", J::Str(v("pxd.redirectTo")))
                .with("code", J::n(bar::picked(content, "pxd.code", &codes).parse::<f64>().unwrap_or(301.0)))
                .with("preservePath", J::Bool(c("pxd.preservePath")))
                .with("blockExploits", J::Bool(c("pxd.blockExploits")))
                .with("enabled", J::Bool(enabled))))
        }
        "dead" => extras(ssl(J::obj().with("domains", domains.into()).with("enabled", J::Bool(enabled)))),
        "static" => extras(ssl(J::obj().with("domains", domains.into()).with("root", J::Str(v("pxd.root").trim().to_string())).with("index", J::Str(v("pxd.index").trim().to_string())).with("enabled", J::Bool(enabled)))),
        "stream" => J::obj()
            .with("port", J::Str(v("pxd.port")))
            .with("forwardHost", J::Str(v("pxd.forwardHost")))
            .with("forwardPort", J::Str(v("pxd.forwardPort")))
            .with("tcp", J::Bool(c("pxd.tcp")))
            .with("udp", J::Bool(c("pxd.udp")))
            .with("enabled", J::Bool(c("pxd.enabled"))),
        _ => {
            let dirs = opts(&[("allow", ""), ("deny", "")]);
            let users: Vec<J> = d.users.iter().map(|k| J::obj().with("username", J::Str(v(&format!("pxd.user.{k}.name")).trim().to_string())).with("password", J::Str(v(&format!("pxd.user.{k}.pw"))))).filter(|u| !u.get("username").as_str().is_empty()).collect();
            let clients: Vec<J> = d.clients.iter().map(|k| J::obj().with("directive", J::Str(bar::picked(content, &format!("pxd.client.{k}.dir"), &dirs))).with("address", J::Str(v(&format!("pxd.client.{k}.addr")).trim().to_string()))).filter(|x| !x.get("address").as_str().is_empty()).collect();
            let name = if find(content, "pxd.name") == R_INVALID_ID { old.get("name").text() } else { v("pxd.name") };
            J::obj().with("name", J::Str(name)).with("satisfyAny", J::Bool(c("pxd.satisfyAny"))).with("passAuth", J::Bool(c("pxd.passAuth"))).with("users", J::Arr(users)).with("clients", J::Arr(clients))
        }
    }
}

/// Saves a dialog's item; a message of the tunnel option ("Replace the DNS record") stays readable in a dialog.
fn save_body(content: Rid, kind: String, existing: Option<String>, body: J) {
    let Some(id) = bar::connected() else { return };
    ui::set_text(find(content, "pxd.error"), "");
    rowfx::spin(content, "pxd.save", "Saving…");
    let id2 = id.clone();
    bar::task(id, move || px::save(&id2, &kind, existing.as_deref(), &body), move |res| {
        rowfx::spun("pxd.save", res.is_ok());
        match res {
            Ok(m) => {
                bar::close(content, 1);
                if m.contains("Replace the DNS record") || m.contains("(Cloudflare Tunnel:") {
                    bar::show_text("Saved", "The host was saved; the Cloudflare Tunnel part needs a look:", &m, &[]);
                } else {
                    crate::views::toast(if m.is_empty() { "Saved." } else { &m });
                }
                refresh(false);
            }
            Err(e) => save_failed(content, &e.to_string()),
        }
    });
}

fn save_item(content: Rid, d: &Dlg) {
    let body = form_values(content, d);
    save_body(content, d.kind.clone(), d.item.as_ref().map(|i| i.get("id").text()), body);
}

/// A block of a config Neximus did not write, as text: a code editor, "Check" (the engine's own test of the file with
/// this block in it, nothing reloaded), and the tunnel option.
fn open_raw_dialog(kind: &str, item: J) {
    register_languages();
    let caddy = engine() == "caddy";
    let (file, line) = (item.get("file").text(), item.get("line").text());
    let intro = format!(
        "This block is in {file} (line {line}), a config Neximus did not write. Saving replaces exactly this block: a backup is taken, {} runs, the engine reloads only when it passes, and the file comes back when it fails.",
        test_name()
    );
    let check_tip = format!("Tests the file with this text in it ({}); nothing is saved or reloaded", test_name());
    let text = format!(
        r#"<VBox Slot.Title="Text" Spacing="8"><Label Class="dim" Wrap="true" Text="{}"/>{}<WrapBox Spacing="8"><Button Name="pxd.check" Text="&#xf00c;  Check" OnClicked="nx.btn:check" Tooltip="{}"/><Label Name="pxd.checkstate" Text="" Slot.VAlign="Center"/></WrapBox><TextEditor Name="pxd.checkout" ReadOnly="true" Height="110" Wrap="true" LineNumbers="false" Language="None" Visibility="Collapsed"/></VBox>"#,
        esc(&intro),
        code_editor("pxd.raw", if caddy { "Caddyfile" } else { "Nginx" }, if crate::views::responsive::narrow() { 220 } else { 260 }, true, ""),
        esc(&check_tip)
    );
    let tunnel = if tunnel_option_here(kind) { format!(r#"<VBox Slot.Title="Cloudflare Tunnel" Spacing="8">{}</VBox>"#, tunnel_fields(&item, true)) } else { String::new() };
    let body = format!(r#"<TabView Name="pxd.tabs">{text}{tunnel}</TabView>"#);
    let extra = if item.get("editable").as_str() == "form" { r#"<Button Text="Use the form" Style="Flat" OnClicked="nx.btn:asform"/>"#.to_string() } else { String::new() };
    let title = format!("Edit {} ({}:{})", kind_label(kind), file, line);
    let content = bar::dialog_content(&dialog_shell(&title, &body, "Save", &extra));
    wire_tab_picker(content, &body);
    ui::set_editor_text(find(content, "pxd.raw"), &item.get("raw").text());
    tunnel_wire(content);
    let as_form: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
    let af = as_form.clone();
    let it = item.clone();
    let k = kind.to_string();
    bar::run_dialog(content, move |value, content| match value {
        "cancel" => bar::close(content, 0),
        "refresh" => {
            bar::close(content, 0);
            refresh(true);
        }
        "asform" => {
            *af.borrow_mut() = true;
            bar::close(content, 0);
        }
        "tunprev" => tunnel_preview(content),
        "tunon" => tunnel_on(content),
        "check" => {
            let Some(id) = bar::connected() else { return };
            let raw = bar::editor_value(content, "pxd.raw");
            let (file, index) = (it.get("file").text(), it.get("blockIndex").as_f64().unwrap_or(0.0) as usize);
            let state = find(content, "pxd.checkstate");
            let out = find(content, "pxd.checkout");
            ui::set_text(state, "Checking…");
            ui::set_attr(state, "Color", tone(""));
            rowfx::spin(content, "pxd.check", "Checking…");
            let id2 = id.clone();
            bar::task(id, move || px::raw_check(&id2, &raw, Some((file.as_str(), index))), move |res| {
                rowfx::spun("pxd.check", matches!(res, Ok((true, _))));
                if !alive(state) {
                    return;
                }
                let (ok, output) = match res {
                    Ok(r) => r,
                    Err(e) => (false, e.to_string()),
                };
                ui::set_text(state, if ok { "✓ The test passes" } else { "✕ The test fails" });
                ui::set_attr(state, "Color", tone(if ok { "good" } else { "bad" }));
                ui::set_editor_text(out, if output.trim().is_empty() { "(no output)" } else { output.trim() });
                ui::visible(out, true);
            });
        }
        "save" => {
            let raw = bar::editor_value(content, "pxd.raw");
            let mut body = it.clone().with("raw", J::Str(raw)).with("original", it.get("raw").clone()).with("rawEdit", J::Bool(true)).with("editable", J::s("raw")).with("kind", J::Str(k.clone()));
            if tunnel_option_here(&k) {
                let t = tunnel_values(content, &it, true);
                if t.is_null() {
                    body.remove("tunnel");
                } else {
                    body.set("tunnel", t);
                }
            }
            save_body(content, k.clone(), Some(it.get("id").text()), body);
        }
        _ => {}
    });
    if *as_form.borrow() {
        let k = kind.to_string();
        rt::later(0.05, move || {
            let it = item.clone().with("editable", J::s("form"));
            // the form for a block that maps onto it (the text stays the reference of the save)
            open_form_of(&k, it);
        });
    }
}

/// The form of an external block that maps onto it (from its text dialog).
fn open_form_of(kind: &str, item: J) {
    open_dialog(kind, Some(item));
}

/// A public hostname of the server's Cloudflare Tunnel: the Domain (a zone of the account) and Subdomain, and the
/// app it goes to (as cloudflared sees it).
fn open_tunnel_dialog(item: Option<J>) {
    let it = item.clone().unwrap_or_else(J::obj);
    let schemes = opts(&[("http", "http"), ("https", "https")]);
    let host = if it.get("forwardHost").text().is_empty() { "localhost".to_string() } else { it.get("forwardHost").text() };
    let body = format!(
        r#"<TabView Name="pxd.tabs"><VBox Slot.Title="Hostname" Spacing="8">{}<Label Text="Goes to" TextSize="14"/>{}{}<WrapBox Spacing="12">{}{}</WrapBox><Label Class="dim" Wrap="true" Text="The app as cloudflared reaches it: localhost is the server itself (cloudflared in a container reaches the server at its gateway address)."/></VBox><VBox Slot.Title="Options" Spacing="8">{}<Label Class="dim" Wrap="true" Text="The origin settings of this hostname's ingress rule; the others of an existing rule stay as they are."/></VBox></TabView>"#,
        tunnel_fields(&it, false),
        row(&[field("Scheme", &select("pxd.scheme", &schemes, if it.get("scheme").as_str() == "https" { "https" } else { "http" }, ""), ""), field("Host", &input("pxd.forwardHost", &host, "localhost"), ""), field("Port", &input("pxd.forwardPort", &it.get("forwardPort").text(), "3000"), "")]),
        field("Path", &input("pxd.path", &it.get("path").text(), "optional, e.g. ^/api"), "a regular expression; empty: every path"),
        check("pxd.noTLSVerify", "Do not verify the app's HTTPS certificate", it.get("noTLSVerify").is_true(), "noTLSVerify: for a self-signed app on https"),
        check("pxd.enabled", "On", flag_or(&it, "enabled", true), ""),
        row(&[field("Host header", &input("pxd.httpHostHeader", &it.get("httpHostHeader").text(), "app.internal"), "httpHostHeader: sent to the app instead of the hostname"), field("TLS server name", &input("pxd.originServerName", &it.get("originServerName").text(), ""), "originServerName (SNI)")])
    );
    let title = if item.is_some() { "Edit hostname" } else { "New hostname" };
    let content = bar::dialog_content(&dialog_shell(title, &body, "Save", ""));
    wire_tab_picker(content, &body);
    tunnel_wire(content);
    let existing = item.as_ref().map(|i| i.get("id").text());
    bar::run_dialog(content, move |value, content| match value {
        "cancel" => bar::close(content, 0),
        "refresh" => {
            bar::close(content, 0);
            refresh(true);
        }
        "tunprev" => tunnel_preview(content),
        "save" => {
            let t = tunnel_values(content, &J::obj(), false);
            let v = |n: &str| bar::value(content, n).trim().to_string();
            let mut body = J::obj()
                .with("kind", J::s("proxy"))
                .with("scheme", J::Str(bar::picked(content, "pxd.scheme", &opts(&[("http", "http"), ("https", "https")]))))
                .with("forwardHost", J::Str(v("pxd.forwardHost")))
                .with("forwardPort", J::Str(v("pxd.forwardPort")))
                .with("path", J::Str(v("pxd.path")))
                .with("noTLSVerify", J::Bool(bar::is_checked(content, "pxd.noTLSVerify")))
                .with("httpHostHeader", J::Str(v("pxd.httpHostHeader")))
                .with("originServerName", J::Str(v("pxd.originServerName")))
                .with("enabled", J::Bool(bar::is_checked(content, "pxd.enabled")));
            for k in ["zoneId", "zone", "subdomain", "hostname", "overwriteDns"] {
                if t.has(k) {
                    body.set(k, t.get(k).clone());
                }
            }
            save_body(content, "proxy".into(), existing.clone(), body);
        }
        _ => {}
    });
}

fn open_cert_dialog(seed: J) {
    if engine() == "caddy" {
        return open_caddy_cert_dialog();
    }
    let o = st(|s| s.overview.clone());
    let has_token = o.as_ref().is_some_and(|o| o.settings.has_cloudflare_token);
    let email = o.as_ref().map(|o| o.settings.email.clone()).unwrap_or_default();
    let ty = seed.get("type").text();
    let ty = if ty == "dns" || ty == "custom" { ty } else { "http".into() };
    let radio = |v: &str, label: &str| format!(r#"<Checkbox Name="pxd.type.{v}" Style="Radio" Text="{}" Checked="{}" OnChanged="nx.btn:type"/>"#, esc(label), ty == v);
    let body = format!(
        r#"<VBox Spacing="8"><WrapBox Spacing="12">{}{}{}</WrapBox>
<VBox Name="pxd.for.le" Spacing="8">{}{}</VBox>
<Label Name="pxd.for.http" Class="dim" Wrap="true" Text="The domains must already point to this server, and port 80 must be reachable from the internet."/>
<Label Name="pxd.for.dns" Wrap="true" Text="{}" Color="{}"/>
<VBox Name="pxd.for.custom" Spacing="8">{}{}{}</VBox></VBox>"#,
        radio("http", "Let's Encrypt (HTTP)"),
        radio("dns", "Let's Encrypt (Cloudflare DNS)"),
        radio("custom", "Upload my own"),
        field("Domain names", &bar::area("pxd.domains", &seed.get("domains").strs().join(", "), 56, "example.com, www.example.com"), ""),
        field("E-mail", &input("pxd.email", &email, ""), "Let's Encrypt sends expiry notices here"),
        if has_token { "Uses the saved Cloudflare token. Wildcards (*.example.com) work." } else { "Save a Cloudflare API token in the Setup tab first." },
        tone(if has_token { "" } else { "bad" }),
        field("Name", &input("pxd.name", "", "my-cert"), ""),
        field("Certificate (PEM, with the chain)", &bar::area("pxd.cert", "", 110, "-----BEGIN CERTIFICATE-----"), ""),
        field("Private key (PEM)", &bar::area("pxd.key", "", 110, "-----BEGIN PRIVATE KEY-----"), "sent over SSH, stored 0600 on the server")
    );
    let content = bar::dialog_content(&dialog_shell("New certificate", &body, "Create", ""));
    let sync = move |content: Rid| {
        let t = ["http", "dns", "custom"].into_iter().find(|t| bar::is_checked(content, &format!("pxd.type.{t}"))).unwrap_or("http");
        ui::visible(find(content, "pxd.for.le"), t != "custom");
        ui::visible(find(content, "pxd.for.http"), t == "http");
        ui::visible(find(content, "pxd.for.dns"), t == "dns");
        ui::visible(find(content, "pxd.for.custom"), t == "custom");
        t
    };
    sync(content);
    bar::run_dialog(content, move |value, content| match value {
        "cancel" => bar::close(content, 0),
        "type" => {
            sync(content);
        }
        "save" => {
            let Some(id) = bar::connected() else { return };
            let t = sync(content).to_string();
            let domains: Vec<String> = regex::Regex::new(r"[\s,]+").unwrap().split(&bar::editor_value(content, "pxd.domains")).filter(|x| !x.is_empty()).map(String::from).collect();
            let input = px::CertInput { kind: t, domains: domains.into(), email: bar::value(content, "pxd.email"), name: bar::value(content, "pxd.name"), cert: bar::editor_value(content, "pxd.cert"), key: bar::editor_value(content, "pxd.key") };
            let error = find(content, "pxd.error");
            let save = find(content, "pxd.save");
            ui::set_text(error, "");
            bar::enable(save, false);
            let id2 = id.clone();
            bar::task(
                id,
                move || px::create_certificate(&id2, input.clone()),
                move |res| {
                    bar::enable(save, true);
                    match res {
                        Ok(Ok(job)) => {
                            bar::close(content, 1);
                            follow(job, None);
                        }
                        Ok(Err(msg)) => {
                            bar::close(content, 1);
                            crate::views::toast(&msg);
                            refresh(false);
                        }
                        Err(e) => ui::set_text(error, &e.to_string()),
                    }
                },
            );
        }
        _ => {}
    });
}

/// Caddy gets its own certificates: here only an upload (cert and key next to the Caddyfile, for a host's
/// "uploaded certificate").
fn open_caddy_cert_dialog() {
    let body = format!(
        r#"<VBox Spacing="8"><Label Class="dim" Wrap="true" Text="Caddy gets and renews certificates by itself. Upload your own only for a host that needs it (its HTTPS: an uploaded certificate)."/>{}{}{}</VBox>"#,
        field("Name", &input("pxd.name", "", "my-cert"), "letters, digits, dots and dashes"),
        field("Certificate (PEM, with the chain)", &bar::area("pxd.cert", "", 110, "-----BEGIN CERTIFICATE-----"), ""),
        field("Private key (PEM)", &bar::area("pxd.key", "", 110, "-----BEGIN PRIVATE KEY-----"), "sent over SSH, readable by the caddy service only")
    );
    let content = bar::dialog_content(&dialog_shell("Upload a certificate", &body, "Upload", ""));
    bar::run_dialog(content, move |value, content| match value {
        "cancel" => bar::close(content, 0),
        "save" => {
            let Some(id) = bar::connected() else { return };
            let (name, cert, key) = (bar::value(content, "pxd.name").trim().to_string(), bar::editor_value(content, "pxd.cert"), bar::editor_value(content, "pxd.key"));
            ui::set_text(find(content, "pxd.error"), "");
            rowfx::spin(content, "pxd.save", "Uploading…");
            let id2 = id.clone();
            let input = px::CertInput { kind: "custom".into(), domains: J::Arr(vec![]), email: String::new(), name, cert, key };
            bar::task(id, move || px::create_certificate(&id2, input.clone()).map(|r| r.err().unwrap_or_default()), move |res| {
                rowfx::spun("pxd.save", res.is_ok());
                match res {
                    Ok(m) => {
                        bar::close(content, 1);
                        crate::views::toast(if m.is_empty() { "Uploaded." } else { &m });
                        refresh(false);
                    }
                    Err(e) => ui::set_text(find(content, "pxd.error"), &e.to_string()),
                }
            });
        }
        _ => {}
    });
}

/// Logs in to Nginx Proxy Manager. A fresh one has a default login (or none): the new e-mail and password replace
/// it. `note`: why it opened (NPM asked for a new login).
fn open_npm_login(note: &str) {
    let email = st(|s| s.overview.as_ref().map(|o| o.settings.npm_email.clone()).unwrap_or_default());
    let body = format!(
        r#"<VBox Spacing="8"><Label Class="dim" Wrap="true" Text="A fresh Nginx Proxy Manager has a well-known default login (admin@example.com / changeme) or none at all: Neximus then sets the new e-mail and password below right away. The password is stored encrypted on this PC."/>{}{}</VBox>"#,
        row(&[field("E-mail", &input("pxd.email", &email, "leave empty on first run"), ""), field("Password", &bar::password("pxd.password", "leave empty on first run"), "")]),
        row(&[field("New e-mail", &input("pxd.newEmail", "", ""), "first run only"), field("New password", &bar::password("pxd.newPassword", ""), "first run only, 8+ characters")])
    );
    let content = bar::dialog_content(&dialog_shell("Log in to Nginx Proxy Manager", &body, "Log in", ""));
    if !note.is_empty() {
        ui::set_text(find(content, "pxd.error"), note);
    }
    bar::run_dialog(content, move |value, content| match value {
        "cancel" => bar::close(content, 0),
        "save" => {
            let Some(id) = bar::connected() else { return };
            let v = |n: &str| bar::value(content, n);
            let (e, p, ne, np) = (v("pxd.email"), v("pxd.password"), v("pxd.newEmail"), v("pxd.newPassword"));
            let error = find(content, "pxd.error");
            let save = find(content, "pxd.save");
            ui::set_text(error, "");
            bar::enable(save, false);
            let id2 = id.clone();
            bar::task(id, move || px::npm_login(&id2, &e, &p, &ne, &np), move |res| {
                bar::enable(save, true);
                match res {
                    Ok(Ok(email)) => {
                        bar::close(content, 1);
                        crate::views::toast(&format!("Logged in as {email}"));
                        refresh(true);
                    }
                    Ok(Err(msg)) => ui::set_text(error, &msg),
                    Err(e) => ui::set_text(error, &e.to_string()),
                }
            });
        }
        _ => {}
    });
}

// ---------- the headless self-check (NEXIMUS_NETOPS_DEMO) ----------

fn demo_target(engine: Engine) -> netops::target::Target {
    netops::target::Target { engine, running: true, version: "1.0".into(), ports: vec![80, 443], ..Default::default() }
}

/// Fills the menu with sample items and builds every tab and dialog once, for each engine.
pub fn demo() {
    let j = |t: &str| J::parse(t).unwrap_or_else(J::obj);
    let access = ng::normalize_access(&j(r#"{"name":"Team","users":[{"username":"ann","password":"x"}],"clients":[{"address":"10.0.0.0/8","directive":"allow"}]}"#), Some("acc0001".into())).unwrap_or_else(|_| J::obj());
    let mut hosts = Vec::new();
    for (kind, input) in [
        ("proxy", r#"{"domains":"example.com www.example.com","forwardHost":"127.0.0.1","forwardPort":"3000","accessList":"acc0001","certificate":"le:neximus-example.com","forceSsl":true,"locations":[{"path":"/api/","forwardHost":"127.0.0.1","forwardPort":8080,"snippet":"proxy_read_timeout 60s;"}],"tunnel":{"on":true,"zoneId":"z1","zone":"example.com","subdomain":"app","hostname":"app.example.com"}}"#),
        ("redirect", r#"{"domains":"old.example.org","redirectTo":"new.example.org","code":302}"#),
        ("dead", r#"{"domains":"nothing.example.net","enabled":false,"lua":{"content":"ngx.say(\"hi\")"}}"#),
        ("static", r#"{"domains":"files.example.com","root":"/var/www/files","index":"index.html"}"#),
    ] {
        if let Ok(h) = ng::normalize_host(kind, &j(input), None) {
            hosts.push(h);
        }
    }
    hosts.push(j(r#"{"id":"x0123456789ab","origin":"external","kind":"proxy","editable":"form","file":"/etc/nginx/sites-enabled/shop","line":2,"blockIndex":0,"raw":"server {\n    listen 80;\n    server_name shop.example.test;\n    location / { proxy_pass http://127.0.0.1:3000; }\n}","domains":["shop.example.test"],"enabled":true,"scheme":"http","forwardHost":"127.0.0.1","forwardPort":3000,"certificate":""}"#));
    hosts.push(j(r#"{"id":"x0123456789ac","origin":"external","kind":"dead","editable":"raw","file":"/etc/nginx/sites-enabled/shop","line":14,"blockIndex":1,"raw":"server {\n    listen 80;\n    server_name api.example.test;\n    location /v1 { proxy_pass http://127.0.0.1:4000; }\n}","domains":["api.example.test"],"enabled":false}"#));
    hosts.push(j(r#"{"id":"x0123456789ad","origin":"external","kind":"proxy","editable":"raw","file":"/etc/nginx/conf.d/box.conf","line":1,"blockIndex":0,"raw":"server { }","domains":["box.example.test"],"enabled":true,"readonly":true,"why":"This file is not mounted from the server: change it inside the container."}"#));
    let stream = ng::normalize_stream(&j(r#"{"port":5432,"forwardHost":"10.0.0.5","forwardPort":5432,"udp":true}"#), None).unwrap_or_else(|_| J::obj());
    let certs = vec![
        ng::Cert { id: "le:neximus-example.com".into(), provider: "letsencrypt".into(), name: "neximus-example.com".into(), domains: vec!["example.com".into(), "www.example.com".into()], expires: Some(netops::now_ms() + 40 * 86_400_000), managed: true, dns: false },
        ng::Cert { id: "custom:mine".into(), provider: "custom".into(), name: "mine".into(), domains: vec!["a.example.com".into()], expires: Some(netops::now_ms() + 5 * 86_400_000), managed: true, dns: false },
        ng::Cert { id: "caddy:acme-v02.api.letsencrypt.org-directory/example.com".into(), provider: "letsencrypt".into(), name: "example.com".into(), domains: vec!["example.com".into()], expires: Some(netops::now_ms() + 60 * 86_400_000), managed: false, dns: false },
    ];
    let server = ng::parse_overview("pkg=apt-get\nnginx=nginx version: nginx/1.24.0\nstream=dynamic\nrunning=1\nconf=/etc/nginx/nginx.conf\nincpat=/etc/nginx/conf.d/*.conf\nincfile=/etc/nginx/conf.d/neximus.conf\nipv6=1\ncertbot=certbot 2.9.0\ndocker=1\nnpm=running\nnpmports=5432/tcp\nport=LISTEN 0 511 0.0.0.0:80\n");
    let caddy_ov = j(r#"{"engine":"caddy","installed":true,"version":"v2.7.6","running":true,"conf":"/etc/caddy/Caddyfile","confHost":"/etc/caddy/Caddyfile","importLine":true,"ourDir":"/etc/caddy/neximus","cloudflare":false,"storage":["/var/lib/caddy/.local/share/caddy"],"errors":[]}"#);
    let overview = |e: Engine| ProxyOverview {
        settings: px::Public { mode: px::mode_of(&format!("{}@host", e.key())), email: "me@example.com".into(), has_cloudflare_token: true, npm_email: "admin@example.org".into(), npm_logged_in: true, npm_ports: vec!["5432/tcp".into()], ..Default::default() },
        server: server.clone(),
        npm: Some(px::NpmState { reachable: true, version: "2.12.1".into(), error: String::new() }),
        npm_deploy: netops::npm::deploy_commands(&["5432/tcp".into()]),
        target: Some(demo_target(e)),
        engine: if e == Engine::Caddy { Some(caddy_ov.clone()) } else { None },
    };
    let detect = j(r#"{"targets":[{"id":"nginx@host","engine":"nginx","label":"Nginx","place":{"kind":"host"},"version":"1.24.0","running":true,"ports":[80],"state":"running","conflicts":["caddy@docker:web"],"usable":true,"why":"","conf":"/etc/nginx/nginx.conf"},{"id":"caddy@docker:web","engine":"caddy","label":"Caddy","place":{"kind":"container","runtime":"docker","name":"web","image":"caddy:2"},"version":"v2.7.6","running":true,"ports":[443],"state":"running","conflicts":["nginx@host"],"usable":true,"why":""},{"id":"npm@docker:old","engine":"npm","label":"Nginx Proxy Manager","place":{"kind":"container","runtime":"docker","name":"old","image":"jc21/nginx-proxy-manager"},"state":"stopped","conflicts":[],"usable":false,"why":"The container is stopped. Start it first."}],"ports":{"80":"nginx@host","443":"caddy@docker:web"},"chosen":"nginx@host","installable":["openresty","tunnel"]}"#);
    let tunnel = j(r#"{"cloudflared":{"installed":true,"version":"2026.11.0","running":true,"place":"host"},"tunnel":{"id":"6ff42ae2-765d-4adf-8112-31c55c1551ef","name":"web-1","managed":"local","status":"healthy","connections":4},"token":true,"account":"acc1","zones":[{"id":"z1","name":"example.com"},{"id":"z2","name":"example.org"}],"hostnames":[],"warnings":[]}"#);
    let tunnel_hosts = vec![
        j(r#"{"id":"t1","kind":"proxy","engine":"tunnel","domains":["app.example.com"],"scheme":"http","forwardHost":"localhost","forwardPort":3000,"enabled":true,"owner":"neximus","tunnel":{"zoneId":"z1","zone":"example.com","subdomain":"app","hostname":"app.example.com"}}"#),
        j(r#"{"id":"t2","kind":"proxy","engine":"tunnel","domains":["pc.example.org"],"scheme":"ssh","forwardHost":"localhost","forwardPort":22,"enabled":true,"owner":"remote-access","readonly":true}"#),
    ];
    st(|s| {
        s.key = Some("demo".into());
        s.overview = Some(overview(Engine::Nginx));
        s.detect = Some(detect.clone());
        s.tunnel = Some(tunnel.clone());
        s.data = Some(Items { mode: "native".into(), hosts: hosts.clone(), streams: vec![stream.clone()], access_lists: vec![access.clone()], certificates: certs.clone(), others: vec![], warnings: vec!["nginx -T failed: demo".into()], ..Default::default() });
        s.log_text = "2025/03/01 12:00:00 [notice] demo".into();
        s.jobs = vec![Job { id: "demo".into(), title: "Install certbot".into(), state: "running".into(), started_at: netops::now_ms(), ..Default::default() }];
    });
    for e in [Engine::Nginx, Engine::OpenResty, Engine::Caddy, Engine::Npm, Engine::Tunnel] {
        st(|s| {
            s.overview = Some(overview(e));
            if let Some(d) = s.data.as_mut() {
                d.hosts = if e == Engine::Tunnel { tunnel_hosts.clone() } else { hosts.clone() };
            }
        });
        for (tab, _, _) in tabs() {
            st(|s| s.tab = tab.to_string());
            render();
        }
        for k in ["proxy", "redirect", "dead", "static", "stream", "access"] {
            open_dialog(k, None);
        }
        let list = st(|s| s.data.as_ref().map(|d| d.hosts.clone()).unwrap_or_default());
        for h in list.iter().filter(|h| !h.get("readonly").is_true()) {
            open_dialog(h.get("kind").as_str(), Some(h.clone()));
        }
        open_cert_dialog(J::obj().with("domains", J::Arr(vec![J::s("*.example.com")])).with("type", J::s("dns")));
    }
    // the per-host tunnel option without a token (a typed hostname) and with no tunnel yet
    st(|s| {
        s.overview = Some(overview(Engine::Nginx));
        s.tunnel = Some(j(r#"{"cloudflared":{"installed":false},"tunnel":null,"token":false,"zones":[]}"#));
        s.tab = "setup".into();
    });
    render();
    open_dialog("proxy", Some(hosts[0].clone()));
    open_raw_dialog("dead", hosts[5].clone());
    open_npm_login("");
    st(|s| {
        s.jobs.clear();
        s.tunnel = Some(tunnel.clone());
        s.tab = "proxy".into();
    });
    render();
    eprintln!("netops demo: proxy drawn");
}
