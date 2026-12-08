//! The Services menu: systemd services (and timers) of this machine or a saved SSH server. Start, stop, restart,
//! enable / disable / unmask, status and logs (followed live), a unit file from a form or as text, delete your own.
//! Ported from legacy/public/js/linux.js (services) and legacy/server/linux.js.
#[path = "../linux/mod.rs"]
pub mod linux;

use crate::app;
use crate::ui::{self, find};
use linux::host::Host;
use linux::systemd::{self, Service, Timer, UnitForm};
use linux::widgets::{self, Armed};
use linux::{bar, shq};
use super::rowfx;
use crate::views::bulk::{self, Action, List, Worker};
use crate::views::sort::{self, Mode};
use raven::*;
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

const FILTERS: &[(&str, &str)] = &[("all", "All"), ("running", "Running"), ("failed", "Failed"), ("enabled", "At boot"), ("custom", "Yours")];

#[derive(Default)]
struct Svc {
    root: Rid,
    list: Vec<Service>,
    timers: Vec<Timer>,
    /// 0 system, 1 user, 2 system timers, 3 user timers
    scope: usize,
    filter: String,
    query: String,
    loaded: Option<String>,
    loading: bool,
    error: Option<String>,
    note: String,
    pending: HashSet<String>,
    /// the names in the order the table shows them
    shown: Vec<String>,
    sort: Option<(i32, bool)>,
    selected: Option<String>,
    /// the column of the full row each column on screen shows
    colmap: Vec<usize>,
    /// the skeleton rows are up (while the first list loads)
    skel: bool,
}

thread_local! {
    static S: RefCell<Svc> = RefCell::new(Svc { filter: "all".into(), ..Default::default() });
    static ARMED: Armed = const { Armed::new() };
}

fn st<R>(f: impl FnOnce(&mut Svc) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(st(|s| s.root), name)
}

fn user_scope() -> bool {
    st(|s| s.scope == 1 || s.scope == 3)
}

fn timers_mode() -> bool {
    st(|s| s.scope >= 2)
}

fn key() -> String {
    format!("{}|{}", bar::selected(), st(|s| s.scope))
}

/// Builds the menu into `host` the first time, refreshes it after.
pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        build(host);
    }
    linux::monitor::start();
    if widgets::sync_mode() && !bar::connected() {
        // the dialogs are built on demand: in the test mode, build each once so its XML is checked too
        for f in ["services-dialog.xml", "cron-dialog.xml", "monitor-alerts.xml"] {
            let wd = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join(f).to_string_lossy()).as_ptr()) };
            eprintln!("linux-test: {f} {}", if wd == R_INVALID_ID { "FAILED" } else { "built" });
            unsafe { Rwidget_destroy(wd) };
        }
        bar::connect();
    }
    let k = key();
    if bar::connected() && st(|s| s.loaded.as_deref() != Some(&k)) {
        refresh();
    } else {
        render();
    }
}

/// The main action of the top bar: this menu has its own "+ New service" button, the same thing.
pub fn action() {
    open_dialog(None);
}

