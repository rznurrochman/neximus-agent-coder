//! The Sites menu (Nginx Manager), ported from legacy/public/js/sites.js and server/sites.js: static and PHP
//! websites on the host picked in the bar (shared with the Firewall and Proxy menus), on the Proxy menu's native nginx
//! engine. Deploys make releases with an atomic switch and one-click rollback.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::firewall::netops;
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use super::rowfx;
use crate::views::sort::{self, Mode};
use netops::bar::{self, check, field, input, opts, row, select, tone};
use netops::json::J;
use netops::proxy::Job;
use netops::sites::{self as sx, List, Runtime, SitesOverview};
use raven::*;
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;

fn preset_tone(p: &str) -> &'static str {
    match p {
        "static" => "cyan",
        "spa" => "violet",
        "php" => "info",
        "laravel" => "bad",
        "wordpress" => "info",
        _ => "",
    }
}

#[derive(Default)]
struct St {
    built: bool,
    key: Option<String>,
    tab: String,
    overview: Option<SitesOverview>,
    data: Option<List>,
    query: String,
    loading: bool,
    error: String,
    jobs: Vec<Job>,
    log_site: String,
    log_which: String,
    log_lines: u32,
    log_text: String,
    log_live: bool,
    gen: u64,
}

thread_local! {
    static S: RefCell<St> = RefCell::new(St { tab: "sites".into(), log_which: "error".into(), log_lines: 200, ..Default::default() });
    static JOB_VIEW: RefCell<Option<(String, Rid)>> = const { RefCell::new(None) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(app::window(), name)
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    if !st(|s| s.built) {
        let view = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("sites.xml").to_string_lossy()).as_ptr()) };
        unsafe { Rwidget_add_child(host, view) };
        ui::add_xml(find(view, "st.barhost"), &bar::bar_xml("st"));
        st(|s| s.built = true);
        bar::register("st", || refresh(false), render);
        wire();
        // the live log refreshes every 3 seconds while it is open
        rt::every(3.0, || {
            let live = st(|s| s.tab == "log" && s.log_live);
            if live && app::with(|a| a.view == "sites") && bar::connected().is_some() {
                load_log();
            }
            true
        });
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

/// The "+ New site" button of the top bar.
pub fn action() {
    if ready() {
        open_site_dialog(None);
    }
}

fn ready() -> bool {
    st(|s| s.overview.as_ref().is_some_and(|o| o.server.ready))
}

fn wire() {
    rt::on_arg("st.tab", |tab, _| {
        if !ready() && tab != "setup" {
            return;
        }
        st(|s| {
            s.tab = tab.to_string();
            s.query.clear();
        });
        ui::set_input_text(w("st.search"), "");
        render();
        if tab == "log" {
            load_log();
        }
    });
    rt::on("st.refresh", || refresh(true));
    rt::on("st.new", action);
    rt::on_arg("st.ctx", |id, _| rowfx::menu_at_pointer(&row_menu(id)));
    // the cards change their layout at the phone width
    let phone = std::cell::Cell::new(crate::views::responsive::narrow());
    crate::views::responsive::on_width(move |_| {
        let now = crate::views::responsive::narrow();
        if phone.replace(now) != now && app::with(|a| a.view == "sites") {
            render_body();
        }
    });
    rt::on_arg("st.row", |arg, _| {
        let (a, id) = arg.split_once(':').unwrap_or((arg, ""));
        row_action(a, id);
    });
    rt::on_arg("st.toggle", |id, sender| {
        let on = bar::checked(sender);
        let Some((site, _)) = find_site(id) else { return };
        if site.get("enabled").is_true() == on {
            return;
        }
        let sid = id.to_string();
        act(move |h| sx::set_enabled(h, &sid, on), if on { "Switched on." } else { "Switched off." });
    });
    rt::on_arg("st.setup", |a, _| setup_action(a));
    rt::on_arg("st.install", |arg, _| {
        let (what, version) = arg.split_once(':').unwrap_or((arg, ""));
        install(what, version);
    });
    rt::on_arg("st.showjob", |id, _| show_job(id));
    rt::on_arg("st.logsite", |_, sender| {
        let i = bar::combo_index(sender);
        let sites = st(|s| s.data.as_ref().map(|d| d.sites.clone()).unwrap_or_default());
        if let Some((site, _)) = sites.get(i) {
            let id = site.get("id").text();
            if st(|s| s.log_site != id) {
                st(|s| s.log_site = id);
                load_log();
            }
        }
    });
    rt::on_arg("st.logwhich", |_, sender| {
        let v = ["error", "access", "php", "deploy"][bar::combo_index(sender).min(3)];
        if st(|s| s.log_which != v) {
            st(|s| s.log_which = v.into());
            load_log();
        }
    });
    rt::on_arg("st.loglines", |_, sender| {
        let n = [100, 200, 500, 2000][bar::combo_index(sender).min(3)];
        if st(|s| s.log_lines != n) {
            st(|s| s.log_lines = n);
            load_log();
        }
    });
    rt::on("st.logrefresh", load_log);
    rt::on_arg("st.loglive", |_, sender| {
        let on = bar::checked(sender);
        st(|s| s.log_live = on);
    });
    sort::add_to_with(w("st.sortbox"), SORT_KEY, &SORT_MODES, &[(Mode::LastUsed, "Last deployed"), (Mode::Status, "On first"), (Mode::Kind, "Kind")], render_body);
    ui::on_text_changed(w("st.search"), |q| {
        st(|s| s.query = q);
        render_body();
    });
}

// ---------- reading ----------

fn refresh(fresh: bool) {
    let Some(id) = bar::connected() else {
        st(|s| {
            s.overview = None;
            s.data = None;
            s.key = None;
            s.error.clear();
        });
        return render();
    };
    if st(|s| s.key.as_deref() != Some(&id)) {
        st(|s| {
            s.overview = None;
            s.data = None;
            s.log_text.clear();
            s.error.clear();
        });
    }
    st(|s| {
        s.loading = true;
        s.gen += 1;
    });
    rowfx::spin(app::window(), "st.refreshbtn", "");
    let gen = st(|s| s.gen);
    render();
    let id2 = id.clone();
    bar::task(
        id.clone(),
        move || {
            let o = sx::overview(&id2, fresh)?;
            let data = if o.server.ready { Some(sx::list(&id2)?) } else { None };
            Ok((o, data))
        },
        move |res| {
            if st(|s| s.gen != gen) {
                return;
            }
            rowfx::spun("st.refreshbtn", res.is_ok());
            st(|s| {
                s.loading = false;
                s.key = Some(id.clone());
            });
            match res {
                Ok((o, data)) => st(|s| {
                    s.overview = Some(o);
                    s.data = data;
                    s.error.clear();
                }),
                Err(e) => st(|s| s.error = e.to_string()),
            }
            if !ready() && st(|s| s.tab != "setup") {
                st(|s| s.tab = "setup".into());
            }
            render();
            if st(|s| s.tab == "log") {
                load_log();
            }
            if let Some(sid) = REOPEN.with(|r| r.borrow_mut().take()) {
                if let Some((site, _)) = find_site(&sid) {
                    rt::later(0.05, move || open_database_dialog(site));
                }
            }
        },
    );
}

fn find_site(id: &str) -> Option<(J, Option<Runtime>)> {
    st(|s| s.data.as_ref().and_then(|d| d.sites.iter().find(|(x, _)| x.get("id").as_str() == id).cloned()))
}

