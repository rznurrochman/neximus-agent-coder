//! One menu (Docker or Podman, legacy/public/js/docker.js createEngineMenu): the host bar, the Containers, Images,
//! Volumes, Terminal and Files tabs. The state lives on the UI thread; requests run in threads and come back with
//! `rt::post`. The Podman view is ui/docker.xml with "podman." names.
use crate::os::posix::libc;
use super::bulkops::{self, lkey};
use super::engine::{self, Container, DiskUsage, Engine, Host, Image, Network, Volume, LOCAL};
use super::files::{self, Fm};
use super::http::R;
use super::ssh::Server;
use crate::app;
use crate::rt;
use crate::term::{Launch, Session, State, TermView};
use crate::ui::{self, esc, find};
use crate::remote::lively::{self, CardHooks};
use crate::views::bulk;
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub const SECTIONS: [&str; 6] = ["containers", "images", "volumes", "networks", "terminal", "files"];
pub const S_VOLUMES: usize = 2;
pub const S_NETWORKS: usize = 3;
pub const S_TERMINAL: usize = 4;
pub const S_FILES: usize = 5;
/// legacy KIND_COLORS, in tones that read on the dark and the light theme
pub const KIND_COLORS: &[(&str, &str)] = &[("local", "#4C8DF0"), ("bind", "#C98A0B"), ("nfs", "#1E9E6A"), ("cifs", "#D64F8F")];

pub fn kind_color(kind: &str) -> &'static str {
    KIND_COLORS.iter().find(|k| k.0 == kind).map(|k| k.1).unwrap_or("#8B6CF0")
}

#[derive(Default)]
pub struct UsageState {
    pub host: String,
    pub at: Option<Instant>,
    pub data: Option<DiskUsage>,
    pub loading: bool,
    pub error: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TabKind {
    Exec,
    Logs,
}

/// Log sessions: 0 starting, 1 following, 2 stopped, 3 ended.
pub struct Tab {
    pub id: String,
    pub kind: TabKind,
    pub host_id: String,
    pub container_id: String,
    pub container_name: String,
    pub command: String,
    pub user: String,
    pub cmd: Vec<String>,
    pub content: Rid,
    pub view: Rc<TermView>,
    pub log_state: Arc<AtomicU8>,
    pub log_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    pub autofill: Option<(String, Instant)>,
}

pub struct Menu {
    pub key: &'static str,
    pub engine: &'static Engine,
    pub built: bool,
    pub servers: Vec<Server>,
    pub host_id: String,
    pub hosts: HashMap<String, Arc<Host>>,
    pub connecting: HashSet<String>,
    pub errors: HashMap<String, String>,
    pub tried_local: bool,
    pub section: usize,
    pub containers: Vec<Container>,
    pub images: Vec<Image>,
    pub volumes: Vec<Volume>,
    pub networks: Vec<Network>,
    pub loaded: Option<(String, u64)>,
    pub loading: bool,
    pub load_again: bool,
    pub list_error: Option<String>,
    pub usage: UsageState,
    pub pending: HashSet<String>,
    pub c_query: String,
    pub c_filter: String,
    pub i_query: String,
    pub v_query: String,
    pub v_filter: String,
    pub n_query: String,
    pub flash_volume: Option<String>,
    pub sessions: Vec<Tab>,
    pub active: Option<String>,
    pub term_max: bool,
    pub pull_states: HashMap<String, String>,
    pub fm: Fm,
    pub change_queued: bool,
    pub host_ids: Vec<String>,
    pub t_ids: Vec<String>,
    pub f_keys: Vec<String>,
    pub prefs: Value,
}

thread_local! {
    static MENUS: RefCell<HashMap<&'static str, Menu>> = RefCell::new(HashMap::new());
}

fn static_key(key: &str) -> &'static str {
    if key == "podman" {
        "podman"
    } else {
        "docker"
    }
}

/// Runs `f` with the menu's state. Keep it short: never open a dialog inside.
pub fn with<R>(key: &str, f: impl FnOnce(&mut Menu) -> R) -> Option<R> {
    MENUS.with(|m| m.try_borrow_mut().ok().and_then(|mut m| m.get_mut(static_key(key)).map(f)))
}

pub fn w(key: &str, name: &str) -> Rid {
    find(app::window(), &format!("{key}.{name}"))
}

thread_local! {
    static INLINE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs a request in a thread. With NEXIMUS_DOCKER_SYNC set (scripted checks with --test, which draws two frames
/// only), it runs right here and its result is applied at once.
pub fn spawn(f: impl FnOnce() + Send + 'static) {
    if std::env::var_os("NEXIMUS_DOCKER_SYNC").is_some() && !INLINE.with(|i| i.get()) {
        INLINE.with(|i| i.set(true));
        f();
        INLINE.with(|i| i.set(false));
    } else {
        std::thread::spawn(f);
    }
}

/// `rt::post`, skipped once the window is gone (a request that ends while Neximus quits).
pub fn post(f: impl FnOnce() + Send + 'static) {
    if INLINE.with(|i| i.get()) {
        INLINE.with(|i| i.set(false));
        f();
        INLINE.with(|i| i.set(true));
        return;
    }
    rt::post(move || {
        if unsafe { Rwindow_is_valid(app::window()) } != 0 {
            f();
        }
    });
}

#[track_caller]
pub fn toast(text: &str) {
    crate::views::toast(text);
}

#[track_caller]
pub fn toast_error(text: &str) {
    crate::views::toast_error(text);
}

// ---------- small formats ----------

pub fn format_bytes(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut i = 0;
    while v >= 1024.0 && i < units.len() - 1 {
        v /= 1024.0;
        i += 1;
    }
    if i == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{:.0} {}", v, units[i])
    } else {
        format!("{:.1} {}", v, units[i])
    }
}

fn now_ms() -> i64 {
    crate::term::session::now_ms()
}

pub fn ago(ms: i64) -> String {
    if ms <= 0 {
        return String::new();
    }
    let s = ((now_ms() - ms) as f64 / 1000.0).max(0.0);
    if s < 60.0 {
        "just now".into()
    } else if s < 3600.0 {
        format!("{} min ago", (s / 60.0) as i64)
    } else if s < 86400.0 {
        format!("{} h ago", (s / 3600.0) as i64)
    } else if s < 86400.0 * 60.0 {
        format!("{} days ago", (s / 86400.0) as i64)
    } else {
        local_date(ms, false)
    }
}

/// YYYY-MM-DD (HH:MM) in local time.
pub fn local_date(ms: i64, time: bool) -> String {
    let secs = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&secs, &mut tm) };
    if time {
        format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    } else {
        format!("{:04}-{:02}-{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday)
    }
}

pub fn short_id(id: &str) -> String {
    id.trim_start_matches("sha256:").chars().take(12).collect()
}

pub fn volume_label(v: &Volume) -> String {
    if v.anonymous {
        short_id(&v.name)
    } else {
        v.name.clone()
    }
}