fn build(host: Rid) {
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("services.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    let saved_scope = app::with(|a| a.setting_str("nativeSvcScope", "0")).parse::<usize>().unwrap_or(0).min(3);
    let saved_filter = app::with(|a| a.setting_str("nativeSvcFilter", "all"));
    st(|s| {
        s.root = root;
        s.scope = saved_scope;
        s.filter = if FILTERS.iter().any(|f| f.0 == saved_filter) { saved_filter } else { "all".into() };
    });
    bar::register("svc", render, refresh, reset);
    bar::wire(root, "svc");
    unsafe { Rcombo_box_set_selected(w("svc.scope"), saved_scope as i32) };
    widgets::on_combo(w("svc.scope"), |i| {
        st(|s| s.scope = i.clamp(0, 3) as usize);
        app::with(|a| a.store.set_setting("nativeSvcScope", &serde_json::json!(i.to_string())));
        reset();
        refresh();
    });
    ui::on_text_changed(w("svc.search"), |t| {
        st(|s| s.query = t);
        render();
    });
    // the sort dropdown; a click on a column header sorts by that column until another order is picked here
    sort::add_to_with(w("svc.sortbox"), SORT_KEY, &SORT_MODES, &[(Mode::Status, "Running first"), (Mode::Kind, "At boot")], || {
        st(|s| s.sort = None);
        for t in ["svc.table", "svc.timers"] {
            unsafe { Rtable_sort(w(t), -1, 0) };
        }
        st(|s| s.sort = None);
        render();
    });
    widgets::on_click(w("svc.refresh"), refresh);
    widgets::on_click(w("svc.new"), || open_dialog(None));
    let color: widgets::ColorFn = Box::new(|row, col| {
        if col == 0 {
            return bulk::check_rgb(BULK_S, row);
        }
        let name = st(|s| s.shown.get(row).cloned())?;
        let svc = st(|s| s.list.iter().find(|x| x.name == name).cloned())?;
        match st(|s| s.colmap.get(col).copied())? {
            1 => Some(widgets::status_rgb(active_kind(&svc.active))),
            3 => Some(widgets::status_rgb(boot_kind(&svc.state))),
            _ => None,
        }
    });
    widgets::table_init(
        w("svc.table"),
        Some(color),
        Some(Box::new(|col, desc| {
            st(|s| s.sort = if col < 0 { None } else { Some((col, desc)) });
            render();
        })),
        Some(Box::new(|row| {
            if !bulk::table_click(BULK_S) {
                select_row(row);
            }
        })),
        Some(Box::new(|row| {
            if bulk::table_toggled() {
                return;
            }
            let name = st(|s| s.shown.get(row as usize).cloned());
            if let Some(svc) = name.and_then(|n| st(|s| s.list.iter().find(|x| x.name == n).cloned())) {
                if !svc.template {
                    show_status(&svc.name);
                }
            }
        })),
    );
    let tcolor: widgets::ColorFn = Box::new(|row, col| {
        if col == 0 {
            return bulk::check_rgb(BULK_T, row);
        }
        let name = st(|s| s.shown.get(row).cloned())?;
        let t = st(|s| s.timers.iter().find(|x| x.name == name).cloned())?;
        match st(|s| s.colmap.get(col).copied())? {
            1 => Some(widgets::status_rgb(active_kind(&t.active))),
            5 => Some(widgets::status_rgb(boot_kind(&t.state))),
            _ => None,
        }
    });
    widgets::table_init(
        w("svc.timers"),
        Some(tcolor),
        Some(Box::new(|col, desc| {
            st(|s| s.sort = if col < 0 { None } else { Some((col, desc)) });
            render();
        })),
        Some(Box::new(|row| {
            if !bulk::table_click(BULK_T) {
                select_row(row);
            }
        })),
        Some(Box::new(|row| {
            if bulk::table_toggled() {
                return;
            }
            if let Some(n) = st(|s| s.shown.get(row as usize).cloned()) {
                show_status(&n);
            }
        })),
    );
    // right-click a row: its actions (the same as the buttons under the table)
    rowfx::table_menu(w("svc.table"), |row| row_menu(row));
    rowfx::table_menu(w("svc.timers"), |row| row_menu(row));
    // the bulk selection: a check column in each table, the bar above them (after the menus: they keep working)
    register_bulk();
    bulk::table(BULK_S, w("svc.table"));
    bulk::table(BULK_T, w("svc.timers"));
    crate::rt::on_arg("svc.ctx", |arg, _| {
        let Some((act, name)) = arg.split_once('|') else { return };
        context_action(act, name);
    });
    for (act, name) in [("start", "svc.a.start"), ("stop", "svc.a.stop"), ("restart", "svc.a.restart"), ("enable", "svc.a.enable"), ("disable", "svc.a.disable"), ("unmask", "svc.a.unmask")] {
        widgets::on_click(w(name), move || {
            if let Some(n) = st(|s| s.selected.clone()) {
                unit_action(&n, act);
            }
        });
    }
    widgets::on_click(w("svc.a.logs"), || {
        if let Some(n) = st(|s| s.selected.clone()) {
            show_status(&n);
        }
    });
    widgets::on_click(w("svc.a.edit"), || {
        if let Some(n) = st(|s| s.selected.clone()) {
            open_dialog(Some(n));
        }
    });
    widgets::on_click(w("svc.a.delete"), || {
        if let Some(n) = st(|s| s.selected.clone()) {
            remove(&n);
        }
    });
}

/// The right-click menu of a row: what the buttons of the selected service do.
fn row_menu(row: i32) -> rowfx::Items {
    let Some(name) = st(|s| s.shown.get(row as usize).cloned()) else { return Vec::new() };
    let timers = timers_mode();
    let (active, state, custom, template) = if timers {
        let t = st(|s| s.timers.iter().find(|x| x.name == name).cloned()).unwrap_or_default();
        (t.active, t.state, t.custom, false)
    } else {
        let s = st(|s| s.list.iter().find(|x| x.name == name).cloned()).unwrap_or_default();
        (s.active, s.state, s.custom, s.template)
    };
    let busy = st(|s| s.pending.contains(&name));
    let on = matches!(active.as_str(), "active" | "activating" | "reloading");
    let a = |act: &str, ok: bool| if ok && !busy { format!("svc.ctx:{act}|{name}") } else { String::new() };
    let mut items = vec![rowfx::item(systemd::short_name(&name), String::new()), rowfx::sep()];
    if !template {
        if on {
            items.push(rowfx::item("\u{f04d}  Stop", a("stop", true)));
            items.push(rowfx::item("\u{f021}  Restart", a("restart", true)));
        } else {
            items.push(rowfx::item("\u{f04b}  Start", a("start", true)));
        }
    }
    if state == "disabled" {
        items.push(rowfx::item("Enable at boot", a("enable", true)));
    }
    if state == "enabled" {
        items.push(rowfx::item("Disable at boot", a("disable", true)));
    }
    if state == "masked" {
        items.push(rowfx::item("Unmask", a("unmask", true)));
    }
    items.push(rowfx::sep());
    if !template {
        items.push(rowfx::item("Status & logs", a("logs", true)));
    }
    if !timers {
        items.push(rowfx::item("\u{f040}  Edit…", a("edit", true)));
    }
    items.push(rowfx::item("Copy the name", format!("svc.ctx:copy|{name}")));
    if custom && !timers {
        items.push(rowfx::sep());
        items.push(rowfx::item("\u{f1f8}  Delete…", a("delete", true)));
    }
    items
}

fn context_action(act: &str, name: &str) {
    match act {
        "copy" => {
            ui::clipboard_set(name);
            crate::views::toast(&format!("Copied {name}"));
        }
        "logs" => show_status(name),
        "edit" => open_dialog(Some(name.to_string())),
        "delete" => {
            let short = systemd::short_name(name).to_string();
            if widgets::confirm(&format!("Delete {short}?"), &format!("{name} is stopped, disabled and its unit file removed from this server.")) {
                // (the button asks with a second click; the menu has asked already)
                ARMED.with(|a| a.fire(name));
                remove(name);
            }
        }
        "start" => unit_action(name, "start"),
        "stop" => unit_action(name, "stop"),
        "restart" => unit_action(name, "restart"),
        "enable" => unit_action(name, "enable"),
        "disable" => unit_action(name, "disable"),
        "unmask" => unit_action(name, "unmask"),
        _ => {}
    }
}

fn select_row(row: i32) {
    let name = st(|s| s.shown.get(row as usize).cloned());
    st(|s| s.selected = name);
    render_actions();
}

fn reset() {
    st(|s| {
        s.list.clear();
        s.timers.clear();
        s.loaded = None;
        s.error = None;
        s.note.clear();
        s.selected = None;
    });
}

fn active_kind(active: &str) -> &'static str {
    match active {
        "active" => "good",
        "failed" => "bad",
        "activating" | "deactivating" | "reloading" => "warn",
        _ => "off",
    }
}

fn boot_kind(state: &str) -> &'static str {
    match state {
        "enabled" => "good",
        "masked" => "bad",
        _ => "off",
    }
}

fn test_filter(f: &str, s: &Service) -> bool {
    match f {
        "running" => s.active == "active",
        "failed" => s.active == "failed",
        "enabled" => s.state == "enabled",
        "custom" => s.custom,
        _ => true,
    }
}

fn test_timer(f: &str, t: &Timer) -> bool {
    match f {
        "running" => t.active == "active",
        "failed" => t.active == "failed",
        "enabled" => t.state == "enabled",
        "custom" => t.custom,
        _ => true,
    }
}

// ---------- loading ----------

pub type Listing = (Vec<Service>, Vec<Timer>, String);

fn refresh() {
    let status = bar::status();
    if !status.connected || !status.info.systemd {
        return render();
    }
    if st(|s| s.loading) {
        return;
    }
    st(|s| s.loading = true);
    rowfx::spin(st(|s| s.root), "svc.refresh", "");
    let k = key();
    render();
    let user = user_scope();
    let timers = timers_mode();
    widgets::task(
        &bar::selected(),
        move |h| list_units(h, user, timers),
        move |r| {
            st(|s| s.loading = false);
            rowfx::spun("svc.refresh", r.is_ok());
            if key() != k {
                return render();
            }
            match r {
                Ok((list, timers, note)) => st(|s| {
                    s.list = list;
                    s.timers = timers;
                    s.note = note;
                    s.loaded = Some(k);
                    s.error = None;
                }),
                Err(e) => st(|s| s.error = Some(e)),
            }
            render();
        },
    );
}

/// The services (or the timers) of a scope, and a note when the user manager seems not to run. For this menu and
/// the web version.
pub fn list_units(h: &Host, user: bool, timers: bool) -> linux::host::Result<Listing> {
    if timers {
        let admin = h.sh(&format!("echo {}", systemd::unit_dir(user)), false, None, Duration::from_secs(10))?.stdout.trim().to_string();
        let res = ctl_read(h, user, &systemd::timers_script(user), Duration::from_secs(30))?;
        Ok((Vec::new(), systemd::parse_timers(&res.stdout, &admin), String::new()))
    } else {
        let res = ctl_read(h, user, &systemd::list_script(user), Duration::from_secs(30))?;
        let body = res.stdout.replace("@@FILES@@", "").replace("@@CUSTOM@@", "");
        if user && body.trim().is_empty() {
            return Ok((Vec::new(), Vec::new(), "No user services. The user systemd manager may not be running for this SSH session (it needs a login session or `loginctl enable-linger`).".to_string()));
        }
        Ok((systemd::parse_services(&res.stdout), Vec::new(), String::new()))
    }
}

