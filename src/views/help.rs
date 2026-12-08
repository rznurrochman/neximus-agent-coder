//! The Help menu: what this machine has for Neximus (and an Install button that runs the command of this distro in a
//! terminal inside Neximus), step-by-step tutorials for every menu with a table of contents and a search, the
//! troubleshooting pages and the shortcuts, a quick tour, and a welcome screen at the first start. In Indonesian and
//! English (setting "helpLang", default "id"). New in the native app. Logic without widgets is in src/help/.
//!
//! For other modules: `first_start()` (after startup), `open(topic)` ("dep:docker", "tutorial:vms", "deps", "sdk" (the
//! Android SDK Manager), "tour"),
//! `missing_hint_xml(dep)` (a small card "X is not installed — How to install"), `palette_entries()` (tutorials and
//! installs for the command palette, bound to `help.open:...`), `missing_critical()`, `missing(dep)`.
#[path = "../help/mod.rs"]
pub mod helpcore;
/// The Dependencies tab: the list, the selection, the plans and their terminal.
#[path = "help_deps.rs"]
mod page;
/// The Android SDK Manager, a view of the Dependencies tab.
#[path = "help_sdk.rs"]
mod sdkman;
pub(crate) use page::dep_runs;

use crate::app;
use crate::rt;
use crate::term::{Launch, Session, State, TermView};
use crate::ui::{self, esc, find};
use helpcore::deps::{self, Dep, State as DepState, Status, DEPS, GROUPS};
use helpcore::distro::{self, Distro, Family};
use helpcore::text::{fill, t, TOUR};
use helpcore::topics::{self, Page, SECTIONS};
use raven::*;
use serde_json::json;
use page::{dep_row, installers_tick, render_deps, show_term, status_text};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// The red of the rail's badges.
const BADGE: (f32, f32, f32) = (1.0, 0.33, 0.44);
/// Below this window width the contents and the page of the tutorials take turns.
const NARROW: i32 = 760;

#[derive(Default)]
struct St {
    distro: Option<Distro>,
    status: HashMap<String, Status>,
    checking: bool,
    checked: bool,
    /// what runs once the check in progress ends
    after_check: Vec<Box<dyn FnOnce()>>,
    /// what runs after a partial check (by its number)
    after_some: HashMap<u64, Box<dyn FnOnce()>>,
    next_check: u64,
    pages: Vec<Page>,
    pages_lang: String,
    page: Option<String>,
    query: String,
    /// narrow windows: the contents are shown instead of the page
    toc_shown: bool,
    narrow: Option<bool>,
    /// the terminals of the installs, by run id (an item's key, or "_plan" for the selection)
    installers: HashMap<String, Arc<Session>>,
    runs: HashMap<String, page::Run>,
    next_run: u64,
    inst_shown: Option<String>,
    /// the items ticked for "Install the selected"
    selected: Vec<String>,
    /// the ticked options of an item (its key → option keys); none = its defaults
    opts: HashMap<String, Vec<String>>,
    /// the PHP extensions `php -m` reports (checklist key → present), read with each check of PHP
    php_ext: HashMap<String, bool>,
    /// script items whose script is shown
    scripts_open: HashSet<String>,
    /// the script of the plan in the confirmation (its Copy button)
    plan_script: String,
    term: Option<Rc<TermView>>,
    inst_sig: String,
    /// what open() asked for before the menu was shown
    pending: Option<String>,
    highlighted: Option<String>,
    tour: Option<usize>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    static HOST: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    static BOUND: Cell<bool> = const { Cell::new(false) };
    static SELF_CHECKED: Cell<bool> = const { Cell::new(false) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn root() -> Rid {
    ROOT.with(|r| {
        let id = r.get();
        if id != R_INVALID_ID && unsafe { Rwidget_is_valid(id) } == 0 {
            r.set(R_INVALID_ID);
        }
        r.get()
    })
}

fn w(name: &str) -> Rid {
    let r = root();
    if r == R_INVALID_ID {
        return R_INVALID_ID;
    }
    find(r, name)
}

fn headless() -> bool {
    crate::views::settings::local::env::headless()
}

/// The language of Help: "id" (default) or "en".
fn lang() -> String {
    if app::with(|a| a.setting_str("helpLang", "id")) == "en" {
        "en".into()
    } else {
        "id".into()
    }
}

fn tr(key: &str) -> &'static str {
    t(&lang(), key)
}

fn li(l: &str) -> usize {
    (l == "id") as usize
}

fn distro_info() -> Distro {
    if let Some(d) = st(|s| s.distro.clone()) {
        return d;
    }
    let d = distro::detect();
    st(|s| s.distro = Some(d.clone()));
    d
}

fn menu_title(key: &str) -> &'static str {
    crate::VIEWS.iter().find(|v| v.0 == key).map(|v| v.1).unwrap_or("")
}

