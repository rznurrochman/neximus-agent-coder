//! The Guard tab of the Monitor menu and the status chips of the top bar. The state comes from the engine (the
//! terminal daemon, or the app when the daemon cannot run it) every two seconds; when no engine runs, the tab still
//! shows this machine (an engine that only watches). Settings are saved to the store and the engine is told.
use super::config::{default_rules, Config, Limits, Rule, Thresholds};
use super::engine::{Engine, EVENTS};
use super::{autostart, cgroup, install, ipc, tellenv};
use crate::app;
use crate::rt;
use crate::term::{Launch, Session, TermView};
use crate::ui::{self, esc, find};
use crate::views::rowfx;
use crate::views::services::linux::widgets;
use crate::views::services::linux::{fmt_bytes, fmt_rate, local_stamp, now_ms};
use parking_lot::Mutex;
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

const LIVE: usize = 360;

#[derive(Default)]
struct G {
    root: Rid,
    status: Option<Value>,
    /// at, cpu, ram, swap, iowait, psi cpu, psi memory some, psi memory full, psi io
    hist: VecDeque<(i64, [f64; 8])>,
    last_at: i64,
    top: Vec<Value>,
    agents_sig: String,
    paused_sig: String,
    /// the level of each chip, for fit_chips
    chip_levels: Vec<(&'static str, u8)>,
    /// the text and level of the Monitor's rail badge (None: no trouble)
    badge: Option<(String, u8)>,
    rules_n: usize,
    seen: HashSet<String>,
    seeded: bool,
    term: Option<Rc<TermView>>,
    session: Option<Arc<Session>>,
    fetching: bool,
    active: bool,
    plots_dark: Option<bool>,
    events_at: i64,
    chips: bool,
    started: bool,
}

thread_local! {
    static S: RefCell<G> = RefCell::new(G::default());
}

fn st<R>(f: impl FnOnce(&mut G) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    find(st(|s| s.root), name)
}

// ---------- colours: theme tokens, or one value for each theme ----------

fn role(r: RColorRole) -> (f32, f32, f32) {
    let (mut a, mut b, mut c, mut d) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rtheme_get_color(r, &mut a, &mut b, &mut c, &mut d) };
    (a, b, c)
}

fn hex_of((r, g, b): (f32, f32, f32)) -> String {
    format!("#{:02X}{:02X}{:02X}", (r * 255.0).round() as u8, (g * 255.0).round() as u8, (b * 255.0).round() as u8)
}

/// green / yellow / red of the theme (its Success, Warning and Danger tokens).
fn level_rgb(level: u8) -> (f32, f32, f32) {
    role(match level {
        0 => R_COLOR_SUCCESS,
        1 => R_COLOR_WARNING,
        _ => R_COLOR_DANGER,
    })
}

/// light-dark(light, dark)
fn ld(light: &str, dark: &str) -> (f32, f32, f32) {
    widgets::rgb(if ui::app_is_dark() { dark } else { light })
}

fn series_rgb(key: &str) -> (f32, f32, f32) {
    match key {
        "cpu" => role(R_COLOR_ACCENT),
        "ram" => ld("#7C3AED", "#A78BFA"),
        "swap" => ld("#DB2777", "#F472B6"),
        "io" => ld("#0284C7", "#38BDF8"),
        "full" => role(R_COLOR_DANGER),
        _ => role(R_COLOR_WARNING),
    }
}

fn grade(v: f64, yellow: f64, red: f64) -> u8 {
    if v >= red {
        2
    } else if v >= yellow {
        1
    } else {
        0
    }
}

// ---------- the engine ----------

static OBSERVER: OnceLock<Mutex<Option<Engine>>> = OnceLock::new();

/// The engine's state, or this machine seen by an engine that only watches.
pub fn fetch(since: i64) -> Value {
    if let Ok(v) = ipc::request(&json!({"cmd": "status", "since": since})) {
        if v["ok"].as_bool() == Some(true) {
            return v;
        }
    }
    // (the Android app: only the server's guard counts, never the phone's own /proc)
    if crate::os::remote() {
        return json!({ "ok": false, "error": "The server's Guard does not answer." });
    }
    let m = OBSERVER.get_or_init(|| Mutex::new(None));
    let mut g = m.lock();
    let e = g.get_or_insert_with(|| {
        let store = crate::store::Store::open().ok();
        let cfg = store.as_ref().map(Config::load).unwrap_or_default();
        let mut e = Engine::new(cfg, store, true, Box::new(Vec::new));
        e.host = "app";
        e
    });
    e.tick();
    e.status(since)
}

fn send(cmd: Value, done: impl FnOnce(Result<String, String>) + 'static) {
    struct UiOnly<T>(T);
    // SAFETY: the closure goes to the thread and comes back through rt::post, which runs it on the UI thread.
    unsafe impl<T> Send for UiOnly<T> {}
    let done = UiOnly(done);
    std::thread::spawn(move || {
        let r = ipc::request(&cmd).and_then(|v| if v["ok"].as_bool() == Some(true) { Ok(v["message"].as_str().unwrap_or("").to_string()) } else { Err(v["error"].as_str().unwrap_or("failed").to_string()) });
        rt::post(move || {
            let done = done;
            (done.0)(r);
            poll_now();
        });
    });
}

fn config() -> Config {
    app::with(|a| Config::load(&a.store))
}

pub fn save_config(c: &Config) {
    app::with(|a| c.save(&a.store));
    std::thread::spawn(|| {
        let _ = ipc::request(&json!({"cmd": "reload"}));
    });
}

/// At app start (with a window): the engine runs in the terminal daemon; started here when the daemon cannot.
pub fn start_engine() {
    if st(|s| std::mem::replace(&mut s.started, true)) {
        return;
    }
    app::with(|a| super::apply_all_limits(&a.store));
    if !config().enabled {
        return;
    }
    std::thread::spawn(|| {
        if ipc::engine_running() {
            return;
        }
        // connecting starts the daemon when it does not run; a new daemon starts the guard
        let _client = crate::term::daemon::connect();
        for _ in 0..40 {
            if ipc::engine_running() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(75));
        }
        // a daemon of an older Neximus, or none: the app watches while it runs (not the Android app: its machine is
        // the server's)
        if !crate::os::remote() {
            super::engine::start("app", Box::new(Vec::new));
        }
    });
}

pub fn start_now() {
    st(|s| s.started = false);
    let mut c = config();
    if !c.enabled {
        c.enabled = true;
        save_config(&c);
    }
    start_engine();
    crate::views::toast("Starting the guard…");
    rt::later(2.0, poll_now);
}

// ---------- polling ----------