/// systemctl as the SSH user first (reading needs no root); without a D-Bus system bus only root can talk to systemd.
pub fn ctl_read(h: &Host, user: bool, script: &str, timeout: Duration) -> linux::host::Result<linux::host::Output> {
    let res = h.sh(script, false, None, timeout)?;
    if !user && res.stderr.contains("Failed to connect to bus") && !h.info.root {
        return h.sh(script, true, None, timeout);
    }
    Ok(res)
}

// ---------- drawing ----------

fn render() {
    let root = st(|s| s.root);
    if root == R_INVALID_ID {
        return;
    }
    let ok = bar::render(root, "svc", w("svc.main"), |i| i.systemd, "This server does not run systemd, so there are no services to manage here. (Cron Jobs still works.)");
    if !ok {
        return;
    }
    let timers = timers_mode();
    ui::set_text(w("svc.new"), if user_scope() { "+ New user service" } else { "+ New service" });
    ui::visible(w("svc.new"), !timers);
    ui::visible(w("svc.table"), !timers);
    ui::visible(w("svc.timers"), timers);
    // the filter chips, with their counts
    let filters = w("svc.filters");
    ui::clear(filters);
    let (filter, list, tlist) = st(|s| (s.filter.clone(), s.list.clone(), s.timers.clone()));
    for (k, label) in FILTERS {
        let n = if timers { tlist.iter().filter(|t| test_timer(k, t)).count() } else { list.iter().filter(|s| test_filter(k, s)).count() };
        let b = ui::add_xml(filters, &format!(r#"<Button Text="{} {}" Style="{}"/>"#, label, n, if filter == *k { "Primary" } else { "Flat" }));
        let k = k.to_string();
        widgets::on_click(b, move || {
            let f = st(|s| if s.filter == k && k != "all" { "all".to_string() } else { k.clone() });
            st(|s| s.filter = f.clone());
            app::with(|a| a.store.set_setting("nativeSvcFilter", &serde_json::json!(f)));
            // drawn again after the click: the chips are rebuilt
            crate::rt::later(0.0, render);
        });
    }
    let note = st(|s| s.note.clone());
    ui::set_text(w("svc.note"), &note);
    ui::visible(w("svc.note"), !note.is_empty());

    let (error, loading, loaded, query) = st(|s| (s.error.clone(), s.loading, s.loaded.clone(), s.query.to_lowercase()));
    let terms: Vec<&str> = query.split_whitespace().collect();
    let total = if timers { tlist.len() } else { list.len() };
    let mut msg = String::new();
    if let (Some(e), 0) = (&error, total) {
        msg = e.clone();
    } else if total == 0 {
        msg = if loading || loaded.as_deref() != Some(&key()) {
            "Loading...".into()
        } else if timers {
            "No timers.".into()
        } else {
            "No services. Click + New service to add one.".into()
        };
    }
    let mut rows: Vec<(String, Vec<String>)> = Vec::new();
    if timers {
        let now = linux::now_ms();
        let tz = bar::status().info.tz_offset;
        for t in tlist.iter().filter(|t| test_timer(&filter, t)) {
            let hay = format!("{} {} {} {} {}", t.name, t.description, t.active, t.unit, t.state).to_lowercase();
            if !terms.iter().all(|x| hay.contains(x)) {
                continue;
            }
            let when = |us: i64, raw: &str| {
                if us > 0 {
                    linux::clock_text(us / 1000, tz)
                } else if raw.is_empty() || raw == "0" || raw == "n/a" {
                    "-".into()
                } else {
                    raw.to_string()
                }
            };
            let left = if t.next_us > 0 { linux::cron::relative(t.next_us / 1000, now).trim_start_matches("in ").to_string() } else { "-".into() };
            rows.push((
                t.name.clone(),
                vec![
                    format!("{}{}", t.name.trim_end_matches(".timer"), if t.custom { "  · yours" } else { "" }),
                    t.active.clone(),
                    when(t.next_us, &t.next_raw),
                    left,
                    when(t.last_us, &t.last_raw),
                    if t.state.is_empty() { "-".into() } else { t.state.clone() },
                    t.unit.clone(),
                ],
            ));
        }
    } else {
        for s in list.iter().filter(|s| test_filter(&filter, s)) {
            let hay = format!("{} {} {} {} {}", s.name, s.description, s.active, s.sub, s.state).to_lowercase();
            if !terms.iter().all(|x| hay.contains(x)) {
                continue;
            }
            let mut name = systemd::short_name(&s.name).to_string();
            if s.custom {
                name.push_str("  · yours");
            }
            if s.template {
                name.push_str("  · template");
            }
            rows.push((s.name.clone(), vec![name, s.active.clone(), s.sub.clone(), if s.state.is_empty() { "-".into() } else { s.state.clone() }, if s.description.is_empty() { s.name.clone() } else { s.description.clone() }]));
        }
    }
    if msg.is_empty() && rows.is_empty() {
        msg = format!("No {} match.{}", if timers { "timers" } else { "services" }, if filter == "custom" && !timers { " Services you add with + New service show up here." } else { "" });
    }
    // the columns for the width of the window
    let narrow = widgets::narrow();
    let table = if timers { w("svc.timers") } else { w("svc.table") };
    // the first column is the check column of the bulk selection (NO_COL: no column of the full row)
    let c = bulk::CHECK_COLUMN;
    let colmap: Vec<usize> = match (timers, narrow) {
        (false, false) => {
            widgets::table_columns(table, &[c, ("Service", 230.0, 0.0, 0.0), ("State", 90.0, 0.0, 0.0), ("Sub", 80.0, 0.0, 0.0), ("At boot", 90.0, 0.0, 0.0), ("Description", 200.0, 1.0, 0.0)]);
            vec![NO_COL, 0, 1, 2, 3, 4]
        }
        (false, true) => {
            widgets::table_columns(table, &[c, ("Service", 150.0, 1.0, 0.0), ("State", 72.0, 0.0, 0.0), ("At boot", 76.0, 0.0, 0.0)]);
            vec![NO_COL, 0, 1, 3]
        }
        (true, false) => {
            widgets::table_columns(table, &[c, ("Timer", 230.0, 0.0, 0.0), ("State", 80.0, 0.0, 0.0), ("Next run", 150.0, 0.0, 0.0), ("Left", 90.0, 0.0, 0.0), ("Last run", 150.0, 0.0, 0.0), ("At boot", 80.0, 0.0, 0.0), ("Activates", 200.0, 1.0, 0.0)]);
            vec![NO_COL, 0, 1, 2, 3, 4, 5, 6]
        }
        (true, true) => {
            widgets::table_columns(table, &[c, ("Timer", 150.0, 1.0, 0.0), ("Next run", 120.0, 0.0, 0.0), ("Left", 64.0, 0.0, 0.0)]);
            vec![NO_COL, 0, 2, 3]
        }
    };
    sort_rows(&mut rows, timers);
    if let Some((col, desc)) = st(|s| s.sort) {
        let c = colmap.get(col.max(0) as usize).copied().unwrap_or(0);
        // the times of timers sort by when, not by their text
        let when = |name: &str| -> i64 {
            let t = tlist.iter().find(|t| t.name == name);
            t.map(|t| if c == 4 { t.last_us } else { t.next_us }).unwrap_or(0)
        };
        rows.sort_by(|a, b| {
            let o = if timers && (2..=4).contains(&c) { when(&a.0).cmp(&when(&b.0)) } else { a.1.get(c).map(|x| x.to_lowercase()).cmp(&b.1.get(c).map(|x| x.to_lowercase())) };
            if desc {
                o.reverse()
            } else {
                o
            }
        });
    }
    st(|s| s.colmap = colmap.clone());
    // while the first list loads: shimmering rows instead of the table and of "Loading..."
    let skel = total == 0 && error.is_none() && (loading || loaded.as_deref() != Some(&key()));
    if skel != st(|s| s.skel) {
        st(|s| s.skel = skel);
        if skel {
            crate::views::motion::skeleton(w("svc.skel"), 6);
        } else {
            ui::clear(w("svc.skel"));
        }
    }
    ui::visible(w("svc.skel"), skel);
    if skel {
        ui::visible(table, false);
        msg.clear();
    }
    ui::set_text(w("svc.empty"), &msg);
    ui::visible(w("svc.empty"), !msg.is_empty());
    let sel = st(|s| s.selected.clone());
    let names: Vec<String> = rows.iter().map(|r| r.0.clone()).collect();
    st(|s| s.shown = names.clone());
    if widgets::sync_mode() {
        eprintln!("linux-test: services {} shown of {}, first {:?}", rows.len(), total, rows.first().map(|r| &r.1));
    }
    // the bulk selection of the table shown (the other one has nothing to act on)
    let (bk, other) = if timers { (BULK_T, BULK_S) } else { (BULK_S, BULK_T) };
    let all: Vec<(String, String)> = if timers { tlist.iter().map(|t| (t.name.clone(), t.name.clone())).collect() } else { list.iter().map(|s| (s.name.clone(), s.name.clone())).collect() };
    bulk::update(bk, all, names.clone());
    bulk::update(other, Vec::new(), Vec::new());
    bulk::draw_bar(bk, w("svc.bulk"));
    ui::visible(w("svc.bulk"), !names.is_empty() && !skel);
    bulk::keys(bk, w("svc.bulk"));
    widgets::table_set_rows(table, rows.into_iter().map(|r| colmap.iter().map(|&c| if c == NO_COL { bulk::check_cell(bk, &r.0) } else { r.1.get(c).cloned().unwrap_or_default() }).collect()).collect());
    let idx = sel.as_ref().and_then(|n| names.iter().position(|x| x == n));
    widgets::table_select(table, idx.map(|i| i as i32).unwrap_or(-1));
    if idx.is_none() {
        st(|s| s.selected = None);
    }
    render_actions();
}

/// The sort dropdown of the services and timers (src/views/sort.rs).
const SORT_KEY: &str = "services.list";
const SORT_MODES: [Mode; 4] = [Mode::NameAsc, Mode::NameDesc, Mode::Status, Mode::Kind];

/// Rank of an ActiveState: running first, then starting, failed, the rest.
fn active_rank(a: &str) -> &'static str {
    match a {
        "active" => "0",
        "activating" | "reloading" | "deactivating" => "1",
        "failed" => "2",
        _ => "3",
    }
}

/// Rank of an enablement state: started at boot first, masked last.
fn boot_rank(state: &str) -> String {
    let r = match state {
        "enabled" | "enabled-runtime" | "alias" => "0",
        "static" | "indirect" | "generated" | "transient" => "1",
        "disabled" => "2",
        "masked" | "masked-runtime" => "4",
        _ => "3",
    };
    format!("{r} {state}")
}

/// Sorts the rows (name, cells) by the dropdown: cells 1 is the state; the boot state is cell 3 (services) or 5
/// (timers).
fn sort_rows(rows: &mut Vec<(String, Vec<String>)>, timers: bool) {
    let boot = if timers { 5 } else { 3 };
    let keys = sort::Keys::new(|r: &(String, Vec<String>)| r.0.clone())
        .status(|r: &(String, Vec<String>)| active_rank(r.1.get(1).map(String::as_str).unwrap_or("")).to_string())
        .kind(move |r: &(String, Vec<String>)| boot_rank(r.1.get(boot).map(String::as_str).unwrap_or("")));
    sort::apply(rows, sort::mode(SORT_KEY, &SORT_MODES), &keys);
}

fn render_actions() {
    let sel = st(|s| s.selected.clone());
    let timers = timers_mode();
    let buttons = ["svc.a.start", "svc.a.stop", "svc.a.restart", "svc.a.enable", "svc.a.disable", "svc.a.unmask", "svc.a.logs", "svc.a.edit", "svc.a.delete"];
    let Some(name) = sel else {
        ui::set_text(w("svc.sel"), if timers { "Select a timer: double-click it for its status and the logs of what it runs." } else { "Select a service: double-click it for its status and logs." });
        for b in buttons {
            ui::visible(w(b), false);
        }
        return;
    };
    let busy = st(|s| s.pending.contains(&name));
    let (active, state, custom, template, desc) = if timers {
        let t = st(|s| s.timers.iter().find(|x| x.name == name).cloned()).unwrap_or_default();
        (t.active, t.state, t.custom, false, format!("runs {}", t.unit))
    } else {
        let s = st(|s| s.list.iter().find(|x| x.name == name).cloned()).unwrap_or_default();
        (s.active, s.state, s.custom, s.template, s.description)
    };
    ui::set_text(w("svc.sel"), &format!("{}{}{}", name, if desc.is_empty() { String::new() } else { format!(" — {desc}") }, if busy { "  (working...)" } else { "" }));
    let on = matches!(active.as_str(), "active" | "activating" | "reloading");
    let show = |b: &str, v: bool| {
        ui::visible(w(b), v);
        widgets::enable(w(b), !busy);
    };
    show("svc.a.start", !template && !on);
    show("svc.a.stop", !template && on);
    show("svc.a.restart", !template && on);
    show("svc.a.enable", state == "disabled");
    show("svc.a.disable", state == "enabled");
    show("svc.a.unmask", state == "masked");
    show("svc.a.logs", !template);
    show("svc.a.edit", !timers);
    show("svc.a.delete", custom && !timers);
    let armed = ARMED.with(|a| a.is(&name));
    ui::set_text(w("svc.a.delete"), if armed { "Sure?" } else { "\u{f1f8} Delete" });
}

fn busy(name: &str, on: bool) {
    st(|s| {
        if on {
            s.pending.insert(name.to_string());
        } else {
            s.pending.remove(name);
        }
    });
    render_actions();
}

// ---------- bulk actions (src/views/bulk.rs) ----------

const BULK_S: &str = "svc.s";
const BULK_T: &str = "svc.t";
/// The check column in the column map (no column of the full row).
const NO_COL: usize = usize::MAX;

/// (ActiveState, UnitFileState, template) of a unit of the list shown.
fn unit_state(name: &str) -> Option<(String, String, bool)> {
    st(|s| {
        s.list.iter().find(|x| x.name == name).map(|x| (x.active.clone(), x.state.clone(), x.template)).or_else(|| s.timers.iter().find(|x| x.name == name).map(|x| (x.active.clone(), x.state.clone(), false)))
    })
}

fn running(active: &str) -> bool {
    matches!(active, "active" | "activating" | "reloading")
}

/// Why a unit can or cannot do `act` now (Err: the dialog's reason for skipping it).
pub fn bulk_applies(act: &str, active: &str, state: &str, template: bool) -> Result<(), String> {
    let on = running(active);
    match act {
        "start" | "restart" if template => Err("a template: start an instance of it (name@x)".into()),
        _ if state == "masked" && act != "stop" => Err("masked: unmask it first".into()),
        "start" if on => Err("already running".into()),
        "stop" if !on => Err("not running".into()),
        "enable" if state == "enabled" => Err("already enabled".into()),
        "disable" if state == "disabled" => Err("already disabled".into()),
        "enable" | "disable" if state == "static" => Err("static: it has no [Install] section, others start it".into()),
        "enable" | "disable" if state != "enabled" && state != "disabled" => Err(format!("{}: cannot be {}d here", if state.is_empty() { "no unit file" } else { state }, act)),
        "start" | "stop" | "restart" | "enable" | "disable" => Ok(()),
        _ => Err(format!("Unknown action \"{act}\".")),
    }
}

/// Asks for the sudo password on the UI thread from a bulk run's thread and waits for the answer.
pub fn sudo_from_worker(id: &str, message: &str) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    let (id, message) = (id.to_string(), message.to_string());
    crate::rt::post(move || widgets::ask_sudo(&id, &message, move |ok| {
        let _ = tx.send(ok);
    }));
    rx.recv().unwrap_or(false)
}