fn load_log() {
    let Some(id) = bar::connected() else { return };
    let sites = st(|s| s.data.as_ref().map(|d| d.sites.clone()).unwrap_or_default());
    if sites.is_empty() {
        return;
    }
    let cur = st(|s| s.log_site.clone());
    let site = sites.iter().find(|(x, _)| x.get("id").as_str() == cur).or(sites.first()).map(|(x, _)| x.clone()).unwrap();
    st(|s| s.log_site = site.get("id").text());
    let (which, lines) = st(|s| (s.log_which.clone(), s.log_lines));
    let id2 = id.clone();
    // (not in live mode: it reads every few seconds, the button would never rest)
    let spins = !st(|s| s.log_live);
    if spins {
        rowfx::spin(app::window(), "st.logrefreshbtn", "");
    }
    bar::task(id, move || sx::log(&id2, &site, &which, lines), move |res| {
        if spins {
            rowfx::spun("st.logrefreshbtn", res.is_ok());
        }
        let text = match res {
            Ok(t) if t.is_empty() => "(empty)".to_string(),
            Ok(t) => t,
            Err(e) => e.to_string(),
        };
        st(|s| s.log_text = text.clone());
        if st(|s| s.tab == "log") {
            let ed = w("st.logtext");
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
        });
    }
    if !bar::render("st", w("st.offline"), w("st.main")) {
        bar::top_action("sites", "");
        return;
    }
    let ready = ready();
    let (tab, count) = st(|s| (s.tab.clone(), s.data.as_ref().map(|d| d.sites.len()).unwrap_or(0)));
    let tabs = w("st.tabs");
    ui::clear(tabs);
    for (k, label) in [("sites", "Sites"), ("log", "Log"), ("setup", "Setup")] {
        let off = !ready && k != "setup";
        let text = if k == "sites" && ready && count > 0 { format!("{label}  {count}") } else { label.to_string() };
        ui::add_xml(tabs, &format!(r#"<Button Text="{}" Style="{}" OnClicked="st.tab:{k}"{}/>"#, esc(&text), if tab == k { "Primary" } else { "Flat" }, if off { r#" Enabled="false" Tooltip="Finish the Setup tab first""# } else { "" }));
    }
    ui::visible(w("st.new"), ready && tab == "sites");
    bar::top_action("sites", if ready && tab == "sites" { "+ New site" } else { "" });
    ui::visible(w("st.search"), tab == "sites");
    ui::visible(w("st.sortbox"), tab == "sites");
    render_note();
    render_body();
}

fn render_note() {
    let note = w("st.note");
    let mut parts: Vec<String> = Vec::new();
    let (loading, error, jobs, tab) = st(|s| (s.loading, s.error.clone(), s.jobs.clone(), s.tab.clone()));
    if loading {
        parts.push("Reading the server...".into());
    }
    if !error.is_empty() {
        parts.push(error.clone());
    }
    if ready() && tab == "sites" && error.is_empty() {
        parts.push("Sites share nginx, certificates and access lists with the Proxy menu; a domain can be served by one of them only. Every nginx change is tested with nginx -t first.".into());
    }
    ui::visible(note, !parts.is_empty());
    ui::set_text(note, &parts.join("\n"));
    ui::set_attr(note, "Color", tone(if !error.is_empty() { "bad" } else { "" }));
    let jl = w("st.jobs");
    ui::clear(jl);
    for j in jobs.iter().filter(|j| j.state == "running") {
        ui::add_xml(jl, &format!(r#"<Border Class="card" Padding="8,4"><HBox Spacing="8"><Label Text="{}" Color="{}" Slot.VAlign="Center"/><Button Text="show" Style="Flat" OnClicked="st.showjob:{}"/></HBox></Border>"#, esc(&format!("⏳ {}: running for {} s...", j.title, (netops::now_ms() - j.started_at) / 1000)), tone("warn"), esc(&j.id)));
    }
}

fn empty(text: &str) -> String {
    format!(r#"<Border Class="card" Padding="18"><Label Class="dim" Wrap="true" Text="{}"/></Border>"#, esc(text))
}

fn cert_name(id: &str) -> String {
    st(|s| s.data.as_ref().and_then(|d| d.certificates.iter().find(|c| c.id == id).map(|c| c.name.clone()))).unwrap_or_else(|| regex::Regex::new(r"^(le|custom):").unwrap().replace(id, "").into_owned())
}

fn render_body() {
    let body = w("st.body");
    if body == R_INVALID_ID {
        return;
    }
    ui::clear(body);
    let tab = st(|s| s.tab.clone());
    let xml = match tab.as_str() {
        "setup" => setup_xml(),
        "log" => log_xml(),
        _ => sites_xml(),
    };
    ui::add_xml(body, &format!(r#"<VBox Spacing="6">{xml}</VBox>"#));
    rowfx::wire_rows(body, "st.r:", row_menu);
    if tab == "log" {
        let ed = find(body, "st.logtext");
        if ed != R_INVALID_ID {
            let text = st(|s| s.log_text.clone());
            unsafe { Rtext_editor_set_text(ed, cstr(if text.is_empty() { "Loading..." } else { &text }).as_ptr()) };
        }
    }
}

/// The sort dropdown of the sites (src/views/sort.rs).
const SORT_KEY: &str = "sites.list";
const SORT_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Status, Mode::Kind];

/// The time of a release folder ("20250102-030405", UTC) in ms; the empty release ("00000000-000000") has none.
fn release_time(r: &str) -> Option<f64> {
    let digits: String = r.chars().filter(char::is_ascii_digit).collect();
    if digits.len() < 14 || digits.starts_with("00000000") {
        return None;
    }
    sort::time_of(&json!(format!("{}-{}-{}T{}:{}:{}Z", &digits[0..4], &digits[4..6], &digits[6..8], &digits[8..10], &digits[10..12], &digits[12..14])))
}

/// Sorts the sites: by name, by their last deploy (the release online), on first, or by kind (preset).
fn sort_sites(rows: &mut Vec<&(J, Option<Runtime>)>) {
    let keys = sort::Keys::new(|x: &&(J, Option<Runtime>)| x.0.get("name").text())
        .used(|x: &&(J, Option<Runtime>)| x.1.as_ref().filter(|r| r.present).and_then(|r| release_time(&r.current)))
        .status(|x: &&(J, Option<Runtime>)| if x.0.get("enabled").is_true() { "0".into() } else { "1".into() })
        .kind(|x: &&(J, Option<Runtime>)| x.0.get("preset").text());
    sort::apply(rows, sort::mode(SORT_KEY, &SORT_MODES), &keys);
}

fn sites_xml() -> String {
    let (data, query, loading) = st(|s| (s.data.clone(), s.query.clone(), s.loading));
    let Some(d) = data else { return if loading { crate::views::motion::skeleton_xml(3) } else { empty("Nothing to show yet.") } };
    let q = query.trim().to_lowercase();
    let mut rows: Vec<&(J, Option<Runtime>)> = d.sites.iter().filter(|(s, _)| q.is_empty() || format!("{} {} {} {}", s.get("name").text(), s.get("domains").strs().join(" "), s.get("preset").text(), s.get("php").get("version").text()).to_lowercase().contains(&q)).collect();
    if rows.is_empty() {
        if !q.is_empty() {
            return empty("No match.");
        }
        return r#"<Border Class="card" Padding="18"><VBox Spacing="8"><Label Text="No sites yet" TextSize="15"/><Label Class="dim" Wrap="true" Text="A site is a folder in /var/www served by nginx: static files, a single-page app, PHP, Laravel or WordPress. Deploy from a folder on this PC (an agent's project), from git, or from a ZIP."/><Button Text="+ Site" Style="Primary" OnClicked="st.new" Slot.HAlign="Left"/></VBox></Border>"#.to_string();
    }
    sort_sites(&mut rows);
    let host = bar::connected().unwrap_or_default();
    let mut xml = String::new();
    for (s, rt_) in rows {
        let id = s.get("id").text();
        let on = s.get("enabled").is_true();
        let p = sx::preset(s.get("preset").as_str());
        let deploying = sx::is_deploying(&host, &id);
        let live = match rt_ {
            Some(r) if r.present => {
                if !r.current.is_empty() && !r.current.starts_with("00000000") {
                    format!("{}  ({} release{})", sx::release_time(&r.current), r.releases.len(), if r.releases.len() == 1 { "" } else { "s" })
                } else {
                    "nothing deployed yet".into()
                }
            }
            _ => "not on the server yet".into(),
        };
        let mut flags = String::new();
        if rt_.as_ref().is_some_and(|r| r.maintenance) {
            flags.push_str(&format!(r#"<Label Text="maintenance" Color="{}" Tooltip="Visitors see the maintenance page (503)"/>"#, tone("warn")));
        }
        if deploying {
            flags.push_str(&format!(r#"<Label Text="deploying..." Color="{}"/>"#, tone("info")));
        }
        let cert = s.get("certificate").text();
        let ssl = if cert.is_empty() { "HTTP only".to_string() } else { format!("{}{}", cert_name(&cert), if s.get("forceSsl").is_true() { "  (forced)" } else { "" }) };
        let php = if s.get("php").is_null() { String::new() } else { format!("  PHP {}", s.get("php").get("version").text()) };
        let left = format!(
            r#"<VBox Spacing="2" MinWidth="140"><Label Text="{}" TextSize="15"/><Label Text="{}{}" Color="{}"/></VBox>{}<VBox Spacing="1" MinWidth="160"><Label Class="muted" Text="Live release"/><Label Class="{}" Text="{}" Wrap="true"/>{flags}</VBox><VBox Spacing="1" MinWidth="120"><Label Class="muted" Text="SSL"/><Label Class="{}" Text="{}"/></VBox>"#,
            esc(&s.get("name").text()),
            esc(p.label),
            esc(&php),
            tone(preset_tone(p.key)),
            links(&s.get("domains").strs(), if cert.is_empty() { "http" } else { "https" }),
            if live.starts_with("not") || live.starts_with("nothing") { "muted" } else { "" },
            esc(&live),
            if cert.is_empty() { "muted" } else { "good" },
            esc(&ssl)
        );
        let right = format!(
            r#"<Checkbox Style="Switch" Text="{}" Checked="{on}" OnChanged="st.toggle:{id}" Tooltip="{}"/><Button Text="Deploy" Style="Primary" OnClicked="st.row:deploy:{id}"{}/><Button Text="Releases" OnClicked="st.row:releases:{id}"/><Button Text="Edit" OnClicked="st.row:edit:{id}"/><Button Text="⋯" Tooltip="More: maintenance, files, logs, database, delete" OnClicked="st.row:more:{id}"/><Button Text="&#xf1f8;" Class="danger" Style="Flat" Tooltip="Delete" OnClicked="st.row:delete:{id}"/>"#,
            if on { "ON" } else { "OFF" },
            if on { "On: click to switch off (nginx stops serving it; files stay)" } else { "Off: click to switch on" },
            if deploying { r#" Enabled="false""# } else { "" }
        );
        let mut quick = String::new();
        if let Some(d) = s.get("domains").strs().first() {
            let url = format!("{}://{d}", if cert.is_empty() { "http" } else { "https" });
            quick.push_str(&rowfx::quick_button("\u{f08e}", &format!("Open {url}"), &format!("open:{url}")));
        }
        quick.push_str(&rowfx::quick_button("\u{f15c}", "Logs", &format!("st.row:logs:{id}")));
        quick.push_str(&rowfx::quick_button("\u{22ef}", "Every action (or right-click the site)", &format!("st.ctx:{id}")));
        let dot = tone(if on { preset_tone(p.key) } else { "" });
        if crate::views::responsive::narrow() {
            // a phone: the buttons go under what the site is (side by side they would overlap)
            xml.push_str(&format!(r#"<Border Name="st.r:{id}" Class="card" Padding="10,8"><VBox Spacing="8"><HBox Spacing="8"><Label Text="●" Color="{dot}" Slot.VAlign="Top"/><WrapBox Spacing="12" Slot.Fill="1">{left}</WrapBox></HBox><WrapBox Spacing="4">{right}</WrapBox></VBox></Border>"#));
        } else {
            xml.push_str(&format!(
                r#"<Border Name="st.r:{id}" Class="card" Padding="10,8"><HBox Spacing="8"><Label Text="●" Color="{dot}" Slot.VAlign="Center"/><WrapBox Spacing="12" Slot.Fill="1">{left}</WrapBox>{}<WrapBox Spacing="4" MaxWidth="320">{right}</WrapBox></HBox></Border>"#,
                rowfx::quick_xml_at("st.r:", &id, &quick, "Top")
            ));
        }
    }
    xml
}

/// The domains as buttons that open them in the browser (Raven's own `open:` action).
fn links(domains: &[String], scheme: &str) -> String {
    let mut x = r#"<VBox Spacing="0" MinWidth="140"><Label Class="muted" Text="Domains"/>"#.to_string();
    for d in domains {
        x.push_str(&format!(r#"<Button Text="{}" Style="Flat" Tooltip="Open {scheme}://{} in the browser" OnClicked="open:{scheme}://{}" Slot.HAlign="Left"/>"#, esc(d), esc(d), esc(d)));
    }
    x.push_str("</VBox>");
    x
}

fn setup_xml() -> String {
    let (o, loading) = st(|s| (s.overview.clone(), s.loading));
    let Some(o) = o else { return if loading { crate::views::motion::skeleton_xml(3) } else { empty("Could not read the server.") } };
    let n = &o.server;
    let php = &o.php;
    let line = bar::check_line;
    let mut x = String::new();
    x.push_str(r#"<Label Text="nginx (shared with the Proxy menu)" TextSize="15"/>"#);
    if n.npm == "running" {
        x.push_str(&format!(r#"<Label Wrap="true" Color="{}" Text="The Nginx Proxy Manager container runs on this server and holds ports 80 and 443: sites need the native nginx. Use one or the other."/>"#, tone("bad")));
    }
    x.push_str(&line(if n.installed { "ok" } else { "off" }, "nginx", &if n.installed { format!("{} · {} · runs as {}", n.version, if n.running { "running" } else { "not running" }, php.nginx_user) } else { "not installed: install it in the Proxy menu's Setup tab".into() }, if n.installed { "" } else { r#"<Button Text="Open Proxy setup" OnClicked="st.setup:go-proxy" Slot.VAlign="Center"/>"# }));
    x.push_str(&line(if n.ready { "ok" } else { "off" }, "Neximus in nginx", if n.ready { "Sites live in /etc/nginx/neximus/http/site-*.conf; their files in /var/www/<name>" } else { "not set up yet" }, if n.installed && !n.ready { r#"<Button Name="st.setup.setup" Text="Set up" Style="Primary" OnClicked="st.setup:setup" Slot.VAlign="Center"/>"# } else { "" }));
    x.push_str(&line(if php.brotli { "ok" } else { "warn" }, "Brotli module", if php.brotli { "available: sites can switch brotli on" } else { "not found: sites use gzip" }, ""));
    x.push_str(r#"<Label Text="PHP" TextSize="15"/><Label Class="dim" Wrap="true" Text="Each PHP site gets its own PHP-FPM pool running as its own system user (nx-&lt;name&gt;), so one site cannot read another's files."/>"#);
    for v in sx::PHP_VERSIONS {
        let f = php.fpm.iter().find(|f| f.version == *v);
        let cmd = o.php_installs.iter().find(|(x, _)| x == v).map(|(_, c)| c.clone()).unwrap_or_default();
        let action = if f.is_some() { String::new() } else if cmd.is_empty() { r#"<Label Class="muted" Text="install by hand" Slot.VAlign="Center"/>"#.into() } else { format!(r#"<Button Name="st.install.php{v}" Text="Install PHP {v}" OnClicked="st.install:php:{v}" Slot.VAlign="Center"/>"#) };
        x.push_str(&line(if f.is_some() { "ok" } else { "off" }, &format!("PHP {v} (FPM)"), &f.map(|f| format!("{} · pools in {} · service {}", f.bin, f.pool_dir, f.service)).unwrap_or_else(|| "not installed".into()), &action));
    }
    let any = !php.fpm.is_empty();
    x.push_str(&line(if !php.composer.is_empty() { "ok" } else if any { "off" } else { "warn" }, "composer", if php.composer.is_empty() { "not installed: Laravel and other composer projects need it" } else { &php.composer }, if php.composer.is_empty() && any { r#"<Button Name="st.install.composer" Text="Install composer" OnClicked="st.install:composer" Slot.VAlign="Center"/>"# } else { "" }));
    x.push_str(r#"<Label Text="Deploy tools &amp; database" TextSize="15"/>"#);
    x.push_str(&line(if php.git { "ok" } else { "warn" }, "git", if php.git { "installed: sites can deploy from a repository" } else { "not installed: only needed for git deploys" }, ""));
    x.push_str(&line(if php.unzip { "ok" } else { "warn" }, "unzip", if php.unzip { "installed" } else { "not installed: only needed to deploy a .zip (a .tar.gz works without it)" }, ""));
    let db_state = if php.db_installed { if php.db_root { "ok" } else { "warn" } } else { "off" };
    let db_detail = if php.db_installed { format!("{}{}", php.db_version, if php.db_root { " · Neximus can create databases" } else { " · root needs a password here, so Neximus cannot create databases" }) } else { "not installed".into() };
    x.push_str(&line(db_state, "MariaDB / MySQL", &db_detail, if !php.db_installed && !o.db_install.is_empty() { r#"<Button Name="st.install.db" Text="Install MariaDB" OnClicked="st.install:db" Slot.VAlign="Center"/>"# } else { "" }));
    x.push_str(r#"<Label Text="Certificates" TextSize="15"/><WrapBox Spacing="8"><Label Class="dim" Wrap="true" Text="Let's Encrypt and uploaded certificates are made in the Proxy menu (Certificates tab); every site can use them." Slot.VAlign="Center"/><Button Text="Open the Proxy menu" Style="Flat" OnClicked="st.setup:go-proxy"/></WrapBox>"#);
    x
}

fn log_xml() -> String {
    let sites = st(|s| s.data.as_ref().map(|d| d.sites.clone()).unwrap_or_default());
    if sites.is_empty() {
        return empty("No sites yet.");
    }
    let (site, which, lines, live) = st(|s| (s.log_site.clone(), s.log_which.clone(), s.log_lines, s.log_live));
    let site = if sites.iter().any(|(x, _)| x.get("id").as_str() == site) { site } else { sites[0].0.get("id").text() };
    st(|s| s.log_site = site.clone());
    let site_opts: Vec<(String, String)> = sites.iter().map(|(x, _)| (x.get("id").text(), x.get("name").text())).collect();
    format!(
        r#"<WrapBox Spacing="8">{}{}{}<Button Name="st.logrefreshbtn" Text="&#xf021;" Tooltip="Read the log again" OnClicked="st.logrefresh"/><Checkbox Text="Live" Checked="{live}" OnChanged="st.loglive"/></WrapBox><TextEditor Name="st.logtext" ReadOnly="true" LineNumbers="false" Wrap="false" Language="None" Height="480"/>"#,
        select("st.logsitepick", &site_opts, &site, "st.logsite"),
        select("st.logwhichpick", &opts(&[("error", "nginx errors"), ("access", "nginx requests"), ("php", "PHP errors"), ("deploy", "deploys")]), &which, "st.logwhich"),
        select("st.loglinespick", &opts(&[("100", "100 lines"), ("200", "200 lines"), ("500", "500 lines"), ("2000", "2000 lines")]), &lines.to_string(), "st.loglines")
    )
}

// ---------- actions ----------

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

/// Follows a job; a deploy shows its output live in a dialog.
fn follow(job: Job, live: bool) {
    st(|s| s.jobs.push(job.clone()));
    render_note();
    if live {
        rt::later(0.05, {
            let id = job.id.clone();
            move || show_job(&id)
        });
    } else {
        crate::views::toast(&format!("{}: started", job.title));
    }
    let id = job.id.clone();
    rt::every(1.2, move || {
        let Some(j) = netops::proxy::job(&id) else {
            st(|s| s.jobs.retain(|x| x.id != id));
            rowfx::job_ended(&id, false);
            render_note();
            return false;
        };
        st(|s| {
            if let Some(x) = s.jobs.iter_mut().find(|x| x.id == id) {
                *x = j.clone();
            }
        });
        update_job_view(&j);
        if j.state == "running" {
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
        if !live && (!j.output.is_empty() || j.state == "failed") {
            bar::show_text(&j.title, if j.state == "failed" { &j.error } else { "" }, &j.output, &[]);
        }
        refresh(true);
        false
    });
}

fn show_job(job_id: &str) {
    let Some(j) = netops::proxy::job(job_id) else { return };
    if JOB_VIEW.with(|v| v.borrow().is_some()) {
        return;
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" MaxWidth="900">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    <Label Name="stj.state" Wrap="true" Text=""/>
    <TextEditor Name="stj.log" ReadOnly="true" LineNumbers="false" Wrap="true" Height="380" Language="None"/>
    <Label Class="muted" Text="The deploy keeps running when you close this."/>
    <HBox><Spacer Slot.Fill="1"/><Button Text="Close" OnClicked="nx.btn:close"/></HBox>
  </VBox>
</Border>"#,
        esc(&j.title)
    );
    let content = bar::dialog_content(&xml);
    JOB_VIEW.with(|v| *v.borrow_mut() = Some((job_id.to_string(), content)));
    update_job_view(&j);
    bar::run_dialog(content, |_, content| bar::close(content, 0));
    JOB_VIEW.with(|v| *v.borrow_mut() = None);
}

fn update_job_view(j: &Job) {
    let Some((id, content)) = JOB_VIEW.with(|v| v.borrow().clone()) else { return };
    if id != j.id {
        return;
    }
    let log = find(content, "stj.log");
    let state = find(content, "stj.state");
    let old = ui::editor_text(log);
    let text = if j.output.is_empty() { "...".to_string() } else { j.output.clone() };
    if old != text {
        unsafe { Rtext_editor_set_text(log, cstr(&text).as_ptr()) };
        let n = unsafe { Rtext_editor_get_line_count(log) };
        unsafe { Rtext_editor_scroll_to_line(log, n.max(1) - 1) };
    }
    let (t, kind) = match j.state.as_str() {
        "running" => (format!("⏳ running for {} s...", (netops::now_ms() - j.started_at) / 1000), "warn"),
        "done" => ("Done.".to_string(), "good"),
        _ => (j.error.clone(), "bad"),
    };
    ui::set_text(state, &t);
    ui::set_attr(state, "Color", tone(kind));
}

fn start(work: impl Fn(&str) -> netops::R<Job> + Send + Sync + 'static, live: bool) {
    let button = rowfx::take_next();
    let Some(id) = bar::connected() else { return rowfx::not_started(button) };
    let id2 = id.clone();
    bar::task(
        id,
        move || {
            netops::nginx::root(&id2, "true", netops::host::Opts::default())?;
            work(&id2)
        },
        move |res| match res {
            Ok(job) => {
                rowfx::bind_job(&job.id, button);
                follow(job, live)
            }
            Err(e) => {
                rowfx::not_started(button);
                error(&e.to_string())
            }
        },
    );
}

fn install(what: &str, version: &str) {
    let Some(o) = st(|s| s.overview.clone()) else { return };
    let Ok((title, cmd)) = sx::install_command(&o, what, version) else { return };
    if bar::show_text(&title, "Neximus runs this on the server as root:", &cmd, &[("Run", "run", "Primary")]).as_deref() != Some("run") {
        return;
    }
    let (w, v) = (what.to_string(), version.to_string());
    rowfx::arm_next(&format!("st.install.{what}{version}"), "Installing…");
    start(move |id| sx::install(id, &w, &v), false);
}

fn setup_action(a: &str) {
    match a {
        "go-proxy" => crate::show_view("proxy"),
        "setup" => {
            if bar::ask("Set up Neximus in nginx", "Neximus adds one include line and its own folder /etc/nginx/neximus to nginx (the same setup as the Proxy menu). Nothing else in your nginx config changes; nginx -t checks it before nginx reloads.", &[("Set up", "ok", "Primary")]).is_some() {
                rowfx::arm_next("st.setup.setup", "Setting up…");
                act(sx::setup, "Done.");
            }
        }
        _ => {}
    }
}

fn row_action(a: &str, id: &str) {
    let Some((site, rt_)) = find_site(id) else { return };
    match a {
        "edit" => open_site_dialog(Some(site)),
        "deploy" => open_deploy_dialog(site),
        "releases" => open_releases_dialog(site, rt_),
        "delete" => confirm_delete(site),
        "more" => {
            let maint = rt_.as_ref().is_some_and(|r| r.maintenance);
            let mut items: Vec<(&str, String)> = vec![
                (if maint { "Maintenance off (back online)" } else { "Maintenance on (503 page)" }, format!("st.row:maint:{id}")),
                ("Open the folder in Files", format!("st.row:files:{id}")),
                ("Logs", format!("st.row:logs:{id}")),
                (if site.get("database").is_null() { "Create a database..." } else { "Database..." }, format!("st.row:db:{id}")),
            ];
            if site.get("source").as_str() == "git" || !site.get("repo").as_str().is_empty() {
                items.push(("Deploy key...", format!("st.row:key:{id}")));
            }
            items.push(("-", String::new()));
            items.push(("Delete...", format!("st.row:delete:{id}")));
            let (mut x, mut y) = (0.0f32, 0.0f32);
            unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
            ui::context_menu(app::window(), x, y, &items);
        }
        "onoff" => {
            let on = !site.get("enabled").is_true();
            let sid = id.to_string();
            act(move |h| sx::set_enabled(h, &sid, on), if on { "Switched on." } else { "Switched off." });
        }
        "copy" => {
            let d = site.get("domains").strs().join(" ");
            ui::clipboard_set(&d);
            crate::views::toast(&format!("Copied {d}"));
        }
        "maint" => {
            let on = !rt_.as_ref().is_some_and(|r| r.maintenance);
            let sid = id.to_string();
            act(move |h| sx::maintenance(h, &sid, on), "Done.");
        }
        "files" => {
            let path = format!("{}/{}", sx::SITES_BASE, site.get("name").text());
            ui::clipboard_set(&path);
            crate::show_view("files");
            crate::views::toast(&format!("{path} is on the clipboard: open it in the Files menu."));
        }
        "logs" => {
            st(|s| {
                s.log_site = id.to_string();
                s.tab = "log".into();
            });
            render();
            load_log();
        }
        "db" => open_database_dialog(site),
        "key" => show_deploy_key(site),
        _ => {}
    }
}

/// The right-click menu of a site: every action of its card and of its ⋯ menu.
fn row_menu(id: &str) -> rowfx::Items {
    let Some((site, rt_)) = find_site(id) else { return Vec::new() };
    let a = |act: &str| format!("st.row:{act}:{id}");
    let host = bar::connected().unwrap_or_default();
    let deploying = sx::is_deploying(&host, id);
    let maint = rt_.as_ref().is_some_and(|r| r.maintenance);
    let on = site.get("enabled").is_true();
    let mut items = vec![
        rowfx::item(&site.get("name").text(), String::new()),
        rowfx::sep(),
        rowfx::item("Deploy…", if deploying { String::new() } else { a("deploy") }),
        rowfx::item("Releases…", a("releases")),
        rowfx::item("\u{f040}  Edit…", a("edit")),
        rowfx::item(if on { "Switch off" } else { "Switch on" }, a("onoff")),
        rowfx::item(if maint { "Maintenance off (back online)" } else { "Maintenance on (503 page)" }, a("maint")),
        rowfx::sep(),
    ];
    let cert = site.get("certificate").text();
    if let Some(d) = site.get("domains").strs().first() {
        let url = format!("{}://{d}", if cert.is_empty() { "http" } else { "https" });
        items.push(rowfx::item(&format!("Open {url}"), format!("open:{url}")));
    }
    items.push(rowfx::item("Copy the domains", a("copy")));
    items.push(rowfx::item("Open the folder in Files", a("files")));
    items.push(rowfx::item("Logs", a("logs")));
    items.push(rowfx::item(if site.get("database").is_null() { "Create a database…" } else { "Database…" }, a("db")));
    if site.get("source").as_str() == "git" || !site.get("repo").as_str().is_empty() {
        items.push(rowfx::item("Deploy key…", a("key")));
    }
    items.push(rowfx::sep());
    items.push(rowfx::item("\u{f1f8}  Delete…", a("delete")));
    items
}

fn show_deploy_key(site: J) {
    let Some(h) = bar::connected() else { return };
    let (h2, sid) = (h.clone(), site.get("id").text());
    let name = site.get("name").text();
    bar::task(h, move || sx::deploy_key(&h2, &sid), move |res| match res {
        Ok(key) => {
            let intro = format!("Add this public key to the repository as a read-only deploy key (GitHub: Settings > Deploy keys; GitLab: Settings > Repository > Deploy keys). The private key stays on the server, readable only by nx-{name}.");
            if bar::show_text(&format!("Deploy key of {name}"), &intro, &key, &[("Copy", "copy", "Primary")]).as_deref() == Some("copy") {
                ui::clipboard_set(&key);
                crate::views::toast("Copied");
            }
        }
        Err(e) => error(&e.to_string()),
    });
}

fn confirm_delete(site: J) {
    let name = site.get("name").text();
    let db = site.get("database").clone();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" MaxWidth="560">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    <Label Wrap="true" Text="{}"/>
    {}
    {}
    <Label Class="muted" Wrap="true" Text="{}"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="nx.btn:cancel"/><Button Text="Delete" Style="Primary" Class="danger" OnClicked="nx.btn:delete"/></HBox>
  </VBox>
</Border>"#,
        esc(&format!("Delete {name}?")),
        esc(&format!("nginx stops serving {} and its PHP pool is removed.", site.get("domains").strs().join(", "))),
        check("std.files", &format!("Also delete /var/www/{name} (every release and the shared files) and the user nx-{name}"), false, ""),
        if db.is_null() { String::new() } else { check("std.db", &format!("Also drop the database {} and its user", db.get("name").text()), false, "") },
        esc(&format!("Without the boxes ticked, the files{} stay on the server.", if db.is_null() { "" } else { " and the database" }))
    );
    let choice = Rc::new(RefCell::new(None::<(bool, bool)>));
    let c2 = choice.clone();
    bar::dialog(&xml, move |v, content| {
        if v == "delete" {
            *c2.borrow_mut() = Some((bar::is_checked(content, "std.files"), bar::is_checked(content, "std.db")));
        }
        bar::close(content, (v == "delete") as i32);
    });
    let picked = *choice.borrow();
    if let Some((files, database)) = picked {
        let sid = site.get("id").text();
        act(move |h| sx::remove(h, &sid, files, database), "Deleted.");
    }
}

// ---------- dialogs ----------

fn agents() -> Vec<(String, String)> {
    app::with(|a| a.agents.iter().map(|x| (x.folder(), x.name())).collect())
}

fn folder_picker(value: &str) -> String {
    let list = agents();
    let mut x = format!(r#"<WrapBox Spacing="6">{}"#, input("std.localFolder", value, "/home/me/projects/my-site"));
    if !list.is_empty() {
        let mut items = vec!["Agent folder...".to_string()];
        items.extend(list.iter().map(|(_, n)| n.clone()));
        x.push_str(&bar::combo("std.agentpick", &items, 0, "nx.btn:agent"));
    }
    x.push_str(r#"<Button Text="Browse..." OnClicked="nx.btn:browse"/></WrapBox>"#);
    x
}

fn cert_options(value: &str) -> Vec<(String, String)> {
    let certs = st(|s| s.data.as_ref().map(|d| d.certificates.clone()).unwrap_or_default());
    let mut v = vec![(String::new(), "None (HTTP only)".to_string())];
    for c in &certs {
        v.push((c.id.clone(), format!("{}  ({}{})", c.name, c.domains.iter().take(3).cloned().collect::<Vec<_>>().join(", "), if c.domains.len() > 3 { ", ..." } else { "" })));
    }
    if !value.is_empty() && !certs.iter().any(|c| c.id == value) {
        v.push((value.to_string(), format!("{value} (missing)")));
    }
    v
}

fn flag_or(it: &J, k: &str, d: bool) -> bool {
    if it.get(k).is_null() { d } else { it.get(k).is_true() }
}

fn text_or(it: &J, k: &str, d: &str) -> String {
    if it.get(k).is_null() { d.to_string() } else { it.get(k).text() }
}

fn radio(group: &str, value: &str, label: &str, on: bool, enabled: bool) -> String {
    format!(r#"<Checkbox Name="std.{group}.{value}" Style="Radio" Text="{}" Checked="{on}" OnChanged="nx.btn:{group}"{}/>"#, esc(label), if enabled { "" } else { r#" Enabled="false""# })
}

fn radio_value(content: Rid, group: &str, values: &[&str], fallback: &str) -> String {
    values.iter().find(|v| bar::is_checked(content, &format!("std.{group}.{v}"))).map(|v| v.to_string()).unwrap_or_else(|| fallback.to_string())
}

fn dialog_shell(title: &str, body: &str, ok: &str) -> String {
    let save = if ok.is_empty() { String::new() } else { format!(r#"<Button Name="std.save" Text="{}" Style="Primary" OnClicked="nx.btn:save"/>"#, esc(ok)) };
    format!(
        r#"<Border Class="dialog panel" Padding="18" MaxWidth="780">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    <ScrollBox Height="470">{body}</ScrollBox>
    <Label Name="std.error" Class="bad" Wrap="true" Text=""/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="{}" OnClicked="nx.btn:cancel"/>{save}</HBox>
  </VBox>
</Border>"#,
        esc(title),
        if ok.is_empty() { "Close" } else { "Cancel" }
    )
}

fn open_site_dialog(site: Option<J>) {
    let Some(o) = st(|s| s.overview.clone()) else { return };
    let s = site.clone().unwrap_or_else(J::obj);
    let is_new = site.is_none();
    let p = s.get("php");
    let versions: Vec<(String, String)> = sx::PHP_VERSIONS.iter().map(|v| (v.to_string(), format!("PHP {v}{}", if o.php.fpm.iter().any(|f| f.version == *v) { "" } else { " (not installed)" }))).collect();
    let presets: Vec<(String, String)> = sx::PRESETS.iter().map(|p| (p.key.to_string(), p.label.to_string())).collect();
    let preset = text_or(&s, "preset", "static");
    let source = text_or(&s, "source", "local");
    let shared = if s.get("shared").is_null() { sx::preset(&preset).shared.join("\n") } else { s.get("shared").strs().join("\n") };
    let lists = st(|x| x.data.as_ref().map(|d| d.access_lists.clone()).unwrap_or_default());
    let mut list_opts = vec![(String::new(), "Public (no access list)".to_string())];
    list_opts.extend(lists.iter().cloned());
    let php_default = o.php.fpm.last().map(|f| f.version.clone()).unwrap_or_else(|| "8.3".into());
    let name_input = if is_new { input("std.name", &s.get("name").text(), "my-site") } else { format!(r#"<TextInput Name="std.name" Text="{}" Enabled="false" MinWidth="160"/>"#, esc(&s.get("name").text())) };
    let body = format!(
        r#"<TabView Name="std.tabs">
<VBox Slot.Title="Details" Spacing="8">{}{}{}{}</VBox>
<VBox Slot.Title="Deploy" Spacing="8"><HBox Spacing="12">{}{}{}</HBox>
  <VBox Name="std.for.local" Spacing="8">{}{}</VBox>
  <VBox Name="std.for.git" Spacing="8">{}<WrapBox Spacing="8"><Label Class="dim" Wrap="true" Text="{}"/><Button Text="Show the deploy key" Style="Flat" OnClicked="nx.btn:deploykey"{}/></WrapBox></VBox>
  {}{}{}{}
</VBox>
<VBox Slot.Title="PHP" Spacing="8"><Label Name="std.nophp" Class="dim" Wrap="true" Text="This type of site does not use PHP."/><VBox Name="std.php" Spacing="8">{}{}<WrapBox Spacing="12">{}{}{}</WrapBox><WrapBox Name="std.for.laravel" Spacing="12">{}{}</WrapBox><WrapBox Name="std.for.wordpress" Spacing="12">{}</WrapBox></VBox></VBox>
<VBox Slot.Title="SSL" Spacing="8">{}<WrapBox Spacing="12">{}{}{}{}</WrapBox></VBox>
<VBox Slot.Title="Performance" Spacing="8"><WrapBox Spacing="12">{}{}{}<VBox Name="std.for.nospa">{}</VBox></WrapBox>{}</VBox>
<VBox Slot.Title="Access" Spacing="8">{}<Label Class="dim" Wrap="true" Text="Handy for a staging site. The maintenance page is switched from the site's ⋯ menu."/></VBox>
<VBox Slot.Title="Advanced" Spacing="8">{}<Label Class="dim" Wrap="true" Text="These lines go into the site's server block as they are. Braces must be balanced; nginx -t checks the rest, and a failing test changes nothing."/></VBox>
</TabView>"#,
        row(&[field("Name", &name_input, if is_new { "folder /var/www/<name> and user nx-<name>" } else { "cannot change" }), field("Type", &select("std.preset", &presets, &preset, "nx.btn:preset"), "")]),
        field("Domain names", &bar::area("std.domains", &s.get("domains").strs().join(", "), 56, "example.com, www.example.com"), "comma or space separated"),
        row(&[field("Web root", &input("std.webroot", &text_or(&s, "webroot", sx::preset(&preset).webroot), "(the release folder itself)"), "folder inside the release that nginx serves, e.g. public"), field("Releases to keep", &input("std.keep", &text_or(&s, "keep", "5"), "5"), "")]),
        check("std.enabled", "On", flag_or(&s, "enabled", true), ""),
        radio("source", "local", "Folder on this PC", source == "local", true),
        radio("source", "git", "Git (cloned on the server)", source == "git", true),
        radio("source", "upload", "Upload a ZIP each time", source == "upload", true),
        field("Folder on this PC", &folder_picker(&s.get("localFolder").text()), ""),
        row(&[field("Build folder (optional)", &input("std.buildDir", &s.get("buildDir").text(), "dist"), "only this subfolder is sent"), field("Leave out", &bar::area("std.exclude", &text_or(&s, "exclude", sx::DEFAULT_EXCLUDE), 70, ""), "one pattern per line")]),
        row(&[field("Repository", &input("std.repo", &s.get("repo").text(), "git@github.com:me/site.git"), ""), field("Branch", &input("std.branch", &text_or(&s, "branch", "main"), "main"), "")]),
        esc(&format!("A private repository needs the site's deploy key: {}show the deploy key and add it to the repository (GitHub: Settings > Deploy keys, read-only).", if is_new { "save the site first, then " } else { "" })),
        if is_new { r#" Enabled="false""# } else { "" },
        field("Build commands (optional)", &bar::area("std.buildCommands", &s.get("buildCommands").text(), 70, "npm ci\nnpm run build"), "run on the server in the new release, as the site user, before it goes live"),
        field("Commands after deploy (optional)", &bar::area("std.afterCommands", &s.get("afterCommands").text(), 50, "php artisan queue:restart"), "run once the new release is live"),
        field("Shared paths", &bar::area("std.shared", &shared, 70, "storage/\n.env"), "kept across releases (a trailing / is a folder): uploads, .env, storage"),
        check("std.maintenanceOnDeploy", "Maintenance page while migrations / commands run", flag_or(&s, "maintenanceOnDeploy", false), ""),
        row(&[field("PHP version", &select("std.phpVersion", &versions, &if p.is_null() { php_default } else { p.get("version").text() }, ""), ""), field("Max execution time (s)", &input("std.maxExecutionTime", &text_or(p, "maxExecutionTime", "60"), "60"), "")]),
        row(&[field("Upload size", &input("std.uploadMax", &text_or(p, "uploadMax", "64M"), "64M"), ""), field("POST size", &input("std.postMax", &text_or(p, "postMax", "64M"), "64M"), ""), field("Memory limit", &input("std.memoryLimit", &text_or(p, "memoryLimit", "256M"), "256M"), "")]),
        check("std.displayErrors", "Show errors in pages", p.get("displayErrors").is_true(), "Only for development: visitors see PHP errors"),
        check("std.openBasedir", "Lock PHP to the site folder (open_basedir)", p.get("openBasedir").is_true(), ""),
        check("std.composer", "composer install on deploy", flag_or(&s, "composer", true), ""),
        check("std.migrate", "php artisan migrate --force", flag_or(&s, "migrate", true), ""),
        check("std.optimize", "Cache config, routes and views", flag_or(&s, "optimize", true), ""),
        check("std.denyXmlrpc", "Block xmlrpc.php", flag_or(&s, "denyXmlrpc", true), "A common target of brute-force attacks; most sites do not need it"),
        field("Certificate", &select("std.certificate", &cert_options(&s.get("certificate").text()), &s.get("certificate").text(), ""), "made in the Proxy menu > Certificates"),
        check("std.forceSsl", "Force HTTPS", flag_or(&s, "forceSsl", true), ""),
        check("std.http2", "HTTP/2", flag_or(&s, "http2", true), ""),
        check("std.hsts", "HSTS", s.get("hsts").is_true(), "Browsers then only use HTTPS for 2 years. Hard to undo!"),
        check("std.hstsSubdomains", "HSTS for subdomains", s.get("hstsSubdomains").is_true(), ""),
        check("std.gzip", "gzip", flag_or(&s, "gzip", true), ""),
        if o.php.brotli { check("std.brotli", "brotli", s.get("brotli").is_true(), "") } else { r#"<Checkbox Name="std.brotli" Text="brotli (no module on this server)" Enabled="false"/>"#.to_string() },
        check("std.cacheAssets", "Cache static files (30 days)", flag_or(&s, "cacheAssets", true), ""),
        check("std.spaFallback", "Send unknown paths to index (front controller)", s.get("spaFallback").is_true(), ""),
        row(&[field("404 page", &input("std.errorPage404", &s.get("errorPage404").text(), "404.html"), "in the web root"), field("500 page", &input("std.errorPage50x", &s.get("errorPage50x").text(), "50x.html"), "")]),
        field("Access list", &select("std.accessList", &list_opts, &s.get("accessList").text(), ""), "password or IP rules, made in the Proxy menu > Access lists"),
        field("Custom nginx configuration", &bar::area("std.snippet", &s.get("snippet").text(), 180, "add_header X-Frame-Options SAMEORIGIN;"), "")
    );
    let title = match &site {
        Some(x) => format!("Edit {}", x.get("name").text()),
        None => "New site".into(),
    };
    let content = bar::dialog_content(&dialog_shell(&title, &body, if is_new { "Create" } else { "Save" }));
    sync_preset(content, false, is_new);
    let presets2 = presets.clone();
    let site2 = site.clone();
    bar::run_dialog(content, move |value, content| match value {
        "cancel" => bar::close(content, 0),
        "preset" => sync_preset(content, true, is_new),
        "source" => sync_source(content),
        "agent" => pick_agent(content),
        "browse" => browse(content),
        "deploykey" => {
            if let Some(x) = &site2 {
                show_deploy_key(x.clone());
            }
        }
        "save" => {
            let body = site_values(content, site2.as_ref(), &presets2);
            let Some(h) = bar::connected() else { return };
            let error = find(content, "std.error");
            let save = find(content, "std.save");
            ui::set_text(error, "");
            bar::enable(save, false);
            let existing = site2.as_ref().map(|x| x.get("id").text());
            let h2 = h.clone();
            bar::task(h, move || sx::save(&h2, existing.as_deref(), &body), move |res| {
                bar::enable(save, true);
                match res {
                    Ok((_, m)) => {
                        bar::close(content, 1);
                        crate::views::toast(&m);
                        refresh(false);
                    }
                    Err(e) => ui::set_text(error, &e.to_string()),
                }
            });
        }
        _ => {}
    });
}

/// Shows the fields that fit the chosen type; a new site also takes the type's web root and shared paths.
fn sync_preset(content: Rid, changed: bool, is_new: bool) {
    let presets: Vec<(String, String)> = sx::PRESETS.iter().map(|p| (p.key.to_string(), p.label.to_string())).collect();
    let key = bar::picked(content, "std.preset", &presets);
    let p = sx::preset(&key);
    ui::visible(find(content, "std.for.laravel"), key == "laravel");
    ui::visible(find(content, "std.for.wordpress"), key == "wordpress");
    ui::visible(find(content, "std.for.nospa"), key != "spa");
    ui::visible(find(content, "std.php"), p.php);
    ui::visible(find(content, "std.nophp"), !p.php);
    if changed && is_new {
        ui::set_input_text(find(content, "std.webroot"), p.webroot);
        unsafe { Rtext_editor_set_text(find(content, "std.shared"), cstr(&p.shared.join("\n")).as_ptr()) };
        bar::set_checked(find(content, "std.maintenanceOnDeploy"), p.php);
        bar::set_checked(find(content, "std.composer"), key != "php");
    }
    sync_source(content);
}

fn sync_source(content: Rid) {
    let source = radio_value(content, "source", &["local", "git", "upload"], "local");
    for s in ["local", "git"] {
        let w = find(content, &format!("std.for.{s}"));
        if w != R_INVALID_ID {
            ui::visible(w, source == s);
        }
    }
    let up = find(content, "std.for.upload");
    if up != R_INVALID_ID {
        ui::visible(up, source == "upload");
    }
}

fn pick_agent(content: Rid) {
    let i = bar::combo_index(find(content, "std.agentpick"));
    if i == 0 {
        return;
    }
    if let Some((folder, _)) = agents().get(i - 1) {
        ui::set_input_text(find(content, "std.localFolder"), folder);
    }
    unsafe { Rcombo_box_set_selected(find(content, "std.agentpick"), 0) };
}

fn browse(content: Rid) {
    let f = find(content, "std.localFolder");
    if let Some(p) = crate::views::pick_folder("Folder to deploy from", &ui::input_text(f)) {
        ui::set_input_text(f, &p);
    }
}

fn site_values(content: Rid, site: Option<&J>, presets: &[(String, String)]) -> J {
    let v = |n: &str| bar::value(content, n);
    let e = |n: &str| bar::editor_value(content, n);
    let c = |n: &str| bar::is_checked(content, n);
    let lines = |n: &str| e(n).lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect::<Vec<_>>();
    let versions: Vec<(String, String)> = sx::PHP_VERSIONS.iter().map(|v| (v.to_string(), String::new())).collect();
    let lists = st(|s| s.data.as_ref().map(|d| d.access_lists.clone()).unwrap_or_default());
    let mut list_opts = vec![(String::new(), String::new())];
    list_opts.extend(lists);
    let certs = cert_options(&site.map(|s| s.get("certificate").text()).unwrap_or_default());
    let domains: Vec<String> = regex::Regex::new(r"[\s,]+").unwrap().split(&e("std.domains")).filter(|x| !x.is_empty()).map(String::from).collect();
    J::obj()
        .with("name", J::Str(site.map(|s| s.get("name").text()).unwrap_or_else(|| v("std.name"))))
        .with("preset", J::Str(bar::picked(content, "std.preset", presets)))
        .with("domains", domains.into())
        .with("webroot", J::Str(v("std.webroot")))
        .with("keep", J::Str(v("std.keep")))
        .with("enabled", J::Bool(c("std.enabled")))
        .with("source", J::Str(radio_value(content, "source", &["local", "git", "upload"], "local")))
        .with("localFolder", J::Str(v("std.localFolder")))
        .with("buildDir", J::Str(v("std.buildDir")))
        .with("exclude", J::Str(e("std.exclude")))
        .with("repo", J::Str(v("std.repo")))
        .with("branch", J::Str(v("std.branch")))
        .with("buildCommands", J::Str(e("std.buildCommands")))
        .with("afterCommands", J::Str(e("std.afterCommands")))
        .with("shared", lines("std.shared").into())
        .with("maintenanceOnDeploy", J::Bool(c("std.maintenanceOnDeploy")))
        .with("phpVersion", J::Str(bar::picked(content, "std.phpVersion", &versions)))
        .with("maxExecutionTime", J::Str(v("std.maxExecutionTime")))
        .with("uploadMax", J::Str(v("std.uploadMax")))
        .with("postMax", J::Str(v("std.postMax")))
        .with("memoryLimit", J::Str(v("std.memoryLimit")))
        .with("displayErrors", J::Bool(c("std.displayErrors")))
        .with("openBasedir", J::Bool(c("std.openBasedir")))
        .with("composer", J::Bool(c("std.composer")))
        .with("migrate", J::Bool(c("std.migrate")))
        .with("optimize", J::Bool(c("std.optimize")))
        .with("denyXmlrpc", J::Bool(c("std.denyXmlrpc")))
        .with("certificate", J::Str(bar::picked(content, "std.certificate", &certs)))
        .with("forceSsl", J::Bool(c("std.forceSsl")))
        .with("http2", J::Bool(c("std.http2")))
        .with("hsts", J::Bool(c("std.hsts")))
        .with("hstsSubdomains", J::Bool(c("std.hstsSubdomains")))
        .with("gzip", J::Bool(c("std.gzip")))
        .with("brotli", J::Bool(c("std.brotli")))
        .with("cacheAssets", J::Bool(c("std.cacheAssets")))
        .with("spaFallback", J::Bool(c("std.spaFallback")))
        .with("errorPage404", J::Str(v("std.errorPage404")))
        .with("errorPage50x", J::Str(v("std.errorPage50x")))
        .with("accessList", J::Str(bar::picked(content, "std.accessList", &list_opts)))
        .with("snippet", J::Str(e("std.snippet")))
}

fn open_deploy_dialog(site: J) {
    let rt_ = find_site(&site.get("id").text()).and_then(|x| x.1);
    let source = site.get("source").text();
    let has_repo = !site.get("repo").as_str().is_empty();
    let shared = site.get("shared").strs();
    let mut steps = String::new();
    if let Some(r) = rt_.as_ref().filter(|r| !r.current.is_empty()) {
        let t = sx::release_time(&r.current);
        steps.push_str(&format!(" (now {})", if t.is_empty() { r.current.clone() } else { t }));
    }
    if !shared.is_empty() {
        steps.push_str(&format!("; shared: {}", shared.join(", ")));
    }
    if site.get("composer").is_true() {
        steps.push_str("; composer install");
    }
    if !site.get("buildCommands").as_str().is_empty() {
        steps.push_str("; your build commands");
    }
    if site.get("migrate").is_true() {
        steps.push_str("; artisan migrate");
    }
    let excl = site.get("exclude").text().lines().filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join(", ");
    let build = site.get("buildDir").text();
    let body = format!(
        r#"<VBox Spacing="8"><HBox Spacing="12">{}{}{}</HBox>
<VBox Name="std.for.local" Spacing="8">{}<Label Class="dim" Wrap="true" Text="{}"/></VBox>
<VBox Name="std.for.git" Spacing="8"><Label Class="dim" Wrap="true" Text="{}"/></VBox>
<VBox Name="std.for.upload" Spacing="8">{}</VBox>
<Label Class="dim" Wrap="true" Text="{}"/></VBox>"#,
        radio("source", "local", "Folder on this PC", source == "local", true),
        radio("source", "git", &if has_repo { format!("Git ({})", site.get("branch").text()) } else { "Git".into() }, source == "git", has_repo),
        radio("source", "upload", "ZIP / tar.gz", source == "upload", true),
        field("Folder on this PC", &folder_picker(&site.get("localFolder").text()), ""),
        esc(&format!("{}Left out: {}.", if build.is_empty() { String::new() } else { format!("Only its {build} subfolder is sent. ") }, if excl.is_empty() { "nothing".into() } else { excl })),
        esc(&format!("Clones {} (branch {}) on the server as nx-{}, with the site's deploy key.", site.get("repo").text(), site.get("branch").text(), site.get("name").text())),
        field("Archive", r#"<WrapBox Spacing="6"><TextInput Name="std.archive" Placeholder="a .zip, .tar.gz, .tgz or .tar on this PC" MinWidth="260"/><Button Text="Choose..." OnClicked="nx.btn:archive"/></WrapBox>"#, "one top folder inside it is unwrapped"),
        esc(&format!("A new release is made next to the live one{steps}. It goes live in one step, and only when everything worked. The last {} releases are kept for rollback.", site.get("keep").text()))
    );
    let content = bar::dialog_content(&dialog_shell(&format!("Deploy {}", site.get("name").text()), &body, "Deploy"));
    sync_source(content);
    bar::run_dialog(content, move |value, content| match value {
        "cancel" => bar::close(content, 0),
        "source" => sync_source(content),
        "agent" => pick_agent(content),
        "browse" => browse(content),
        "archive" => {
            if let Some(f) = bar::pick_file("Archive to deploy") {
                ui::set_input_text(find(content, "std.archive"), &f);
            }
        }
        "save" => {
            let error = find(content, "std.error");
            let source = radio_value(content, "source", &["local", "git", "upload"], "local");
            let src = match source.as_str() {
                "git" => sx::Source::Git,
                "upload" => {
                    let f = bar::value(content, "std.archive").trim().to_string();
                    let name = f.to_lowercase();
                    let zip = name.ends_with(".zip");
                    if f.is_empty() {
                        return ui::set_text(error, "Choose the archive to upload.");
                    }
                    if !zip && !regex::Regex::new(r"\.(tar\.gz|tgz|tar|tar\.xz|tar\.bz2)$").unwrap().is_match(&name) {
                        return ui::set_text(error, "Upload a .zip, .tar.gz, .tgz or .tar archive.");
                    }
                    if !std::path::Path::new(&f).nx_is_file() {
                        return ui::set_text(error, &format!("File not found: {f}"));
                    }
                    sx::Source::Upload(f, zip)
                }
                _ => sx::Source::Local(bar::value(content, "std.localFolder")),
            };
            bar::close(content, 1);
            let s2 = site.clone();
            start(move |h| sx::deploy(h, &s2, src.clone()), true);
        }
        _ => {}
    });
}

fn open_releases_dialog(site: J, rt_: Option<Runtime>) {
    let list: Vec<String> = rt_.as_ref().map(|r| r.releases.iter().filter(|x| !x.starts_with("00000000")).cloned().collect()).unwrap_or_default();
    let current = rt_.as_ref().map(|r| r.current.clone()).unwrap_or_default();
    let body = if list.is_empty() {
        empty("No releases yet. Deploy the site first.")
    } else {
        let mut x = String::new();
        for r in &list {
            let live = *r == current;
            x.push_str(&format!(
                r#"<Border Class="card" Padding="10,6"><HBox Spacing="8"><Label Text="{}" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Slot.VAlign="Center" Slot.Fill="1"/>{}</HBox></Border>"#,
                esc(&sx::release_time(r)),
                esc(r),
                if live { format!(r#"<Label Text="live" Color="{}" Slot.VAlign="Center"/>"#, tone("good")) } else { format!(r#"<Button Text="Make live" OnClicked="nx.btn:switch:{}"/>"#, esc(r)) }
            ));
        }
        format!(r#"<VBox Spacing="6">{x}<Label Class="dim" Wrap="true" Text="Making an older release live is instant (only the current link changes). Shared files and the database are not rolled back."/></VBox>"#)
    };
    let content = bar::dialog_content(&dialog_shell(&format!("Releases of {}", site.get("name").text()), &body, ""));
    bar::run_dialog(content, move |value, content| {
        if value == "cancel" {
            return bar::close(content, 0);
        }
        if let Some(r) = value.strip_prefix("switch:") {
            let Some(h) = bar::connected() else { return };
            let (h2, sid, rel) = (h.clone(), site.get("id").text(), r.to_string());
            let error = find(content, "std.error");
            bar::task(h, move || sx::rollback(&h2, &sid, &rel), move |res| match res {
                Ok(m) => {
                    bar::close(content, 1);
                    crate::views::toast(&m);
                    refresh(true);
                }
                Err(e) => ui::set_text(error, &e.to_string()),
            });
        }
    });
}

fn open_database_dialog(site: J) {
    let Some(o) = st(|s| s.overview.clone()) else { return };
    let host = bar::connected().unwrap_or_default();
    let db = site.get("database").clone();
    let fallback = site.get("name").text().replace('-', "_");
    let sid = site.get("id").text();
    let has_pw = sx::has_db_password(&host, &sid);
    let body = if !db.is_null() {
        let hint = match site.get("preset").as_str() {
            "laravel" => "Put these into the shared .env (DB_DATABASE, DB_USERNAME, DB_PASSWORD; DB_HOST=127.0.0.1).",
            "wordpress" => "WordPress asks for these on its first visit (database host: 127.0.0.1).",
            _ => "Use these in your app's config.",
        };
        let kv = |k: &str, v: &str, name: &str| format!(r#"<HBox Spacing="10"><Label Class="dim" Text="{}" MinWidth="90"/><Label Name="{name}" Class="mono" Selectable="true" Text="{}"/></HBox>"#, esc(k), esc(v));
        format!(
            r#"<VBox Spacing="8">{}{}{}{}<WrapBox Spacing="8">{}<Button Text="New password" Tooltip="Sets a new password" OnClicked="nx.btn:create"/></WrapBox><Label Class="dim" Wrap="true" Text="{}"/></VBox>"#,
            kv("Database", &db.get("name").text(), "std.dbname0"),
            kv("User", &format!("{}@localhost", db.get("user").text()), "std.dbuser0"),
            kv("Host", "127.0.0.1:3306 (on the server)", "std.dbhost0"),
            kv("Password", if has_pw { "••••••••" } else { "not known to Neximus" }, "std.dbpass"),
            if has_pw { r#"<Button Text="Show password" OnClicked="nx.btn:reveal"/><Button Text="Add to the SQL menu" OnClicked="nx.btn:sql"/>"# } else { "" },
            esc(hint)
        )
    } else if !o.php.db_installed {
        empty("MariaDB / MySQL is not installed on this server. Install it in the Setup tab.")
    } else if !o.php.db_root {
        empty("Neximus cannot log in to MariaDB / MySQL as root without a password on this server, so it cannot create databases. Create one by hand.")
    } else {
        format!(
            r#"<VBox Spacing="8">{}<Label Class="dim" Wrap="true" Text="A random password is made; Neximus keeps it encrypted on this PC and shows it only when you ask."/><Button Text="Create database" Style="Primary" OnClicked="nx.btn:create" Slot.HAlign="Left"/></VBox>"#,
            row(&[field("Database name", &input("std.dbname", &fallback, ""), ""), field("User", &input("std.dbuser", &fallback, ""), "")])
        )
    };
    let title = format!("Database of {}", site.get("name").text());
    let content = bar::dialog_content(&dialog_shell(&title, &body, ""));
    let s2 = site.clone();
    bar::run_dialog(content, move |value, content| {
        let error = find(content, "std.error");
        match value {
            "cancel" => bar::close(content, 0),
            "reveal" => match sx::reveal_db_password(&host, &sid) {
                Ok(p) => ui::set_text(find(content, "std.dbpass"), &p),
                Err(e) => ui::set_text(error, &e.to_string()),
            },
            "sql" => match add_sql_connection(&host, &s2) {
                Ok(m) => crate::views::toast(&m),
                Err(e) => ui::set_text(error, &e),
            },
            "create" => {
                let db = s2.get("database").clone();
                if !db.is_null() && bar::ask("New database password?", &format!("The password of {} changes: update your app's configuration afterwards.", db.get("user").text()), &[("Change it", "ok", "Primary")]).is_none() {
                    return;
                }
                let name = if db.is_null() { bar::value(content, "std.dbname") } else { db.get("name").text() };
                let user = if db.is_null() { bar::value(content, "std.dbuser") } else { db.get("user").text() };
                let Some(h) = bar::connected() else { return };
                let (h2, sid2) = (h.clone(), sid.clone());
                let sid2_done = sid.clone();
                bar::task(h, move || sx::create_database(&h2, &sid2, &name, &user), move |res| match res {
                    Ok(m) => {
                        crate::views::toast(&m);
                        bar::close(content, 1);
                        REOPEN.with(|r| *r.borrow_mut() = Some(sid2_done.clone()));
                        refresh(true);
                    }
                    Err(e) => ui::set_text(error, &e.to_string()),
                });
            }
            _ => {}
        }
    });
}

thread_local! {
    /// the site whose database dialog opens again once the list was read after a change
    static REOPEN: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// A connection in the SQL menu: MariaDB on the server's loopback, through an SSH tunnel to the server (legacy
/// sites.js addSqlConnection, with the record shape of legacy/server/sql/index.js).
pub fn add_sql_connection(host: &str, site: &J) -> Result<String, String> {
    let db = site.get("database");
    if db.is_null() {
        return Err("Create the site's database first.".into());
    }
    let password = sx::reveal_db_password(host, &site.get("id").text()).map_err(|e| e.to_string())?;
    let enc = crate::secrets::protect(&password)?;
    let id = uuid();
    let name: String = format!("{} db", site.get("name").text()).chars().take(40).collect();
    let local = netops::host::is_local(host);
    let (y, m, d, h, mi, s) = netops::utc_parts(netops::now_ms());
    let record = json!({
        "id": id,
        "kind": "mysql",
        "color": "#38bdf8",
        "env": "prod",
        "readOnly": false,
        "createdAt": format!("{y:04}-{m:02}-{d:02}T{h:02}:{mi:02}:{s:02}.000Z"),
        "name": name,
        "file": "",
        "host": "127.0.0.1",
        "port": 3306,
        "user": db.get("user").text(),
        "database": db.get("name").text(),
        "ssl": "off",
        "sshServerId": if local { String::new() } else { host.to_string() },
        "savePassword": true,
        "passwordEnc": enc,
    });
    app::with(|a| a.store.put("databases", &id, &record));
    Ok(format!("Added \"{name}\" to the SQL menu{}.", if local { "" } else { " (through an SSH tunnel to the server)" }))
}

fn uuid() -> String {
    let mut b = netops::random_bytes(16);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

// ---------- the headless self-check (NEXIMUS_NETOPS_DEMO) ----------

/// Fills the menu with sample sites and builds every tab and dialog once.
pub fn demo() {
    let j = |t: &str| J::parse(t).unwrap_or_else(J::obj);
    let mut sites = Vec::new();
    for (input, id) in [
        (r#"{"name":"shop","preset":"laravel","domains":"shop.example.com","certificate":"le:neximus-shop","source":"git","repo":"git@github.com:me/shop.git","database":{"name":"shop","user":"shop"}}"#, "sit0001"),
        (r#"{"name":"docs","domains":"docs.example.com","enabled":false}"#, "sit0002"),
        (r#"{"name":"blog","preset":"wordpress","domains":"blog.example.com"}"#, "sit0003"),
    ] {
        if let Ok(s) = sx::normalize_site(&j(input), Some(id.into())) {
            sites.push(s);
        }
    }
    let rt1 = Runtime { present: true, current: "20250301-120000".into(), maintenance: true, releases: vec!["20250301-120000".into(), "20250201-080000".into()], key: String::new(), size_kb: Some(2048) };
    let server = netops::nginx::parse_overview("pkg=apt-get\nnginx=nginx version: nginx/1.24.0\nrunning=1\nconf=/etc/nginx/nginx.conf\nincpat=/etc/nginx/conf.d/*.conf\nincfile=/etc/nginx/conf.d/neximus.conf\nipv6=1\n");
    let php = sx::parse_php_overview("distro=ubuntu\nfpm=8.3|/usr/sbin/php-fpm8.3|/etc/php/8.3/fpm/pool.d|php8.3-fpm|/usr/bin/php8.3\nnginxuser=www-data\ngit=1\ndb=mariadb Ver 15.1\ndbroot=1\n");
    let installs = sx::PHP_VERSIONS.iter().map(|v| (v.to_string(), sx::php_install_command("apt-get", v, "ubuntu").unwrap_or_default())).collect();
    st(|s| {
        s.key = Some("demo".into());
        s.overview = Some(SitesOverview { server, php, php_installs: installs, db_install: sx::db_install("apt-get").into() });
        s.data = Some(List {
            sites: vec![(sites[0].clone(), Some(rt1.clone())), (sites[1].clone(), None), (sites[2].clone(), Some(Runtime { present: true, current: "00000000-000000".into(), ..Default::default() }))],
            certificates: vec![netops::nginx::Cert { id: "le:neximus-shop".into(), provider: "letsencrypt".into(), name: "neximus-shop".into(), domains: vec!["shop.example.com".into()], expires: None, managed: true, dns: false }],
            access_lists: vec![("acc0001".into(), "Team".into())],
        });
        s.jobs = vec![Job { id: "demo".into(), title: "Deploy shop".into(), state: "running".into(), started_at: netops::now_ms(), ..Default::default() }];
        s.log_text = "demo log".into();
    });
    for tab in ["sites", "log", "setup"] {
        st(|s| s.tab = tab.into());
        render();
    }
    open_site_dialog(None);
    for s in &sites {
        open_site_dialog(Some(s.clone()));
        open_deploy_dialog(s.clone());
        open_database_dialog(s.clone());
        confirm_delete(s.clone());
    }
    open_releases_dialog(sites[0].clone(), Some(rt1));
    open_releases_dialog(sites[1].clone(), None);
    st(|s| {
        s.jobs.clear();
        s.tab = "sites".into();
    });
    render();
    eprintln!("netops demo: sites drawn");
}