/// The top bar chips and the timer that keeps them (and the tab) up to date. Called once with the window.
pub fn init_topbar() {
    let bar = find(app::window(), "guard.chips");
    if bar != R_INVALID_ID && !st(|s| s.chips) && std::env::var("NEXIMUS_GUARD_NOCHIPS").is_err() {
        for (k, label, tip) in [("cpu", "CPU", "CPU use"), ("ram", "RAM", "Memory in use"), ("swap", "SWAP", "Swap in use"), ("io", "IO", "Disk pressure (PSI io) and IO wait")] {
            ui::add_xml(bar, &format!(r#"<Button Name="guard.chip.{k}" Style="Flat" Text="{label} –" Metric.FontSize="12" Tooltip="{tip}. Click: the Guard of the Monitor menu" OnClicked="guard.open"/>"#));
        }
        st(|s| s.chips = true);
    }
    rt::on("guard.open", open_tab);
    poll_now();
    // (the Android app: every 5 s, the server's numbers are for a glance there)
    rt::every(if cfg!(target_os = "android") { 5.0 } else { 2.0 }, || {
        poll_now();
        true
    });
}

fn open_tab() {
    crate::show_view("monitor");
    crate::views::monitor::open_guard();
}

fn poll_now() {
    if st(|s| s.fetching) {
        return;
    }
    let since = st(|s| s.last_at);
    if widgets::sync_mode() || headless() {
        // headless checks: on the UI thread, two samples (CPU needs a difference)
        let _ = fetch(since);
        std::thread::sleep(std::time::Duration::from_millis(250));
        apply(fetch(since));
        return;
    }
    st(|s| s.fetching = true);
    std::thread::spawn(move || {
        let v = fetch(since);
        rt::post(move || {
            st(|s| s.fetching = false);
            apply(v);
        });
    });
}

fn headless() -> bool {
    std::env::args().any(|a| a == "--test")
}

fn apply(v: Value) {
    let samples: Vec<Value> = v["history"].as_array().cloned().unwrap_or_default();
    st(|s| {
        for p in samples {
            let at = p["at"].as_i64().unwrap_or(0);
            if at <= s.last_at {
                continue;
            }
            let f = |k: &str| p[k].as_f64().unwrap_or(0.0);
            s.hist.push_back((at, [f("cpu"), f("ram"), f("swap"), f("iowait"), f("psiCpu"), f("psiMem"), f("psiMemFull"), f("psiIo")]));
            s.last_at = at;
        }
        while s.hist.len() > LIVE {
            s.hist.pop_front();
        }
    });
    new_events(&v);
    let badge = badge_of(&v);
    st(|s| {
        s.badge = badge;
        s.status = Some(v);
    });
    render_chips();
    if st(|s| s.active && s.root != R_INVALID_ID) {
        render();
    }
}

/// Toasts for what the engine just did, and the notice typed into an agent's prompt when that is on.
fn new_events(v: &Value) {
    let events: Vec<Value> = v["events"].as_array().cloned().unwrap_or_default();
    let seeded = st(|s| std::mem::replace(&mut s.seeded, true));
    let mut fresh = Vec::new();
    st(|s| {
        for e in &events {
            let id = e["id"].as_str().unwrap_or("").to_string();
            if s.seen.insert(id) && seeded {
                fresh.push(e.clone());
            }
        }
    });
    // the phones: what the web page shows as a notification
    for e in fresh.iter().rev() {
        if matches!(e["kind"].as_str(), Some("pause" | "resume" | "kill" | "lower" | "critical" | "warn" | "error")) {
            crate::server::notify::push("guard", "Neximus Guard", e["message"].as_str().unwrap_or(""), json!({ "id": e["id"] }));
        }
    }
    if fresh.is_empty() || headless() {
        return;
    }
    let cfg = config();
    for e in fresh.iter().rev() {
        let kind = e["kind"].as_str().unwrap_or("");
        let msg = e["message"].as_str().unwrap_or("");
        match kind {
            "pause" | "resume" | "kill" | "lower" | "critical" | "warn" => crate::views::toast(&format!("Guard: {msg}")),
            "error" => crate::views::toast_error(&format!("Guard: {msg}")),
            _ => {}
        }
        if kind == "pause" && cfg.tell_type {
            if let Some(unit) = e["culprit"]["agent"].as_str() {
                type_notice(unit, msg);
            }
        }
    }
}

/// Types one line into the agent's CLI prompt: printable text only, never Enter.
fn type_notice(unit: &str, msg: &str) {
    let ids: Vec<String> = app::with(|a| a.agents.iter().map(|x| x.id()).filter(|id| cgroup::unit_id(id) == unit).collect());
    for id in ids {
        let session = app::with(|a| a.manager.session(&id));
        if let Some(s) = session.filter(|s| s.is_live()) {
            let text = tellenv::safe_notice(&format!("[Neximus Guard] {msg}. Use fewer build jobs (-j2). "), 200);
            s.write(text.as_bytes());
        }
    }
}

/// The badge of the Monitor rail item (called after the rail's own badges; alerts of the Monitor come first).
pub fn apply_badge() {
    fit_chips();
    if !crate::views::services::linux::monitor::firing().is_empty() {
        return;
    }
    if let Some((text, level)) = st(|s| s.badge.clone()) {
        crate::views::rail::set_badge("monitor", &text, level_rgb(level));
    }
}

fn badge_of(v: &Value) -> Option<(String, u8)> {
    let level = v["level"].as_str().unwrap_or("ok");
    let paused = v["paused"].as_array().map(|a| a.len()).unwrap_or(0);
    if level == "ok" && paused == 0 {
        return None;
    }
    let ram = v["now"]["ram"].as_f64().unwrap_or(0.0);
    let text = if paused > 0 { format!("⏸{paused}") } else { format!("{}%", ram.round()) };
    Some((text, if level == "critical" { 2 } else { 1 }))
}

/// The line of the banner for an agent whose build the guard holds (for the agent window).
pub fn agent_banner(agent_id: &str) -> Option<String> {
    let unit = cgroup::unit_id(agent_id);
    let v = st(|s| s.status.clone())?;
    let p = v["paused"].as_array()?.iter().find(|p| p["agent"].as_str() == Some(&unit))?.clone();
    Some(format!(
        "Neximus Guard paused {} (pid {}) because memory is critical; it continues by itself when RAM is below {:.0}%.",
        p["name"].as_str().unwrap_or("a build"),
        p["pid"],
        config().thresholds.resume_ram
    ))
}

/// The texts and colours of the chips: (key, text, level 0 green .. 2 red).
fn chip_values() -> Option<Vec<(&'static str, String, u8)>> {
    let v = st(|s| s.status.clone())?;
    let n = &v["now"];
    let t = config().thresholds;
    let f = |k: &str| n[k].as_f64().unwrap_or(0.0);
    let io = f("psiIo").max(f("iowait"));
    Some(vec![
        ("cpu", format!("CPU {:.0}%", f("cpu")), grade(f("cpu"), 75.0, 95.0)),
        ("ram", format!("RAM {:.0}%", f("ram")), grade(f("ram"), (t.warn_ram - 10.0).max(50.0), t.warn_ram)),
        ("swap", format!("SWAP {:.0}%", f("swap")), grade(f("swap"), (t.warn_swap - 25.0).max(30.0), t.warn_swap)),
        ("io", format!("IO {:.0}%", io), grade(io, 10.0, 40.0)),
    ])
}

/// CPU, RAM, SWAP and IO for the rail: (label, 0..1, level 0 green .. 2 red); None before the first status.
pub fn levels() -> Option<Vec<(&'static str, f32, u8)>> {
    let v = st(|s| s.status.clone())?;
    let n = &v["now"];
    let f = |k: &str| n[k].as_f64().unwrap_or(0.0);
    let io = f("psiIo").max(f("iowait"));
    let chips = chip_values()?;
    let level = |k: &str| chips.iter().find(|c| c.0 == k).map(|c| c.2).unwrap_or(0);
    let frac = |v: f64| (v / 100.0).clamp(0.0, 1.0) as f32;
    Some(vec![("CPU", frac(f("cpu")), level("cpu")), ("RAM", frac(f("ram")), level("ram")), ("SWAP", frac(f("swap")), level("swap")), ("IO", frac(io), level("io"))])
}

fn render_chips() {
    if !st(|s| s.chips) {
        return;
    }
    let Some(chips) = chip_values() else { return };
    for (k, text, level) in &chips {
        let b = find(app::window(), &format!("guard.chip.{k}"));
        ui::set_text(b, &format!("● {text}"));
        ui::set_attr_changed(b, "Color.Text", &hex_of(level_rgb(*level)));
    }
    st(|s| s.chip_levels = chips.iter().map(|c| (c.0, c.2)).collect());
    fit_chips();
}

thread_local! {
    static FIT: RefCell<String> = const { RefCell::new(String::new()) };
}

/// Which chips the top bar shows: only the ones in trouble (yellow or red); the rail shows all four all the time.
/// Where room is short (a phone, where the rail is hidden, or the Workspace with its agents' counters) only the worst.
fn fit_chips() {
    if !st(|s| s.chips) {
        return;
    }
    let chips = st(|s| s.chip_levels.clone());
    if chips.is_empty() {
        return;
    }
    let width = widgets::window_size().0;
    let workspace = app::with(|a| a.view == "agents");
    let one_below = if workspace { 1500.0 } else { 900.0 };
    let worst = chips.iter().map(|c| c.1).max().unwrap_or(0);
    let first_worst = chips.iter().position(|c| c.1 == worst);
    let shown: Vec<bool> = chips.iter().enumerate().map(|(i, c)| c.1 > 0 && (width >= one_below || Some(i) == first_worst)).collect();
    let any = shown.iter().any(|s| *s);
    let sig = format!("{any}{shown:?}");
    if FIT.with(|f| *f.borrow() == sig) {
        return;
    }
    FIT.with(|f| *f.borrow_mut() = sig);
    ui::visible(find(app::window(), "guard.chips"), any);
    for (i, c) in chips.iter().enumerate() {
        ui::visible(find(app::window(), &format!("guard.chip.{}", c.0)), shown[i]);
    }
}

// ---------- the tab ----------

/// Shows the Guard tab in `host` (built the first time).
pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        build(host);
    }
    st(|s| s.active = true);
    st(|s| s.events_at = 0);
    poll_now();
    if st(|s| s.status.is_some()) {
        render();
    }
    if headless() {
        if let Ok(sizes) = std::env::var("NEXIMUS_GUARD_DUMP") {
            thread_local! { static DUMPED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
            if !DUMPED.with(|d| d.replace(true)) {
                dump(&sizes);
            }
        }
    }
}

/// Development check (`--test` with NEXIMUS_GUARD_DUMP=390x844,768x1024): what the tab shows, and every widget that
/// reaches past the right edge of the window at each size.
fn dump(sizes: &str) {
    let text = |n: &str| unsafe { raven::text(Rlabel_get_text(w(n))) };
    println!("guard: theme dark={} levels {} {} {} cpu-series {}", ui::app_is_dark(), hex_of(level_rgb(0)), hex_of(level_rgb(1)), hex_of(level_rgb(2)), hex_of(series_rgb("ram")));
    println!("guard: headline={:?}", text("gd.headline"));
    println!("guard: engine={:?}", text("gd.engine"));
    for k in ["cpu", "ram", "swap", "io", "pcpu", "pmem", "pio"] {
        println!("guard: gauge {k}={:?} {:?}", text(&format!("gd.v.{k}")), if w(&format!("gd.s.{k}")) != R_INVALID_ID { text(&format!("gd.s.{k}")) } else { String::new() });
    }
    println!("guard: helper={:?} protected={:?}", text("gd.h.status"), text("gd.protected").chars().take(120).collect::<String>());
    println!("guard: env={:?}", text("gd.env"));
    println!("guard: cgroups={:?}", text("gd.cg.note"));
    println!("guard: top rows={} rules={} agents={} hist points={}", st(|s| s.top.len()), st(|s| s.rules_n), unsafe { Rwidget_get_child_count(w("gd.agents")) }, st(|s| s.hist.len()));
    fn walk(widget: Rid, win_w: f32, path: &str, out: &mut Vec<String>) {
        if unsafe { Rwidget_get_visibility(widget) } != R_VISIBLE {
            return;
        }
        let (mut x, mut y, mut wd, mut h) = (0.0, 0.0, 0.0, 0.0);
        unsafe { Rwidget_get_rect(widget, &mut x, &mut y, &mut wd, &mut h) };
        let name = unsafe { raven::text(Rwidget_get_name(widget)) };
        let path = if name.is_empty() { path.to_string() } else { name.clone() };
        if wd > 0.0 && x + wd > win_w + 1.0 {
            let kind = unsafe { Rwidget_get_type(widget) };
            let label: String = if kind == R_WIDGET_LABEL { unsafe { raven::text(Rlabel_get_text(widget)) }.chars().take(30).collect() } else { String::new() };
            out.push(format!("{}<{kind:#x} {label:?}>@{x:.0}+{wd:.0}", if name.is_empty() { format!("(in {path})") } else { name }));
        }
        let n = unsafe { Rwidget_get_child_count(widget) };
        for i in 0..n {
            walk(unsafe { Rwidget_get_child(widget, i) }, win_w, &path, out);
        }
    }
    for size in sizes.split(',') {
        let Some((sw, sh)) = size.split_once('x').and_then(|(a, b)| Some((a.parse::<i32>().ok()?, b.parse::<i32>().ok()?))) else { continue };
        unsafe {
            Rwindow_set_size(app::window(), sw, sh);
            Rdraw_frame();
        }
        render();
        render_chips();
        unsafe { Rdraw_frame() };
        let (mut rw, mut rh) = (0, 0);
        unsafe { Rwindow_get_size(app::window(), &mut rw, &mut rh) };
        let mut out = Vec::new();
        walk(st(|s| s.root), rw as f32, "", &mut out);
        // the top bar with the chips, and the header of the Monitor menu with its tabs
        let bar = unsafe { Rwidget_get_parent(find(app::window(), "guard.chips")) };
        walk(bar, rw as f32, "topbar", &mut out);
        walk(unsafe { Rwidget_get_parent(find(app::window(), "mon.tab.guard")) }, rw as f32, "mon.header", &mut out);
        let shown: Vec<String> = ["cpu", "ram", "swap", "io"]
            .iter()
            .filter(|k| unsafe { Rwidget_get_visibility(find(app::window(), &format!("guard.chip.{k}"))) } == R_VISIBLE)
            .map(|k| k.to_string())
            .collect();
        println!("guard: {size} chips shown: {}", shown.join(" "));
        if std::env::var("NEXIMUS_GUARD_DUMP_AGENTS").is_ok() {
            // the Workspace has the agents' counters in the top bar too
            crate::show_view("agents");
            fit_chips();
            unsafe { Rdraw_frame() };
            let mut o = Vec::new();
            walk(bar, rw as f32, "topbar", &mut o);
            println!("guard: {size} workspace top bar past the right edge: {}", if o.is_empty() { "none".to_string() } else { o.join(", ") });
            crate::show_view("monitor");
        }
        let (mut x, mut y, mut gw, mut gh) = (0.0, 0.0, 0.0, 0.0);
        unsafe { Rwidget_get_rect(w("gd.gauges"), &mut x, &mut y, &mut gw, &mut gh) };
        println!("guard: {size} → window {rw}x{rh}, tab {gw:.0} wide; past the right edge: {}", if out.is_empty() { "none".to_string() } else { out.join(", ") });
    }
}

pub fn hide() {
    st(|s| s.active = false);
}

fn build(host: Rid) {
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("monitor-guard.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.root = root);
    setup_plots();
    widgets::table_init(w("gd.top"), Some(Box::new(top_color)), None, None, Some(Box::new(|row| top_actions(row as usize))));
    // right-click a process: what its dialog does, in a menu
    rowfx::table_menu(w("gd.top"), |row| top_menu(row as usize));
    rt::on_arg("gd.top", |arg, _| {
        let Some((cmd, row)) = arg.split_once('|') else { return };
        let (cmd, row) = (cmd.to_string(), row.parse::<usize>().unwrap_or(usize::MAX));
        rt::later(0.0, move || top_do(row, &cmd));
    });
    rt::on_arg("gd.resume", |pid, _| {
        if let Ok(pid) = pid.parse::<u64>() {
            send(json!({"cmd": "resume", "pid": pid}), report);
        }
    });
    widgets::table_init(w("gd.events"), None, None, None, None);
    let c = config();
    fill_settings(&c);
    ui::on_check(w("gd.enabled"), |on| {
        let mut c = config();
        if c.enabled != on {
            c.enabled = on;
            save_config(&c);
            if on {
                start_now();
            }
        }
    });
    let switch = |name: &str, set: fn(&mut Config, bool), get: fn(&Config) -> bool| {
        ui::on_check(w(name), move |on| {
            let mut c = config();
            if get(&c) != on {
                set(&mut c, on);
                save_config(&c);
            }
        });
    };
    switch("gd.cgroups", |c, v| c.cgroups = v, |c| c.cgroups);
    switch("gd.autoprio", |c, v| c.auto_priority = v, |c| c.auto_priority);
    switch("gd.autopause", |c, v| c.auto_pause = v, |c| c.auto_pause);
    switch("gd.notify", |c, v| c.notify = v, |c| c.notify);
    switch("gd.protect", |c, v| c.protect = v, |c| c.protect);
    switch("gd.tellenv", |c, v| c.tell_env = v, |c| c.tell_env);
    switch("gd.telltype", |c, v| c.tell_type = v, |c| c.tell_type);
    ui::on_check(w("gd.login"), |on| {
        if autostart::enabled() != on {
            match autostart::set(on) {
                Ok(()) => crate::views::toast(if on { "The guard starts at login." } else { "The guard no longer starts at login." }),
                Err(e) => crate::views::toast_error(&format!("Autostart: {e}")),
            }
        }
    });
    widgets::on_click(w("gd.start"), start_now);
    widgets::on_click(w("gd.resumeall"), || send(json!({"cmd": "resumeAll"}), |r| report(r)));
    rt::on("gd.resumeall-ctx", || send(json!({"cmd": "resumeAll"}), report));
    widgets::on_click(w("gd.rule.add"), || {
        let mut rules = read_rules();
        rules.push(Rule::default());
        draw_rules(&rules);
    });
    widgets::on_click(w("gd.rule.reset"), || {
        if widgets::confirm("Reset the rules?", "The rules go back to the defaults (builds, linkers and language servers). Your own rules are removed when you save.") {
            draw_rules(&default_rules());
        }
    });
    widgets::on_click(w("gd.rule.save"), || {
        let rules: Vec<Rule> = read_rules().into_iter().filter(|r| !r.pattern.trim().is_empty()).collect();
        let mut c = config();
        c.rules = rules;
        save_config(&c);
        draw_rules(&c.rules);
        crate::views::toast("Rules saved.");
    });
    widgets::on_click(w("gd.t.defaults"), || fill_thresholds(&Thresholds::default(), 1.5));
    widgets::on_click(w("gd.t.save"), save_thresholds);
    widgets::on_click(w("gd.p.save"), || {
        let mut c = config();
        c.protect_extra = ui::input_text(w("gd.p.extra")).split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        match ui::input_text(w("gd.p.value")).trim().parse::<i32>() {
            Ok(v) if (super::helper::MIN_VALUE..=0).contains(&v) => c.protect_value = v,
            _ => return crate::views::toast_error("oom_score_adj: a number from -900 to 0."),
        }
        save_config(&c);
        crate::views::toast("Protected apps saved.");
    });
    widgets::on_click(w("gd.h.install"), install_helper);
    widgets::on_click(w("gd.h.uninstall"), uninstall_helper);
    widgets::on_click(w("gd.term.close"), || {
        if let Some(t) = st(|s| s.term.clone()) {
            t.attach(None);
        }
        ui::visible(w("gd.term.box"), false);
        render_helper();
    });
    widgets::on_click(w("gd.hist.save"), || {
        let mut c = config();
        match ui::input_text(w("gd.retention")).trim().parse::<u32>() {
            Ok(d) if (1..=365).contains(&d) => c.retention_days = d,
            _ => return crate::views::toast_error("Keep: 1 to 365 days."),
        }
        save_config(&c);
        crate::views::toast("Saved.");
    });
    // the history is this machine's own record: cleared at once, with Undo (no question first)
    widgets::on_click(w("gd.hist.clear"), || {
        let gone: Vec<Value> = app::with(|a| a.store.items(EVENTS));
        if gone.is_empty() {
            return crate::views::toast("The history is empty.");
        }
        app::with(|a| {
            for e in &gone {
                if let Some(id) = e["id"].as_str() {
                    a.store.delete(EVENTS, id);
                }
            }
        });
        st(|s| s.events_at = 0);
        render_history();
        let n = gone.len();
        crate::views::motion::toast_undo(&format!("History cleared ({n} event{})", if n == 1 { "" } else { "s" }), move || {
            app::with(|a| {
                for e in &gone {
                    if let Some(id) = e["id"].as_str() {
                        a.store.put(EVENTS, id, e);
                    }
                }
            });
            st(|s| s.events_at = 0);
            render_history();
            crate::views::motion::toast_ok("History restored");
        });
    });
    let term = TermView::new(w("gd.term"));
    st(|s| s.term = Some(term));
    ui::set_text(w("gd.h.files"), &helper_files_text());
}

fn report(r: Result<String, String>) {
    match r {
        Ok(m) if !m.is_empty() => crate::views::toast(&m),
        Ok(_) => {}
        Err(e) => crate::views::toast_error(&e),
    }
}

fn setup_plots() {
    let dark = ui::app_is_dark();
    if st(|s| s.plots_dark == Some(dark)) {
        return;
    }
    st(|s| s.plots_dark = Some(dark));
    let setup = |plot: Rid, series: &[(&str, &str)], max: Option<f64>| unsafe {
        Rplot_clear(plot);
        for (name, key) in series {
            let i = Rplot_add_series(plot, cstr(name).as_ptr());
            let (r, g, b) = series_rgb(key);
            Rplot_set_series_color(plot, i, r, g, b, 1.0);
            Rplot_set_series_line(plot, i, R_PLOT_LINE_SOLID, 1.5);
            Rplot_set_series_fill(plot, i, 0.12);
        }
        Rplot_set_legend(plot, R_PLOT_LEGEND_TOP_LEFT);
        Rplot_set_axis_visible(plot, R_PLOT_X, 0);
        if let Some(m) = max {
            Rplot_set_axis_format(plot, R_PLOT_Y, cstr("%.0f%%").as_ptr());
            Rplot_set_axis_range(plot, R_PLOT_Y, 0.0, m);
            Rplot_set_axis_locked(plot, R_PLOT_Y, 1);
        }
    };
    setup(w("gd.g.use"), &[("CPU", "cpu"), ("RAM", "ram"), ("Swap", "swap"), ("IO wait", "io")], Some(100.0));
    setup(w("gd.g.psi"), &[("CPU some", "cpu"), ("Memory some", "ram"), ("Memory full", "full"), ("IO some", "io")], None);
    let hist = w("gd.g.hist");
    unsafe {
        Rplot_clear(hist);
        for (name, key) in [("Warnings", "warn"), ("Pauses", "full")] {
            let i = Rplot_add_series(hist, cstr(name).as_ptr());
            let (r, g, b) = series_rgb(key);
            Rplot_set_series_color(hist, i, r, g, b, 1.0);
            Rplot_set_series_step(hist, i, 1);
            Rplot_set_series_fill(hist, i, 0.2);
            Rplot_set_series_marker(hist, i, R_PLOT_MARKER_CIRCLE, 4.0);
        }
        Rplot_set_legend(hist, R_PLOT_LEGEND_TOP_LEFT);
        Rplot_set_axis_format(hist, R_PLOT_X, cstr("%.0f d").as_ptr());
        Rplot_set_axis_label(hist, R_PLOT_X, cstr("days ago").as_ptr());
        Rplot_set_axis_inverted(hist, R_PLOT_X, 1);
    }
}

fn fill_settings(c: &Config) {
    widgets::set_checked(w("gd.enabled"), c.enabled);
    widgets::set_checked(w("gd.cgroups"), c.cgroups);
    widgets::set_checked(w("gd.autoprio"), c.auto_priority);
    widgets::set_checked(w("gd.autopause"), c.auto_pause);
    widgets::set_checked(w("gd.notify"), c.notify);
    widgets::set_checked(w("gd.protect"), c.protect);
    widgets::set_checked(w("gd.tellenv"), c.tell_env);
    widgets::set_checked(w("gd.telltype"), c.tell_type);
    widgets::set_checked(w("gd.login"), autostart::enabled());
    ui::set_input_text(w("gd.p.extra"), &c.protect_extra.join(", "));
    ui::set_input_text(w("gd.p.value"), &c.protect_value.to_string());
    ui::set_input_text(w("gd.retention"), &c.retention_days.to_string());
    fill_thresholds(&c.thresholds, c.interval);
    draw_rules(&c.rules);
}

fn num(v: f64) -> String {
    if v.fract() == 0.0 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

fn fill_thresholds(t: &Thresholds, interval: f64) {
    for (k, v) in [("warnRam", t.warn_ram), ("warnSwap", t.warn_swap), ("pauseRam", t.pause_ram), ("pauseSwap", t.pause_swap), ("pausePsi", t.pause_psi), ("resumeRam", t.resume_ram), ("resumeSwap", t.resume_swap), ("interval", interval)] {
        ui::set_input_text(w(&format!("gd.t.{k}")), &num(v));
    }
}

fn save_thresholds() {
    let read = |k: &str| ui::input_text(w(&format!("gd.t.{k}"))).trim().replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite());
    let mut vals = Vec::new();
    for k in ["warnRam", "warnSwap", "pauseRam", "pauseSwap", "pausePsi", "resumeRam", "resumeSwap"] {
        match read(k) {
            Some(v) if (1.0..=100.0).contains(&v) => vals.push(v),
            _ => {
                ui::set_text(w("gd.t.error"), "Each threshold is a number from 1 to 100.");
                return;
            }
        }
    }
    let t = Thresholds { warn_ram: vals[0], warn_swap: vals[1], pause_ram: vals[2], pause_swap: vals[3], pause_psi: vals[4], resume_ram: vals[5], resume_swap: vals[6] };
    let err = if t.pause_ram < t.warn_ram || t.pause_swap < t.warn_swap {
        "Pause lines must be at or above the warn lines."
    } else if t.resume_ram >= t.pause_ram || t.resume_swap >= t.pause_swap {
        "Resume lines must be below the pause lines."
    } else {
        ""
    };
    let interval = read("interval").unwrap_or(1.5);
    let err = if err.is_empty() && !(1.0..=10.0).contains(&interval) { "Sample every: 1 to 10 seconds." } else { err };
    ui::set_text(w("gd.t.error"), err);
    if !err.is_empty() {
        return;
    }
    let mut c = config();
    c.thresholds = t;
    c.interval = interval;
    save_config(&c);
    crate::views::toast("Thresholds saved.");
}

// ---------- rules ----------

fn draw_rules(rules: &[Rule]) {
    let list = w("gd.rules");
    ui::clear(list);
    for (i, r) in rules.iter().enumerate() {
        let check = |k: &str, label: &str, on: bool, tip: &str| format!(r#"<Checkbox Name="gd.r.{i}.{k}" Text="{label}" Checked="{on}" Tooltip="{tip}" Slot.VAlign="Center"/>"#);
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="8,6"><WrapBox Spacing="8">
  <Checkbox Name="gd.r.{i}.on" Style="Switch" Checked="{on}" Tooltip="Rule on" Slot.VAlign="Center"/>
  <TextInput Name="gd.r.{i}.pattern" Text="{pattern}" Placeholder="name, e.g. rustc or ld.*" Width="170"/>
  <TextInput Name="gd.r.{i}.args" Text="{args}" Placeholder="only when the command holds… (optional)" Width="240"/>
  {nice}{ionice}{oom}{pause}
  <Button Name="gd.r.{i}.del" Text="&#xf1f8;" Style="Flat" Tooltip="Remove this rule (saved with Save rules)"/>
</WrapBox></Border>"#,
                on = r.on,
                pattern = esc(&r.pattern),
                args = esc(&r.args),
                nice = check("nice", "nice 19", r.nice, "Lowest CPU priority"),
                ionice = check("ionice", "ionice idle", r.ionice, "Disk only when nothing else needs it"),
                oom = check("oom", "OOM first", r.oom, "oom_score_adj 1000"),
                pause = check("pause", "Pause", r.pause, "May be paused when memory is critical"),
            ),
        );
        widgets::on_click(w(&format!("gd.r.{i}.del")), move || {
            let mut rules = read_rules();
            if i >= rules.len() {
                return;
            }
            let gone = rules.remove(i);
            // drawn again after the click (the button is part of what is drawn)
            let shown = rules.clone();
            rt::later(0.0, move || draw_rules(&shown));
            let label = if gone.pattern.is_empty() { "Empty rule".to_string() } else { format!("Rule \"{}\"", gone.pattern) };
            crate::views::motion::toast_undo(&format!("{label} removed (Save rules keeps it so)"), move || {
                let mut rules = read_rules();
                rules.insert(i.min(rules.len()), gone);
                draw_rules(&rules);
            });
        });
    }
    st(|s| s.rules_n = rules.len());
}

fn read_rules() -> Vec<Rule> {
    let n = st(|s| s.rules_n);
    (0..n)
        .map(|i| {
            let c = |k: &str| widgets::checked(w(&format!("gd.r.{i}.{k}")));
            Rule {
                pattern: ui::input_text(w(&format!("gd.r.{i}.pattern"))).trim().to_string(),
                args: ui::input_text(w(&format!("gd.r.{i}.args"))).trim().to_string(),
                on: c("on"),
                nice: c("nice"),
                ionice: c("ionice"),
                oom: c("oom"),
                pause: c("pause"),
            }
        })
        .collect()
}

// ---------- rendering ----------

fn render() {
    let Some(v) = st(|s| s.status.clone()) else { return };
    setup_plots();
    render_head(&v);
    render_gauges(&v);
    render_graphs();
    render_top(&v);
    render_paused(&v);
    render_agents(&v);
    render_protected(&v);
    render_helper_from(&v);
    render_env(&v);
    if now_ms() - st(|s| s.events_at) > 15_000 {
        render_history();
    }
}

fn render_head(v: &Value) {
    let level = v["level"].as_str().unwrap_or("ok");
    let e = &v["engine"];
    let running = e["observer"].as_bool() == Some(false);
    let enabled = e["enabled"].as_bool().unwrap_or(true) && config().enabled;
    let g = match level {
        "critical" => 2,
        "warn" => 1,
        _ => 0,
    };
    ui::set_attr(w("gd.dot"), "Color", &hex_of(if running && enabled { level_rgb(g) } else { role(R_COLOR_TEXT_DISABLED) }));
    let paused = v["paused"].as_array().cloned().unwrap_or_default();
    let headline = if !enabled {
        "The guard is off".to_string()
    } else if !running {
        "The guard is not running".to_string()
    } else {
        match level {
            "critical" => "Memory is critical".to_string(),
            "warn" => "Memory is running out".to_string(),
            _ => "All good: the desktop has room".to_string(),
        }
    };
    ui::set_text(w("gd.headline"), &headline);
    widgets::set_checked(w("gd.enabled"), config().enabled);
    let engine = if running {
        let host = if e["host"] == "daemon" { "in the terminal daemon (keeps watching with the window closed)" } else { "in this window (the terminal daemon could not run it)" };
        let sandbox = e["sandbox"].as_u64().map(|p| format!(" · sandbox: only below pid {p}")).unwrap_or_default();
        format!(
            "Running {host} · pid {} · every {} s · its own use {:.1}% CPU, {} · {} processes, {} of them builds{sandbox}",
            e["pid"],
            num(e["interval"].as_f64().unwrap_or(1.5)),
            e["cpu"].as_f64().unwrap_or(0.0),
            fmt_bytes(e["rss"].as_f64().unwrap_or(0.0)),
            e["procs"],
            e["heavy"]
        )
    } else if enabled {
        "Shown from this window only: nothing is lowered, protected or paused until the guard runs.".to_string()
    } else {
        "Turn it on to lower builds, protect the desktop and pause builds when memory is critical.".to_string()
    };
    ui::set_text(w("gd.engine"), &engine);
    ui::visible(w("gd.start"), !running && !headless());
    ui::visible(w("gd.resumeall"), !paused.is_empty());
    let banner = w("gd.banner");
    ui::visible(banner, !paused.is_empty());
    if !paused.is_empty() {
        let t = config().thresholds;
        let names: Vec<String> = paused
            .iter()
            .map(|p| format!("{} (pid {}{})", p["name"].as_str().unwrap_or("?"), p["pid"], p["agent"].as_str().map(|a| format!(", agent {}", agent_name(v, a))).unwrap_or_default()))
            .collect();
        ui::set_text(w("gd.banner.text"), &format!("Paused: {}. They continue by themselves, oldest first, when RAM is below {:.0}% and swap below {:.0}%.", names.join(", "), t.resume_ram, t.resume_swap));
    }
}

fn agent_name(v: &Value, unit: &str) -> String {
    v["agents"].as_array().and_then(|a| a.iter().find(|x| x["unit"].as_str() == Some(unit))).and_then(|x| x["name"].as_str().map(String::from)).unwrap_or_else(|| unit.to_string())
}

fn gauge(key: &str, value: f64, text: &str, sub: &str, level: u8) {
    unsafe { Rprogress_bar_set_value(w(&format!("gd.b.{key}")), (value / 100.0).clamp(0.0, 1.0) as f32) };
    ui::set_attr(w(&format!("gd.b.{key}")), "Color.Accent", &hex_of(level_rgb(level)));
    ui::set_text(w(&format!("gd.v.{key}")), text);
    let s = w(&format!("gd.s.{key}"));
    if s != R_INVALID_ID {
        ui::set_text(s, sub);
    }
}

fn render_gauges(v: &Value) {
    let n = &v["now"];
    let f = |k: &str| n[k].as_f64().unwrap_or(0.0);
    let t = config().thresholds;
    let cores = v["cores"].as_u64().unwrap_or(1);
    gauge("cpu", f("cpu"), &format!("{:.0}%", f("cpu")), &format!("{cores} cores · IO wait {:.0}%", f("iowait")), grade(f("cpu"), 75.0, 95.0));
    gauge("ram", f("ram"), &format!("{:.0}%", f("ram")), &format!("{} of {}", fmt_bytes(f("ramUsed")), fmt_bytes(f("ramTotal"))), grade(f("ram"), t.resume_ram, t.warn_ram));
    let swap_sub = if f("swapTotal") > 0.0 { format!("{} of {}", fmt_bytes(f("swapUsed")), fmt_bytes(f("swapTotal"))) } else { "no swap".into() };
    gauge("swap", f("swap"), &format!("{:.0}%", f("swap")), &swap_sub, grade(f("swap"), t.resume_swap, t.warn_swap));
    let io = f("psiIo").max(f("iowait"));
    gauge("io", io, &format!("{:.0}%", io), &format!("▼ {}  ▲ {}", fmt_rate(f("diskR")), fmt_rate(f("diskW"))), grade(io, 10.0, 40.0));
    gauge("pcpu", f("psiCpu"), &format!("{:.1}%", f("psiCpu")), "", grade(f("psiCpu"), 20.0, 60.0));
    gauge("pmem", f("psiMem"), &format!("{:.1}%", f("psiMem")), &format!("full {:.1}% · pause > {}", f("psiMemFull"), num(t.pause_psi)), grade(f("psiMemFull"), t.pause_psi / 2.0, t.pause_psi));
    gauge("pio", f("psiIo"), &format!("{:.1}%", f("psiIo")), &format!("full {:.1}%", f("psiIoFull")), grade(f("psiIo"), 10.0, 40.0));
}

fn render_graphs() {
    let hist: Vec<(i64, [f64; 8])> = st(|s| s.hist.iter().cloned().collect());
    if hist.is_empty() {
        return;
    }
    let t0 = hist[0].0 as f64;
    let xs: Vec<f64> = hist.iter().map(|h| (h.0 as f64 - t0) / 1000.0).collect();
    let set = |plot: Rid, series: usize, idx: usize| {
        let ys: Vec<f64> = hist.iter().map(|h| h.1[idx]).collect();
        unsafe { Rplot_set_series_data(plot, series as i32, xs.as_ptr(), ys.as_ptr(), ys.len() as i32) };
    };
    let (u, p) = (w("gd.g.use"), w("gd.g.psi"));
    for (s, i) in [(0, 0), (1, 1), (2, 2), (3, 3)] {
        set(u, s, i);
    }
    for (s, i) in [(0, 4), (1, 5), (2, 6), (3, 7)] {
        set(p, s, i);
    }
    let x1 = xs.last().copied().unwrap_or(1.0).max(1.0);
    let pmax = hist.iter().flat_map(|h| h.1[4..8].iter().copied()).fold(5.0_f64, f64::max).min(100.0);
    unsafe {
        Rplot_set_axis_range(u, R_PLOT_X, 0.0, x1);
        Rplot_set_axis_range(u, R_PLOT_Y, 0.0, 100.0);
        Rplot_set_axis_range(p, R_PLOT_X, 0.0, x1);
        Rplot_set_axis_range(p, R_PLOT_Y, 0.0, (pmax * 1.15).ceil());
    }
}

/// The columns of the top consumers for the width of the window: 0 phone (name, agent, CPU, memory), 1 tablet
/// (no disk, nice and OOM columns, so that the table does not scroll sideways), 2 desktop (all of them).
fn top_mode() -> u8 {
    let w = crate::views::responsive::width();
    if widgets::narrow() {
        0
    } else if w < 1100.0 {
        1
    } else {
        2
    }
}

fn top_color(row: usize, col: usize) -> Option<(f32, f32, f32)> {
    let p = st(|s| s.top.get(row).cloned())?;
    // where the CPU and state columns are in this mode
    let (cpu_col, state_col) = match top_mode() {
        0 => (2, usize::MAX),
        1 => (3, 5),
        _ => (3, 8),
    };
    if p["paused"].as_bool() == Some(true) && col == state_col {
        return Some(level_rgb(2));
    }
    if col == cpu_col && p["cpu"].as_f64().unwrap_or(0.0) >= 90.0 {
        return Some(level_rgb(1));
    }
    if col == state_col && (p["protected"].as_bool() == Some(true) || p["cli"].as_bool() == Some(true)) {
        return Some(level_rgb(0));
    }
    None
}

fn render_top(v: &Value) {
    let mut top: Vec<Value> = v["top"].as_array().cloned().unwrap_or_default();
    top.sort_by(|a, b| {
        let k = |p: &Value| p["cpu"].as_f64().unwrap_or(0.0) * 1e9 + p["rss"].as_f64().unwrap_or(0.0) / 1e3;
        k(b).total_cmp(&k(a))
    });
    let mode = top_mode();
    let table = w("gd.top");
    if mode == 0 {
        widgets::table_columns(table, &[("Name", 100.0, 0.0, 0.0), ("Agent", 62.0, 1.0, 0.0), ("CPU", 54.0, 0.0, 1.0), ("Memory", 78.0, 0.0, 1.0)]);
    } else if mode == 1 {
        widgets::table_columns(
            table,
            &[("PID", 64.0, 0.0, 1.0), ("Name", 120.0, 0.0, 0.0), ("Agent / project", 140.0, 1.0, 0.0), ("CPU%", 68.0, 0.0, 1.0), ("Memory", 82.0, 0.0, 1.0), ("State", 90.0, 0.0, 0.0)],
        );
    } else {
        widgets::table_columns(
            table,
            &[("PID", 70.0, 0.0, 1.0), ("Name", 140.0, 0.0, 0.0), ("Agent / project", 160.0, 1.0, 0.0), ("CPU%", 60.0, 0.0, 1.0), ("Memory", 80.0, 0.0, 1.0), ("Disk r / w", 130.0, 0.0, 1.0), ("NI", 40.0, 0.0, 1.0), ("OOM", 55.0, 0.0, 1.0), ("State", 90.0, 0.0, 0.0)],
        );
    }
    let rows: Vec<Vec<String>> = top
        .iter()
        .map(|p| {
            let who = match (p["agentName"].as_str(), p["project"].as_str()) {
                (Some(a), Some(pr)) => format!("{a} · {pr}"),
                (Some(a), None) => a.to_string(),
                (None, Some(pr)) => pr.to_string(),
                _ => if p["own"].as_bool() == Some(true) { "–".into() } else { "(other user)".into() },
            };
            let state = if p["paused"].as_bool() == Some(true) {
                "paused".to_string()
            } else if p["cli"].as_bool() == Some(true) {
                "agent CLI".into()
            } else if p["protected"].as_bool() == Some(true) {
                "protected".into()
            } else if let Some(r) = p["rule"].as_str() {
                format!("rule {r}")
            } else {
                p["state"].as_str().unwrap_or("").to_string()
            };
            let name = p["name"].as_str().unwrap_or("").to_string();
            let cpu = format!("{:.0}", p["cpu"].as_f64().unwrap_or(0.0));
            let mem = fmt_bytes(p["rss"].as_f64().unwrap_or(0.0));
            if mode == 0 {
                vec![name, who, cpu, mem]
            } else if mode == 1 {
                vec![p["pid"].to_string(), name, who, cpu, mem, state]
            } else {
                let io = if p["own"].as_bool() == Some(true) { format!("{} / {}", fmt_rate(p["ioR"].as_f64().unwrap_or(0.0)), fmt_rate(p["ioW"].as_f64().unwrap_or(0.0))) } else { "–".into() };
                let oom = p["oom"].as_i64().map(|o| o.to_string()).unwrap_or_else(|| "–".into());
                vec![p["pid"].to_string(), name, who, cpu, mem, io, p["nice"].to_string(), oom, state]
            }
        })
        .collect();
    st(|s| s.top = top);
    widgets::table_set_rows(table, rows);
}

fn top_actions(row: usize) {
    let Some(p) = st(|s| s.top.get(row).cloned()) else { return };
    let running = st(|s| s.status.as_ref().is_some_and(|v| v["engine"]["observer"].as_bool() == Some(false)));
    if !running {
        return crate::views::toast_error("The guard is not running: start it first.");
    }
    if p["own"].as_bool() != Some(true) {
        return crate::views::toast_error("That is another user's process: the guard leaves it alone.");
    }
    let pid = p["pid"].as_u64().unwrap_or(0);
    let start = p["start"].as_u64().unwrap_or(0);
    let name = p["name"].as_str().unwrap_or("").to_string();
    if p["cli"].as_bool() == Some(true) || p["protected"].as_bool() == Some(true) {
        return crate::views::toast(&format!("{name} is an agent's CLI or a protected app: the guard never touches it."));
    }
    let paused = p["paused"].as_bool() == Some(true);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{w}">
  <VBox Spacing="10">
    <Label Text="{title}" TextSize="16"/>
    <Label Class="mono" Text="{cmd}" Wrap="true" Selectable="true"/>
    <Label Class="muted" Wrap="true" Text="{info}"/>
    <WrapBox Spacing="6">
      <Button Name="ga.{pause}" Text="{pause_label}" Style="Primary"/>
      <Button Name="ga.lower" Text="Lower priority" Tooltip="nice 19, ionice idle and oom_score_adj 1000 for it and what it started"/>
      <Button Name="ga.kill" Text="Kill…" Class="danger" Tooltip="SIGTERM to it and what it started, SIGKILL after 5 s"/>
    </WrapBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Name="ga.cancel" Text="Cancel"/></HBox>
  </VBox>
</Border>"#,
        w = widgets::fit_width(560.0),
        title = esc(&format!("Process {pid}: {name}")),
        cmd = esc(p["cmd"].as_str().unwrap_or("")),
        info = esc(&format!(
            "CPU {:.0}% · {} · nice {} · oom_score_adj {}{}. Pause stops it and everything it started (a whole build) until you resume it.",
            p["cpu"].as_f64().unwrap_or(0.0),
            fmt_bytes(p["rss"].as_f64().unwrap_or(0.0)),
            p["nice"],
            p["oom"],
            p["agentName"].as_str().map(|a| format!(" · agent {a}")).unwrap_or_default()
        )),
        pause = if paused { "resume" } else { "pause" },
        pause_label = if paused { "Resume" } else { "Pause" },
    );
    let choice = Rc::new(RefCell::new(String::new()));
    let c2 = choice.clone();
    widgets::run(&xml, move |c| {
        for b in ["pause", "resume", "lower", "kill"] {
            let ch = c2.clone();
            widgets::on_click(find(c, &format!("ga.{b}")), move || {
                *ch.borrow_mut() = b.to_string();
                widgets::close(c, 1);
            });
        }
        widgets::on_click(find(c, "ga.cancel"), move || widgets::close(c, 0));
    });
    let cmd = choice.borrow().clone();
    if cmd.is_empty() {
        return;
    }
    if cmd == "kill" && !widgets::confirm("Kill this process?", &format!("{name} (pid {pid}) and every process it started get SIGTERM, then SIGKILL after 5 s. Unsaved work in them is lost.")) {
        return;
    }
    send(json!({"cmd": cmd, "pid": pid, "start": start}), report);
}