/// The worker of a bulk action: the host is taken on the UI thread; each unit runs `run_action` as its own button
/// does. sudo is asked at most once per run (after a "no", the other units fail without asking again).
fn bulk_worker(act: &'static str) -> Result<Worker, String> {
    let id = bar::selected();
    let h = linux::host::require(&id).map_err(|e| e.to_string())?;
    let user = user_scope();
    let mut asked = false;
    let mut declined = false;
    Ok(Box::new(move |unit: &str, _o: &bulk::Opts| loop {
        if declined {
            return Err("Cancelled: this needs root.".into());
        }
        match run_action(&h, user, unit, act) {
            Ok(info) if info.active == "failed" && (act == "start" || act == "restart") => return Err("failed: open \"Status & logs\" to see why".into()),
            Ok(info) => return Ok(format!("{}{}", info.active, if info.sub.is_empty() { String::new() } else { format!(" ({})", info.sub) })),
            Err(linux::host::Error::NeedsSudo(m)) if !asked => {
                asked = true;
                if !sudo_from_worker(&id, &m) {
                    declined = true;
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }))
}

fn register_bulk() {
    for (key, one, many) in [(BULK_S, "service", "services"), (BULK_T, "timer", "timers")] {
        let action = |act: &'static str, label: &str, verb: &str| {
            Action::new(act, label)
                .verb(verb)
                .applies(move |name, _| match unit_state(name) {
                    None => Err("gone".into()),
                    Some((active, state, template)) => bulk_applies(act, &active, &state, template),
                })
                .run(move |_| bulk_worker(act))
        };
        let critical = |verb: &'static str| move |name: &str, _: &bulk::Opts| systemd::critical(name).then(|| format!("part of how the server runs or how you log in: {verb} it can lock you out"));
        let list = List::new(one, many)
            .action(action("start", "Start", "Starting"))
            .action(action("stop", "Stop", "Stopping").warn(critical("stopping")))
            .action(action("restart", "Restart", "Restarting").detail(|name, _| unit_state(name).filter(|u| !running(&u.0)).map(|_| "not running: it is started".to_string())))
            .action(action("enable", "Enable", "Enabling").subtitle("Started at boot from now on (systemctl enable)."))
            .action(
                action("disable", "Disable", "Disabling")
                    .subtitle("Not started at boot any more (systemctl disable).")
                    .warn(critical("disabling"))
                    .detail(|name, _| unit_state(name).filter(|u| running(&u.0)).map(|_| "keeps running until stopped".to_string())),
            )
            .redraw(render)
            .done(|_| refresh());
        bulk::register(key, list);
    }
}

// ---------- actions ----------

pub fn info_of(h: &Host, user: bool, unit: &str) -> linux::host::Result<systemd::Info> {
    let props = systemd::INFO_PROPS.iter().map(|p| format!("-p {p}")).collect::<Vec<_>>().join(" ");
    let res = ctl_read(h, user, &format!("{} show {} --no-pager {props}", systemd::ctl(user), shq(unit)), Duration::from_secs(60))?;
    Ok(systemd::parse_info(unit, &res.stdout))
}

fn past(act: &str) -> &'static str {
    match act {
        "start" => "started",
        "stop" => "stopped",
        "restart" => "restarted",
        "reload" => "reloaded",
        "enable" => "enabled",
        "disable" => "disabled",
        "mask" => "masked",
        _ => "unmasked",
    }
}

fn working(act: &str) -> &'static str {
    match act {
        "start" => "Starting",
        "stop" => "Stopping",
        "restart" => "Restarting",
        "enable" => "Enabling",
        "disable" => "Disabling",
        _ => "Working",
    }
}