fn welcome_done() -> bool {
    app::with(|a| a.store.setting("helpWelcomeDone")).and_then(|v| v.as_bool()).unwrap_or(false)
}

// ---------- public ----------

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    bind();
    HOST.with(|h| h.set(host));
    if root() == R_INVALID_ID {
        build(host);
    } else {
        load_pages(false);
        render_start();
        render_deps();
        render_toc();
    }
    if !st(|s| s.checked || s.checking) {
        check(None);
    }
    if let Some(p) = st(|s| s.pending.take()) {
        apply(&p);
    }
    if headless() && std::env::var("NEXIMUS_HELP_CHECK").is_ok() && !SELF_CHECKED.with(|c| c.replace(true)) {
        self_check();
    }
}

/// `NEXIMUS_HELP_CHECK=1 NEXIMUS_VIEW=help neximus --test`: checks this machine (read-only commands), then builds
/// every part of the menu once (both languages, every page, a search, the tour, a hint card) so that Raven reports
/// any XML mistake.
fn self_check() {
    let _ = distro_info();
    let t0 = std::time::Instant::now();
    let found = deps::check_all(&DEPS.iter().collect::<Vec<_>>());
    eprintln!("help: checked in {:.1}s", t0.elapsed().as_secs_f32());
    let php_ext = if found.get("php").is_some_and(|s| s.state.installed()) { deps::php_ext_status() } else { HashMap::new() };
    st(|s| {
        s.status.extend(found);
        s.php_ext = php_ext;
        s.checked = true;
    });
    for l in ["en", "id", "en"] {
        let before = lang();
        set_lang(l);
        if before == l {
            render_start();
            render_deps();
        }
        for (key, _) in topics::TOPICS {
            show_page(key);
        }
        search("docker install");
        search("");
        tour_go(0);
        tour_go(TOUR.len() - 1);
        tour_end();
        let host = w("help.start");
        ui::add_xml(host, &missing_hint_xml("docker"));
    }
    page::self_check();
    sdkman::self_check();
    let entries = palette_entries();
    let status = st(|s| s.status.clone());
    let mut missing: Vec<String> = DEPS.iter().filter(|d| status.get(d.key).is_some_and(|x| x.state != DepState::Ok)).map(|d| format!("{}={:?}", d.key, status[d.key].state)).collect();
    missing.sort();
    println!("help: {} deps ({} not ok: {}), {} pages, {} palette entries, {} critical missing", DEPS.len(), missing.len(), missing.join(" "), st(|s| s.pages.len()), entries.len(), missing_critical());
    for d in DEPS {
        if let Some(s) = status.get(d.key) {
            println!("help:   {:<28} {:?} {} {}", d.key, s.state, s.version, s.note);
        }
    }
}

/// The main action of the top bar: Help has none.
pub fn action() {}

/// How many Base items are missing (0 before the first check).
pub fn missing_critical() -> usize {
    st(|s| DEPS.iter().filter(|d| d.group == "base" && s.status.get(d.key).is_some_and(|x| x.state == DepState::Missing)).count())
}

/// Whether a dependency is missing: None before it was checked (or for an unknown key).
#[allow(dead_code)] // for other menus, with missing_hint_xml
pub fn missing(dep: &str) -> Option<bool> {
    st(|s| s.status.get(dep).filter(|x| x.state != DepState::Unknown).map(|x| x.state == DepState::Missing))
}

/// At startup (src/main.rs): checks this machine in the background, sets the badge of the rail, and shows the welcome
/// screen of Help when it was never dismissed ("helpWelcomeDone") or when a Base item is missing.
#[allow(dead_code)] // called from src/main.rs
pub fn first_start() {
    bind();
    if headless() {
        return;
    }
    check(Some(Box::new(|| {
        if !welcome_done() || missing_critical() > 0 {
            open("welcome");
        }
    })));
}