/// The right-click menu of a process of the top list: what its dialog does.
fn top_menu(row: usize) -> rowfx::Items {
    let Some(p) = st(|s| s.top.get(row).cloned()) else { return Vec::new() };
    let pid = p["pid"].as_u64().unwrap_or(0);
    let name = p["name"].as_str().unwrap_or("?").to_string();
    let own = p["own"].as_bool() == Some(true);
    let hands_off = p["cli"].as_bool() == Some(true) || p["protected"].as_bool() == Some(true);
    let paused = p["paused"].as_bool() == Some(true);
    let a = |cmd: &str| if own && !hands_off { format!("gd.top:{cmd}|{row}") } else { String::new() };
    let mut items = vec![rowfx::item(&format!("{name} ({pid})"), String::new()), rowfx::sep()];
    if hands_off {
        items.push(rowfx::item("An agent's CLI or a protected app: left alone", String::new()));
    } else if !own {
        items.push(rowfx::item("Another user's process: left alone", String::new()));
    }
    items.push(rowfx::item(if paused { "\u{f04b}  Resume" } else { "\u{f04c}  Pause (with what it started)" }, a(if paused { "resume" } else { "pause" })));
    items.push(rowfx::item("Lower priority", a("lower")));
    items.push(rowfx::item("Kill…", a("kill")));
    items.push(rowfx::sep());
    items.push(rowfx::item("Copy the PID", format!("gd.top:copy-pid|{row}")));
    items.push(rowfx::item("Copy the command", format!("gd.top:copy-cmd|{row}")));
    items
}