fn unit_action(name: &str, act: &'static str) {
    if !systemd::UNIT_ACTIONS.contains(&act) {
        return;
    }
    if ["stop", "disable", "mask"].contains(&act) && systemd::critical(name) {
        let verb = if act == "stop" { "Stopping" } else { "Disabling" };
        let title = format!("{act} {}?", systemd::short_name(name));
        let msg = format!("{name} is part of how the server runs or how you log in to it. {verb} it can lock you out or break the server.\n\n{}{} anyway?", act[..1].to_uppercase(), &act[1..]);
        if !widgets::confirm(&title, &msg) {
            return;
        }
    }
    let user = user_scope();
    let unit = name.to_string();
    busy(name, true);
    let button = format!("svc.a.{act}");
    rowfx::spin(st(|s| s.root), &button, &format!("{}…", working(act)));
    let n2 = name.to_string();
    widgets::task(
        &bar::selected(),
        move |h| run_action(h, user, &unit, act),
        move |r| {
            busy(&n2, false);
            rowfx::spun(&button, r.as_ref().is_ok_and(|i| i.active != "failed"));
            match r {
                Ok(info) => {
                    st(|s| {
                        if let Some(x) = s.list.iter_mut().find(|x| x.name == n2) {
                            x.active = info.active.clone();
                            x.sub = info.sub.clone();
                            if !info.state.is_empty() {
                                x.state = info.state.clone();
                            }
                            if !info.description.is_empty() {
                                x.description = info.description.clone();
                            }
                        }
                        if let Some(x) = s.timers.iter_mut().find(|x| x.name == n2) {
                            x.active = info.active.clone();
                            x.sub = info.sub.clone();
                            if !info.state.is_empty() {
                                x.state = info.state.clone();
                            }
                        }
                    });
                    if info.active == "failed" {
                        crate::views::toast_error(&format!("{} failed. Open \"Status & logs\" to see why.", systemd::short_name(&n2)));
                    } else {
                        crate::views::toast(&format!("{} {}", systemd::short_name(&n2), past(act)));
                    }
                    if timers_mode() {
                        refresh();
                    } else {
                        render();
                    }
                }
                Err(e) => crate::views::toast_error(&e),
            }
        },
    );
}