/// Shows Help at a topic: "dep:KEY" (the dependency, highlighted), "tutorial:KEY" (or just "KEY"), "deps", "sdk",
/// "tutorials", "welcome", "tour", "search:WORDS".
pub fn open(topic: &str) {
    bind();
    if topic == "tour" {
        return tour_go(0);
    }
    st(|s| s.pending = Some(topic.to_string()));
    crate::show_view("help");
}

/// For other menus (the AVD Manager): opens Help at Dependencies and installs these items as one plan in its
/// terminal (confirmed first), after a check of this machine when none was made yet.
pub fn install_deps(keys: &[&str], title: &str) {
    bind();
    let (keys, title): (Vec<String>, String) = (keys.iter().map(|k| k.to_string()).collect(), title.to_string());
    open("deps");
    let go = move || page::install_keys(keys, title);
    if st(|s| s.checked && !s.checking) {
        rt::later(0.2, go);
    } else {
        check(Some(Box::new(go)));
    }
}

/// A small card for another menu: "X is not installed — How to install", whose button opens Help at the item.
#[allow(dead_code)] // for other menus
pub fn missing_hint_xml(dep: &str) -> String {
    bind();
    let l = lang();
    let label = deps::dep(dep).map(|d| d.label.to_string()).unwrap_or_else(|| dep.to_string());
    format!(
        r#"<Border Class="card" Padding="10,8"><WrapBox Spacing="8"><Label Class="bad" Text="&#xf071;" Slot.VAlign="Center"/><Label Text="{}" Wrap="true" Slot.VAlign="Center"/><Button Text="{}" Style="Primary" OnClicked="help.open:dep:{}"/></WrapBox></Border>"#,
        esc(&fill(t(&l, "hint.missing"), &[("label", &label)])),
        esc(t(&l, "hint.how")),
        esc(dep)
    )
}

/// For the command palette: a tutorial entry per page and an install entry per dependency (label, action).
#[allow(dead_code)] // for src/views/palette.rs
pub fn palette_entries() -> Vec<(String, String)> {
    bind();
    let l = lang();
    load_pages(false);
    let mut v: Vec<(String, String)> = vec![(t(&l, "pal.deps").to_string(), "help.open:deps".into()), (t(&l, "pal.tour").to_string(), "help.open:tour".into()), (t(&l, "pal.welcome").to_string(), "help.open:welcome".into()), (t(&l, "pal.sdk").to_string(), "help.open:sdk".into())];
    for p in st(|s| s.pages.clone()) {
        if !p.body.is_empty() {
            v.push((fill(t(&l, "pal.tutorial"), &[("t", &p.title)]), format!("help.open:tutorial:{}", p.key)));
        }
    }
    for d in DEPS {
        v.push((fill(t(&l, "pal.install"), &[("label", d.label)]), format!("help.open:dep:{}", d.key)));
    }
    v
}

// ---------- building ----------

fn bind() {
    if BOUND.with(|b| b.replace(true)) {
        return;
    }
    rt::on_arg("help.open", |topic, _| {
        let topic = topic.to_string();
        // after the click (a dialog such as the palette closes first)
        rt::later(0.0, move || open(&topic));
    });
    rt::on_arg("help.lang", |l, _| {
        let l = l.to_string();
        rt::later(0.0, move || set_lang(&l));
    });
    rt::on("help.tour", || tour_go(0));
    rt::on("help.tour-next", || {
        rt::later(0.0, || tour_step(1));
    });
    rt::on("help.tour-back", || {
        rt::later(0.0, || tour_step(-1));
    });
    rt::on("help.tour-skip", || {
        rt::later(0.0, tour_end);
    });
    rt::on("help.check", || check(None));
    page::bind_actions();
    sdkman::bind_actions();
    // the Android SDK Manager (the Dependencies tab's header, the Android cards, the welcome screen's cards)
    rt::on("help.sdk", || {
        rt::later(0.0, || open("sdk"));
    });
    rt::on_arg("help.page", |key, _| {
        let key = key.to_string();
        rt::later(0.0, move || show_page(&key));
    });
    rt::on("help.contents", || {
        st(|s| s.toc_shown = true);
        layout();
    });
    rt::on("help.clear-search", || {
        rt::later(0.0, || {
            ui::set_input_text(w("help.q"), "");
            search("");
        });
    });
    rt::on("help.welcome-done", || {
        app::with(|a| a.store.set_setting("helpWelcomeDone", &json!(true)));
        crate::views::toast(tr("welcome.hidden"));
        rt::later(0.0, render_start);
    });
    rt::on_arg("help.tab", |i, _| set_tab(i.parse().unwrap_or(0)));
    // installers that end: their group is checked again; the window width decides the layout of the tutorials
    rt::every(0.5, || {
        installers_tick();
        sdkman::tick();
        if root() != R_INVALID_ID {
            let narrow = crate::views::settings::local::widgets::window_size().0 < NARROW;
            if st(|s| s.narrow.replace(narrow)) != Some(narrow) {
                layout();
                // the items lay out their name and state differently on a phone
                render_deps();
                render_start();
                sdkman::render();
            }
        }
        true
    });
}