fn exit_code_of(c: &Container) -> i64 {
    c.status.split("Exited (").nth(1).and_then(|r| r.split(')').next()).and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// (class, colour) of a container's state: theme classes where there is one, legacy's status colours otherwise.
pub fn state_look(c: &Container) -> (&'static str, &'static str) {
    if c.state == "exited" && exit_code_of(c) != 0 {
        return ("bad", "");
    }
    match c.state.as_str() {
        "running" => ("good", ""),
        "paused" => ("", "#D9A21B"),
        "restarting" | "removing" => ("", "#EA7A2C"),
        "created" => ("", "#5B8DEF"),
        "dead" => ("bad", ""),
        _ => ("muted", ""),
    }
}

pub fn look_attr(look: (&str, &str)) -> String {
    match look {
        (class, "") => format!(r#"Class="{class}""#),
        (_, color) => format!(r#"Color="{color}""#),
    }
}

// ---------- the menu ----------

impl Menu {
    fn new(key: &'static str) -> Menu {
        let engine = engine::engine(key);
        let prefs = app::with(|a| a.store.setting(&pref_key(key))).unwrap_or(json!({}));
        let ps = |k: &str, d: &str| prefs.get(k).and_then(|x| x.as_str()).unwrap_or(d).to_string();
        let section = SECTIONS.iter().position(|s| *s == ps("section", "containers")).unwrap_or(0);
        Menu {
            key,
            engine,
            built: false,
            servers: Vec::new(),
            host_id: ps("host", LOCAL),
            hosts: HashMap::new(),
            connecting: HashSet::new(),
            errors: HashMap::new(),
            tried_local: false,
            section,
            containers: Vec::new(),
            images: Vec::new(),
            volumes: Vec::new(),
            networks: Vec::new(),
            loaded: None,
            loading: false,
            load_again: false,
            list_error: None,
            usage: UsageState::default(),
            pending: HashSet::new(),
            c_query: String::new(),
            c_filter: ps("filter", "all"),
            i_query: String::new(),
            v_query: String::new(),
            v_filter: ps("volumeFilter", "all"),
            n_query: String::new(),
            flash_volume: None,
            sessions: Vec::new(),
            active: None,
            term_max: false,
            pull_states: HashMap::new(),
            fm: Fm::default(),
            change_queued: false,
            host_ids: Vec::new(),
            t_ids: Vec::new(),
            f_keys: Vec::new(),
            prefs,
        }
    }

    pub fn host(&self) -> Option<Arc<Host>> {
        self.hosts.get(&self.host_id).filter(|h| h.alive.load(Ordering::Relaxed)).cloned()
    }

    pub fn connected(&self) -> bool {
        self.host().is_some()
    }

    pub fn find_container(&self, id: &str) -> Option<&Container> {
        self.containers.iter().find(|c| c.id == id)
    }

    pub fn find_volume(&self, name: &str) -> Option<&Volume> {
        self.volumes.iter().find(|v| v.name == name)
    }

    pub fn host_name(&self, id: &str) -> String {
        if id == LOCAL {
            return "This machine".into();
        }
        self.servers.iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or_else(|| "removed server".into())
    }

    pub fn host_color(&self, id: &str) -> String {
        if id == LOCAL {
            return self.engine.color.into();
        }
        self.servers.iter().find(|s| s.id == id).map(|s| s.color.clone()).filter(|c| c.starts_with('#')).unwrap_or_else(|| "#94A3B8".into())
    }

    pub fn host_detail(&self, id: &str) -> String {
        if id == LOCAL {
            return engine::local_ssh(self.engine).map(|s| s.name).unwrap_or_else(|| self.engine.local_detail.into());
        }
        self.servers.iter().find(|s| s.id == id).map(|s| s.target()).unwrap_or_default()
    }

    /// volume name -> (container, where, read-write)
    pub fn volume_users(&self) -> HashMap<String, Vec<(Container, String, bool)>> {
        let mut users: HashMap<String, Vec<(Container, String, bool)>> = HashMap::new();
        for c in &self.containers {
            for m in &c.mounts {
                if m.kind == "volume" && !m.name.is_empty() {
                    users.entry(m.name.clone()).or_default().push((c.clone(), m.destination.clone(), m.rw));
                }
            }
        }
        users
    }

    pub fn remember(&mut self, k: &str, v: Value) {
        if !self.prefs.is_object() {
            self.prefs = json!({});
        }
        self.prefs[k] = v;
        let prefs = self.prefs.clone();
        let key = pref_key(self.key);
        app::with(|a| a.store.set_setting(&key, &prefs));
    }
}

fn pref_key(key: &str) -> String {
    format!("native.{key}")
}

/// The saved SSH servers, in the order the SSH menu's sort dropdown shows them.
fn load_servers() -> Vec<Server> {
    let mut v = app::with(|a| a.store.items("servers"));
    crate::views::ssh::sort_servers(&mut v);
    v.iter().map(Server::from_json).filter(|s| s.protocol == "ssh").collect()
}

pub fn show(key: &'static str, host: Rid) {
    let built = with(key, |m| m.built).unwrap_or(false);
    if !built {
        MENUS.with(|m| {
            m.borrow_mut().entry(key).or_insert_with(|| Menu::new(key));
        });
        build(key, host);
    }
    let servers = load_servers();
    with(key, |m| {
        m.servers = servers;
        if m.host_id != LOCAL && !m.servers.iter().any(|s| s.id == m.host_id) {
            m.host_id = LOCAL.into();
        }
    });
    let (connected, local, tried, connecting) = with(key, |m| (m.connected(), m.host_id == LOCAL, m.tried_local, m.connecting.contains(&m.host_id))).unwrap();
    let engine = engine::engine(key);
    if !connected && local && engine::local_ssh(engine).is_none() && !tried && !connecting {
        with(key, |m| m.tried_local = true);
        connect(key, None, true);
    } else if connected {
        refresh(key);
    }
    if let Some(i) = std::env::var("NEXIMUS_DOCKER_SECTION").ok().and_then(|v| v.parse::<usize>().ok()) {
        set_section(key, i, true);
    }
    if with(key, |m| m.section).unwrap_or(0) == S_VOLUMES {
        load_usage(key, false);
    }
    render(key);
    if let Some(v) = active_view(key) {
        v.repaint();
    }
    if let Ok(d) = std::env::var("NEXIMUS_DOCKER_DIALOG") {
        test_dialog(key, &d);
    }
}

/// NEXIMUS_DOCKER_DIALOG: opens one dialog for a scripted check (read-only requests only).
fn test_dialog(key: &'static str, which: &str) {
    // bulk: "select-c" selects every container shown, "bulk-c" also opens Delete for them, "all-v" / "unused-i" the
    // tab's own buttons, "prune" System prune (c i v n: the tab)
    let tab = which.chars().last().unwrap_or('c');
    match which {
        w if w.starts_with("select-") => bulk::select_all(&lkey(key, tab)),
        w if w.starts_with("bulk-") => {
            let lk = lkey(key, tab);
            bulk::select_all(&lk);
            rt::later(0.2, move || {
                let ids = bulk::selected(&lk);
                bulk::open(&lk, "delete", ids, None);
            });
        }
        w if w.starts_with("all-") => bulkops::all(key, tab),
        w if w.starts_with("unused-") => bulkops::unused(key, tab),
        "prune" => bulkops::prune(key),
        _ => {}
    }
    if let Some((phase, title)) = bulk::dialog_state() {
        eprintln!("{key}: bulk dialog phase {phase}: {title}");
    }
    match which {
        "run" => super::dialogs::open_run(key, "nginx:alpine"),
        "volume" => super::dialogs::open_volume(key),
        "inspect" => {
            if let Some(c) = with(key, |m| m.containers.iter().find(|c| !c.mounts.is_empty()).or(m.containers.first()).cloned()).flatten() {
                super::dialogs::inspect(key, &c);
            }
        }
        "details" => {
            if let Some(v) = with(key, |m| m.volumes.first().map(|v| v.name.clone())).flatten() {
                super::dialogs::volume_action(key, &v, "details");
            }
        }
        "editor" => files::test_editor(key),
        "restore" | "clone" => {
            // a volume a running container uses, so the warning shows too
            let v = with(key, |m| {
                let users = m.volume_users();
                m.volumes.iter().find(|v| users.get(&v.name).is_some_and(|u| u.iter().any(|x| x.0.state == "running"))).or(m.volumes.first()).cloned()
            })
            .flatten();
            if let Some(v) = v {
                if which == "clone" {
                    super::dialogs::open_clone(key, &v);
                } else {
                    super::dialogs::show_restore(key, &v, "/tmp/backup.tar.gz".into());
                }
            }
        }
        "logs" => {
            if let Some(c) = with(key, |m| m.containers.iter().find(|c| c.state == "running").map(|c| c.id.clone())).flatten() {
                open_logs(key, &c);
                std::thread::sleep(std::time::Duration::from_millis(1500));
                if let Some(v) = active_view(key) {
                    if let Some(s) = v.session() {
                        eprintln!("{key}: logs tab, {} lines on screen, state {:?}", s.text(2000).lines().count(), with(key, |m| m.sessions.last().map(|t| t.log_state.load(Ordering::Relaxed))).flatten());
                    }
                }
            }
        }
        _ => {}
    }
}

pub fn action(key: &str) {
    if with(key, |m| m.connected()).unwrap_or(false) {
        super::dialogs::open_run(static_key(key), "");
    }
}

fn visible(key: &str) -> bool {
    app::with(|a| a.view == key)
}

fn build(key: &'static str, host: Rid) {
    lively::test_actions();
    let path = crate::ui_dir().join("docker.xml");
    let mut xml = crate::os::fs::read_to_string(&path).unwrap_or_else(|_| "<VBox/>".into());
    if key == "podman" {
        xml = xml.replace("docker.", "podman.").replace("Where Docker runs", "Where Podman runs");
    }
    let root = widget_from_xml(&xml);
    unsafe {
        Rwidget_clear_children(host);
        Rwidget_add_child(host, root);
    }
    with(key, |m| m.built = true);

    // the host bar
    on_combo(w(key, "host"), move |i| {
        let id = with(key, |m| m.host_ids.get(i as usize).cloned()).flatten();
        if let Some(id) = id {
            select_host(key, &id);
        }
    });
    rt::on(&format!("{key}.connect"), move || {
        if with(key, |m| m.connected()).unwrap_or(false) {
            disconnect(key);
        } else {
            connect(key, None, false);
        }
    });
    rt::on(&format!("{key}.refresh"), move || refresh(key));
    rt::on(&format!("{key}.refresh-volumes"), move || {
        refresh(key);
        load_usage(key, true);
    });
    let tabs = w(key, "tabs");
    ui::on_tab_changed(tabs, move |i| set_section(key, i.max(0) as usize, false));
    crate::views::responsive::tab_picker(w(key, "tabpick"), tabs, &["Containers", "Images", "Volumes", "Networks", "Terminal", "Files"], crate::views::responsive::PHONE);
    crate::views::responsive::fit_label(w(key, "info"), 60.0);
    let section = with(key, |m| m.section).unwrap_or(0);
    unsafe { Rtab_view_set_active(tabs, section as i32) };

    // Escape empties a search
    for (name, which) in [("c-search", 0), ("i-search", 1), ("v-search", 2), ("n-search", 3)] {
        let input = w(key, name);
        files::on_key(input, move |e| {
            if e.type_ != R_EVENT_KEY_DOWN || e.key != R_KEY_ESCAPE {
                return false;
            }
            ui::set_input_text(input, "");
            with(key, |m| match which {
                0 => m.c_query.clear(),
                1 => m.i_query.clear(),
                2 => m.v_query.clear(),
                _ => m.n_query.clear(),
            });
            render(key);
            true
        });
    }

    // containers
    ui::on_text_changed(w(key, "c-search"), move |t| {
        with(key, |m| m.c_query = t.trim().to_string());
        render_containers(key);
    });
    rt::on_arg(&format!("{key}.c-filter"), move |f, _| {
        with(key, |m| {
            m.c_filter = if m.c_filter == f && f != "all" { "all".into() } else { f.to_string() };
            let v = m.c_filter.clone();
            m.remember("filter", json!(v));
        });
        render_containers(key);
    });
    rt::on(&format!("{key}.run"), move || super::dialogs::open_run(key, ""));
    rt::on_arg(&format!("{key}.c"), move |arg, _| {
        if let Some((act, id)) = arg.split_once(':') {
            container_action(key, id, act);
        }
    });
    rt::on_arg(&format!("{key}.show-container"), move |name, _| show_container(key, name));
    rt::on_arg(&format!("{key}.show-volume"), move |name, _| show_volume(key, name));

    // images
    ui::on_text_changed(w(key, "i-search"), move |t| {
        with(key, |m| m.i_query = t.trim().to_string());
        render_images(key);
    });
    ui::on_text_committed(w(key, "i-pull"), move |_| pull(key));
    rt::on(&format!("{key}.pull"), move || pull(key));
    rt::on_arg(&format!("{key}.copy"), move |t, _| {
        ui::clipboard_set(t);
        toast("Copied");
    });
    rt::on_arg(&format!("{key}.i"), move |arg, _| {
        if let Some((act, id)) = arg.split_once(':') {
            image_action(key, id, act);
        }
    });
    rt::on_arg(&format!("{key}.pull-cancel"), move |id, _| {
        let engine = engine::engine(key);
        if let Some(j) = engine::pulls(engine).lock().unwrap().iter().find(|j| j.data.lock().unwrap().id == id) {
            j.cancel.store(true, Ordering::Relaxed);
        }
    });
    rt::on(&format!("{key}.pulls-clear"), move || {
        engine::pulls(engine::engine(key)).lock().unwrap().retain(|j| j.data.lock().unwrap().state == "running");
        render_pulls(key);
    });

    // volumes
    ui::on_text_changed(w(key, "v-search"), move |t| {
        with(key, |m| m.v_query = t.trim().to_string());
        render_volumes(key);
    });
    rt::on_arg(&format!("{key}.v-filter"), move |f, _| {
        with(key, |m| {
            m.v_filter = if m.v_filter == f && f != "all" { "all".into() } else { f.to_string() };
            let v = m.v_filter.clone();
            m.remember("volumeFilter", json!(v));
        });
        render_volumes(key);
    });
    rt::on(&format!("{key}.create-volume"), move || super::dialogs::open_volume(key));
    // networks
    ui::on_text_changed(w(key, "n-search"), move |t| {
        with(key, |m| m.n_query = t.trim().to_string());
        render_networks(key);
    });
    rt::on_arg(&format!("{key}.n"), move |arg, _| {
        if let Some((act, id)) = arg.split_once(':') {
            network_action(key, id, act);
        }
    });

    // bulk: the lists, "Delete unused" / "Delete all" of each tab, System prune; Ctrl+A / Esc / Delete per tab
    bulkops::register(key);
    rt::on_arg(&format!("{key}.unused"), move |tab, _| bulkops::unused(key, tab.chars().next().unwrap_or('c')));
    rt::on_arg(&format!("{key}.all"), move |tab, _| bulkops::all(key, tab.chars().next().unwrap_or('c')));
    rt::on(&format!("{key}.prune"), move || bulkops::prune(key));
    for (i, tab) in [(0, 'c'), (1, 'i'), (2, 'v'), (3, 'n')] {
        bulk::keys(&lkey(key, tab), w(key, &format!("sec{i}")));
    }
    rt::on_arg(&format!("{key}.v"), move |arg, _| {
        if let Some((act, name)) = arg.split_once(':') {
            super::dialogs::volume_action(key, name, act);
        }
    });

    // terminals
    rt::on(&format!("{key}.t-open"), move || open_from_form(key));
    ui::on_text_committed(w(key, "t-command"), move |_| open_from_form(key));
    ui::on_text_committed(w(key, "t-user"), move |_| open_from_form(key));
    rt::on(&format!("{key}.t-logs"), move || {
        let i = unsafe { Rcombo_box_get_selected(w(key, "t-container")) };
        let cid = with(key, |m| m.t_ids.get(i.max(0) as usize).cloned()).flatten();
        if let Some(cid) = cid {
            open_logs(key, &cid);
        }
    });
    rt::on(&format!("{key}.t-toggle"), move || toggle_session(key));
    rt::on(&format!("{key}.t-max"), move || {
        let max = with(key, |m| {
            m.term_max = !m.term_max;
            m.term_max
        })
        .unwrap_or(false);
        ui::visible(w(key, "t-form"), !max);
        if let Some(bar) = bar_of(key) {
            ui::visible(bar, !max);
        }
    });
    rt::on(&format!("{key}.t-copy"), move || {
        if let Some(v) = active_view(key) {
            if !v.copy() {
                toast("Select some text in the terminal first.");
            }
        }
    });
    rt::on(&format!("{key}.t-paste"), move || {
        if let Some(v) = active_view(key) {
            v.paste(&ui::clipboard_get());
            v.focus();
        }
    });
    let ttabs = w(key, "t-tabs");
    ui::on_tab_changed(ttabs, move |i| {
        let content = unsafe { Rtab_view_get_tab(w(key, "t-tabs"), i) };
        with(key, |m| m.active = m.sessions.iter().find(|s| s.content == content).map(|s| s.id.clone()));
        render_terminal_head(key);
        if let Some(v) = active_view(key) {
            v.focus();
        }
    });
    ui::on_tab_close(ttabs, move |_, content| {
        let id = with(key, |m| m.sessions.iter().find(|s| s.content == content).map(|s| s.id.clone())).flatten();
        if let Some(id) = id {
            remove_session(key, &id);
        }
        true
    });

    files::build(key);
    super::dialogs::build(key);

    // terminal heads, password prompts of ssh
    rt::every(0.5, move || {
        tick(key);
        true
    });
}

/// "Open terminal" of the Terminal section: the picked container, command and user.
fn open_from_form(key: &'static str) {
    let i = unsafe { Rcombo_box_get_selected(w(key, "t-container")) };
    let cid = with(key, |m| m.t_ids.get(i.max(0) as usize).cloned()).flatten();
    if let Some(cid) = cid {
        let command = ui::input_text(w(key, "t-command"));
        let user = ui::input_text(w(key, "t-user"));
        open_terminal(key, &cid, &command, &user);
    }
}

fn bar_of(key: &str) -> Option<Rid> {
    let root = w(key, "root");
    (root != R_INVALID_ID).then(|| unsafe { Rwidget_get_child(root, 0) })
}

// ---------- combo boxes ----------

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ComboFn))(index)
}

pub fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