/// systemctl start / stop / ... of a unit, and its state after.
pub fn run_action(h: &Host, user: bool, unit: &str, act: &str) -> linux::host::Result<systemd::Info> {
    if !h.info.systemd {
        return Err("This server does not run systemd, so it has no services to manage here.".into());
    }
    if !systemd::UNIT_ACTIONS.contains(&act) {
        return Err(format!("Unknown action \"{act}\".").into());
    }
    h.sh_ok(&format!("{} {} {}", systemd::ctl(user), act, shq(unit)), !user, None, Duration::from_secs(120))?;
    info_of(h, user, unit)
}

/// `systemctl status` and the last journal lines. journalctl first as the SSH user; root when that hides the lines.
pub fn status_text(h: &Host, user: bool, unit: &str, lines: u32) -> linux::host::Result<String> {
    let (status_text, logs, log_unit) = status_parts(h, user, unit, lines)?;
    Ok(format!(
        "{}\n\n──── Last log lines{} ────\n{}",
        if status_text.is_empty() { "(no status)" } else { &status_text },
        if log_unit != unit { format!(" of {log_unit}") } else { String::new() },
        if logs.is_empty() { "(nothing logged)" } else { &logs }
    ))
}

/// (the status, the last journal lines, the unit those lines are of). Also for the web version.
pub fn status_parts(h: &Host, user: bool, unit: &str, lines: u32) -> linux::host::Result<(String, String, String)> {
    let c = systemd::ctl(user);
    let status = ctl_read(h, user, &format!("SYSTEMD_COLORS=0 {c} status {} --no-pager -l -n 0", shq(unit)), Duration::from_secs(60))?;
    // a timer's own journal says little: show what it runs
    let log_unit = if unit.ends_with(".timer") {
        let res = h.sh(&format!("{c} show -p Unit --value {}", shq(unit)), false, None, Duration::from_secs(20))?;
        let u = res.stdout.trim().to_string();
        if u.is_empty() {
            unit.to_string()
        } else {
            u
        }
    } else {
        unit.to_string()
    };
    let journal = format!("journalctl {}-u {} -n {lines} --no-pager -o short-iso 2>&1", if user { "--user " } else { "" }, shq(&log_unit));
    let mut logs = h.sh(&journal, false, None, Duration::from_secs(30))?;
    if !user && ["not seeing messages", "insufficient permissions", "No journal files"].iter().any(|x| logs.stdout.contains(x)) {
        if let Ok(l) = h.sh(&journal, true, None, Duration::from_secs(30)) {
            logs = l;
        }
    }
    let status_text = format!("{}{}", status.stdout, status.stderr).trim_end().to_string();
    Ok((status_text, logs.stdout.trim_end().to_string(), log_unit))
}

fn show_status(name: &str) {
    let user = user_scope();
    let unit = name.to_string();
    busy(name, true);
    let n2 = name.to_string();
    let u2 = unit.clone();
    rowfx::spin(st(|s| s.root), "svc.a.logs", "Reading…");
    widgets::task(
        &bar::selected(),
        move |h| status_text(h, user, &u2, 300),
        move |r| {
            busy(&n2, false);
            rowfx::spun("svc.a.logs", r.is_ok());
            match r {
                Ok(text) => {
                    let id = bar::selected();
                    let refresh: Arc<dyn Fn(Rid)> = Arc::new(move |editor| {
                        let u = unit.clone();
                        let follow = widgets::following();
                        widgets::task(&id, move |h| status_text(h, user, &u, 300), move |r| match r {
                            Ok(t) => widgets::set_editor(editor, &t, follow),
                            Err(e) => crate::views::toast_error(&e),
                        });
                    });
                    widgets::show_text(systemd::short_name(&n2), &text, Some(refresh), true);
                }
                Err(e) => crate::views::toast_error(&e),
            }
        },
    );
}

fn remove(name: &str) {
    if !ARMED.with(|a| a.fire(name)) {
        render_actions();
        let n = name.to_string();
        crate::rt::later(3.1, move || {
            if st(|s| s.selected.as_deref() == Some(&n)) {
                render_actions();
            }
        });
        return;
    }
    let user = user_scope();
    let unit = name.to_string();
    busy(name, true);
    let n2 = name.to_string();
    widgets::task(
        &bar::selected(),
        move |h| delete_unit(h, user, &unit),
        move |r| {
            busy(&n2, false);
            match r {
                Ok(reverted) => {
                    crate::views::toast(&if reverted { format!("Removed your copy of {}; the package's own unit is used again.", systemd::short_name(&n2)) } else { format!("{} deleted", systemd::short_name(&n2)) });
                    refresh();
                }
                Err(e) => crate::views::toast_error(&e),
            }
        },
    );
}

/// Deletes a unit of the admin folder (and its drop-ins); a copy of a package's unit goes back to the package's.
/// Ok(true): it was such a copy.
pub fn delete_unit(h: &Host, user: bool, unit: &str) -> linux::host::Result<bool> {
    let unit = unit.to_string();
    let dir = systemd::unit_dir(user);
    let file = format!("{dir}/{}", shq(&unit));
    let vendor_dirs: &[&str] = if user { &["/usr/lib/systemd/user", "/lib/systemd/user", "/usr/local/lib/systemd/user"] } else { &["/usr/lib/systemd/system", "/lib/systemd/system", "/usr/local/lib/systemd/system"] };
    let vendor: Vec<String> = vendor_dirs.iter().map(|d| format!("{d}/{}", shq(&unit))).collect();
    let check = h.sh(&format!("[ -f {file} ] && [ ! -L {file} ] && echo custom; for f in {}; do [ -f \"$f\" ] && echo vendor; done; true", vendor.join(" ")), false, None, Duration::from_secs(30))?;
    if !check.stdout.contains("custom") {
        return Err(format!("{unit} was installed by a package, not in {}. Disable or mask it instead.", if user { "~/.config/systemd/user" } else { "/etc/systemd/system" }).into());
    }
    let reverted = check.stdout.contains("vendor");
    let c = systemd::ctl(user);
    let u = shq(&unit);
    let mut script = Vec::new();
    if !reverted {
        script.push(format!("{c} disable --now {u} 2>/dev/null || {c} stop {u} 2>/dev/null || true"));
    }
    script.push(format!("rm -f {file}"));
    if !reverted {
        script.push(format!("rm -rf {file}.d"));
    }
    script.push(format!("{c} daemon-reload"));
    script.push(format!("{c} reset-failed {u} 2>/dev/null || true"));
    h.sh_ok(&script.join("\n"), !user, None, Duration::from_secs(120))?;
    Ok(reverted)
}

// ---------- the New / Edit dialog ----------

pub struct UnitFile {
    pub info: systemd::Info,
    pub text: String,
    pub admin: String,
    pub custom: bool,
}