/// A file of ui/ with its `{{key}}` marks replaced by Help's texts in language `l`.
fn ui_xml(file: &str, l: &str) -> String {
    let xml = crate::os::fs::read_to_string(crate::ui_dir().join(file)).unwrap_or_default();
    let re = regex::Regex::new(r"\{\{([a-z0-9.\-]+)\}\}").unwrap();
    re.replace_all(&xml, |c: &regex::Captures| esc(t(l, &c[1]))).into_owned()
}

fn build(host: Rid) {
    let l = lang();
    let r = widget_from_xml(&ui_xml("help.xml", &l));
    if r == R_INVALID_ID {
        return;
    }
    unsafe { Rwidget_add_child(host, r) };
    ROOT.with(|x| x.set(r));
    let term = TermView::new(w("help.term"));
    st(|s| {
        s.term = Some(term);
        s.narrow = None;
    });
    ui::on_text_changed(w("help.q"), |q| search(&q));
    // the search box fits a phone: 300 px, or the width of the window less the margins of the panel
    crate::views::responsive::on_width(|width| {
        let q = w("help.q");
        if q != R_INVALID_ID && unsafe { Rwidget_is_valid(q) } != 0 {
            ui::set_attr(q, "Width", &format!("{:.0}", (width - 72.0).clamp(160.0, 300.0)));
        }
    });
    ui::on_check(w("help.deps.missing"), |_| render_deps());
    for code in ["id", "en"] {
        ui::set_attr(w(&format!("help.lang-{code}")), "Style", if code == l { "Primary" } else { "Default" });
    }
    load_pages(true);
    render_start();
    render_deps();
    render_toc();
    sdkman::build(&l);
    let (page, query) = st(|s| (s.page.clone(), s.query.clone()));
    if !query.is_empty() {
        ui::set_input_text(w("help.q"), &query);
        search(&query);
    } else {
        show_page(page.as_deref().unwrap_or("intro"));
        if page.is_none() {
            // nothing chosen yet: narrow windows start on the contents
            st(|s| s.toc_shown = true);
        }
    }
    layout();
    // the installer shown before a rebuild (language switch) keeps its terminal
    if let Some(k) = st(|s| s.inst_shown.clone()) {
        show_term(&k);
    }
}

fn set_lang(l: &str) {
    let l = if l == "en" { "en" } else { "id" };
    if l == lang() {
        return;
    }
    app::with(|a| a.store.set_setting("helpLang", &json!(l)));
    let r = root();
    let tab = if r != R_INVALID_ID { unsafe { Rtab_view_get_active(w("help.tabs")) } } else { 0 };
    if r != R_INVALID_ID {
        if let Some(t) = st(|s| s.term.take()) {
            t.attach(None);
        }
        unsafe { Rwidget_destroy(r) };
        ROOT.with(|x| x.set(R_INVALID_ID));
    }
    let host = HOST.with(|h| h.get());
    if host != R_INVALID_ID {
        build(host);
        set_tab(tab.max(0));
    }
    if let Some(i) = st(|s| s.tour) {
        tour_go(i);
    }
}

fn set_tab(i: i32) {
    let tabs = w("help.tabs");
    if tabs != R_INVALID_ID {
        unsafe { Rtab_view_set_active(tabs, i) };
    }
}