thread_local! {
    static FILLING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Fills a combo box (without firing its callback) and selects one item.
pub fn fill_combo(combo: Rid, items: &[String], selected: i32) {
    if combo == R_INVALID_ID {
        return;
    }
    let same = unsafe { Rcombo_box_get_item_count(combo) } as usize == items.len() && items.iter().enumerate().all(|(i, t)| unsafe { text(Rcombo_box_get_item_text(combo, i as i32)) } == *t);
    let current = unsafe { Rcombo_box_get_selected(combo) };
    if same && current == selected {
        return;
    }
    FILLING.with(|f| f.set(true));
    unsafe {
        if !same {
            Rcombo_box_clear_items(combo);
            for t in items {
                Rcombo_box_add_item(combo, cstr(t).as_ptr());
            }
        }
        Rcombo_box_set_selected(combo, selected);
    }
    FILLING.with(|f| f.set(false));
}

pub fn filling() -> bool {
    FILLING.with(|f| f.get())
}

// ---------- hosts ----------

fn select_host(key: &'static str, id: &str) {
    if filling() {
        return;
    }
    let changed = with(key, |m| {
        if m.host_id == id {
            return false;
        }
        m.host_id = id.to_string();
        m.remember("host", json!(id));
        m.containers.clear();
        m.images.clear();
        m.volumes.clear();
        m.usage = UsageState::default();
        m.loaded = None;
        m.list_error = None;
        m.fm = Fm::default();
        true
    })
    .unwrap_or(false);
    if !changed {
        return;
    }
    let (connected, local) = with(key, |m| (m.connected(), m.host_id == LOCAL)).unwrap();
    if connected {
        refresh(key);
    } else if local && engine::local_ssh(engine::engine(key)).is_none() {
        connect(key, None, true);
    }
    render(key);
}

/// Connects to the selected host. `trust`: a host key fingerprint the user confirmed.
pub fn connect(key: &'static str, trust: Option<String>, quiet: bool) {
    let Some((id, server, already)) = with(key, |m| {
        let id = m.host_id.clone();
        (id.clone(), m.servers.iter().find(|s| s.id == id).cloned(), m.connecting.contains(&id) || m.connected())
    }) else {
        return;
    };
    if already {
        return;
    }
    if server.is_some() && !quiet {
        // "Last connected" of the SSH servers' sort
        crate::views::sort::touch("servers", &id);
    }
    let mut password = String::new();
    if let Some(s) = &server {
        if !s.password_enc.is_empty() {
            match crate::secrets::unprotect(&s.password_enc) {
                Ok(p) => password = p,
                Err(e) => {
                    with(key, |m| m.errors.insert(id.clone(), format!("The saved password cannot be decrypted: {e}")));
                    if !quiet {
                        toast_error(&format!("The saved password of {} cannot be decrypted: {e}", s.name));
                    }
                    render(key);
                    return;
                }
            }
        }
    }
    if id != LOCAL && server.is_none() {
        return;
    }
    with(key, |m| m.connecting.insert(id.clone()));
    lively::busy_named(&format!("{key}.connect"), "Connecting…", move || render(key));
    render(key);
    let engine = engine::engine(key);
    spawn(move || {
        let r = engine::connect(engine, &id, server, &password, trust.as_deref());
        post(move || connected(key, id, r, quiet));
    });
}

fn connected(key: &'static str, id: String, r: Result<(Arc<Host>, Option<String>), engine::ConnectErr>, quiet: bool) {
    with(key, |m| m.connecting.remove(&id));
    lively::busy_done(&format!("{key}.connect"), r.is_ok());
    let engine = engine::engine(key);
    match r {
        Ok((host, trusted)) => {
            if let Some(fp) = trusted {
                if id == LOCAL {
                    engine::set_local_host_key(&fp);
                } else {
                    app::with(|a| {
                        if let Some(mut s) = a.store.items("servers").into_iter().find(|s| s.get("id").and_then(|x| x.as_str()) == Some(id.as_str())) {
                            s["knownHostKey"] = json!(fp);
                            a.store.put("servers", &id, &s);
                        }
                    });
                }
            }
            let name = with(key, |m| {
                m.errors.remove(&id);
                m.hosts.insert(id.clone(), host.clone());
                m.host_name(&id)
            })
            .unwrap_or_default();
            watch(key, host);
            if !quiet {
                toast(&format!("Connected to {} on {name}", engine.name));
            }
            if with(key, |m| m.host_id == id).unwrap_or(false) {
                refresh(key);
            }
        }
        Err(engine::ConnectErr::HostKey { fingerprint, key_type, host, port, changed }) => {
            let text = if changed {
                format!("The host key of {host}:{port} has CHANGED. This can mean someone is intercepting the connection.\n\n{key_type} {fingerprint}\n\nTrust the new key only if you know why it changed.")
            } else {
                format!("Neximus has not seen {host}:{port} before.\n\n{key_type} {fingerprint}\n\nTrust this server and connect?")
            };
            if ui::confirm(app::window(), if changed { "Host key changed" } else { "Trust this server?" }, &text) {
                connect(key, Some(fingerprint), quiet);
            }
        }
        Err(engine::ConnectErr::NeedsSudo(msg)) => {
            if quiet {
                with(key, |m| m.errors.insert(id.clone(), msg));
            } else if ask_sudo(&msg) {
                connect(key, None, false);
            } else {
                let e = format!("{} on this machine needs root: connect again and type the sudo password.", engine.name);
                with(key, |m| m.errors.insert(id.clone(), e.clone()));
                toast_error(&e);
            }
        }
        Err(engine::ConnectErr::Failed(msg)) => {
            if std::env::var_os("NEXIMUS_DOCKER_SYNC").is_some() {
                eprintln!("{key}: {msg}");
            }
            with(key, |m| m.errors.insert(id.clone(), msg.clone()));
            if !quiet {
                toast_error(&msg);
            }
        }
    }
    render(key);
}

/// Asks for the sudo password (checked with sudo -v) and keeps it for the engine's sockets.
fn ask_sudo(reason: &str) -> bool {
    loop {
        let Some(pw) = crate::views::prompt_password("sudo password", reason) else { return false };
        match crate::sudo::set_password(&pw) {
            Ok(()) => {
                engine::set_sudo_password(&pw);
                return true;
            }
            Err(e) => toast_error(&e),
        }
    }
}

/// The host's event stream (lists refresh by themselves), its helpers' clean-up, and the end of the connection.
fn watch(key: &'static str, host: Arc<Host>) {
    let h = host.clone();
    std::thread::spawn(move || {
        h.remove_leftover_helpers();
        while h.alive.load(Ordering::Relaxed) {
            let id = h.id.clone();
            let _ = h.watch_events(&|| post_changed(key, &id));
            if !h.alive.load(Ordering::Relaxed) {
                return;
            }
            if let Err(e) = h.ping() {
                let msg = format!("Lost the connection to {}: {}", h.engine.name, e.message);
                let id = h.id.clone();
                let host = h.clone();
                post(move || drop_host(key, &id, Some(msg), Some(host)));
                return;
            }
            post_changed(key, &h.id);
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
    });
    std::thread::spawn(move || {
        while host.alive.load(Ordering::Relaxed) {
            std::thread::sleep(std::time::Duration::from_secs(30));
            if let Some(c) = &host.ssh {
                if !c.alive.load(Ordering::Relaxed) && host.alive.load(Ordering::Relaxed) {
                    let id = host.id.clone();
                    let h = host.clone();
                    post(move || drop_host(key, &id, Some("The SSH connection was closed.".into()), Some(h)));
                    return;
                }
            }
            host.reap_helpers();
        }
    });
}

fn post_changed(key: &'static str, id: &str) {
    let id = id.to_string();
    post(move || {
        let queue = with(key, |m| {
            if m.change_queued {
                return false;
            }
            m.change_queued = true;
            true
        })
        .unwrap_or(false);
        let _ = id;
        if queue {
            rt::later(0.2, move || {
                with(key, |m| m.change_queued = false);
                let stale = with(key, |m| m.host().map(|h| m.loaded.as_ref() != Some(&(m.host_id.clone(), h.revision.load(Ordering::Relaxed))))).flatten().unwrap_or(false);
                if stale && visible(key) {
                    refresh(key);
                }
                render_bar(key);
            });
        }
    });
}

/// A host that went away: its lists empty, its log sessions end.
fn drop_host(key: &'static str, id: &str, error: Option<String>, only: Option<Arc<Host>>) {
    let host = with(key, |m| {
        let current = m.hosts.get(id).cloned();
        if let (Some(c), Some(o)) = (&current, &only) {
            if !Arc::ptr_eq(c, o) {
                return None;
            }
        }
        let h = m.hosts.remove(id);
        if let Some(e) = &error {
            m.errors.insert(id.to_string(), e.clone());
        }
        if m.host_id == id {
            m.containers.clear();
            m.images.clear();
            m.volumes.clear();
            m.usage = UsageState::default();
            m.loaded = None;
            m.fm = Fm::default();
        }
        for s in &m.sessions {
            if s.host_id == id {
                if let Some(c) = &s.log_cancel {
                    c.store(true, Ordering::Relaxed);
                }
            }
        }
        h
    })
    .flatten();
    if let Some(h) = host {
        std::thread::spawn(move || h.close());
    }
    render(key);
}

fn disconnect(key: &'static str) {
    let (id, live, name) = with(key, |m| {
        let id = m.host_id.clone();
        let live = m.sessions.iter().filter(|s| s.host_id == id && session_running(s)).count();
        (id.clone(), live, m.host_name(&id))
    })
    .unwrap();
    if live > 0 && !ui::confirm(app::window(), "Disconnect?", &format!("{live} terminal or log session{} on {name} will end.", if live > 1 { "s" } else { "" })) {
        return;
    }
    let tabs: Vec<(Option<Arc<Session>>, Option<Arc<std::sync::atomic::AtomicBool>>)> =
        with(key, |m| m.sessions.iter().filter(|s| s.host_id == id).map(|s| (if s.kind == TabKind::Exec { s.view.session() } else { None }, s.log_cancel.clone())).collect()).unwrap_or_default();
    for (s, c) in tabs {
        if let Some(s) = s {
            s.stop();
        }
        if let Some(c) = c {
            c.store(true, Ordering::Relaxed);
        }
    }
    with(key, |m| {
        m.errors.remove(&id);
        if id == LOCAL {
            m.tried_local = true;
        }
    });
    drop_host(key, &id, None, None);
}

// ---------- loading ----------

/// Containers, images and volumes of the current host.
pub fn refresh(key: &'static str) {
    let Some((host, rev)) = with(key, |m| {
        let h = m.host()?;
        if m.loading {
            m.load_again = true;
            return None;
        }
        m.loading = true;
        let rev = h.revision.load(Ordering::Relaxed);
        Some((h, rev))
    })
    .flatten() else {
        return;
    };
    spawn(move || {
        let c = host.containers();
        let i = host.images();
        // an engine without the volumes or networks API still shows its containers and images
        let v = host.volumes().unwrap_or_default();
        let n = host.networks().unwrap_or_default();
        post(move || {
            let again = with(key, |m| {
                m.loading = false;
                if m.host_id == host.id {
                    match (c, i) {
                        (Ok(c), Ok(i)) => {
                            m.containers = c;
                            m.images = i;
                            m.volumes = v;
                            m.networks = n;
                            m.loaded = Some((host.id.clone(), rev));
                            m.list_error = None;
                            if std::env::var_os("NEXIMUS_DOCKER_SYNC").is_some() {
                                eprintln!("{}: {} containers, {} images, {} volumes, {} networks", key, m.containers.len(), m.images.len(), m.volumes.len(), m.networks.len());
                            }
                            let gone = (m.fm.cid.as_ref().is_some_and(|c| m.find_container(c).is_none())) || (m.fm.volume.as_ref().is_some_and(|v| m.find_volume(v).is_none()));
                            if gone {
                                m.fm = Fm::default();
                            }
                        }
                        (Err(e), _) | (_, Err(e)) => m.list_error = Some(e.message),
                    }
                }
                std::mem::take(&mut m.load_again)
            })
            .unwrap_or(false);
            render(key);
            if again {
                refresh(key);
            }
            let section = with(key, |m| m.section).unwrap_or(0);
            if visible(key) && section == S_FILES {
                files::ensure(key);
            }
            if visible(key) && section == S_VOLUMES {
                load_usage(key, false);
            }
        });
    });
}

/// Sizes come from `system df`, which can take a while: measured when the Volumes tab opens (at most once a
/// minute), on its refresh button and after a volume changed.
pub fn load_usage(key: &'static str, force: bool) {
    load_usage_inner(key, force, None);
}

/// Measures now and calls `then` once the numbers are in (System prune shows them).
pub fn load_usage_then(key: &'static str, then: impl FnOnce() + 'static) {
    load_usage_inner(key, true, Some(Box::new(then)));
}

fn load_usage_inner(key: &'static str, force: bool, then: Option<Box<dyn FnOnce()>>) {
    let Some(host) = with(key, |m| {
        let h = m.host()?;
        let u = &m.usage;
        if u.loading || (!force && u.host == m.host_id && u.at.is_some_and(|t| t.elapsed().as_secs() < 60)) {
            return None;
        }
        m.usage.host = m.host_id.clone();
        m.usage.loading = true;
        m.usage.error = None;
        Some(h)
    })
    .flatten() else {
        return;
    };
    render_usage(key);
    render_volumes(key);
    let then = Holder::new(then);
    spawn(move || {
        let r = host.disk_usage();
        post(move || {
            with(key, |m| {
                if m.usage.host != host.id {
                    return;
                }
                m.usage.loading = false;
                match r {
                    Ok(d) => {
                        m.usage.data = Some(d);
                        m.usage.at = Some(Instant::now());
                    }
                    Err(e) => m.usage.error = Some(e.message),
                }
            });
            render_usage(key);
            render_volumes(key);
            if let Some(f) = then.take() {
                f();
            }
        });
    });
}

pub fn set_section(key: &'static str, i: usize, show_tab: bool) {
    let i = i.min(SECTIONS.len() - 1);
    with(key, |m| {
        m.section = i;
        m.remember("section", json!(SECTIONS[i]));
    });
    if show_tab {
        let tabs = w(key, "tabs");
        if unsafe { Rtab_view_get_active(tabs) } != i as i32 {
            unsafe { Rtab_view_set_active(tabs, i as i32) };
        }
    }
    render_sections(key);
    if i == S_FILES {
        files::ensure(key);
    }
    if i == S_VOLUMES {
        load_usage(key, false);
    }
    if i == S_TERMINAL {
        if let Some(v) = active_view(key) {
            v.focus();
        }
    }
}

// ---------- rendering ----------

pub fn render(key: &'static str) {
    if !with(key, |m| m.built).unwrap_or(false) {
        return;
    }
    render_bar(key);
    render_sections(key);
    render_containers(key);
    render_images(key);
    render_volumes(key);
    render_networks(key);
    render_usage(key);
    render_pulls(key);
    render_terminal(key);
    files::render(key);
}

fn render_bar(key: &'static str) {
    let Some((items, ids, sel, color, busy, connected, info, has_error)) = with(key, |m| {
        let mut ids = vec![LOCAL.to_string()];
        ids.extend(m.servers.iter().map(|s| s.id.clone()));
        let items: Vec<String> = ids.iter().map(|id| format!("{}  ({}){}", m.host_name(id), m.host_detail(id), if m.hosts.contains_key(id) { "  ●" } else { "" })).collect();
        let sel = ids.iter().position(|i| *i == m.host_id).unwrap_or(0) as i32;
        let h = m.host();
        let info = h.as_ref().map(|h| {
            let i = h.info();
            (format!("{} {} · {} · {}", m.engine.name, i.version, i.os, h.via), format!("{} {} (API {}) · {} · {}{} · {}", m.engine.name, i.version, i.api_version, i.os, i.arch, if i.name.is_empty() { String::new() } else { format!(" · {}", i.name) }, h.via))
        });
        let busy = m.connecting.contains(&m.host_id);
        m.host_ids = ids.clone();
        (items, ids, sel, m.host_color(&m.host_id), busy, h.is_some(), info.unwrap_or_default(), m.errors.contains_key(&m.host_id))
    }) else {
        return;
    };
    let _ = ids;
    fill_combo(w(key, "host"), &items, sel);
    ui::set_attr(w(key, "dot"), "Color", &color);
    let status = w(key, "status");
    ui::set_text(status, if busy { "connecting..." } else if connected { "connected" } else { "not connected" });
    ui::set_attr(status, "Class", if busy { "dim" } else if connected { "good" } else if has_error { "bad" } else { "muted" });
    ui::set_text(w(key, "info"), &info.0);
    ui::set_attr(w(key, "info"), "Tooltip", &info.1);
    let b = w(key, "connect");
    if !busy {
        ui::set_text(b, if connected { "Disconnect" } else { "Connect" });
    }
    ui::set_attr(b, "Style", if connected { "Default" } else { "Primary" });
    unsafe { Rwidget_set_enabled(b, (!busy) as i32) };
    ui::visible(w(key, "prune"), connected);
    lively::apply_busy();
}

fn render_sections(key: &'static str) {
    let Some((on, busy, name, detail, local, error)) = with(key, |m| (m.connected(), m.connecting.contains(&m.host_id), m.host_name(&m.host_id), m.host_detail(&m.host_id), m.host_id == LOCAL, m.errors.get(&m.host_id).cloned())) else {
        return;
    };
    let engine = engine::engine(key);
    let local_ssh = engine::local_ssh(engine).is_some();
    for i in [0usize, 1, 2, S_NETWORKS, S_FILES] {
        ui::visible(w(key, &format!("sec{i}")), on);
        ui::visible(w(key, &format!("off{i}")), !on);
        if on {
            continue;
        }
        let bx = w(key, &format!("offbox{i}"));
        ui::clear(bx);
        if busy {
            ui::add_xml(bx, &format!(r#"<Label Text="Connecting to {} on {}..." TextSize="16"/>"#, engine.name, esc(&name)));
            continue;
        }
        let what = if local && !local_ssh { engine.local_text.to_string() } else { format!("{} on {}, over SSH", engine.name, detail) };
        let hint = if local && local_ssh { engine::LOCAL_SSH_HINT } else if local { engine.local_hint } else { engine.remote_hint };
        let xml = format!(
            r#"<VBox Spacing="8" MaxWidth="640">
  <Label Text="{name}" TextSize="16"/>
  <Label Class="dim" Wrap="true" Text="{what} · not connected"/>
  <HBox><Button Text="Connect" Style="Primary" OnClicked="{key}.connect"/></HBox>
  {error}
  <Label Class="muted" Wrap="true" Text="{hint}"/>
</VBox>"#,
            name = esc(&name),
            what = esc(&what),
            error = error.as_ref().map(|e| format!(r#"<Label Class="bad" Wrap="true" Selectable="true" Text="{}"/>"#, esc(&e))).unwrap_or_default(),
            hint = esc(hint),
        );
        ui::add_xml(bx, &xml);
    }
}

fn tab_title(key: &str, index: usize, title: &str) {
    let tabs = w(key, "tabs");
    let content = w(key, &format!("tab{index}"));
    if tabs != R_INVALID_ID && content != R_INVALID_ID {
        unsafe { Rtab_view_set_tab_title(tabs, content, cstr(title).as_ptr()) };
    }
}

fn container_matches(m: &Menu, c: &Container) -> bool {
    let pass = match m.c_filter.as_str() {
        "running" => c.state == "running",
        "stopped" => c.state != "running",
        _ => true,
    };
    if !pass {
        return false;
    }
    let hay = [c.name.clone(), c.image.clone(), c.state.clone(), c.status.clone(), c.project.clone(), short_id(&c.id), c.ports.iter().map(|p| p.text.clone()).collect::<Vec<_>>().join(" ")].join(" ").to_lowercase();
    m.c_query.to_lowercase().split_whitespace().all(|t| hay.contains(t))
}

fn button(label: &str, action: &str, style: &str, busy: bool, tooltip: &str) -> String {
    format!(
        r#"<Button Text="{}" OnClicked="{}"{}{}{}/>"#,
        esc(label),
        esc(action),
        if style.is_empty() { String::new() } else if style == "danger" { r#" Class="danger""#.into() } else { format!(r#" Style="{style}""#) },
        if busy { r#" Enabled="false""# } else { "" },
        if tooltip.is_empty() { String::new() } else { format!(r#" Tooltip="{}""#, esc(tooltip)) }
    )
}

/// A button with a name: it can spin while its work runs (src/remote/lively.rs) though the list is drawn again.
fn nbutton(name: &str, label: &str, action: &str, style: &str, busy: bool, tooltip: &str) -> String {
    button(label, action, style, busy, tooltip).replacen("<Button ", &format!(r#"<Button Name="{}" "#, esc(name)), 1)
}

/// The name of the button of an action of a card ("start", "delete"...).
fn bname(key: &str, act: &str, id: &str) -> String {
    format!("{key}.cb:{act}:{id}")
}


pub fn render_containers(key: &'static str) {
    let lk = lkey(key, 'c');
    let Some(xml) = with(key, |m| {
        let mut visible_ids: Vec<String> = Vec::new();
        let count = |f: &str| m.containers.iter().filter(|c| match f { "running" => c.state == "running", "stopped" => c.state != "running", _ => true }).count();
        let running = count("running");
        let all = m.containers.len();
        let chips = [("all", "All"), ("running", "Running"), ("stopped", "Stopped")].map(|(k, l)| (k, format!("{l} {}", count(k)), m.c_filter == k));
        let title = if all > 0 { format!("Containers {running}/{all}") } else { "Containers".into() };
        let mut out = String::new();
        if let (Some(e), true) = (&m.list_error, m.containers.is_empty()) {
            out.push_str(&format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(e)));
        } else if m.containers.is_empty() {
            let loading = m.loading || m.loaded.as_ref().map(|l| &l.0) != Some(&m.host_id);
            out.push_str(&if loading { crate::views::motion::skeleton_xml(4) } else { r#"<Label Class="muted" Wrap="true" Text="No containers yet. Click + Run container to start one."/>"#.to_string() });
        } else {
            let mut shown: Vec<&Container> = m.containers.iter().filter(|c| container_matches(m, c)).collect();
            // grouped by compose project; containers without one come last
            shown.sort_by(|a, b| a.project.is_empty().cmp(&b.project.is_empty()).then_with(|| a.project.cmp(&b.project)).then_with(|| a.name.cmp(&b.name)));
            visible_ids = shown.iter().map(|c| c.id.clone()).collect();
            if shown.is_empty() {
                out.push_str(r#"<Label Class="muted" Text="No containers match."/>"#);
            }
            let local = m.host_id == LOCAL && engine::local_ssh(m.engine).is_none();
            let mut group: Option<String> = None;
            for c in shown {
                if group.as_deref() != Some(c.project.as_str()) {
                    group = Some(c.project.clone());
                    let n = m.containers.iter().filter(|x| x.project == c.project && container_matches(m, x)).count();
                    let label = if c.project.is_empty() { "Other containers".to_string() } else { format!("\u{f1b3}  {}", c.project) };
                    out.push_str(&format!(r#"<Label Class="dim" Text="{} ({n})" Slot.Padding="2,6,0,0" Tooltip="{}"/>"#, esc(&label), if c.project.is_empty() { "Not part of a compose project" } else { "Compose project" }));
                }
                out.push_str(&container_card(m, c, local));
            }
        }
        (chips, title, out, visible_ids)
    }) else {
        return;
    };
    let (chips, title, list, visible_ids) = xml;
    bulk::update(&lk, bulkops::label_rows(key, 'c'), visible_ids);
    bulk::draw_bar(&lk, w(key, "c-bulk"));
    for (k, label, active) in chips {
        let b = w(key, &format!("cf-{k}"));
        ui::set_text(b, &label);
        ui::set_attr(b, "Style", if active { "Primary" } else { "Default" });
    }
    tab_title(key, 0, &title);
    let host = w(key, "c-list");
    ui::clear(host);
    ui::add_xml(host, &format!(r#"<VBox Spacing="6">{list}</VBox>"#));
    let ids: Vec<String> = with(key, |m| m.containers.iter().map(|c| c.id.clone()).collect()).unwrap_or_default();
    for id in ids {
        let card = find(host, &format!("{key}.ccard:{id}"));
        if card == R_INVALID_ID {
            continue;
        }
        let i2 = id.clone();
        let click = bulk::card_click(&lk, &id);
        lively::card(card, CardHooks::new().click(click).menu(move |x, y| container_menu(key, &id, x, y)).double(move |_| {
            // a double click opens its logs (or its terminal, while it runs)
            let on = with(key, |m| m.find_container(&i2).map(|c| c.state == "running")).flatten().unwrap_or(false);
            container_action(key, &i2, if on { "terminal" } else { "logs" });
        }));
    }
    lively::apply_busy();
}

/// The menu of a container card: the actions of its buttons.
fn container_menu(key: &'static str, id: &str, x: f32, y: f32) {
    let Some(c) = with(key, |m| m.find_container(id).cloned()).flatten() else { return };
    let busy = with(key, |m| m.pending.contains(&c.id)).unwrap_or(false);
    let act = |a: &str| if busy { String::new() } else { format!("{key}.c:{a}:{}", c.id) };
    let (on, paused) = (c.state == "running", c.state == "paused");
    let mut items: Vec<(&str, String)> = Vec::new();
    if on {
        items.push(("Stop", act("stop")));
        items.push(("Restart", act("restart")));
        items.push(("Pause", act("pause")));
    } else if paused {
        items.push(("Unpause", act("unpause")));
        items.push(("Stop", act("stop")));
    } else {
        items.push(("Start", act("start")));
    }
    items.push(("-", String::new()));
    items.push(("Terminal", if on { act("terminal") } else { String::new() }));
    items.push(("Logs", act("logs")));
    items.push(("Files", act("files")));
    items.push(("Inspect", act("inspect")));
    items.push(("-", String::new()));
    items.push(("Copy id", format!("{key}.copy:{}", c.id)));
    items.push(("Copy name", format!("{key}.copy:{}", c.name)));
    items.push(("-", String::new()));
    items.push(("Delete…", act("delete-now")));
    ui::context_menu(app::window(), x, y, &items);
}

fn container_card(m: &Menu, c: &Container, local: bool) -> String {
    let key = m.key;
    let busy = m.pending.contains(&c.id);
    let on = c.state == "running";
    let paused = c.state == "paused";
    let id = esc(&c.id);
    let act = |a: &str| format!("{key}.c:{a}:{}", c.id);
    let nb = |a: &str, label: &str, style: &str| nbutton(&bname(key, a, &c.id), label, &act(a), style, busy, "");
    let mut life = String::new();
    if on {
        life += &nb("stop", "Stop", "");
        life += &nb("restart", "Restart", "");
        life += &nb("pause", "Pause", "");
    } else if paused {
        life += &nb("unpause", "Unpause", "Primary");
        life += &nb("stop", "Stop", "");
    } else {
        life += &nb("start", "Start", "Primary");
    }
    let mut more = String::new();
    if on {
        more += &button("Terminal", &act("terminal"), "", busy, "");
    }
    more += &button("Logs", &act("logs"), "", busy, "");
    more += &button("Files", &act("files"), "", busy, "");
    more += &button("Inspect", &act("inspect"), "", busy, "");
    more += &button("Delete", &act("delete"), "danger", busy, "");
    let ports: String = c
        .ports
        .iter()
        .map(|p| match p.public {
            Some(public) if local => format!(r#"<Button Text="{}" Style="Flat" Tooltip="Open http://localhost:{public}" OnClicked="open:http://localhost:{public}"/>"#, esc(&p.text)),
            _ => format!(r#"<Label Class="mono" Text="{}"/>"#, esc(&p.text)),
        })
        .collect();
    let look = state_look(c);
    format!(
        r#"<Border Name="{key}.ccard:{id}" Class="{cls}" Padding="10" Tooltip="Right-click for its actions"><VBox Spacing="6">
  <WrapBox Spacing="8">{check}<Label Text="●" {look}/><Label Text="{name}" TextSize="14"/>{project}<Label Class="mono" Text="{short}"/></WrapBox>
  <WrapBox Spacing="10"><Label Class="mono" Text="{image}" Tooltip="Image"/><Label Text="{state}" {look}/><Label Class="dim" Text="{status}"/><Label Class="muted" Text="{ago}"/></WrapBox>
  {ports}
  <WrapBox Spacing="4">{life}<Label Text="  "/>{more}</WrapBox>
</VBox></Border>"#,
        look = look_attr(look),
        cls = bulk::card_class(&lkey(key, 'c'), &c.id),
        check = bulk::check_xml(&lkey(key, 'c'), &c.id),
        name = esc(&c.name),
        project = if c.project.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Text="[{}]" Tooltip="Compose project"/>"#, esc(&c.project)) },
        short = esc(&short_id(&c.id)),
        image = esc(&c.image),
        state = esc(&c.state),
        status = esc(&c.status),
        ago = esc(&ago(c.created)),
        ports = if ports.is_empty() { String::new() } else { format!(r#"<WrapBox Spacing="4"><Label Class="muted" Text="Ports"/>{ports}</WrapBox>"#) },
    )
}

pub fn render_images(key: &'static str) {
    let lk = lkey(key, 'i');
    let Some((title, list, visible_ids)) = with(key, |m| {
        let mut visible_ids: Vec<String> = Vec::new();
        let title = if m.images.is_empty() { "Images".to_string() } else { format!("Images {}", m.images.len()) };
        let mut out = String::new();
        if m.images.is_empty() {
            let loading = m.loading || m.loaded.as_ref().map(|l| &l.0) != Some(&m.host_id);
            out.push_str(&if loading { crate::views::motion::skeleton_xml(4) } else { r#"<Label Class="muted" Text="No images yet. Pull one above."/>"#.to_string() });
        } else {
            let terms: Vec<String> = m.i_query.to_lowercase().split_whitespace().map(String::from).collect();
            let mut shown: Vec<&Image> = m.images.iter().filter(|i| { let hay = format!("{} {}", i.tags.join(" "), short_id(&i.id)).to_lowercase(); terms.iter().all(|t| hay.contains(t)) }).collect();
            shown.sort_by(|a, b| a.tags.first().map(|s| s.as_str()).unwrap_or("~").cmp(b.tags.first().map(|s| s.as_str()).unwrap_or("~")));
            visible_ids = shown.iter().map(|i| i.id.clone()).collect();
            if shown.is_empty() {
                out.push_str(r#"<Label Class="muted" Text="No images match."/>"#);
            }
            for i in shown {
                let users: Vec<&Container> = m.containers.iter().filter(|c| c.image_id == i.id).collect();
                let busy = m.pending.contains(&i.id);
                let tags = if i.tags.is_empty() { r#"<Label Class="muted" Text="&lt;none&gt;"/>"#.to_string() } else { i.tags.iter().map(|t| format!(r#"<Label Text="{}" TextSize="14"/>"#, esc(t))).collect() };
                let used = if users.is_empty() { r#"<Label Class="muted" Text="unused"/>"#.to_string() } else { format!(r#"<Label Class="dim" Text="used by {} container{}" Tooltip="{}"/>"#, users.len(), if users.len() > 1 { "s" } else { "" }, esc(&users.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", "))) };
                let act = |a: &str| format!("{}.i:{a}:{}", m.key, i.id);
                out.push_str(&format!(
                    r#"<Border Name="{key}.icard:{iid}" Class="{cls}" Padding="10" Tooltip="Right-click for its actions"><VBox Spacing="6">
  <WrapBox Spacing="8">{check}{tags}</WrapBox>
  <WrapBox Spacing="10"><Label Class="mono" Text="{short}"/><Label Text="{size}"/><Label Class="muted" Text="{ago}"/>{used}</WrapBox>
  <WrapBox Spacing="4">{run}{del}</WrapBox>
</VBox></Border>"#,
                    short = esc(&short_id(&i.id)),
                    size = format_bytes(i.size),
                    ago = esc(&ago(i.created)),
                    key = m.key,
                    iid = esc(&i.id),
                    cls = bulk::card_class(&lk, &i.id),
                    check = bulk::check_xml(&lk, &i.id),
                    run = button("Run", &act("run"), "Primary", busy, "Run a container from this image"),
                    del = button("Delete", &act("delete"), "danger", busy, ""),
                ));
            }
        }
        (title, out, visible_ids)
    }) else {
        return;
    };
    bulk::update(&lk, bulkops::label_rows(key, 'i'), visible_ids);
    bulk::draw_bar(&lk, w(key, "i-bulk"));
    tab_title(key, 1, &title);
    let host = w(key, "i-list");
    ui::clear(host);
    ui::add_xml(host, &format!(r#"<VBox Spacing="6">{list}</VBox>"#));
    let images: Vec<(String, String)> = with(key, |m| m.images.iter().map(|i| (i.id.clone(), i.tags.first().cloned().unwrap_or_default())).collect()).unwrap_or_default();
    for (id, tag) in images {
        let card = find(host, &format!("{key}.icard:{id}"));
        if card == R_INVALID_ID {
            continue;
        }
        let i2 = id.clone();
        let click = bulk::card_click(&lk, &id);
        lively::card(
            card,
            CardHooks::new()
                .click(click)
                .menu(move |x, y| {
                    let busy = with(key, |m| m.pending.contains(&id)).unwrap_or(false);
                    let act = |a: &str| if busy { String::new() } else { format!("{key}.i:{a}:{id}") };
                    let items: Vec<(&str, String)> = vec![
                        ("Run a container…", act("run")),
                        ("-", String::new()),
                        ("Copy id", format!("{key}.copy:{id}")),
                        ("Copy tag", if tag.is_empty() { String::new() } else { format!("{key}.copy:{tag}") }),
                        ("-", String::new()),
                        ("Delete…", act("delete-now")),
                    ];
                    ui::context_menu(app::window(), x, y, &items);
                })
                .double(move |_| image_action(key, &i2, "run")),
        );
    }
    lively::apply_busy();
}

pub fn volume_where(v: &Volume) -> String {
    match v.kind.as_str() {
        "nfs" => {
            let addr = v.options.get("o").and_then(|o| o.split(',').find_map(|p| p.strip_prefix("addr="))).unwrap_or("");
            format!("{addr}{}", v.device)
        }
        "bind" | "cifs" => v.device.clone(),
        _ => v.mountpoint.clone(),
    }
}

fn volume_size(m: &Menu, v: &Volume) -> (String, String) {
    let known = if m.usage.host == m.host_id { m.usage.data.as_ref().and_then(|d| d.volume_sizes.get(&v.name).copied()) } else { None };
    match known {
        Some(s) if s >= 0 => (format_bytes(s as u64), String::new()),
        Some(_) => ("-".into(), "Not measured (network or other driver)".into()),
        None => (if m.usage.loading { "...".into() } else { "-".into() }, String::new()),
    }
}

pub fn render_volumes(key: &'static str) {
    let lk = lkey(key, 'v');
    let Some((title, chips, list, visible_ids)) = with(key, |m| {
        let mut visible_ids: Vec<String> = Vec::new();
        let users = m.volume_users();
        let test = |f: &str, v: &Volume| match f {
            "used" => users.contains_key(&v.name),
            "unused" => !users.contains_key(&v.name),
            _ => true,
        };
        let chips = [("all", "All"), ("used", "In use"), ("unused", "Unused")].map(|(k, l)| (k, format!("{l} {}", m.volumes.iter().filter(|v| test(k, v)).count()), m.v_filter == k));
        let title = if m.volumes.is_empty() { "Volumes".to_string() } else { format!("Volumes {}", m.volumes.len()) };
        let mut out = String::new();
        if m.volumes.is_empty() {
            let loading = m.loading || m.loaded.as_ref().map(|l| &l.0) != Some(&m.host_id);
            out.push_str(&if loading { crate::views::motion::skeleton_xml(3) } else { r#"<Label Class="muted" Wrap="true" Text="No volumes yet. Click + Create volume, or run a container with one."/>"#.to_string() });
        } else {
            let terms: Vec<String> = m.v_query.to_lowercase().split_whitespace().map(String::from).collect();
            let shown: Vec<&Volume> = m
                .volumes
                .iter()
                .filter(|v| {
                    if !test(&m.v_filter, v) {
                        return false;
                    }
                    let names: Vec<String> = users.get(&v.name).map(|l| l.iter().map(|u| u.0.name.clone()).collect()).unwrap_or_default();
                    let hay = format!("{} {} {} {} {} {}", v.name, v.kind, v.driver, v.project, volume_where(v), names.join(" ")).to_lowercase();
                    terms.iter().all(|t| hay.contains(t))
                })
                .collect();
            if shown.is_empty() {
                out.push_str(r#"<Label Class="muted" Text="No volumes match."/>"#);
            }
            visible_ids = shown.iter().map(|v| v.name.clone()).collect();
            for v in shown {
                let busy = m.pending.contains(&format!("v:{}", v.name));
                let list = users.get(&v.name).cloned().unwrap_or_default();
                let who = if list.is_empty() {
                    r#"<Label Class="muted" Text="unused"/>"#.to_string()
                } else {
                    let mut s: String = list
                        .iter()
                        .take(3)
                        .map(|(c, dest, rw)| format!(r#"<Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="{}.show-container:{}"/>"#, esc(&c.name), esc(&format!("{} ({}) at {dest}{}", c.name, c.state, if *rw { "" } else { ", read-only" })), m.key, esc(&c.name)))
                        .collect();
                    if list.len() > 3 {
                        s.push_str(&format!(r#"<Label Class="muted" Text="+{}"/>"#, list.len() - 3));
                    }
                    s
                };
                let (size, size_tip) = volume_size(m, v);
                let where_ = volume_where(v);
                let act = |a: &str| format!("{}.v:{a}:{}", m.key, v.name);
                let flash = m.flash_volume.as_deref() == Some(v.name.as_str());
                out.push_str(&format!(
                    r#"<Border Name="{key}.vcard:{name}" Class="{cls}" Padding="10" Tooltip="Right-click for its actions"><VBox Spacing="6">
  <WrapBox Spacing="8">{check}<Label Text="●" Color="{color}"/><Label Text="{label}" TextSize="14" Tooltip="{name}"/><Label Text="{kind}" Color="{color}"/>{anon}{project}</WrapBox>
  <WrapBox Spacing="10"><Label Class="muted" Text="Used by"/>{who}</WrapBox>
  <WrapBox Spacing="10"><Label Text="{size}" Tooltip="{size_tip}"/><Label Class="mono" Text="{where_}" Tooltip="{where_}"/><Label Class="muted" Text="{ago}"/></WrapBox>
  <WrapBox Spacing="4">{b1}{b2}{b3}<Label Text="  "/>{b4}{b5}{b6}</WrapBox>
</VBox></Border>"#,
                    cls = if flash { "card selected" } else { bulk::card_class(&lk, &v.name) },
                    check = bulk::check_xml(&lk, &v.name),
                    key = m.key,
                    color = kind_color(&v.kind),
                    label = esc(&volume_label(v)),
                    name = esc(&v.name),
                    kind = esc(&v.kind),
                    anon = if v.anonymous { r#"<Label Class="muted" Text="anonymous" Tooltip="Made by a container without a name"/>"# } else { "" },
                    project = if v.project.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Text="[{}]" Tooltip="Compose project"/>"#, esc(&v.project)) },
                    size = esc(&size),
                    size_tip = esc(&size_tip),
                    where_ = esc(&where_),
                    ago = esc(&v.created.map(ago).unwrap_or_default()),
                    b1 = button("Files", &act("files"), "", busy, "Browse and edit the files in it"),
                    b2 = button("Backup", &act("backup"), "", busy, "Save everything in it as .tar.gz"),
                    b3 = button("Restore", &act("restore"), "", busy, "Unpack a .tar or .tar.gz into it"),
                    b4 = button("Clone", &act("clone"), "", busy, "Copy it to a new volume"),
                    b5 = button("Details", &act("details"), "", busy, ""),
                    b6 = button("Delete", &act("delete"), "danger", busy, ""),
                ));
            }
        }
        (title, chips, out, visible_ids)
    }) else {
        return;
    };
    bulk::update(&lk, bulkops::label_rows(key, 'v'), visible_ids);
    bulk::draw_bar(&lk, w(key, "v-bulk"));
    for (k, label, active) in chips {
        let b = w(key, &format!("vf-{k}"));
        ui::set_text(b, &label);
        ui::set_attr(b, "Style", if active { "Primary" } else { "Default" });
    }
    tab_title(key, 2, &title);
    let host = w(key, "v-list");
    ui::clear(host);
    ui::add_xml(host, &format!(r#"<VBox Spacing="6">{list}</VBox>"#));
    let names: Vec<String> = with(key, |m| m.volumes.iter().map(|v| v.name.clone()).collect()).unwrap_or_default();
    for name in names {
        let card = find(host, &format!("{key}.vcard:{name}"));
        if card == R_INVALID_ID {
            continue;
        }
        let n2 = name.clone();
        let click = bulk::card_click(&lk, &name);
        lively::card(
            card,
            CardHooks::new()
                .click(click)
                .menu(move |x, y| {
                    let busy = with(key, |m| m.pending.contains(&format!("v:{name}"))).unwrap_or(false);
                    let act = |a: &str| if busy { String::new() } else { format!("{key}.v:{a}:{name}") };
                    let items: Vec<(&str, String)> = vec![
                        ("Files", act("files")),
                        ("Backup…", act("backup")),
                        ("Restore…", act("restore")),
                        ("Clone…", act("clone")),
                        ("Details", act("details")),
                        ("-", String::new()),
                        ("Copy name", format!("{key}.copy:{name}")),
                        ("-", String::new()),
                        ("Delete", act("delete")),
                    ];
                    ui::context_menu(app::window(), x, y, &items);
                })
                .double(move |_| {
                    let a = format!("{key}.v:files:{n2}");
                    unsafe { Raction_fire(cstr(&a).as_ptr(), R_INVALID_ID) };
                }),
        );
    }
    with(key, |m| m.flash_volume = None);
}

fn network_matches(m: &Menu, n: &Network) -> bool {
    let users: Vec<&str> = m.containers.iter().filter(|c| c.networks.contains(&n.name)).map(|c| c.name.as_str()).collect();
    let hay = format!("{} {} {} {} {}", n.name, n.driver, n.scope, short_id(&n.id), users.join(" ")).to_lowercase();
    m.n_query.to_lowercase().split_whitespace().all(|t| hay.contains(t))
}

/// The Networks tab: name, driver, scope and the containers attached; the built-in ones cannot be selected.
pub fn render_networks(key: &'static str) {
    let lk = lkey(key, 'n');
    let Some((title, list, visible_ids)) = with(key, |m| {
        let title = if m.networks.is_empty() { "Networks".to_string() } else { format!("Networks {}", m.networks.len()) };
        let mut out = String::new();
        let mut visible_ids = Vec::new();
        if m.networks.is_empty() {
            let loading = m.loading || m.loaded.as_ref().map(|l| &l.0) != Some(&m.host_id);
            out.push_str(&if loading { crate::views::motion::skeleton_xml(3) } else { r#"<Label Class="muted" Wrap="true" Text="No networks (this engine may not have the networks API)."/>"#.to_string() });
        } else {
            let shown: Vec<&Network> = m.networks.iter().filter(|n| network_matches(m, n)).collect();
            if shown.is_empty() {
                out.push_str(r#"<Label Class="muted" Text="No networks match."/>"#);
            }
            for n in shown {
                // the built-in ones are never selected (Select all leaves them out)
                if !n.builtin {
                    visible_ids.push(n.id.clone());
                }
                let users: Vec<&Container> = m.containers.iter().filter(|c| c.networks.contains(&n.name)).collect();
                let who = if users.is_empty() {
                    r#"<Label Class="muted" Text="no containers"/>"#.to_string()
                } else {
                    let mut s: String = users
                        .iter()
                        .take(4)
                        .map(|c| format!(r#"<Button Text="{}" Style="Flat" Tooltip="{}" OnClicked="{}.show-container:{}"/>"#, esc(&c.name), esc(&format!("{} ({})", c.name, c.state)), m.key, esc(&c.name)))
                        .collect();
                    if users.len() > 4 {
                        s.push_str(&format!(r#"<Label Class="muted" Text="+{}"/>"#, users.len() - 4));
                    }
                    s
                };
                let busy = m.pending.contains(&format!("n:{}", n.id));
                let check = if n.builtin { r#"<Label Text="" MinWidth="32"/>"#.to_string() } else { bulk::check_xml(&lk, &n.id) };
                let del = if n.builtin { r#"<Label Class="muted" Text="built in" Tooltip="The engine's own network: it cannot be deleted"/>"#.to_string() } else { button("Delete", &format!("{}.n:delete:{}", m.key, n.id), "danger", busy, "") };
                out.push_str(&format!(
                    r#"<Border Name="{key}.ncard:{nid}" Class="{cls}" Padding="10" Tooltip="Right-click for its actions"><VBox Spacing="6">
  <WrapBox Spacing="8">{check}<Label Text="{name}" TextSize="14"/><Label Class="dim" Text="{driver}" Tooltip="Driver"/><Label Class="muted" Text="{scope}" Tooltip="Scope"/>{internal}<Label Class="mono" Text="{short}"/></WrapBox>
  <WrapBox Spacing="10"><Label Class="muted" Text="Containers"/>{who}</WrapBox>
  <WrapBox Spacing="4"><Label Class="muted" Text="{ago}"/><Spacer Width="8"/>{del}</WrapBox>
</VBox></Border>"#,
                    key = m.key,
                    nid = esc(&n.id),
                    cls = bulk::card_class(&lk, &n.id),
                    name = esc(&n.name),
                    driver = esc(&n.driver),
                    scope = esc(&n.scope),
                    internal = if n.internal { r#"<Label Class="dim" Text="internal"/>"# } else { "" },
                    short = esc(&short_id(&n.id)),
                    ago = esc(&n.created.map(ago).unwrap_or_default()),
                ));
            }
        }
        (title, out, visible_ids)
    }) else {
        return;
    };
    bulk::update(&lk, bulkops::label_rows(key, 'n'), visible_ids);
    bulk::draw_bar(&lk, w(key, "n-bulk"));
    tab_title(key, S_NETWORKS, &title);
    let host = w(key, "n-list");
    ui::clear(host);
    ui::add_xml(host, &format!(r#"<VBox Spacing="6">{list}</VBox>"#));
    let nets: Vec<(String, String, bool)> = with(key, |m| m.networks.iter().map(|n| (n.id.clone(), n.name.clone(), n.builtin)).collect()).unwrap_or_default();
    for (id, name, builtin) in nets {
        let card = find(host, &format!("{key}.ncard:{id}"));
        if card == R_INVALID_ID {
            continue;
        }
        let id2 = id.clone();
        let mut hooks = CardHooks::new().menu(move |x, y| {
            let items: Vec<(&str, String)> = vec![
                ("Copy name", format!("{key}.copy:{name}")),
                ("Copy id", format!("{key}.copy:{id}")),
                ("-", String::new()),
                ("Delete…", if builtin { String::new() } else { format!("{key}.n:delete:{id}") }),
            ];
            ui::context_menu(app::window(), x, y, &items);
        });
        if !builtin {
            hooks = hooks.click(bulk::card_click(&lk, &id2));
        }
        lively::card(card, hooks);
    }
}

fn network_action(key: &'static str, id: &str, act: &str) {
    if act == "delete" {
        bulkops::delete_one(key, 'n', id);
    }
}

pub fn render_usage(key: &'static str) {
    let Some(xml) = with(key, |m| {
        if !m.connected() {
            return String::new();
        }
        let d = if m.usage.host == m.host_id { m.usage.data.clone() } else { None };
        match d {
            None if m.usage.loading => format!(r#"<Border Class="card" Padding="10"><Label Class="muted" Text="Measuring disk usage on {}..."/></Border>"#, esc(&m.host_name(&m.host_id))),
            None => match &m.usage.error {
                Some(e) => format!(r#"<Border Class="card" Padding="10"><Label Class="bad" Wrap="true" Text="Disk usage: {}"/></Border>"#, esc(e)),
                None => String::new(),
            },
            Some(d) => {
                let cards = [("Images", &d.images, "#3B8FD9", "in use"), ("Containers", &d.containers, "#1E9E6A", "running"), ("Volumes", &d.volumes, "#C98A0B", "in use"), ("Build cache", &d.build_cache, "#8B6CF0", "in use")];
                let total: u64 = cards.iter().map(|c| c.1.size).sum();
                let tip = format!("{} uses {} in all", m.engine.name, format_bytes(total));
                cards
                    .iter()
                    .map(|(label, u, color, active)| {
                        format!(
                            r#"<Border Class="card" Padding="10" MinWidth="150" Tooltip="{tip}"><VBox Spacing="2">
  <Label Text="{label}" Color="{color}"/>
  <Label Text="{size}" TextSize="16"/>
  <Label Class="muted" Text="{count}"/>
  <Label {rcls} Text="{rec} reclaimable"/>
</VBox></Border>"#,
                            tip = esc(&tip),
                            size = format_bytes(u.size),
                            count = if u.count > 0 { format!("{} of {} {active}", u.active, u.count) } else { "none".into() },
                            rcls = if u.reclaimable > 0 { r#"Class="good""# } else { r#"Class="muted""# },
                            rec = format_bytes(u.reclaimable),
                        )
                    })
                    .collect()
            }
        }
    }) else {
        return;
    };
    let host = w(key, "usage");
    ui::clear(host);
    if !xml.is_empty() {
        ui::add_xml(host, &format!(r#"<WrapBox Spacing="6">{xml}</WrapBox>"#));
    }
    ui::visible(host, !xml.is_empty());
}

/// Called by pull threads: the progress shows, finished pulls are announced once.
pub fn post_pulls(key: &'static str) {
    post(move || {
        if with(key, |m| m.built).unwrap_or(false) {
            render_pulls(key);
        }
    });
}

pub fn render_pulls(key: &'static str) {
    let engine = engine::engine(key);
    let jobs: Vec<engine::Pull> = engine::pulls(engine).lock().unwrap().iter().map(|j| j.data.lock().unwrap().clone()).collect();
    let Some((host_id, announce)) = with(key, |m| {
        let mut announce = Vec::new();
        for p in &jobs {
            let before = m.pull_states.insert(p.id.clone(), p.state.clone());
            if before.as_deref() == Some("running") && p.state == "done" {
                announce.push((true, format!("Pulled {}", p.image)));
            } else if before.as_deref() == Some("running") && p.state == "error" {
                announce.push((false, format!("Could not pull {}: {}", p.image, p.error.clone().unwrap_or_default())));
            }
        }
        (m.host_id.clone(), announce)
    }) else {
        return;
    };
    let any_done = announce.iter().any(|a| a.0);
    for (ok, text) in announce {
        if ok {
            toast(&text);
        } else {
            toast_error(&text);
        }
    }
    if any_done {
        refresh(key);
    }
    // the Pull button spins while a pull of this host runs
    let pull_btn = format!("{key}.pull-btn");
    if lively::is_busy(&pull_btn) && !jobs.iter().any(|p| p.state == "running") {
        lively::busy_done(&pull_btn, jobs.iter().filter(|p| p.host_id == host_id).all(|p| p.state == "done"));
    }
    let mine: Vec<&engine::Pull> = jobs.iter().filter(|p| p.host_id == host_id).collect();
    let host = w(key, "pulls");
    ui::clear(host);
    ui::visible(host, !mine.is_empty());
    if mine.is_empty() {
        return;
    }
    let mut xml = String::new();
    for p in &mine {
        let pct = if p.state == "done" { 1.0 } else if p.total > 0 { p.current as f64 / p.total as f64 } else { 0.0 };
        let detail = match p.state.as_str() {
            "running" => format!(
                "{}{}{}",
                p.status,
                if p.layer_count > 0 { format!(" · {}/{} layers", p.layers_done, p.layer_count) } else { String::new() },
                if p.total > 0 { format!(" · {} / {}", format_bytes(p.current), format_bytes(p.total)) } else { String::new() }
            ),
            "done" => p.status.clone(),
            "cancelled" => "cancelled".into(),
            _ => p.error.clone().unwrap_or_else(|| "failed".into()),
        };
        let end = if p.state == "running" {
            format!(r#"<Button Text="✕" Style="Flat" Tooltip="Cancel" OnClicked="{key}.pull-cancel:{}"/>"#, esc(&p.id))
        } else {
            format!(r#"<Label {} Text="{}"/>"#, if p.state == "done" { r#"Class="good""# } else { r#"Class="bad""# }, if p.state == "done" { "✓" } else if p.state == "error" { "!" } else { "-" })
        };
        xml.push_str(&format!(
            r#"<Border Class="card" Padding="8"><HBox Spacing="8">
  <Label Text="▼" Color="{color}" Slot.VAlign="Center"/>
  <VBox Spacing="3" Slot.Fill="1"><Label Text="{image}"/><ProgressBar Value="{pct:.3}"/><Label {dcls} Text="{detail}" Wrap="true"/></VBox>
  <VBox Slot.VAlign="Center">{end}</VBox>
</HBox></Border>"#,
            color = engine.color,
            image = esc(&p.image),
            dcls = if p.state == "error" || p.state == "cancelled" { r#"Class="bad""# } else { r#"Class="muted""# },
            detail = esc(&detail),
        ));
    }
    if mine.iter().any(|p| p.state != "running") {
        xml.push_str(&format!(r#"<HBox><Button Text="Clear finished" Style="Flat" OnClicked="{key}.pulls-clear"/></HBox>"#));
    }
    ui::add_xml(host, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
}

// ---------- containers ----------


/// Runs `f` in a thread with `id` marked busy; `done` gets the result on the UI thread (errors are toasted).
pub fn busy<T: Send + 'static>(key: &'static str, id: &str, f: impl FnOnce(Arc<Host>) -> R<T> + Send + 'static, done: impl FnOnce(T) + 'static) {
    busy_then(key, id, f, done, |_| {});
}

/// `busy`, and `finally` with whether it worked (a button that spins: src/remote/lively.rs).
pub fn busy_then<T: Send + 'static>(key: &'static str, id: &str, f: impl FnOnce(Arc<Host>) -> R<T> + Send + 'static, done: impl FnOnce(T) + 'static, finally: impl FnOnce(bool) + 'static) {
    let Some(host) = with(key, |m| m.host()).flatten() else {
        toast_error(&format!("Not connected to {}. Click Connect first.", engine::engine(key).name));
        finally(false);
        return;
    };
    with(key, |m| m.pending.insert(id.to_string()));
    render(key);
    let id = id.to_string();
    let done = Holder::new(done);
    let finally = Holder::new(finally);
    spawn(move || {
        let r = f(host);
        post(move || {
            with(key, |m| m.pending.remove(&id));
            (finally.take())(r.is_ok());
            match r {
                Ok(v) => (done.take())(v),
                Err(e) => toast_error(&e.message),
            }
            render(key);
        });
    });
}

/// Carries a UI-thread closure through a worker thread to `rt::post` (it is only called on the UI thread).
pub struct Holder<F>(Option<F>);
unsafe impl<F> Send for Holder<F> {}
impl<F> Holder<F> {
    pub fn new(f: F) -> Holder<F> {
        Holder(Some(f))
    }
    pub fn take(mut self) -> F {
        self.0.take().expect("taken once")
    }
}

fn container_action(key: &'static str, cid: &str, act: &str) {
    let Some(c) = with(key, |m| m.find_container(cid).cloned()).flatten() else { return };
    let done = match act {
        "start" => "started",
        "stop" => "stopped",
        "restart" => "restarted",
        "pause" => "paused",
        "unpause" => "unpaused",
        _ => "",
    };
    if !done.is_empty() {
        let a = act.to_string();
        let id = c.id.clone();
        let name = c.name.clone();
        let working = match act {
            "start" => "Starting…",
            "stop" => "Stopping…",
            "restart" => "Restarting…",
            "pause" => "Pausing…",
            _ => "Resuming…",
        };
        let b = bname(key, act, &c.id);
        lively::busy_named(&b, working, move || render(key));
        busy_then(
            key,
            &c.id,
            move |h| h.container_action(&id, &a),
            move |_| {
                crate::views::motion::toast_ok(&format!("{name} {done}"));
                refresh(key);
            },
            move |ok| lively::busy_done(&b, ok),
        );
        return;
    }
    match act {
        "terminal" => open_terminal(key, &c.id, "", ""),
        "logs" => open_logs(key, &c.id),
        "files" => files::open_target(key, &format!("c:{}", c.id)),
        "inspect" => super::dialogs::inspect(key, &c),
        // the bulk dialog for this one (its options: force, anonymous volumes)
        "delete" | "delete-now" => bulkops::delete_one(key, 'c', &c.id),
        _ => {}
    }
}

pub fn show_container(key: &'static str, name: &str) {
    with(key, |m| {
        m.c_query = name.to_string();
        m.c_filter = "all".into();
    });
    ui::set_input_text(w(key, "c-search"), name);
    set_section(key, 0, true);
    render_containers(key);
}

pub fn show_volume(key: &'static str, name: &str) {
    with(key, |m| {
        m.v_query = name.to_string();
        m.v_filter = "all".into();
        m.flash_volume = Some(name.to_string());
    });
    ui::set_input_text(w(key, "v-search"), name);
    set_section(key, 2, true);
    render_volumes(key);
}

// ---------- images ----------

fn image_action(key: &'static str, id: &str, act: &str) {
    let Some(image) = with(key, |m| m.images.iter().find(|i| i.id == id).cloned()).flatten() else { return };
    let label = image.tags.first().cloned().unwrap_or_else(|| short_id(&image.id));
    if act == "run" {
        super::dialogs::open_run(key, image.tags.first().map(|s| s.as_str()).unwrap_or(&image.id));
        return;
    }
    if act == "delete" || act == "delete-now" {
        let _ = label;
        bulkops::delete_one(key, 'i', &image.id);
    }
}

fn pull(key: &'static str) {
    let input = w(key, "i-pull");
    let image = ui::input_text(input).trim().to_string();
    if image.is_empty() {
        return;
    }
    let Some((host, id)) = with(key, |m| m.host().map(|h| (h, m.host_id.clone()))).flatten() else {
        toast_error(&format!("Not connected to {}. Click Connect first.", engine::engine(key).name));
        return;
    };
    match engine::start_pull(engine::engine(key), &id, &image) {
        Ok(job) => {
            ui::set_input_text(input, "");
            lively::busy_named(&format!("{key}.pull-btn"), "Pulling…", || {});
            with(key, |m| m.pull_states.insert(job.data.lock().unwrap().id.clone(), "running".into()));
            std::thread::spawn(move || {
                let _ = host.run_pull(&job);
            });
            render_pulls(key);
        }
        Err(e) => toast_error(&e.message),
    }
}

// ---------- terminal and log sessions ----------

fn session_running(t: &Tab) -> bool {
    match t.kind {
        TabKind::Exec => t.view.session().is_some_and(|s| s.is_live()),
        TabKind::Logs => t.log_state.load(Ordering::Relaxed) <= 1,
    }
}

/// (label, class) of a session's state, as legacy dockerSessionInfo.
fn session_info(t: &Tab) -> (String, &'static str) {
    match t.kind {
        TabKind::Exec => match t.view.session().map(|s| (s.state(), *s.exit_code.lock())) {
            Some((State::Running, _)) => ("connected".into(), "good"),
            Some((State::Stopping, _)) => ("stopping...".into(), "dim"),
            Some((State::Stopped, _)) => ("stopped".into(), "muted"),
            Some((State::Exited, Some(code))) if code != 0 => (format!("exited ({code})"), "bad"),
            _ => ("ended".into(), "muted"),
        },
        TabKind::Logs => match t.log_state.load(Ordering::Relaxed) {
            0 => ("starting...".into(), "dim"),
            1 => ("following".into(), "good"),
            2 => ("stopped".into(), "muted"),
            _ => ("ended".into(), "muted"),
        },
    }
}

pub fn active_view(key: &str) -> Option<Rc<TermView>> {
    with(key, |m| m.active.as_ref().and_then(|id| m.sessions.iter().find(|s| &s.id == id)).map(|s| s.view.clone())).flatten()
}

fn home() -> String {
    crate::store::home().to_string_lossy().into_owned()
}

/// A new tab in the Terminal section, with its own terminal view.
fn new_tab(key: &'static str, kind: TabKind, host_id: &str, c: &Container, command: &str, user: &str, cmd: Vec<String>) -> String {
    let tabs = w(key, "t-tabs");
    let content = widget_from_xml(r#"<Custom Clip="true"/>"#);
    let title = format!("{}{}", c.name, if kind == TabKind::Logs { " (logs)" } else { "" });
    unsafe {
        Rtab_view_add_tab(tabs, cstr(&title).as_ptr(), content);
        Rtab_view_set_tab_closable(tabs, content, 1);
    }
    let view = TermView::new(content);
    let id = crate::agents::uuid();
    let tab = Tab {
        id: id.clone(),
        kind,
        host_id: host_id.to_string(),
        container_id: c.id.clone(),
        container_name: c.name.clone(),
        command: command.to_string(),
        user: user.to_string(),
        cmd,
        content,
        view,
        log_state: Arc::new(AtomicU8::new(0)),
        log_cancel: None,
        autofill: None,
    };
    with(key, |m| {
        m.sessions.push(tab);
        m.active = Some(id.clone());
    });
    unsafe { Rtab_view_show_tab(tabs, content) };
    id
}

pub fn open_terminal(key: &'static str, cid: &str, command: &str, user: &str) {
    let Some((host, c)) = with(key, |m| m.host().zip(m.find_container(cid).cloned())).flatten() else { return };
    if c.state == "paused" {
        return toast_error(&format!("{} is paused. Unpause it to open a terminal.", c.name));
    }
    if c.state != "running" {
        return toast_error(&format!("{} is not running. Start it to open a terminal.", c.name));
    }
    let text: String = command.trim().chars().take(500).collect();
    let u = user.trim();
    if !u.is_empty() {
        let ok = u.split(':').count() <= 2 && u.split(':').all(|p| !p.is_empty() && p.chars().all(|ch| ch.is_ascii_alphanumeric() || "_.-".contains(ch)));
        if !ok {
            return toast_error("User must be a name or id, optionally with a group (e.g. root or 1000:1000).");
        }
    }
    let cmd = if text.is_empty() { vec!["sh".to_string(), "-c".to_string(), engine::AUTO_SHELL.to_string()] } else { engine::split_args(&text) };
    let id = new_tab(key, TabKind::Exec, &host.id, &c, if text.is_empty() { "bash (or sh)" } else { &text }, u, cmd);
    start_exec(key, &id);
    set_section(key, S_TERMINAL, true);
    render_terminal(key);
}

fn start_exec(key: &'static str, id: &str) {
    let Some((host, cid, user, cmd, view)) = with(key, |m| {
        let t = m.sessions.iter().find(|s| s.id == id)?;
        let h = m.hosts.get(&t.host_id).cloned()?;
        Some((h, t.container_id.clone(), t.user.clone(), t.cmd.clone(), t.view.clone()))
    })
    .flatten() else {
        toast_error(&format!("Not connected to {}. Click Connect first.", engine::engine(key).name));
        return;
    };
    let (program, args, env) = host.exec_terminal(&cid, &user, &cmd);
    if crate::agents::which(&program).is_none() {
        toast_error(&format!("{program} is not installed on this machine: it is needed for the terminal."));
        return;
    }
    let launch = Launch { program, args, cwd: home(), env, banner: String::new() };
    match Session::spawn(launch, 120, 32) {
        Ok(s) => {
            view.attach(Some(s));
            view.focus();
            // over ssh, a saved password is typed into ssh's first login prompt
            let pw = host.server.as_ref().filter(|_| matches!(host.reach, engine::Reach::Ssh(_))).map(|s| s.password_enc.clone()).filter(|p| !p.is_empty()).and_then(|p| crate::secrets::unprotect(&p).ok());
            with(key, |m| {
                if let Some(t) = m.sessions.iter_mut().find(|s| s.id == id) {
                    t.autofill = pw.map(|p| (p, Instant::now()));
                }
            });
        }
        Err(e) => toast_error(&e),
    }
}

pub fn open_logs(key: &'static str, cid: &str) {
    let Some((host, c)) = with(key, |m| m.host().zip(m.find_container(cid).cloned())).flatten() else { return };
    let id = new_tab(key, TabKind::Logs, &host.id, &c, &format!("logs --follow --tail {}", engine::LOG_TAIL), "", Vec::new());
    start_logs(key, &id);
    set_section(key, S_TERMINAL, true);
    render_terminal(key);
}

/// The log stream of the Engine API, written into the tab's terminal (stderr in red). The terminal itself runs a
/// silent placeholder, so the screen keeps its scrollback and selection like the other terminals.
fn start_logs(key: &'static str, id: &str) {
    let Some((host, cid, view, state)) = with(key, |m| {
        let t = m.sessions.iter().find(|s| s.id == id)?;
        let h = m.hosts.get(&t.host_id).cloned()?;
        Some((h, t.container_id.clone(), t.view.clone(), t.log_state.clone()))
    })
    .flatten() else {
        toast_error(&format!("Not connected to {}. Click Connect first.", engine::engine(key).name));
        return;
    };
    // a terminal with no program: the log stream is written into its screen
    let session = match view.session() {
        Some(s) => {
            s.feed(b"\x1bc");
            s
        }
        None => {
            let s = Session::viewer(120, 32);
            view.attach(Some(s.clone()));
            s
        }
    };
    state.store(0, Ordering::Relaxed);
    let widget = view.widget;
    let id2 = id.to_string();
    let engine_name = engine::engine(key).name;
    std::thread::spawn(move || {
        let repaint = move || post(move || unsafe { Rwidget_invalidate(widget) });
        let (res, multiplexed) = match host.logs(&cid) {
            Ok(r) => r,
            Err(e) => {
                session.feed(format!("\r\n\x1b[31m[neximus] {}\x1b[0m\r\n", e.message).as_bytes());
                state.store(3, Ordering::Relaxed);
                repaint();
                return;
            }
        };
        let cancel = res.cancel_handle();
        {
            let c = cancel.clone();
            let id3 = id2.clone();
            post(move || {
                with(key, |m| {
                    if let Some(t) = m.sessions.iter_mut().find(|s| s.id == id3) {
                        t.log_cancel = Some(c);
                    }
                });
            });
        }
        state.store(1, Ordering::Relaxed);
        let mut out_tail: Vec<u8> = Vec::new();
        let mut err_tail: Vec<u8> = Vec::new();
        let emit = |tail: &mut Vec<u8>, data: &[u8], stderr: bool, flush: bool| {
            tail.extend_from_slice(data);
            let cut = if flush { tail.len() } else { tail.iter().rposition(|b| *b == b'\n').map(|i| i + 1).unwrap_or(0) };
            if cut == 0 {
                return;
            }
            let chunk: Vec<u8> = tail.drain(..cut).collect();
            let text = String::from_utf8_lossy(&chunk).replace("\r\n", "\n").replace('\n', "\r\n");
            if stderr && !text.contains('\x1b') {
                session.feed(format!("\x1b[91m{text}\x1b[0m").as_bytes());
            } else {
                session.feed(text.as_bytes());
            }
        };
        let mut res = res;
        let mut last = Instant::now();
        if multiplexed {
            loop {
                match super::http::read_frame(&mut res) {
                    Ok(Some((t, p))) => {
                        if t == 2 {
                            emit(&mut err_tail, &p, true, false)
                        } else {
                            emit(&mut out_tail, &p, false, false)
                        }
                    }
                    _ => break,
                }
                if last.elapsed().as_millis() > 30 {
                    last = Instant::now();
                    repaint();
                }
            }
        } else {
            let mut buf = [0u8; 16 * 1024];
            use std::io::Read;
            loop {
                match res.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => emit(&mut out_tail, &buf[..n], false, false),
                }
                if last.elapsed().as_millis() > 30 {
                    last = Instant::now();
                    repaint();
                }
            }
        }
        emit(&mut out_tail, &[], false, true);
        emit(&mut err_tail, &[], true, true);
        let stopped = cancel.load(Ordering::Relaxed);
        let reason = if stopped && host.alive.load(Ordering::Relaxed) {
            "stopped from Neximus".to_string()
        } else if !host.alive.load(Ordering::Relaxed) {
            format!("disconnected from {engine_name}")
        } else {
            "log stream ended (the container stopped)".to_string()
        };
        session.feed(format!("\r\n\x1b[90m[neximus] {reason}\x1b[0m\r\n").as_bytes());
        state.store(if stopped { 2 } else { 3 }, Ordering::Relaxed);
        repaint();
    });
}

fn toggle_session(key: &'static str) {
    let Some((id, kind, running, cid, cancel, session)) = with(key, |m| {
        let t = m.active.as_ref().and_then(|a| m.sessions.iter().find(|s| &s.id == a))?;
        Some((t.id.clone(), t.kind, session_running(t), t.container_id.clone(), t.log_cancel.clone(), t.view.session()))
    })
    .flatten() else {
        return;
    };
    if running {
        match kind {
            TabKind::Exec => {
                if let Some(s) = session {
                    s.stop();
                }
            }
            TabKind::Logs => {
                if let Some(c) = cancel {
                    c.store(true, Ordering::Relaxed);
                }
            }
        }
    } else {
        // reopen: the container must be running for a terminal
        let state = with(key, |m| m.find_container(&cid).map(|c| (c.state.clone(), c.name.clone()))).flatten();
        if kind == TabKind::Exec {
            match state {
                Some((s, _)) if s == "running" => start_exec(key, &id),
                Some((_, name)) => toast_error(&format!("{name} is not running. Start it first.")),
                None => toast_error("The container is gone."),
            }
        } else {
            start_logs(key, &id);
        }
    }
    render_terminal_head(key);
}

fn remove_session(key: &'static str, id: &str) {
    let t = with(key, |m| {
        let i = m.sessions.iter().position(|s| s.id == id)?;
        let t = m.sessions.remove(i);
        if m.active.as_deref() == Some(id) {
            m.active = m.sessions.last().map(|s| s.id.clone());
        }
        Some(t)
    })
    .flatten();
    if let Some(t) = t {
        if let Some(c) = &t.log_cancel {
            c.store(true, Ordering::Relaxed);
        }
        if let Some(s) = t.view.session() {
            s.stop();
        }
    }
    post(move || {
        render_terminal(key);
    });
}

pub fn render_terminal(key: &'static str) {
    let Some((items, ids, sel, connected, count)) = with(key, |m| {
        let running: Vec<&Container> = m.containers.iter().filter(|c| c.state == "running").collect();
        let ids: Vec<String> = running.iter().map(|c| c.id.clone()).collect();
        let items: Vec<String> = if running.is_empty() { vec![if m.connected() { "No running containers".into() } else { "Not connected".into() }] } else { running.iter().map(|c| c.name.clone()).collect() };
        let current = unsafe { Rcombo_box_get_selected(w(m.key, "t-container")) };
        let prev = m.t_ids.get(current.max(0) as usize).cloned();
        let sel = prev.and_then(|p| ids.iter().position(|i| *i == p)).unwrap_or(0) as i32;
        m.t_ids = ids.clone();
        let live = m.sessions.iter().filter(|s| session_running(s)).count();
        let n = m.sessions.len();
        let count = if n == 0 { String::new() } else if live == n { format!(" {live}") } else { format!(" {live}/{n}") };
        (items, ids, sel, m.connected(), count)
    }) else {
        return;
    };
    fill_combo(w(key, "t-container"), &items, sel);
    let any = !ids.is_empty() && connected;
    for n in ["t-container", "t-command", "t-user", "t-open", "t-logs"] {
        unsafe { Rwidget_set_enabled(w(key, n), any as i32) };
    }
    tab_title(key, S_TERMINAL, &format!("Terminal{count}"));
    render_terminal_head(key);
}

fn render_terminal_head(key: &'static str) {
    let Some(head) = with(key, |m| {
        let t = m.active.as_ref().and_then(|a| m.sessions.iter().find(|s| &s.id == a))?;
        let (label, look) = session_info(t);
        let name = m.host_name(&t.host_id);
        let cli = m.engine.cli;
        let what = if t.kind == TabKind::Logs { format!("{cli} {} {}", t.command, t.container_name) } else { format!("{cli} exec -it {}{} {}", if t.user.is_empty() { String::new() } else { format!("-u {} ", t.user) }, t.container_name, t.command) };
        Some((m.host_color(&t.host_id), format!("{}{}", t.container_name, if t.kind == TabKind::Logs { " (logs)" } else { "" }), label, look, format!("{name} > {what}"), session_running(t), m.sessions.len()))
    })
    .flatten() else {
        let n = with(key, |m| m.sessions.len()).unwrap_or(0);
        ui::visible(w(key, "t-head"), false);
        ui::visible(w(key, "t-empty"), n == 0);
        return;
    };
    let (color, title, label, look, cmd, running, n) = head;
    ui::visible(w(key, "t-head"), true);
    ui::visible(w(key, "t-empty"), n == 0);
    ui::set_attr(w(key, "t-dot"), "Color", &color);
    ui::set_text(w(key, "t-title"), &title);
    let st = w(key, "t-status");
    ui::set_text(st, &label);
    ui::set_attr(st, "Class", look);
    ui::set_text(w(key, "t-cmd"), &cmd);
    ui::set_attr(w(key, "t-cmd"), "Tooltip", &cmd);
    ui::set_text(w(key, "t-toggle"), if running { "Stop" } else { "Reopen" });
}

/// Twice a second: the terminal head and tab count follow the sessions; ssh password prompts are answered.
fn tick(key: &'static str) {
    let fills: Vec<(Arc<Session>, String)> = with(key, |m| {
        let mut out = Vec::new();
        for t in m.sessions.iter_mut() {
            let Some((pw, since)) = t.autofill.clone() else { continue };
            if since.elapsed().as_secs() > 60 {
                t.autofill = None;
                continue;
            }
            if let Some(s) = t.view.session() {
                let tail = s.text(3).to_lowercase();
                if tail.trim_end().ends_with("password:") {
                    t.autofill = None;
                    out.push((s, pw));
                }
            }
        }
        out
    })
    .unwrap_or_default();
    for (s, pw) in fills {
        s.write(format!("{pw}\r").as_bytes());
    }
    // the rail button tells about running sessions and pulls (legacy's counter next to the menu)
    let live = with(key, |m| m.sessions.iter().filter(|s| session_running(s)).count()).unwrap_or(0);
    let engine = engine::engine(key);
    let pulling = engine::pulls(engine).lock().unwrap().iter().filter(|j| j.data.lock().unwrap().state == "running").count();
    let mut tip = engine.name.to_string();
    if live > 0 {
        tip.push_str(&format!(" · {live} terminal session{}", if live > 1 { "s" } else { "" }));
    }
    if pulling > 0 {
        tip.push_str(&format!(" · {pulling} image pull{} running", if pulling > 1 { "s" } else { "" }));
    }
    let nav = find(app::window(), &format!("nav.{key}"));
    if nav != R_INVALID_ID {
        ui::set_attr(nav, "Tooltip", &tip);
    }
    if visible(key) && with(key, |m| m.section == S_TERMINAL).unwrap_or(false) {
        render_terminal_head(key);
        let count = with(key, |m| {
            let live = m.sessions.iter().filter(|s| session_running(s)).count();
            let n = m.sessions.len();
            if n == 0 { String::new() } else if live == n { format!(" {live}") } else { format!(" {live}/{n}") }
        })
        .unwrap_or_default();
        tab_title(key, S_TERMINAL, &format!("Terminal{count}"));
    }
}