fn top_do(row: usize, cmd: &str) {
    let Some(p) = st(|s| s.top.get(row).cloned()) else { return };
    let pid = p["pid"].as_u64().unwrap_or(0);
    match cmd {
        "copy-pid" => {
            ui::clipboard_set(&pid.to_string());
            crate::views::toast(&format!("Copied {pid}"));
        }
        "copy-cmd" => {
            ui::clipboard_set(p["cmd"].as_str().unwrap_or(""));
            crate::views::toast("Command copied");
        }
        "pause" | "resume" | "lower" | "kill" => {
            let name = p["name"].as_str().unwrap_or("?");
            if cmd == "kill" && !widgets::confirm("Kill this process?", &format!("{name} (pid {pid}) and every process it started get SIGTERM, then SIGKILL after 5 s. Unsaved work in them is lost.")) {
                return;
            }
            send(json!({"cmd": cmd, "pid": pid, "start": p["start"].as_u64().unwrap_or(0)}), report);
        }
        _ => {}
    }
}

fn render_paused(v: &Value) {
    let list = w("gd.paused");
    let paused = v["paused"].as_array().cloned().unwrap_or_default();
    let sig = paused.iter().map(|p| format!("{}:{}", p["pid"], p["members"].as_array().map(|m| m.len()).unwrap_or(0))).collect::<Vec<_>>().join(",");
    if st(|s| s.paused_sig == sig) {
        return;
    }
    st(|s| s.paused_sig = sig);
    ui::clear(list);
    for p in &paused {
        let pid = p["pid"].as_u64().unwrap_or(0);
        let who = p["agent"].as_str().map(|a| format!(" · agent {}", agent_name(v, a))).unwrap_or_default();
        let how = if p["cgroup"].is_string() { "cgroup frozen" } else { "stopped" };
        let xml = format!(
            r#"<Border Name="gd.p:{pid}" Class="card" Padding="8,6"><WrapBox Spacing="10"><Label Class="bad" Text="⏸" Slot.VAlign="Center"/><Label Text="{}" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Wrap="true" Slot.VAlign="Center"/><Button Name="gd.pz.{pid}" Text="&#xf04b;  Resume"/></WrapBox></Border>"#,
            esc(&format!("{} (pid {pid}){who}", p["name"].as_str().unwrap_or("?"))),
            esc(&format!("{} processes {how} {} · {} · {}", p["members"].as_array().map(|m| m.len()).unwrap_or(0), local_stamp(p["at"].as_i64().unwrap_or(0)), fmt_bytes(p["rss"].as_f64().unwrap_or(0.0)), if p["auto"].as_bool() == Some(true) { "by the guard" } else { "by hand" }))
        );
        ui::add_xml(list, &xml);
        widgets::on_click(w(&format!("gd.pz.{pid}")), move || send(json!({"cmd": "resume", "pid": pid}), report));
    }
    rowfx::wire_rows(list, "gd.p:", |pid| vec![rowfx::item(&format!("Paused: pid {pid}"), String::new()), rowfx::sep(), rowfx::item("\u{f04b}  Resume", format!("gd.resume:{pid}")), rowfx::item("Resume everything paused", "gd.resumeall-ctx".to_string())]);
}