/// What open() asked for, once the menu is shown.
fn apply(topic: &str) {
    let topic = topic.trim();
    if let Some(key) = topic.strip_prefix("dep:") {
        set_tab(1);
        sdkman::close();
        if st(|s| s.status.get(key).is_some_and(|x| x.state == DepState::Ok)) {
            unsafe { Rcheckbox_set_checked(w("help.deps.missing"), 0) };
        }
        st(|s| s.highlighted = Some(key.to_string()));
        render_deps();
        let key = key.to_string();
        rt::later(0.1, move || {
            let card = w(&format!("help.dep:{key}"));
            if card != R_INVALID_ID {
                unsafe { Rwidget_scroll_into_view(card) };
            }
        });
        return;
    }
    if let Some(q) = topic.strip_prefix("search:") {
        ui::set_input_text(w("help.q"), q);
        return search(q);
    }
    match topic {
        "" | "welcome" | "start" => set_tab(0),
        "deps" | "dependencies" => {
            set_tab(1);
            sdkman::close();
        }
        "sdk" | "android-sdk-manager" => {
            set_tab(1);
            sdkman::open();
        }
        "tutorials" | "guide" | "contents" => {
            set_tab(2);
            st(|s| s.toc_shown = true);
            layout();
        }
        _ => {
            let key = topic.strip_prefix("tutorial:").unwrap_or(topic);
            set_tab(2);
            show_page(key);
        }
    }
}

// ---------- the check ----------

/// Checks every dependency off the UI thread, then renders; `then` runs after.
fn check(then: Option<Box<dyn FnOnce()>>) {
    check_some(None, then);
}

/// The same for some dependencies only (`only`).
fn check_some(only: Option<Vec<&'static Dep>>, then: Option<Box<dyn FnOnce()>>) {
    if headless() {
        return;
    }
    let full = only.is_none();
    let mut then = then;
    if full {
        if let Some(f) = then.take() {
            st(|s| s.after_check.push(f));
        }
        if st(|s| s.checking) {
            return;
        }
        st(|s| s.checking = true);
    }
    let _ = distro_info();
    render_progress();
    if full {
        crate::views::rowfx::spin(root(), "help.deps.again", tr("deps.checking"));
    }
    let list: Vec<&'static Dep> = only.unwrap_or_else(|| DEPS.iter().collect());
    let id = st(|s| {
        s.next_check += 1;
        if let Some(f) = then {
            s.after_some.insert(s.next_check, f);
        }
        s.next_check
    });
    std::thread::spawn(move || {
        let mut found = deps::check_all(&list);
        pretend(&mut found);
        // PHP's extensions, with each check of PHP (none when it is not there)
        let php_ext = list.iter().any(|d| d.key == "php").then(|| if found.get("php").is_some_and(|s| s.state.installed()) { deps::php_ext_status() } else { HashMap::new() });
        rt::post(move || {
            let after = st(|s| {
                s.status.extend(found);
                if let Some(x) = php_ext {
                    s.php_ext = x;
                }
                if full {
                    s.checking = false;
                    s.checked = true;
                    std::mem::take(&mut s.after_check)
                } else {
                    s.after_some.remove(&id).into_iter().collect()
                }
            });
            update_badge();
            render_start();
            render_deps();
            if full {
                crate::views::rowfx::spun("help.deps.again", true);
            }
            for f in after {
                f();
            }
        });
    });
}

/// Development hook for screenshots of the install flow (with NEXIMUS_DEPS_DRY_RUN): NEXIMUS_DEPS_PRETEND_MISSING=
/// "java,android-sdk=incomplete" reports those items as missing (with that note) whatever this machine has.
fn pretend(found: &mut HashMap<String, Status>) {
    let Ok(spec) = std::env::var("NEXIMUS_DEPS_PRETEND_MISSING") else { return };
    for part in spec.split(',').filter(|p| !p.is_empty()) {
        let (key, note) = part.split_once('=').unwrap_or((part, ""));
        if let Some(s) = found.get_mut(key) {
            *s = Status { state: DepState::Missing, note: note.to_string(), ..Status::default() };
        }
    }
}

fn update_badge() {
    let n = missing_critical();
    crate::views::rail::set_badge("help", &if n > 0 { n.to_string() } else { String::new() }, BADGE);
    crate::views::rail::changed();
}

fn render_progress() {
    let b = w("help.deps.again");
    if b == R_INVALID_ID {
        return;
    }
    let checking = st(|s| s.checking);
    ui::set_attr(b, "Enabled", if checking { "false" } else { "true" });
    ui::set_text(b, tr(if checking { "deps.checking" } else { "deps.again" }));
}