pub fn unit_file(h: &Host, user: bool, name: &str) -> linux::host::Result<UnitFile> {
    let unit = systemd::service_name(name)?;
    let info = info_of(h, user, &unit)?;
    if info.path.is_empty() {
        return Err(format!("{} has no unit file.", info.name).into());
    }
    let res = h.sh(&format!("cat {}", shq(&info.path)), false, None, Duration::from_secs(30))?;
    let text = if res.code != 0 { h.sh_ok(&format!("cat {}", shq(&info.path)), !user, None, Duration::from_secs(30))?.stdout } else { res.stdout };
    let admin = h.sh(&format!("echo {}", systemd::unit_dir(user)), false, None, Duration::from_secs(10))?.stdout.trim().to_string();
    let custom = info.path.starts_with(&format!("{admin}/"));
    Ok(UnitFile { admin: format!("{admin}/{}", info.name), text, custom, info })
}

fn open_dialog(edit: Option<String>) {
    if !bar::connected() {
        return crate::views::toast_error("Not connected. Click Connect first.");
    }
    if !bar::status().info.systemd || timers_mode() {
        return;
    }
    match edit {
        None => dialog(None),
        Some(name) => {
            let user = user_scope();
            busy(&name, true);
            let n2 = name.clone();
            widgets::task(&bar::selected(), move |h| unit_file(h, user, &n2), move |r| {
                busy(&name, false);
                match r {
                    Ok(f) => dialog(Some((name, f))),
                    Err(e) => crate::views::toast_error(&e),
                }
            });
        }
    }
}

struct Dlg {
    content: Rid,
    mode: String,
    edit: Option<String>,
    /// (path, the copy in the admin folder, custom)
    file: Option<(String, String, bool)>,
    saving: bool,
}

thread_local! {
    static DLG: RefCell<Option<Dlg>> = const { RefCell::new(None) };
}

fn d(name: &str) -> Rid {
    let c = DLG.with(|d| d.borrow().as_ref().map(|x| x.content)).unwrap_or(R_INVALID_ID);
    find(c, name)
}

fn fill_form(v: &UnitForm) {
    ui::set_input_text(d("sd.description"), &v.description);
    ui::set_input_text(d("sd.exec"), &v.exec_start);
    ui::set_input_text(d("sd.workdir"), &v.working_directory);
    ui::set_input_text(d("sd.user"), &v.user);
    widgets::set_editor(d("sd.env"), &v.environment.join("\n"), false);
    unsafe {
        Rcombo_box_set_selected(d("sd.type"), systemd::TYPES.iter().position(|t| *t == v.kind).unwrap_or(0) as i32);
        Rcombo_box_set_selected(d("sd.restart"), systemd::RESTARTS.iter().position(|t| *t == v.restart).unwrap_or(0) as i32);
    }
    ui::set_input_text(d("sd.restartsec"), &v.restart_sec);
    ui::set_input_text(d("sd.after"), &v.after);
    ui::set_input_text(d("sd.wantedby"), &v.wanted_by);
}

fn read_form() -> UnitForm {
    UnitForm {
        description: ui::input_text(d("sd.description")),
        after: ui::input_text(d("sd.after")),
        kind: systemd::TYPES.get(widgets::combo_get(d("sd.type")).max(0) as usize).unwrap_or(&"simple").to_string(),
        user: ui::input_text(d("sd.user")),
        working_directory: ui::input_text(d("sd.workdir")),
        environment: ui::editor_text(d("sd.env")).lines().map(String::from).collect(),
        exec_start: ui::input_text(d("sd.exec")),
        restart: systemd::RESTARTS.get(widgets::combo_get(d("sd.restart")).max(0) as usize).unwrap_or(&"no").to_string(),
        restart_sec: ui::input_text(d("sd.restartsec")),
        wanted_by: ui::input_text(d("sd.wantedby")),
    }
}

fn set_mode(mode: &str, note: &str) {
    let cur = DLG.with(|x| x.borrow().as_ref().map(|d| d.mode.clone())).unwrap_or_default();
    let name = ui::input_text(d("sd.name"));
    if mode == "file" && cur == "form" {
        widgets::set_editor(d("sd.text"), &systemd::unit_from_form(&read_form(), user_scope(), &name), false);
    }
    if mode == "form" && cur == "file" {
        match systemd::parse_unit(&ui::editor_text(d("sd.text"))) {
            Some(v) => fill_form(&v),
            None => {
                ui::set_text(d("sd.error"), "The file uses settings the form does not cover. Keep editing it as a file.");
                return;
            }
        }
    }
    DLG.with(|x| {
        if let Some(dl) = x.borrow_mut().as_mut() {
            dl.mode = mode.to_string();
        }
    });
    ui::set_text(d("sd.error"), note);
    ui::visible(d("sd.fields"), mode == "form");
    ui::visible(d("sd.file"), mode == "file");
    ui::set_attr(d("sd.mode.form"), "Style", if mode == "form" { "Primary" } else { "Default" });
    ui::set_attr(d("sd.mode.file"), "Style", if mode == "file" { "Primary" } else { "Default" });
    let file = DLG.with(|x| x.borrow().as_ref().and_then(|d| d.file.clone()));
    let label = match file {
        Some((path, admin, custom)) => format!("Unit file ({})", if custom { path } else { admin }),
        None => "Unit file".into(),
    };
    ui::set_text(d("sd.file.label"), &label);
}

fn dialog(edit: Option<(String, UnitFile)>) {
    let user = user_scope();
    let content = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("services-dialog.xml").to_string_lossy()).as_ptr()) };
    DLG.with(|x| {
        *x.borrow_mut() = Some(Dlg { content, mode: String::new(), edit: edit.as_ref().map(|e| e.0.clone()), file: edit.as_ref().map(|(_, f)| (f.info.path.clone(), f.admin.clone(), f.custom)), saving: false })
    });
    ui::set_attr(content, "Width", &widgets::fit_width(620.0).to_string());
    ui::set_attr(d("sd.scroll"), "Height", &(widgets::window_size().1 - 230.0).clamp(200.0, 560.0).to_string());
    let title = match &edit {
        Some((n, _)) => format!("Edit {}", systemd::short_name(n)),
        None if user => "New user service".into(),
        None => "New service".into(),
    };
    ui::set_text(d("sd.title"), &title);
    ui::visible(d("sd.user.field"), !user);
    ui::set_attr(d("sd.wantedby"), "Placeholder", if user { "default.target" } else { "multi-user.target" });
    match &edit {
        Some((name, f)) => {
            ui::set_input_text(d("sd.name"), name);
            ui::set_attr(d("sd.name"), "ReadOnly", "true");
            widgets::set_editor(d("sd.text"), &f.text, false);
            let parsed = systemd::parse_unit(&f.text);
            if let Some(p) = &parsed {
                fill_form(p);
            }
            DLG.with(|x| {
                if let Some(dl) = x.borrow_mut().as_mut() {
                    dl.mode = String::new();
                }
            });
            set_mode(if parsed.is_some() { "form" } else { "file" }, if parsed.is_some() { "" } else { "This unit file uses settings the form does not cover, so it opens as a file." });
            let svc = st(|s| s.list.iter().find(|x| &x.name == name).cloned()).unwrap_or_default();
            widgets::set_checked(d("sd.enable"), svc.state == "enabled");
            widgets::set_checked(d("sd.start"), false);
            unsafe { Rcheckbox_set_text(d("sd.start"), cstr(if svc.active == "active" { "Restart it now, so the changes take effect" } else { "Start it now" }).as_ptr()) };
            let hint = if f.custom {
                format!("File: {}", f.info.path)
            } else {
                format!("This unit comes from a package ({}). Saving writes a full copy to {}, which takes over from it. Delete that copy later to go back to the package's version.", f.info.path, f.admin)
            };
            ui::set_text(d("sd.hint"), &hint);
        }
        None => {
            fill_form(&UnitForm {
                kind: "simple".into(),
                restart: "on-failure".into(),
                restart_sec: "5".into(),
                after: if user { String::new() } else { "network.target".into() },
                wanted_by: if user { "default.target".into() } else { "multi-user.target".into() },
                ..Default::default()
            });
            set_mode("form", "");
            widgets::set_checked(d("sd.enable"), true);
            widgets::set_checked(d("sd.start"), true);
            let hint = if user { format!("Saved in ~/.config/systemd/user of {}.", bar::status().info.user) } else { "Saved in /etc/systemd/system.".to_string() };
            ui::set_text(d("sd.hint"), &hint);
        }
    }
    widgets::on_click(d("sd.mode.form"), || set_mode("form", ""));
    widgets::on_click(d("sd.mode.file"), || set_mode("file", ""));
    widgets::on_click(d("sd.cancel"), move || widgets::close(content, 0));
    widgets::on_click(d("sd.save"), save);
    unsafe { Rwidget_focus(if edit.is_some() { d("sd.exec") } else { d("sd.name") }) };
    unsafe { Rdialog_run(app::window(), content) };
    DLG.with(|x| *x.borrow_mut() = None);
}