fn render_agents(v: &Value) {
    let c = config();
    let support = &v["cgroups"];
    let cg_ok = support["ok"].as_bool() == Some(true);
    widgets::set_checked(w("gd.cgroups"), c.cgroups);
    ui::set_text(w("gd.cg.note"), &format!("{}{}", support["note"].as_str().unwrap_or(""), if c.cgroups { "" } else { " Off: new terminals start as before." }));
    let saved: Vec<(String, String)> = app::with(|a| a.agents.iter().map(|x| (x.id(), x.name())).collect());
    let usage = v["agents"].as_array().cloned().unwrap_or_default();
    let sig = saved.iter().map(|(id, n)| format!("{id}={n}")).collect::<Vec<_>>().join(",");
    let list = w("gd.agents");
    if st(|s| s.agents_sig != sig) {
        ui::clear(list);
        if saved.is_empty() {
            ui::add_xml(list, r#"<Label Class="muted" Text="No agents yet (Workspace: + Add agent)."/>"#);
        }
        for (i, (id, name)) in saved.iter().enumerate() {
            let l = c.limits.get(id).cloned().unwrap_or_default();
            let val = |n: u64| if n == 0 { String::new() } else { n.to_string() };
            let field = |k: &str, label: &str, value: String, tip: &str| format!(r#"<VBox Spacing="2" Width="96"><Label Class="dim" Text="{label}" Tooltip="{tip}"/><TextInput Name="gd.a.{i}.{k}" Text="{}" Placeholder="none"/></VBox>"#, esc(&value));
            let xml = format!(
                r#"<Border Class="card" Padding="8,6"><WrapBox Spacing="10">
  <VBox Spacing="2" Width="200" Slot.VAlign="Center"><Label Text="{name}"/><Label Name="gd.a.{i}.use" Class="muted" Text="not running" Wrap="true"/></VBox>
  {cpu}{high}{max}{io}
  <Button Name="gd.a.{i}.apply" Text="Apply" Slot.VAlign="Bottom" Tooltip="Saves the limits and puts them on the agent's slice now"/>
</WrapBox></Border>"#,
                name = esc(name),
                cpu = field("cpu", "CPU %", val(l.cpu as u64), "Percent of the whole machine (100 = every core)"),
                high = field("high", "RAM high MB", val(l.mem_high), "Above it the agent is slowed down and pushed to swap"),
                max = field("max", "RAM max MB", val(l.mem_max), "The agent's processes get no more than this (the kernel ends one of them)"),
                io = field("io", "IO weight", val(l.io as u64), "1 to 10000; 100 is normal"),
            );
            ui::add_xml(list, &xml);
            let id = id.clone();
            widgets::on_click(w(&format!("gd.a.{i}.apply")), move || apply_limits(i, &id));
        }
        st(|s| s.agents_sig = sig);
    }
    for (i, (id, _)) in saved.iter().enumerate() {
        let unit = cgroup::unit_id(id);
        let u = usage.iter().find(|u| u["unit"].as_str() == Some(&unit));
        let text = match u {
            Some(u) if u["running"].as_bool() == Some(true) => format!(
                "{:.1}% CPU · {} · disk ▼ {} ▲ {}",
                u["cpu"].as_f64().unwrap_or(0.0),
                fmt_bytes(u["mem"].as_f64().unwrap_or(0.0)),
                fmt_rate(u["ioR"].as_f64().unwrap_or(0.0)),
                fmt_rate(u["ioW"].as_f64().unwrap_or(0.0))
            ),
            _ if !cg_ok => "no cgroup on this machine".into(),
            _ => "not running in its cgroup".into(),
        };
        ui::set_text(w(&format!("gd.a.{i}.use")), &text);
    }
}

fn apply_limits(i: usize, id: &str) {
    let read = |k: &str| -> Result<u64, ()> {
        let t = ui::input_text(w(&format!("gd.a.{i}.{k}")));
        let t = t.trim();
        if t.is_empty() {
            Ok(0)
        } else {
            t.parse::<u64>().map_err(|_| ())
        }
    };
    let (Ok(cpu), Ok(high), Ok(max), Ok(io)) = (read("cpu"), read("high"), read("max"), read("io")) else {
        return crate::views::toast_error("Limits are whole numbers (empty: none).");
    };
    if cpu > 100 || io > 10_000 || (high > 0 && max > 0 && high > max) {
        return crate::views::toast_error("CPU: up to 100%. IO weight: up to 10000. RAM high must not be above RAM max.");
    }
    let l = Limits { cpu: cpu as u32, mem_high: high, mem_max: max, io: io as u32 };
    let mut c = config();
    if l.is_empty() {
        c.limits.remove(id);
    } else {
        c.limits.insert(id.to_string(), l.clone());
    }
    save_config(&c);
    if !c.cgroups {
        return crate::views::toast("Saved. Turn on \"Run agents in their own cgroup\" for them to work.");
    }
    let id = id.to_string();
    let button = format!("gd.a.{i}.apply");
    rowfx::spin(st(|s| s.root), &button, "Applying…");
    std::thread::spawn(move || {
        let r = cgroup::apply_limits(&id, &l);
        rt::post(move || {
            rowfx::spun(&button, r.is_ok());
            match r {
                Ok(()) => crate::views::motion::toast_ok("Limits applied (new terminals of this agent get them too)."),
                Err(e) => crate::views::toast_error(&format!("Saved, but systemd said: {e}")),
            }
        });
    });
}

fn render_protected(v: &Value) {
    let list = v["protected"].as_array().cloned().unwrap_or_default();
    let mut names: Vec<String> = list.iter().map(|p| format!("{} {} (oom {})", p["name"].as_str().unwrap_or("?"), p["pid"], p["oom"].as_i64().map(|o| o.to_string()).unwrap_or("?".into()))).collect();
    names.sort();
    names.truncate(40);
    ui::set_text(w("gd.protected"), &if names.is_empty() { "None of them runs now.".to_string() } else { format!("Running now: {}", names.join(" · ")) });
}

pub fn helper_files_text() -> String {
    let src = install::helper_source();
    format!(
        "{}  (copied from {})\n{}  (polkit action {}, allow_active yes)\n\nInstall:  sudo sh -c '<script below>'\n{}\nUninstall:  sudo sh -c '{}'\nUsed as:  pkexec {} --guard-helper set-oom PID VALUE",
        install::HELPER_PATH,
        src.display(),
        install::POLICY_PATH,
        install::ACTION_ID,
        install::install_script(&src).lines().filter(|l| !l.starts_with('<') && !l.starts_with(' ') && !l.starts_with('"')).map(|l| format!("    {l}")).collect::<Vec<_>>().join("\n"),
        install::uninstall_script().replace('\n', "; ").trim_end_matches("; "),
        install::HELPER_PATH,
    )
}

fn render_helper() {
    let status = install::status();
    let v = st(|s| s.status.clone()).unwrap_or(Value::Null);
    show_helper(status, v["protectError"].as_str());
}

fn render_helper_from(v: &Value) {
    let status = match v["helper"].as_str() {
        Some("installed") => install::Status::Installed,
        Some("partial") => install::Status::Partial,
        Some("unsafe") => install::Status::Unsafe,
        _ => install::Status::Missing,
    };
    show_helper(status, v["protectError"].as_str());
}

fn show_helper(status: install::Status, error: Option<&str>) {
    let label = w("gd.h.status");
    ui::set_text(label, status.label());
    ui::set_attr(label, "Color", &hex_of(level_rgb(match status {
        install::Status::Installed => 0,
        install::Status::Missing | install::Status::Partial => 1,
        install::Status::Unsafe => 2,
    })));
    ui::visible(w("gd.h.install"), status != install::Status::Installed);
    ui::visible(w("gd.h.uninstall"), status != install::Status::Missing);
    let e = w("gd.h.error");
    ui::visible(e, error.is_some());
    if let Some(err) = error {
        ui::set_text(e, &format!("Protecting failed: {err}. The guard tries again in 30 minutes."));
    }
}

fn run_root(title: &str, script: String) {
    if st(|s| s.session.as_ref().is_some_and(|x| x.is_live())) {
        return crate::views::toast_error("The terminal below still runs.");
    }
    let (program, args) = install::command(&script);
    let banner = format!("\x1b[1m{title}\x1b[0m\r\n\x1b[90m$ sudo sh -c '…' (the script above); sudo asks for your password here\x1b[0m\r\n\r\n");
    let launch = Launch { program, args, cwd: crate::store::home().to_string_lossy().into_owned(), env: vec![], banner };
    match Session::spawn(launch, 100, 14) {
        Ok(s) => {
            st(|x| x.session = Some(s.clone()));
            ui::visible(w("gd.term.box"), true);
            ui::set_text(w("gd.term.title"), title);
            if let Some(t) = st(|x| x.term.clone()) {
                t.attach(Some(s));
                t.focus();
            }
            rt::every(1.0, || {
                let live = st(|s| s.session.as_ref().is_some_and(|x| x.is_live()));
                if !live {
                    render_helper();
                }
                live
            });
        }
        Err(e) => crate::views::toast_error(&format!("Could not start sudo: {e}")),
    }
}

fn install_helper() {
    let src = install::helper_source();
    let detail = format!(
        "With sudo, in a terminal below:\n\n1. {} ← {}\n   (root:root, 0755)\n2. {}\n   (root:root, 0644; your active local session may run the helper without a password)\n\nThe helper only sets oom_score_adj of one of your own processes, from -900 to 1000. Uninstall removes both files.",
        install::HELPER_PATH,
        src.display(),
        install::POLICY_PATH
    );
    if !widgets::confirm("Install the root helper?", &detail) {
        return;
    }
    // (only the small helper, from a place root can read: see install::helper_for_install)
    let src = match install::helper_for_install() {
        Ok(p) => p,
        Err(e) => return crate::ui::alert(crate::app::window(), "Root helper", &e),
    };
    run_root("Installing the root helper", install::install_script(&src));
}

fn uninstall_helper() {
    if !widgets::confirm("Uninstall the root helper?", &format!("With sudo, in a terminal below:\n\nrm -f {}\nrm -f {}\n\nThe protected apps keep their oom_score_adj until they restart.", install::HELPER_PATH, install::POLICY_PATH)) {
        return;
    }
    run_root("Removing the root helper", install::uninstall_script());
}

fn render_env(v: &Value) {
    let c = config();
    let jobs = v["jobs"].as_u64().unwrap_or(1) as usize;
    let avail = v["now"]["ramTotal"].as_u64().unwrap_or(0).saturating_sub(v["now"]["ramUsed"].as_u64().unwrap_or(0));
    let vars = tellenv::vars(jobs, tellenv::node_heap_mb(avail), std::env::var("NODE_OPTIONS").ok().as_deref());
    let text = vars.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("  ");
    ui::set_text(w("gd.env"), &if c.tell_env { format!("A session started now gets: {text}") } else { "Off: new sessions get no build sizes.".to_string() });
}

fn render_history() {
    st(|s| s.events_at = now_ms());
    let events: Vec<Value> = app::with(|a| a.store.items(EVENTS));
    let days = config().retention_days.max(1) as usize;
    let now = now_ms();
    let mut warn = vec![0.0; days];
    let mut pause = vec![0.0; days];
    for e in &events {
        let age = ((now - e["at"].as_i64().unwrap_or(0)) / 86_400_000).max(0) as usize;
        if age >= days {
            continue;
        }
        match e["kind"].as_str() {
            Some("warn") | Some("critical") => warn[age] += 1.0,
            Some("pause") => pause[age] += 1.0,
            _ => {}
        }
    }
    let xs: Vec<f64> = (0..days).map(|d| d as f64).collect();
    let plot = w("gd.g.hist");
    let ymax = warn.iter().chain(pause.iter()).fold(1.0_f64, |a, b| a.max(*b));
    unsafe {
        Rplot_set_series_data(plot, 0, xs.as_ptr(), warn.as_ptr(), days as i32);
        Rplot_set_series_data(plot, 1, xs.as_ptr(), pause.as_ptr(), days as i32);
        Rplot_set_axis_range(plot, R_PLOT_X, 0.0, (days.max(2) - 1) as f64);
        Rplot_set_axis_range(plot, R_PLOT_Y, 0.0, ymax + 1.0);
    }
    ui::set_text(w("gd.hist.count"), &format!("{} events in the last {days} days", events.len()));
    let mut rows: Vec<Vec<String>> = events
        .iter()
        .rev()
        .take(300)
        .map(|e| {
            vec![
                local_stamp(e["at"].as_i64().unwrap_or(0)),
                e["kind"].as_str().unwrap_or("").to_string(),
                format!("{:.0}%", e["ram"].as_f64().unwrap_or(0.0)),
                format!("{:.0}%", e["swap"].as_f64().unwrap_or(0.0)),
                e["message"].as_str().unwrap_or("").to_string(),
            ]
        })
        .collect();
    if rows.is_empty() {
        rows.push(vec!["".into(), "".into(), "".into(), "".into(), "Nothing happened yet: no warning, no pause.".into()]);
    }
    widgets::table_set_rows(w("gd.events"), rows);
}