// ---------- start: welcome and critical checks ----------

fn render_start() {
    let host = w("help.start");
    if host == R_INVALID_ID {
        return;
    }
    let l = lang();
    ui::clear(host);
    ui::add_xml(
        host,
        &format!(
            r#"<Border Class="card" Padding="16"><VBox Spacing="8"><Label Class="title" Font="fonts/Exo2-SemiBold.ttf" Wrap="true" Text="{}"/><Label Wrap="true" Text="{}"/></VBox></Border>"#,
            esc(t(&l, "welcome.title")),
            esc(t(&l, "welcome.text"))
        ),
    );
    // the critical checks
    let (status, checked) = st(|s| (s.status.clone(), s.checked));
    let n = missing_critical();
    let summary = if headless() {
        t(&l, "deps.headless").to_string()
    } else if !checked {
        t(&l, "deps.checking").to_string()
    } else if n == 0 {
        t(&l, "welcome.allgood").to_string()
    } else {
        fill(t(&l, "welcome.missing"), &[("n", &n.to_string())])
    };
    let mut rows = String::new();
    for d in DEPS.iter().filter(|d| d.group == "base") {
        let s = status.get(d.key).cloned().unwrap_or_default();
        rows += &dep_row(d, &s, &l, true);
    }
    ui::add_xml(
        host,
        &format!(
            r#"<Border Class="card" Padding="14"><VBox Spacing="8"><WrapBox Spacing="10"><Label Text="{}" TextSize="15" Slot.VAlign="Center"/><Label Class="{}" Text="{}" Slot.VAlign="Center"/></WrapBox><Label Class="muted" Wrap="true" Text="{}"/><VBox Spacing="4">{rows}</VBox></VBox></Border>"#,
            esc(t(&l, "welcome.critical")),
            if checked && n == 0 {
                "good"
            } else if checked {
                "bad"
            } else {
                "dim"
            },
            esc(&summary),
            esc(t(&l, "welcome.critical.note")),
        ),
    );
    // where to go next
    let buttons = [
        ("start.deps", "help.tab:1"),
        ("start.guide", "help.open:tutorials"),
        ("start.first", "help.open:tutorial:first-agent"),
        ("start.trouble", "help.open:tutorial:troubleshooting"),
        ("start.keys", "help.open:tutorial:shortcuts"),
        ("start.vps", "help.open:tutorial:vps-setup"),
    ];
    let mut b = format!(r#"<Button Text="{}" Style="Primary" OnClicked="help.tour"/>"#, esc(t(&l, "tour")));
    for (k, a) in buttons {
        b += &format!(r#"<Button Text="{}" OnClicked="{a}"/>"#, esc(t(&l, k)));
    }
    if !welcome_done() {
        b += &format!(r#"<Button Text="{}" Style="Flat" OnClicked="help.welcome-done"/>"#, esc(t(&l, "welcome.dontshow")));
    }
    ui::add_xml(host, &format!(r#"<Border Class="card" Padding="14"><VBox Spacing="8"><Label Text="{}" TextSize="15"/><WrapBox Spacing="8">{b}</WrapBox></VBox></Border>"#, esc(t(&l, "start.next"))));
}

// ---------- tutorials ----------

fn load_pages(force: bool) {
    let l = lang();
    if !force && st(|s| s.pages_lang == l && !s.pages.is_empty()) && std::env::var("NEXIMUS_DEV").is_err() {
        return;
    }
    let pages = topics::load(&crate::ui_dir().join("help"), &l);
    st(|s| {
        s.pages = pages;
        s.pages_lang = l;
    });
}

fn render_toc() {
    let toc = w("help.toc");
    if toc == R_INVALID_ID {
        return;
    }
    let l = lang();
    let (pages, current) = st(|s| (s.pages.clone(), s.page.clone()));
    ui::clear(toc);
    ui::add_xml(toc, &format!(r#"<Label Text="{}" TextSize="15" Slot.Padding="4,2,0,4"/>"#, esc(t(&l, "guide.contents"))));
    for (key, en, id) in SECTIONS {
        let items: Vec<&Page> = pages.iter().filter(|p| p.section == *key && !p.body.is_empty()).collect();
        if items.is_empty() {
            continue;
        }
        ui::add_xml(toc, &format!(r#"<Label Class="dim" Text="{}" Slot.Padding="4,10,0,2"/>"#, esc(if l == "id" { id } else { en })));
        for p in items {
            let on = current.as_deref() == Some(p.key.as_str());
            ui::add_xml(
                toc,
                &format!(r#"<Button Name="help.toc:{k}" Text="{t}" Style="{s}" Tooltip="{tip}" OnClicked="help.page:{k}"/>"#, k = esc(&p.key), t = esc(&p.title), s = if on { "Primary" } else { "Flat" }, tip = esc(&p.summary)),
            );
        }
    }
}

fn show_page(key: &str) {
    load_pages(false);
    let l = lang();
    let Some(page) = st(|s| s.pages.iter().find(|p| p.key == key).cloned()) else { return };
    st(|s| {
        s.page = Some(key.to_string());
        s.toc_shown = false;
        s.query.clear();
    });
    let label = w("help.read");
    if label == R_INVALID_ID {
        return;
    }
    ui::visible(w("help.results"), false);
    ui::visible(label, true);
    let body = if page.body.is_empty() { format!("# {}\n\n{}", page.title, t(&l, "guide.notwritten")) } else { page.body.clone() };
    ui::set_text(label, &body);
    let note = if page.lang != l && !page.body.is_empty() { t(&l, if page.lang == "en" { "guide.fallback" } else { "guide.fallback.en" }) } else { "" };
    ui::set_text(w("help.read-note"), note);
    let q = w("help.q");
    if !ui::input_text(q).is_empty() {
        ui::set_input_text(q, "");
    }
    unsafe { Rscroll_box_set_offset(w("help.read-scroll"), 0.0, 0.0) };
    render_toc();
    layout();
}

fn search(q: &str) {
    let q = q.trim().to_string();
    if root() == R_INVALID_ID {
        return;
    }
    if q.is_empty() {
        if !st(|s| std::mem::take(&mut s.query)).is_empty() {
            let page = st(|s| s.page.clone()).unwrap_or_else(|| "intro".into());
            show_page(&page);
        }
        return;
    }
    st(|s| s.query = q.clone());
    load_pages(false);
    let l = lang();
    set_tab(2);
    let hits = st(|s| topics::search(&s.pages, &q));
    let ql = q.to_lowercase();
    let dep_hits: Vec<&Dep> = DEPS.iter().filter(|d| ql.split_whitespace().all(|x| d.label.to_lowercase().contains(x) || d.key.contains(x))).take(6).collect();
    let results = w("help.results");
    ui::clear(results);
    let head = if hits.is_empty() && dep_hits.is_empty() { fill(t(&l, "guide.noresults"), &[("q", &q)]) } else { fill(t(&l, "guide.results"), &[("n", &(hits.len() + dep_hits.len()).to_string()), ("q", &q)]) };
    ui::add_xml(results, &format!(r#"<WrapBox Spacing="8"><Label Text="{}" TextSize="15" Slot.VAlign="Center"/><Button Text="{}" Style="Flat" OnClicked="help.clear-search"/></WrapBox>"#, esc(&head), esc(t(&l, "guide.clear"))));
    if !dep_hits.is_empty() {
        let status = st(|s| s.status.clone());
        let mut chips = String::new();
        for d in dep_hits {
            let s = status.get(d.key).cloned().unwrap_or_default();
            let (icon, _, _) = status_text(d, &s, &l);
            chips += &format!(r#"<Button Text="{}" OnClicked="help.open:dep:{}"/>"#, esc(&format!("{icon}  {}", d.label)), d.key);
        }
        ui::add_xml(results, &format!(r#"<WrapBox Spacing="6">{chips}</WrapBox>"#));
    }
    for h in hits.iter().take(40) {
        ui::add_xml(
            results,
            &format!(
                r#"<Border Class="card" Padding="10,8"><VBox Spacing="4"><Button Text="{}" Style="Flat" OnClicked="help.page:{}" Slot.HAlign="Left"/><Label Class="dim" Wrap="true" Text="{}" Slot.Padding="8,0,0,0"/></VBox></Border>"#,
                esc(&h.title),
                esc(&h.key),
                esc(&h.snippet)
            ),
        );
    }
    ui::visible(results, true);
    ui::visible(w("help.read"), false);
    ui::set_text(w("help.read-note"), "");
    unsafe { Rscroll_box_set_offset(w("help.read-scroll"), 0.0, 0.0) };
    st(|s| s.toc_shown = false);
    layout();
}

/// Wide windows: contents and page side by side. Narrow ones: one or the other, with a "Contents" button.
fn layout() {
    if root() == R_INVALID_ID {
        return;
    }
    let narrow = st(|s| s.narrow).unwrap_or_else(|| crate::views::settings::local::widgets::window_size().0 < NARROW);
    let toc = st(|s| s.toc_shown);
    ui::visible(w("help.toc-pane"), !narrow || toc);
    ui::visible(w("help.read-pane"), !narrow || !toc);
    ui::visible(w("help.toc-btn"), narrow && !toc);
    ui::set_attr(w("help.toc-pane"), "Slot.Fill", if narrow { "1" } else { "0" });
}

// ---------- the tour ----------

fn tour_go(i: usize) {
    bind();
    let i = i.min(TOUR.len() - 1);
    st(|s| s.tour = Some(i));
    let step = &TOUR[i];
    crate::show_view(step.view);
    let l = lang();
    let window = app::window();
    let old = find(window, "help.tour");
    if old != R_INVALID_ID {
        unsafe { Rwidget_destroy(old) };
    }
    let toast = find(window, "toast");
    if toast == R_INVALID_ID {
        return;
    }
    let overlay = unsafe { Rwidget_get_parent(toast) };
    let last = i + 1 == TOUR.len();
    let back = if i > 0 { format!(r#"<Button Text="{}" OnClicked="help.tour-back"/>"#, esc(t(&l, "tour.back"))) } else { String::new() };
    let extra = if step.text[0].contains("Ctrl+K") { r#"<Button Text="Ctrl+K" Style="Flat" OnClicked="palette.open"/>"# } else { "" };
    let xml = format!(
        r#"<Border Name="help.tour" Class="panel" Padding="16" MaxWidth="400" Slot.HAlign="Right" Slot.VAlign="Bottom" Slot.Padding="12,12,16,16">
  <VBox Spacing="10">
    <HBox Spacing="8"><Label Class="dim" Text="{step}" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="&#xf00d;" Style="Flat" Tooltip="{skip}" OnClicked="help.tour-skip"/></HBox>
    <Label Text="{title}" TextSize="17" Wrap="true"/>
    <Label Wrap="true" Markdown="true" Text="{text}"/>
    <WrapBox Spacing="8"><Button Text="{skip}" Style="Flat" OnClicked="help.tour-skip"/>{extra}{back}<Button Text="{next}" Style="Primary" OnClicked="help.tour-next"/></WrapBox>
  </VBox>
</Border>"#,
        step = esc(&fill(t(&l, "tour.step"), &[("i", &(i + 1).to_string()), ("n", &TOUR.len().to_string())])),
        skip = esc(t(&l, "tour.skip")),
        title = esc(step.title[li(&l)]),
        text = esc(step.text[li(&l)]),
        next = esc(t(&l, if last { "tour.finish" } else { "tour.next" })),
    );
    ui::add_xml(overlay, &xml);
}

fn tour_step(by: i32) {
    let Some(i) = st(|s| s.tour) else { return };
    let next = i as i32 + by;
    if next < 0 {
        return;
    }
    if next as usize >= TOUR.len() {
        return tour_end();
    }
    tour_go(next as usize);
}

fn tour_end() {
    st(|s| s.tour = None);
    let old = find(app::window(), "help.tour");
    if old != R_INVALID_ID {
        unsafe { Rwidget_destroy(old) };
    }
}

/// How to install Help's dependency `key` on this machine: the command for its distro (e.g. "sudo apt install
/// qemu-utils"), or the package names per distro when there is no command. For other menus' "missing" hints.
pub fn install_hint(key: &str) -> String {
    static LOCAL: std::sync::OnceLock<Distro> = std::sync::OnceLock::new();
    let Some(d) = deps::dep(key) else { return key.to_string() };
    let distro = LOCAL.get_or_init(distro::detect);
    match deps::install_cmd(d, distro) {
        Some(c) => c.shown,
        None => package_hint(key),
    }
}

/// The package names of Help's dependency `key` for every distro ("Arch: x · Debian / Ubuntu: y ..."): for a
/// server whose distro is not known here.
pub fn package_hint(key: &str) -> String {
    let names = deps::dep(key).map(deps::package_names).unwrap_or_default();
    if names.is_empty() { format!("install {key}") } else { names }
}