fn save() {
    let Some((mode, edit, content, saving)) = DLG.with(|x| x.borrow().as_ref().map(|d| (d.mode.clone(), d.edit.clone(), d.content, d.saving))) else { return };
    if saving {
        return;
    }
    let user = user_scope();
    let name = ui::input_text(d("sd.name")).trim().to_string();
    if mode == "form" && ui::input_text(d("sd.exec")).trim().is_empty() {
        ui::set_text(d("sd.error"), "Type the command the service runs.");
        unsafe { Rwidget_focus(d("sd.exec")) };
        return;
    }
    let unit = match systemd::service_name(&name) {
        Ok(u) => u,
        Err(e) => return ui::set_text(d("sd.error"), &e),
    };
    let text = if mode == "form" { systemd::unit_from_form(&read_form(), user, &unit) } else { ui::editor_text(d("sd.text")) };
    let content_text = match systemd::check_unit(&text) {
        Ok(t) => t,
        Err(e) => return ui::set_text(d("sd.error"), &e),
    };
    let enable = widgets::checked(d("sd.enable"));
    let start = widgets::checked(d("sd.start"));
    let create = edit.is_none();
    DLG.with(|x| {
        if let Some(dl) = x.borrow_mut().as_mut() {
            dl.saving = true;
        }
    });
    widgets::enable(d("sd.save"), false);
    ui::set_text(d("sd.error"), "");
    let unit2 = unit.clone();
    widgets::task(
        &bar::selected(),
        move |h| save_unit(h, user, &unit2, &content_text, create, enable, start),
        move |r| {
            DLG.with(|x| {
                if let Some(dl) = x.borrow_mut().as_mut() {
                    dl.saving = false;
                }
            });
            match r {
                Ok((info, warning)) => {
                    widgets::close(content, 1);
                    if !warning.is_empty() {
                        crate::views::toast_error(&warning);
                    } else if info.active == "failed" {
                        crate::views::toast_error(&format!("{} was saved but failed to start. Open \"Status & logs\" to see why.", systemd::short_name(&info.name)));
                    } else {
                        crate::views::toast(&format!("{} saved{}", systemd::short_name(&info.name), if start { format!(" ({})", info.active) } else { String::new() }));
                    }
                    st(|s| s.selected = Some(unit.clone()));
                    refresh();
                }
                Err(e) => {
                    if DLG.with(|x| x.borrow().is_some()) {
                        widgets::enable(d("sd.save"), true);
                        ui::set_text(d("sd.error"), &e);
                    } else {
                        crate::views::toast_error(&e);
                    }
                }
            }
        },
    );
}

/// Writes a unit file into the admin folder, reloads systemd, and enables / (re)starts it when asked. Returns its
/// state after and a warning (it did not load or start). Also for the web version.
pub fn save_unit(h: &Host, user: bool, unit: &str, content_text: &str, create: bool, enable: bool, start: bool) -> linux::host::Result<(systemd::Info, String)> {
    let unit2 = unit.to_string();
    if !h.info.systemd {
        return Err("This server does not run systemd, so it has no services to manage here.".into());
    }
    if !h.info.base64 {
        return Err("The server has no base64 command (coreutils), which is needed to write files.".into());
    }
    let c = systemd::ctl(user);
    let dir = systemd::unit_dir(user);
    if create {
        // as root for system units: an unprivileged systemctl without D-Bus would find nothing and let this overwrite
        let known = h.sh(&format!("{c} list-unit-files {u} --no-legend --no-pager 2>/dev/null | grep -q . && echo yes; [ -e {dir}/{u} ] && echo yes; true", u = shq(&unit2)), !user, None, Duration::from_secs(60))?;
        if known.stdout.contains("yes") {
            return Err(format!("{unit2} already exists. Pick another name, or edit that service.").into());
        }
    }
    let file = format!("{dir}/{}", shq(&unit2));
    let mut script = vec![
        "set -e".to_string(),
        format!("mkdir -p {dir}"),
        linux::write_file_cmd(&format!("{file}.neximus-tmp"), &content_text),
        format!("chmod 644 {file}.neximus-tmp"),
        format!("mv -f {file}.neximus-tmp {file}"),
        format!("{c} daemon-reload"),
    ];
    if enable {
        script.push(format!("{c} enable {}", shq(&unit2)));
    }
    h.sh_ok(&script.join("\n"), !user, None, Duration::from_secs(120))?;
    // the file is saved now; a start that fails is a warning, not a failed save
    let mut start_error = String::new();
    if start {
        let res = h.sh(&format!("{c} restart {}", shq(&unit2)), !user, None, Duration::from_secs(120))?;
        if res.code != 0 {
            start_error = (if res.stderr.trim().is_empty() { &res.stdout } else { &res.stderr }).trim().lines().next().unwrap_or("").to_string();
        }
    }
    let info = info_of(h, user, &unit2)?;
    let warning = if !info.load.is_empty() && info.load != "loaded" {
        format!("Saved, but systemd could not load it ({}){}", info.load, if info.load_error.is_empty() { String::new() } else { format!(": {}", info.load_error) })
    } else if !start_error.is_empty() {
        format!("Saved, but it did not start: {start_error}")
    } else {
        String::new()
    };
    // disabling at boot is the one switch the save itself doesn't do
    if !create && !enable && info.state == "enabled" {
        let _ = h.sh(&format!("{c} disable {}", shq(&unit2)), !user, None, Duration::from_secs(120));
    }
    Ok((info, warning))
}
