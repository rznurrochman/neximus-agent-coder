//! The Tools menu: for one project (an agent's folder or any folder), the ports that listen on this machine and the
//! processes behind them, the project's tasks (test / build...) run in a terminal with their history, an HTTP client
//! with saved requests and .env variables, and the .env files with an encrypted vault. New in the native app (the
//! Electron app had none of it). Logic without widgets is in src/tools/.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
#[path = "../tools/mod.rs"]
pub mod tools_core;

use crate::app;
use crate::rt;
use crate::term::{Launch, Session, State, TermView};
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use raven::*;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;
use tools_core::{env, http, norm, ports, tasks};

/// The last run of a project's tasks: (task name, passed). For a badge on the Workspace cards. UI thread only.
#[allow(dead_code)] // for the Workspace cards
pub fn last_status(folder: &str) -> Option<(String, bool)> {
    app::with(|a| tools_core::last_status(&a.store, folder))
}

/// The encrypted vault values of a folder, decrypted, for the environment of an agent started there. UI thread only.
#[allow(dead_code)] // for the agent manager
pub fn agent_env(folder: &str) -> Vec<(String, String)> {
    app::with(|a| tools_core::agent_env(&a.store, folder))
}

const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];
/// Finished runs whose terminal is kept in memory (their output can still be shown).
const SESSIONS_KEPT: usize = 12;
const KEY_RULE: &str = "A key is letters, digits, _ . or - (not starting with a digit).";

struct Run {
    id: String,
    folder: String,
    task: tasks::Task,
    session: Arc<Session>,
    started: Instant,
    started_ms: i64,
    /// (duration ms, exit code, stopped) once it ended
    done: Option<(i64, Option<i32>, bool)>,
}

#[derive(Default)]
struct St {
    folder: String,
    /// the folders of the project list, in its order ("Choose a folder…" comes after them)
    folders: Vec<String>,
    filling: bool,
    // ports
    listens: Vec<ports::Listen>,
    shown: Vec<ports::Listen>,
    ports_sig: String,
    scanning: bool,
    scanned: bool,
    /// the Refresh button, spinning until the ports are read again
    refresh_busy: Option<crate::views::motion::Busy>,
    filter: String,
    ticks: u64,
    // tasks
    tasks: Vec<tasks::Task>,
    runs: Vec<Run>,
    shown_run: Option<String>,
    term: Option<Rc<TermView>>,
    // http
    req_ids: Vec<String>,
    req_current: Option<String>,
    http_busy: bool,
    resp_body: String,
    // .env
    env_files: Vec<String>,
    env_file: String,
    env: env::EnvFile,
    revealed: HashSet<String>,
    reveal_all: bool,
    vault_revealed: HashSet<String>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    static BOUND: Cell<bool> = const { Cell::new(false) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

/// The root of the menu, or R_INVALID_ID when it is not built (or already destroyed).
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
    find(root(), name)
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn folder() -> String {
    st(|s| s.folder.clone())
}

fn checked(name: &str) -> bool {
    unsafe { Rcheckbox_is_checked(w(name)) != 0 }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

// ---------- callbacks this module needs that ui.rs has not ----------

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ComboFn))(index)
}
fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

fn combo_fill(combo: Rid, items: &[String], selected: i32) {
    st(|s| s.filling = true);
    unsafe {
        Rcombo_box_clear_items(combo);
        for i in items {
            Rcombo_box_add_item(combo, cstr(i).as_ptr());
        }
        if !items.is_empty() {
            Rcombo_box_set_selected(combo, selected.clamp(0, items.len() as i32 - 1));
        }
    }
    st(|s| s.filling = false);
}

fn set_editor(editor: Rid, text: &str) {
    unsafe { Rtext_editor_set_text(editor, cstr(text).as_ptr()) };
}

/// The local time of a moment: "11-16 14:03".
fn when(ms: i64) -> String {
    unsafe {
        let t = (ms / 1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}-{:02} {:02}:{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    }
}

/// The login shell of the user (passwd), else $SHELL, else bash.
fn login_shell() -> String {
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_shell.is_null() {
            let s = std::ffi::CStr::from_ptr((*pw).pw_shell).to_string_lossy().into_owned();
            if !s.is_empty() && Path::new(&s).nx_exists() && !s.ends_with("nologin") {
                return s;
            }
        }
    }
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/bash".into())
}

// ---------- the menu ----------

/// The Border of the Switcher: main.xml also names the HBox of the top bar "view.tools", so `host` may be that one.
fn real_host(host: Rid) -> Rid {
    let views = find(app::window(), "views");
    if views != R_INVALID_ID {
        let n = unsafe { Rwidget_get_child_count(views) };
        for i in 0..n {
            let c = unsafe { Rwidget_get_child(views, i) };
            if unsafe { text(Rwidget_get_name(c)) } == "view.tools" {
                return c;
            }
        }
    }
    host
}

pub fn show(host: Rid) {
    let host = real_host(host);
    if host == R_INVALID_ID {
        return;
    }
    let built = root() != R_INVALID_ID && unsafe { Rwidget_get_child_count(host) } > 0 && unsafe { Rwidget_get_parent(root()) } == host;
    if built {
        fill_projects();
        if active_tab() == 0 {
            scan_ports();
        }
        return;
    }
    let file = crate::ui_dir().join("tools.xml");
    let r = unsafe { Rwidget_create_from_xml_file(cstr(&file.to_string_lossy()).as_ptr()) };
    if r == R_INVALID_ID {
        return;
    }
    unsafe {
        Rwidget_add_child(host, r);
        Rwidget_set_destroy_callback(r, Some(root_destroyed), std::ptr::null_mut());
    }
    ROOT.with(|x| x.set(r));
    // a folder dropped on the menu becomes its project
    crate::views::tools::tools_core::lively::file_target_keep(r, |p| std::path::Path::new(p).nx_is_dir(), |paths, _, _| {
        if let Some(p) = paths.first() {
            use_folder(p);
        }
    });
    build();
}

/// The widgets are gone (the window closes): what threads hand back afterwards is dropped.
unsafe extern "C" fn root_destroyed(w: Rid, _data: *mut c_void) {
    ROOT.with(|r| {
        if r.get() == w {
            r.set(R_INVALID_ID);
        }
    });
}

/// The "+ …" button of the top bar: Tools has none.
pub fn action() {}

fn active_tab() -> i32 {
    unsafe { Rtab_view_get_active(w("tools.tabs")) }
}

fn visible() -> bool {
    app::with(|a| a.view == "tools")
}

fn build() {
    let term = TermView::new(w("tools.term"));
    // a terminal shown again after the widgets were made anew
    let shown = st(|s| s.shown_run.clone().and_then(|id| s.runs.iter().find(|r| r.id == id).map(|r| r.session.clone())));
    term.attach(shown);
    st(|s| {
        s.term = Some(term);
        s.ports_sig.clear();
    });
    if folder().is_empty() {
        let saved = app::with(|a| a.setting_str("toolsFolder", ""));
        st(|s| s.folder = saved);
    }
    on_combo(w("tools.project"), |i| {
        if st(|s| s.filling) {
            return;
        }
        let f = st(|s| s.folders.get(i as usize).cloned());
        match f {
            Some(f) => set_folder(&f),
            None => {
                rt::later(0.0, choose_folder);
            }
        }
    });
    ui::on_text_changed(w("tools.ports.q"), |t| {
        st(|s| s.filter = t.to_lowercase());
        render_ports(false);
    });
    ui::on_check(w("tools.ports.mine"), |_| render_ports(false));
    ui::on_check(w("tools.ports.udp"), |_| render_ports(false));
    ui::on_tab_changed(w("tools.tabs"), |i| match i {
        0 => scan_ports(),
        1 => {
            render_tasks();
            render_runs();
        }
        2 => vars_label(),
        3 => load_env(),
        _ => {}
    });
    sort::add_to_with(w("tools.http.bar"), REQ_SORT, &REQ_MODES, &[(Mode::LastUsed, "Last sent"), (Mode::Kind, "Method")], load_requests);
    sort::add_to_with(w("tools.vault.bar"), VAULT_SORT, &VAULT_MODES, &[(Mode::NameAsc, "Key A–Z"), (Mode::NameDesc, "Key Z–A"), (Mode::LastUsed, "Last changed")], render_vault);
    sort::add_to_with(w("tools.runs.bar"), RUNS_SORT, &RUNS_MODES, &[(Mode::NameAsc, "Task A–Z"), (Mode::NameDesc, "Task Z–A"), (Mode::Status, "Result")], render_runs);
    on_combo(w("tools.http.saved"), |i| {
        if st(|s| s.filling) {
            return;
        }
        if i <= 0 {
            st(|s| s.req_current = None);
            return;
        }
        let id = st(|s| s.req_ids.get(i as usize - 1).cloned());
        if let Some(id) = id {
            let doc = app::with(|a| tools_core::requests(&a.store, &folder())).into_iter().find(|d| d["id"].as_str() == Some(&id));
            if let Some(doc) = doc {
                fill_request(&doc);
                st(|s| s.req_current = Some(id));
            }
        }
    });
    ui::on_text_committed(w("tools.http.url"), |_| send_request());
    on_combo(w("tools.env.file"), |i| {
        if st(|s| s.filling) {
            return;
        }
        let f = st(|s| s.env_files.get(i as usize).cloned());
        if let Some(f) = f {
            st(|s| {
                s.env_file = f;
                s.revealed.clear();
            });
            load_env();
        }
    });
    bind_actions();
    fill_projects();
    refresh_all();
    run_header();
    if !BOUND.with(|b| b.replace(true)) {
        rt::every(0.1, tick);
    }
}

fn fill_projects() {
    let agents = app::with(|a| a.agents.clone());
    let extra: Vec<String> = app::with(|a| a.store.setting("toolsFolders"))
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default();
    let mut folders: Vec<String> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    for a in &agents {
        let f = norm(&a.folder());
        if f.is_empty() || folders.contains(&f) {
            continue;
        }
        labels.push(format!("{}  ·  {}", a.name(), f));
        folders.push(f);
    }
    for f in extra.iter().map(|f| norm(f)) {
        if !f.is_empty() && !folders.contains(&f) {
            labels.push(f.clone());
            folders.push(f);
        }
    }
    let mut current = folder();
    if !current.is_empty() && !folders.contains(&current) {
        labels.push(current.clone());
        folders.push(current.clone());
    }
    if current.is_empty() {
        current = folders.first().cloned().unwrap_or_default();
        st(|s| s.folder = current.clone());
    }
    labels.push("Choose a folder…".into());
    let index = folders.iter().position(|f| *f == current).unwrap_or(0) as i32;
    st(|s| s.folders = folders);
    combo_fill(w("tools.project"), &labels, index);
}

fn choose_folder() {
    let start = {
        let f = folder();
        if f.is_empty() { crate::store::home().to_string_lossy().into_owned() } else { f }
    };
    match crate::views::pick_folder("Choose a project folder", &start) {
        Some(f) => use_folder(&f),
        None => fill_projects(),
    }
}

/// A folder chosen (or dropped on the menu): kept in the project list and opened.
fn use_folder(f: &str) {
    let f = norm(f);
    app::with(|a| {
        let mut extra: Vec<Value> = a.store.setting("toolsFolders").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        if !extra.iter().any(|x| x.as_str() == Some(&f)) {
            extra.push(json!(f));
            a.store.set_setting("toolsFolders", &Value::Array(extra));
        }
    });
    set_folder(&f);
    crate::views::motion::toast_ok(&format!("Project: {f}"));
}

fn set_folder(f: &str) {
    let f = norm(f);
    st(|s| {
        s.folder = f.clone();
        s.req_current = None;
        s.env_file.clear();
        s.revealed.clear();
        s.vault_revealed.clear();
        s.reveal_all = false;
    });
    app::with(|a| a.store.set_setting("toolsFolder", &json!(f)));
    fill_projects();
    refresh_all();
}

fn refresh_all() {
    render_ports(true);
    scan_ports();
    detect_tasks();
    render_runs();
    load_requests();
    new_request();
    vars_label();
    load_env();
}

fn tick() -> bool {
    if root() == R_INVALID_ID {
        return true;
    }
    let ticks = st(|s| {
        s.ticks += 1;
        s.ticks
    });
    // runs that ended since the last tick
    let mut ended: Vec<(Value, String)> = Vec::new();
    st(|s| {
        for r in s.runs.iter_mut().filter(|r| r.done.is_none()) {
            if r.session.is_live() {
                continue;
            }
            let ms = r.started.elapsed().as_millis() as i64;
            let code = *r.session.exit_code.lock();
            let stopped = r.session.state() == State::Stopped;
            r.done = Some((ms, code, stopped));
            ended.push((tools_core::run_doc(&r.id, &r.folder, &r.task, r.started_ms, ms, code, stopped), r.task.name.clone()));
        }
    });
    if !ended.is_empty() {
        for (doc, name) in &ended {
            app::with(|a| tools_core::record_run(&a.store, doc));
            if doc["stopped"].as_bool().unwrap_or(false) {
                toast(&format!("{name}: stopped"));
            } else if doc["passed"].as_bool().unwrap_or(false) {
                toast(&format!("✓ {name} passed"));
            } else {
                crate::views::toast_error(&format!("✗ {name} failed (exit {})", doc["exitCode"].as_i64().map(|c| c.to_string()).unwrap_or("?".into())));
            }
        }
        trim_sessions();
        render_runs();
        render_tasks();
        run_header();
    } else if ticks % 5 == 0 && st(|s| s.runs.iter().any(|r| r.done.is_none())) {
        run_header();
    }
    if ticks % 20 == 0 && visible() && active_tab() == 0 {
        scan_ports();
    }
    true
}

// ---------- 1. ports and processes ----------

fn scan_ports() {
    if st(|s| std::mem::replace(&mut s.scanning, true)) {
        return;
    }
    std::thread::spawn(|| {
        let found = ports::scan();
        rt::post(move || {
            st(|s| {
                s.scanning = false;
                s.scanned = true;
                s.listens = found;
            });
            if let Some(b) = st(|s| s.refresh_busy.take()) {
                b.done(true);
            }
            render_ports(false);
        });
    });
}

fn url_host(addr: &str) -> String {
    let a = addr.split(", ").next().unwrap_or("");
    if a.is_empty() || a == "0.0.0.0" || a == "::" || a == "::1" || a.starts_with("127.") {
        "localhost".into()
    } else if a.contains(':') {
        format!("[{a}]")
    } else {
        a.to_string()
    }
}

fn port_url(l: &ports::Listen) -> String {
    format!("http://{}:{}", url_host(&l.socket.addr), l.socket.port)
}

fn render_ports(force: bool) {
    if root() == R_INVALID_ID {
        return;
    }
    let (folder, filter, scanned) = st(|s| (s.folder.clone(), s.filter.clone(), s.scanned));
    let mine = checked("tools.ports.mine");
    let udp = checked("tools.ports.udp");
    let all = st(|s| s.listens.clone());
    let mut rows: Vec<ports::Listen> = all
        .iter()
        .filter(|l| udp || l.is_tcp())
        .filter(|l| !mine || l.in_folder(&folder))
        .filter(|l| {
            if filter.is_empty() {
                return true;
            }
            let p = l.process.as_ref();
            let hay = format!("{} {} {} {} {}", l.socket.port, l.socket.addr, p.map(|p| p.name.as_str()).unwrap_or(""), p.map(|p| p.cmdline.as_str()).unwrap_or(""), p.map(|p| p.cwd.as_str()).unwrap_or("")).to_lowercase();
            hay.contains(&filter)
        })
        .cloned()
        .collect();
    rows.sort_by_key(|l| (!l.in_folder(&folder), l.socket.port));
    let in_project = all.iter().filter(|l| l.in_folder(&folder)).count();
    ui::set_text(w("tools.ports.count"), &if scanned { format!("{} shown · {} in this project", rows.len(), in_project) } else { "Reading /proc…".into() });
    let sig = format!(
        "{scanned}|{folder}|{}",
        rows.iter().map(|l| format!("{}{}{}{:?}", l.socket.proto, l.socket.port, l.socket.addr, l.process.as_ref().map(|p| (p.pid, &p.cwd)))).collect::<Vec<_>>().join(",")
    );
    if !force && st(|s| s.ports_sig == sig) {
        return;
    }
    st(|s| {
        s.ports_sig = sig;
        s.shown = rows.clone();
    });
    let list = w("tools.ports.list");
    ui::clear(list);
    if rows.is_empty() && !scanned {
        // (the first read of /proc)
        crate::views::motion::skeleton(list, 4);
        return;
    }
    if rows.is_empty() {
        if scanned {
            let msg = if mine { "Nothing of this project listens on a port. Start its dev server (Tasks tab) and it shows here." } else { "No listening port matches." };
            ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(msg)));
        }
        return;
    }
    let mut users: HashMap<u32, String> = HashMap::new();
    for (i, l) in rows.iter().enumerate() {
        let user = users.entry(l.process.as_ref().map(|p| p.uid).unwrap_or(l.socket.uid)).or_insert_with_key(|u| ports::user_name(*u)).clone();
        let row = ui::add_xml(list, &port_row(i, l, &folder, &user));
        let (tcp, has_proc) = (l.is_tcp(), l.process.is_some());
        crate::views::tools::tools_core::lively::Row::new()
            .menu(move |x, y| {
                let mut items: Vec<(&str, String)> = Vec::new();
                if tcp {
                    items.push(("Open in the browser", format!("tools.port.open:{i}")));
                    items.push(("Copy the URL", format!("tools.port.copy:{i}")));
                }
                if has_proc {
                    items.push(("Process…", format!("tools.port.info:{i}")));
                    items.push(("-", String::new()));
                    items.push(("Stop the process…", format!("tools.port.stop:{i}")));
                }
                if !items.is_empty() {
                    ui::context_menu(app::window(), x, y, &items);
                }
            })
            .attach(row);
    }
}

fn port_row(i: usize, l: &ports::Listen, folder: &str, user: &str) -> String {
    let ours = l.in_folder(folder);
    let mut buttons = String::new();
    if l.is_tcp() {
        let url = esc(&port_url(l));
        buttons.push_str(&format!(r#"<Button Text="&#xf08e; Open" Tooltip="{url}" OnClicked="tools.port.open:{i}"/>"#));
        buttons.push_str(&format!(r#"<Button Text="&#xf0c5; URL" Style="Flat" Tooltip="Copy {url}" OnClicked="tools.port.copy:{i}"/>"#));
    }
    let (who, cmd, cwd) = match &l.process {
        Some(p) => {
            buttons.push_str(&format!(r#"<Button Text="&#xf0e8; Process" Style="Flat" Tooltip="Command line and process tree" OnClicked="tools.port.info:{i}"/>"#));
            buttons.push_str(&format!(r#"<Button Text="&#xf04d; Stop" Style="Flat" Class="danger" Tooltip="SIGTERM, then SIGKILL if it stays" OnClicked="tools.port.stop:{i}"/>"#));
            (format!("{} · pid {} · {}", p.name, p.pid, user), ports::short(&p.cmdline, 240), p.cwd.clone())
        }
        None => (format!("process hidden · {user}"), "Another user's process: /proc does not show who holds it.".to_string(), String::new()),
    };
    let badge = if ours { r#"<Label Class="good" Text="● this project" Slot.VAlign="Center"/>"# } else { "" };
    let cwd_line = if cwd.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="&#xf07c; {}"/>"#, esc(&cwd)) };
    format!(
        r#"<Border Class="{cls}" Padding="10,8">
  <VBox Spacing="4">
    <HBox Spacing="8">
      <Label Text=":{port}" TextSize="16" Slot.VAlign="Center"/>
      <Label Class="tag" Text="{proto}" Slot.VAlign="Center"/>
      <Label Class="dim" Text="{addr}" Slot.Fill="1" Slot.VAlign="Center"/>
      {badge}
    </HBox>
    <Label Class="dim" Text="{who}"/>
    <Label Class="mono" Text="{cmd}" Wrap="true" Selectable="true"/>
    {cwd_line}
    <WrapBox Spacing="4">{buttons}</WrapBox>
  </VBox>
</Border>"#,
        cls = if ours { "card selected" } else { "card" },
        port = l.socket.port,
        proto = esc(&l.socket.proto.to_uppercase()),
        addr = esc(&l.socket.addr),
        who = esc(&who),
        cmd = esc(&cmd),
    )
}

fn shown_port(arg: &str) -> Option<ports::Listen> {
    let i: usize = arg.parse().ok()?;
    st(|s| s.shown.get(i).cloned())
}

fn process_info(l: ports::Listen) {
    let Some(p) = l.process.clone() else { return };
    std::thread::spawn(move || {
        let tree = ports::tree(p.pid);
        let user = ports::user_name(p.uid);
        let body = format!(
            "Program   {}\nPID       {}   (parent {})\nUser      {}\nFolder    {}\nBinary    {}\nListens   {} {}:{}\n\nCommand line\n{}\n\nProcess tree (parents, ▶ this one, children)\n{}",
            p.name, p.pid, p.ppid, user, p.cwd, p.exe, l.socket.proto, l.socket.addr, l.socket.port, p.cmdline, tree
        );
        rt::post(move || {
            let xml = format!(
                r#"<Border Class="dialog panel" Padding="16" Width="720" Height="480">
  <VBox Spacing="8">
    <Label Text="{} · pid {}" TextSize="16"/>
    <TextEditor Name="tools.proc.text" ReadOnly="true" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Slot.Fill="1"/>
    <HBox Spacing="8"><Button Text="&#xf0c5; Copy command line" OnClicked="tools.proc.copy"/><Spacer Slot.Fill="1"/><Button Text="Close" Style="Primary" OnClicked="dialog.cancel"/></HBox>
  </VBox>
</Border>"#,
                esc(&p.name),
                p.pid
            );
            let content = widget_from_xml(&xml);
            set_editor(find(content, "tools.proc.text"), &body);
            let cmd = p.cmdline.clone();
            rt::on("tools.proc.copy", move || {
                ui::clipboard_set(&cmd);
                toast("Command line copied");
            });
            crate::views::run_dialog_widget(content);
        });
    });
}

fn stop_process(l: ports::Listen) {
    let Some(p) = l.process else { return };
    if p.pid == std::process::id() {
        return ui::alert(app::window(), "Stop", "This is Neximus itself.");
    }
    let msg = format!("Send SIGTERM to {} (pid {}), which listens on port {}?\n\n{}", p.name, p.pid, l.socket.port, ports::short(&p.cmdline, 300));
    if !ui::confirm(app::window(), "Stop process", &msg) {
        return;
    }
    if let Err(e) = ports::signal(p.pid, libc::SIGTERM) {
        return ui::alert(app::window(), "Not stopped", &format!("pid {}: {e}", p.pid));
    }
    toast(&format!("SIGTERM sent to {}", p.name));
    let (pid, name) = (p.pid, p.name.clone());
    rt::later(2.0, move || {
        if ports::alive(pid) {
            let msg = format!("{name} (pid {pid}) is still running after SIGTERM. Kill it with SIGKILL? It cannot clean up.");
            if ui::confirm(app::window(), "Still running", &msg) {
                match ports::signal(pid, libc::SIGKILL) {
                    Ok(_) => toast(&format!("SIGKILL sent to {name}")),
                    Err(e) => ui::alert(app::window(), "Not killed", &e),
                }
            }
        } else {
            toast(&format!("{name} stopped"));
        }
        scan_ports();
    });
}

// ---------- 2. tasks ----------

fn detect_tasks() {
    let f = folder();
    let found = if f.is_empty() { Vec::new() } else { tasks::detect(&f) };
    st(|s| s.tasks = found);
    render_tasks();
}

fn render_tasks() {
    if root() == R_INVALID_ID {
        return;
    }
    let (list, f) = (w("tools.tasks.list"), folder());
    let all = st(|s| s.tasks.clone());
    let history = app::with(|a| tools_core::runs(&a.store, &f));
    let running: HashSet<String> = st(|s| s.runs.iter().filter(|r| r.done.is_none() && r.folder == f).map(|r| r.task.name.clone()).collect());
    ui::clear(list);
    ui::set_text(w("tools.tasks.count"), &all.len().to_string());
    if all.is_empty() {
        let msg = if f.is_empty() { "Choose a project above." } else { "No tasks found here (package.json, Cargo.toml, Makefile, justfile, composer.json, deno.json, pyproject.toml / pytest, go.mod, Gradle, Maven, compose.yaml). Run a command instead." };
        ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(msg)));
        return;
    }
    let mut sources: Vec<String> = Vec::new();
    for t in &all {
        if !sources.contains(&t.source) {
            sources.push(t.source.clone());
        }
    }
    for src in sources {
        let mut buttons = String::new();
        for (i, t) in all.iter().enumerate().filter(|(_, t)| t.source == src) {
            let last = history.iter().find(|r| r["task"].as_str() == Some(&t.name)).map(|r| r["passed"].as_bool().unwrap_or(false));
            let mark = if running.contains(&t.name) {
                "●"
            } else {
                match last {
                    Some(true) => "✓",
                    Some(false) => "✗",
                    None => "\u{f04b}",
                }
            };
            buttons.push_str(&format!(r#"<Button Text="{} {}" Tooltip="{}" OnClicked="tools.task.run:{i}"/>"#, mark, esc(&t.name), esc(&t.command)));
        }
        ui::add_xml(
            list,
            &format!(r#"<Border Class="card" Padding="10,8"><VBox Spacing="6"><Label Class="dim" Text="{}"/><WrapBox Spacing="4">{buttons}</WrapBox></VBox></Border>"#, esc(&src)),
        );
    }
}

fn run_task(task: tasks::Task) {
    let f = folder();
    if f.is_empty() || !Path::new(&f).nx_is_dir() {
        return ui::alert(app::window(), "Run", "Choose an existing project folder first.");
    }
    let vault = app::with(|a| tools_core::agent_env(&a.store, &f));
    let banner = format!(
        "\x1b[90m[neximus] {}  ·  {}{}\x1b[0m\r\n",
        task.command,
        f,
        if vault.is_empty() { String::new() } else { format!("  ·  {} vault value{}", vault.len(), plural(vault.len())) }
    );
    let launch = Launch { program: login_shell(), args: vec!["-l".into(), "-c".into(), task.command.clone()], cwd: f.clone(), env: vault, banner };
    match Session::spawn(launch, 120, 32) {
        Ok(session) => {
            let id = crate::agents::uuid();
            st(|s| s.runs.push(Run { id: id.clone(), folder: f, task, session, started: Instant::now(), started_ms: crate::term::session::now_ms(), done: None }));
            show_run(&id);
            render_runs();
            render_tasks();
        }
        Err(e) => ui::alert(app::window(), "Could not run", &e),
    }
}

/// Keeps the terminals of the last finished runs only.
fn trim_sessions() {
    st(|s| {
        let shown = s.shown_run.clone();
        let mut finished: Vec<usize> = s.runs.iter().enumerate().filter(|(_, r)| r.done.is_some() && Some(&r.id) != shown.as_ref()).map(|(i, _)| i).collect();
        if finished.len() > SESSIONS_KEPT {
            finished.truncate(finished.len() - SESSIONS_KEPT);
            for i in finished.into_iter().rev() {
                s.runs.remove(i);
            }
        }
    });
}

fn show_run(id: &str) {
    let session = st(|s| s.runs.iter().find(|r| r.id == id).map(|r| r.session.clone()));
    let Some(session) = session else { return toast("The output of that run is no longer kept.") };
    st(|s| s.shown_run = Some(id.to_string()));
    if let Some(t) = st(|s| s.term.clone()) {
        t.attach(Some(session));
        t.focus();
    }
    unsafe { Rtab_view_set_active(w("tools.tabs"), 1) };
    run_header();
}

fn run_header() {
    if root() == R_INVALID_ID {
        return;
    }
    let info = st(|s| {
        let id = s.shown_run.clone()?;
        s.runs.iter().find(|r| r.id == id).map(|r| (r.task.name.clone(), r.done, r.started.elapsed().as_millis() as i64))
    });
    let shown = info.is_some();
    let (title, state, class, live) = match info {
        None => ("No task shown".to_string(), String::new(), "dim", false),
        Some((name, None, ms)) => (name, format!("● running · {}", tasks::duration(ms)), "dim", true),
        Some((name, Some((ms, _, true)), _)) => (name, format!("■ stopped · {}", tasks::duration(ms)), "muted", false),
        Some((name, Some((ms, code, false)), _)) => {
            let ok = code == Some(0);
            let code = code.map(|c| c.to_string()).unwrap_or("?".into());
            (name, format!("{} · {} · exit {code}", if ok { "✓ passed" } else { "✗ failed" }, tasks::duration(ms)), if ok { "good" } else { "bad" }, false)
        }
    };
    ui::set_text(w("tools.run.title"), &title);
    let state_label = w("tools.run.state");
    ui::set_text(state_label, &state);
    ui::set_attr(state_label, "Class", class);
    unsafe {
        Rwidget_set_enabled(w("tools.run.stop"), live as i32);
        Rwidget_set_enabled(w("tools.run.again"), shown as i32);
    }
    ui::visible(w("tools.term.empty"), !shown);
}

/// The sort dropdowns of the menu (src/views/sort.rs).
const REQ_SORT: &str = "tools.requests";
const REQ_MODES: [Mode; 6] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Kind];
const VAULT_SORT: &str = "tools.vault";
const VAULT_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest];
const RUNS_SORT: &str = "tools.runs";
const RUNS_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::Newest, Mode::Oldest, Mode::Status];

/// The name a saved request is shown with: its name, else its URL.
fn request_name(d: &Value) -> String {
    d["name"].as_str().filter(|n| !n.is_empty()).map(String::from).unwrap_or_else(|| d["url"].as_str().unwrap_or("").to_string())
}

fn render_runs() {
    if root() == R_INVALID_ID {
        return;
    }
    let f = folder();
    let list = w("tools.runs.list");
    ui::clear(list);
    let live: Vec<(String, String, i64)> = st(|s| s.runs.iter().filter(|r| r.done.is_none() && r.folder == f).map(|r| (r.id.clone(), r.task.name.clone(), r.started.elapsed().as_millis() as i64)).collect());
    let kept: HashSet<String> = st(|s| s.runs.iter().map(|r| r.id.clone()).collect());
    for (id, name, ms) in &live {
        ui::add_xml(
            list,
            &format!(
                r#"<HBox Spacing="8"><Label Text="●" Class="dim" Slot.VAlign="Center"/><Label Text="{}" Slot.VAlign="Center"/><Label Class="dim" Text="running · started {} ago" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="Show" Style="Flat" OnClicked="tools.run.show:{id}"/></HBox>"#,
                esc(name),
                tasks::duration(*ms)
            ),
        );
    }
    let mut history = app::with(|a| tools_core::runs(&a.store, &f));
    let keys = sort::Keys::new(|r: &Value| r["task"].as_str().unwrap_or("").to_string())
        .created(|r: &Value| r.get("startedMs").and_then(sort::time_of))
        .status(|r: &Value| (if r["stopped"].as_bool() == Some(true) { "2" } else if r["passed"].as_bool() == Some(true) { "0" } else { "1" }).to_string());
    sort::apply(&mut history, sort::mode(RUNS_SORT, &RUNS_MODES), &keys);
    if history.is_empty() && live.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Text="No runs yet."/>"#);
    }
    for r in history {
        let id = r["id"].as_str().unwrap_or_default().to_string();
        let passed = r["passed"].as_bool().unwrap_or(false);
        let stopped = r["stopped"].as_bool().unwrap_or(false);
        let (mark, cls) = if stopped { ("■", "muted") } else if passed { ("✓", "good") } else { ("✗", "bad") };
        let code = r["exitCode"].as_i64().map(|c| format!("exit {c}")).unwrap_or_else(|| "no exit code".into());
        let detail = format!("{} · {} · {}", tasks::duration(r["durationMs"].as_i64().unwrap_or(0)), if stopped { "stopped".to_string() } else { code }, when(r["startedMs"].as_i64().unwrap_or(0)));
        let show = if kept.contains(&id) { format!(r#"<Button Text="Show" Style="Flat" OnClicked="tools.run.show:{id}"/>"#) } else { String::new() };
        ui::add_xml(
            list,
            &format!(
                r#"<HBox Spacing="8"><Label Text="{mark}" Class="{cls}" Slot.VAlign="Center"/><Label Text="{}" Tooltip="{}" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Slot.Fill="1" Slot.VAlign="Center"/>{show}<Button Text="&#xf01e;" Style="Flat" Tooltip="Run again" OnClicked="tools.run.rerun:{id}"/></HBox>"#,
                esc(r["task"].as_str().unwrap_or("")),
                esc(r["command"].as_str().unwrap_or("")),
                esc(&detail)
            ),
        );
    }
}

fn custom_task() {
    let f = folder();
    if f.is_empty() {
        return ui::alert(app::window(), "Run", "Choose a project first.");
    }
    let Some(cmd) = crate::views::prompt("Run a command", &format!("In {f}, in your login shell"), "").filter(|c| !c.trim().is_empty()) else { return };
    let cmd = cmd.trim().to_string();
    run_task(tasks::Task { name: ports::short(&cmd, 40), command: cmd, source: "custom".into() });
}

// ---------- 3. HTTP ----------

fn method_index(m: &str) -> i32 {
    METHODS.iter().position(|x| x.eq_ignore_ascii_case(m)).unwrap_or(0) as i32
}

fn method() -> String {
    let i = unsafe { Rcombo_box_get_selected(w("tools.http.method")) };
    METHODS.get(i.max(0) as usize).unwrap_or(&"GET").to_string()
}

fn load_requests() {
    if root() == R_INVALID_ID {
        return;
    }
    let mut docs = app::with(|a| tools_core::requests(&a.store, &folder()));
    let keys = sort::Keys::new(request_name)
        .used(|d: &Value| sort::time_field(d, sort::USED_FIELDS))
        .created(|d: &Value| sort::time_field(d, sort::CREATED_FIELDS))
        .kind(|d: &Value| d["method"].as_str().unwrap_or("GET").to_uppercase());
    sort::apply(&mut docs, sort::mode(REQ_SORT, &REQ_MODES), &keys);
    let current = st(|s| s.req_current.clone());
    let mut labels = vec!["Unsaved request".to_string()];
    let mut ids = Vec::new();
    for d in &docs {
        let name = request_name(d);
        labels.push(format!("{}  {}", d["method"].as_str().unwrap_or("GET"), name));
        ids.push(d["id"].as_str().unwrap_or("").to_string());
    }
    let index = current.and_then(|c| ids.iter().position(|i| *i == c)).map(|i| i as i32 + 1).unwrap_or(0);
    st(|s| s.req_ids = ids);
    combo_fill(w("tools.http.saved"), &labels, index);
}

fn headers_text(doc: &Value) -> String {
    doc["headers"].as_array().map(|a| a.iter().map(|h| format!("{}: {}", h["name"].as_str().unwrap_or(""), h["value"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

fn fill_request(doc: &Value) {
    st(|s| s.filling = true);
    unsafe { Rcombo_box_set_selected(w("tools.http.method"), method_index(doc["method"].as_str().unwrap_or("GET"))) };
    st(|s| s.filling = false);
    ui::set_input_text(w("tools.http.url"), doc["url"].as_str().unwrap_or(""));
    ui::set_input_text(w("tools.http.name"), doc["name"].as_str().unwrap_or(""));
    set_editor(w("tools.http.headers"), &headers_text(doc));
    set_editor(w("tools.http.body"), doc["body"].as_str().unwrap_or(""));
    unsafe {
        Rcheckbox_set_checked(w("tools.http.follow"), doc["follow"].as_bool().unwrap_or(true) as i32);
        Rcheckbox_set_checked(w("tools.http.insecure"), doc["insecure"].as_bool().unwrap_or(false) as i32);
    }
}

fn new_request() {
    if root() == R_INVALID_ID {
        return;
    }
    st(|s| s.req_current = None);
    fill_request(&json!({"method": "GET", "url": "", "name": "", "headers": [], "body": "", "follow": true}));
    st(|s| s.filling = true);
    unsafe { Rcombo_box_set_selected(w("tools.http.saved"), 0) };
    st(|s| s.filling = false);
}

/// The request as typed, before {{NAME}} is replaced.
fn typed_request() -> http::Request {
    http::Request {
        method: method(),
        url: ui::input_text(w("tools.http.url")).trim().to_string(),
        headers: http::parse_headers(&ui::editor_text(w("tools.http.headers"))),
        body: ui::editor_text(w("tools.http.body")),
        follow: checked("tools.http.follow"),
        insecure: checked("tools.http.insecure"),
    }
}

/// {{NAME}} values: .env, .env.local, then the vault.
fn variables() -> Vec<(String, String)> {
    let f = folder();
    if f.is_empty() {
        return Vec::new();
    }
    let mut vars = env::variables(&f);
    vars.extend(app::with(|a| tools_core::agent_env(&a.store, &f)));
    vars
}

/// The request with the variables filled in, and the names that have no value.
fn resolved_request() -> (http::Request, Vec<String>) {
    let vars = variables();
    let mut req = typed_request();
    let mut missing = Vec::new();
    let mut sub = |s: &str| {
        let (out, miss) = http::substitute(s, &vars);
        missing.extend(miss);
        out
    };
    req.url = sub(&req.url);
    req.body = sub(&req.body);
    req.headers = req.headers.iter().map(|(k, v)| (sub(k), sub(v))).collect();
    missing.sort();
    missing.dedup();
    (req, missing)
}

fn vars_label() {
    if root() == R_INVALID_ID {
        return;
    }
    let f = folder();
    let n = if f.is_empty() { 0 } else { env::variables(&f).len() };
    let v = if f.is_empty() { 0 } else { app::with(|a| tools_core::vault(&a.store, &f).len()) };
    let text = match (n, v) {
        (0, 0) => "No .env variables: {{NAME}} stays as typed".to_string(),
        (n, 0) => format!("{n} variable{} from .env for {{{{NAME}}}}", plural(n)),
        (n, v) => format!("{n} from .env + {v} from the vault for {{{{NAME}}}}"),
    };
    ui::set_text(w("tools.http.vars"), &text);
}

fn save_request() {
    let f = folder();
    if f.is_empty() {
        return ui::alert(app::window(), "Save", "Choose a project first: requests are saved per project.");
    }
    let req = typed_request();
    if req.url.is_empty() {
        return toast("Type a URL first");
    }
    let mut name = ui::input_text(w("tools.http.name")).trim().to_string();
    if name.is_empty() {
        name = format!("{} {}", req.method, req.url);
        ui::set_input_text(w("tools.http.name"), &name);
    }
    let now = crate::agents::chrono_now();
    let current = st(|s| s.req_current.clone());
    let id = current.clone().unwrap_or_else(crate::agents::uuid);
    let old = current.and_then(|c| app::with(|a| tools_core::requests(&a.store, &f)).into_iter().find(|d| d["id"].as_str() == Some(&c)));
    let created = old.as_ref().and_then(|d| d["createdAt"].as_str().map(String::from)).unwrap_or_else(|| now.clone());
    let mut doc = json!({
        "id": id,
        "folder": f,
        "name": name,
        "method": req.method,
        "url": req.url,
        "headers": req.headers.iter().map(|(k, v)| json!({"name": k, "value": v})).collect::<Vec<_>>(),
        "body": req.body,
        "follow": req.follow,
        "insecure": req.insecure,
        "createdAt": created,
        "updatedAt": now,
    });
    // the last time it was sent (the "Last sent" order) stays
    if let Some(used) = old.as_ref().and_then(|d| d.get("lastUsed")).filter(|u| !u.is_null()) {
        doc["lastUsed"] = used.clone();
    }
    app::with(|a| a.store.put("httpRequests", &id, &doc));
    st(|s| s.req_current = Some(id));
    load_requests();
    toast(&format!("Saved {name}"));
}

/// Deletes the saved request (Undo puts it back, and opens it again).
fn delete_request() {
    let Some(id) = st(|s| s.req_current.clone()) else { return toast("This request is not saved") };
    let name = app::with(|a| a.store.items("httpRequests")).into_iter().find(|d| d["id"].as_str() == Some(id.as_str())).and_then(|d| d["name"].as_str().map(String::from)).unwrap_or_default();
    new_request();
    let back = id.clone();
    crate::views::motion::delete_with_undo("httpRequests", &id, &format!("Request {name}"), move || {
        load_requests();
        // after an Undo: the request is shown again
        if let Some(doc) = app::with(|a| a.store.items("httpRequests")).into_iter().find(|d| d["id"].as_str() == Some(back.as_str())) {
            if st(|s| s.req_current.is_none()) {
                st(|s| s.req_current = Some(back.clone()));
                fill_request(&doc);
                load_requests();
            }
        }
    });
}

fn send_request() {
    if st(|s| s.http_busy) {
        return;
    }
    let (req, missing) = resolved_request();
    if req.url.is_empty() {
        return toast("Type a URL first");
    }
    if let Err(e) = http::parse_url(&req.url) {
        return ui::alert(app::window(), "HTTP", &e);
    }
    st(|s| s.http_busy = true);
    // a saved request was sent: the "Last sent" order of the saved requests
    if let Some(id) = st(|s| s.req_current.clone()) {
        sort::touch("httpRequests", &id);
        if sort::mode(REQ_SORT, &REQ_MODES) == Mode::LastUsed {
            load_requests();
        }
    }
    let send = w("tools.http.send");
    ui::set_text(send, "Sending…");
    unsafe { Rwidget_set_enabled(send, 0) };
    let status = w("tools.http.status");
    ui::set_text(status, "…");
    ui::set_attr(status, "Class", "dim");
    ui::set_text(w("tools.http.meta"), &format!("{} {}", req.method, req.url));
    std::thread::spawn(move || {
        let result = http::send(&req);
        rt::post(move || show_response(result, missing));
    });
}

fn show_response(result: Result<http::Response, String>, missing: Vec<String>) {
    st(|s| s.http_busy = false);
    if root() == R_INVALID_ID {
        return;
    }
    let send = w("tools.http.send");
    ui::set_text(send, "\u{f1d8} Send");
    unsafe { Rwidget_set_enabled(send, 1) };
    let status = w("tools.http.status");
    let warn = if missing.is_empty() { String::new() } else { format!(" · no value for {}", missing.iter().map(|m| format!("{{{{{m}}}}}")).collect::<Vec<_>>().join(", ")) };
    let resp = match result {
        Ok(r) => r,
        Err(e) => {
            ui::set_text(status, "Error");
            ui::set_attr(status, "Class", "bad");
            ui::set_text(w("tools.http.meta"), &format!("{e}{warn}"));
            set_editor(w("tools.http.resp"), "");
            set_editor(w("tools.http.resp-headers"), "");
            st(|s| s.resp_body.clear());
            return;
        }
    };
    ui::set_text(status, &format!("{} {}", resp.status, resp.reason));
    ui::set_attr(status, "Class", if resp.status < 300 { "good" } else if resp.status < 400 { "dim" } else { "bad" });
    let ctype = resp.header("content-type").unwrap_or("").to_string();
    let redirects = if resp.redirects.is_empty() { String::new() } else { format!(" · {} redirect{}", resp.redirects.len(), plural(resp.redirects.len())) };
    ui::set_text(
        w("tools.http.meta"),
        &format!("{} ms · {}{}{}{}", resp.elapsed_ms, http::size(resp.body.len()), if ctype.is_empty() { String::new() } else { format!(" · {ctype}") }, redirects, warn),
    );
    let mut head = format!("HTTP {} {}\n", resp.status, resp.reason);
    for (k, v) in &resp.headers {
        head.push_str(&format!("{k}: {v}\n"));
    }
    if !resp.redirects.is_empty() {
        head.push_str("\nRedirects\n");
        for r in &resp.redirects {
            head.push_str(&format!("  {r}\n"));
        }
    }
    set_editor(w("tools.http.resp-headers"), &head);
    let editor = w("tools.http.resp");
    let (text, lang) = match String::from_utf8(resp.body.clone()) {
        Ok(t) => {
            st(|s| s.resp_body = t.clone());
            match http::pretty_json(&t) {
                Some(p) => (p, "JSON"),
                None => {
                    let l = ctype.to_lowercase();
                    let lang = if l.contains("html") { "HTML" } else if l.contains("xml") { "XML" } else if l.contains("css") { "CSS" } else if l.contains("javascript") { "JavaScript" } else { "None" };
                    (t, lang)
                }
            }
        }
        Err(_) => {
            st(|s| s.resp_body.clear());
            (format!("(binary body, {})", http::size(resp.body.len())), "None")
        }
    };
    const SHOWN: usize = 2 * 1024 * 1024;
    let text = if text.len() > SHOWN {
        let mut cut = SHOWN;
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}\n\n… ({} more not shown: Copy body copies all of it)", &text[..cut], http::size(text.len() - cut))
    } else {
        text
    };
    unsafe { Rtext_editor_set_language(editor, cstr(lang).as_ptr()) };
    set_editor(editor, &text);
}

// ---------- 4. .env and the vault ----------

fn env_path() -> Option<std::path::PathBuf> {
    let (f, file) = st(|s| (s.folder.clone(), s.env_file.clone()));
    (!f.is_empty() && !file.is_empty()).then(|| Path::new(&f).join(file))
}

fn load_env() {
    if root() == R_INVALID_ID {
        return;
    }
    let f = folder();
    let files = if f.is_empty() { Vec::new() } else { env::files(&f) };
    let mut current = st(|s| s.env_file.clone());
    if !files.contains(&current) {
        current = files.first().cloned().unwrap_or_default();
    }
    let index = files.iter().position(|x| *x == current).unwrap_or(0) as i32;
    let labels: Vec<String> = if files.is_empty() { vec!["No .env file".to_string()] } else { files.clone() };
    st(|s| {
        s.env_files = files.clone();
        s.env_file = current.clone();
    });
    combo_fill(w("tools.env.file"), &labels, index);
    let parsed = env_path().and_then(|p| crate::os::fs::read_to_string(p).ok()).map(|t| env::parse(&t)).unwrap_or_default();
    st(|s| s.env = parsed);
    render_env();
    render_vault();
    // is it ignored by git?
    ui::visible(w("tools.env.warn"), false);
    if !current.is_empty() && !env::is_template(&current) {
        let (f2, file) = (f.clone(), current.clone());
        std::thread::spawn(move || {
            let ignored = env::ignored(&f2, &file);
            rt::post(move || {
                if root() == R_INVALID_ID || folder() != f2 || st(|s| s.env_file != file) {
                    return;
                }
                ui::set_text(w("tools.env.warn-text"), &format!("\u{f071} {file} is not in .gitignore: its values could be committed and pushed."));
                ui::visible(w("tools.env.warn"), !ignored);
            });
        });
    }
}

fn mask(v: &str) -> String {
    if v.is_empty() { "(empty)".into() } else { "•".repeat(v.chars().count().clamp(6, 16)) }
}

fn render_env() {
    let list = w("tools.env.list");
    ui::clear(list);
    let (file, envf, revealed, all) = st(|s| (s.env_file.clone(), s.env.clone(), s.revealed.clone(), s.reveal_all));
    ui::set_text(w("tools.env.reveal"), if all { "\u{f070} Hide all" } else { "\u{f06e} Show all" });
    if file.is_empty() {
        ui::set_text(w("tools.env.info"), if folder().is_empty() { "Choose a project above." } else { "No .env file in this folder: Add key creates .env, New file… another one." });
        return;
    }
    let entries = envf.entries();
    let comments = envf.lines.iter().filter(|l| matches!(l, env::Line::Other(t) if t.trim_start().starts_with('#'))).count();
    ui::set_text(w("tools.env.info"), &format!("{file}: {} key{}, {comments} comment line{} (kept as they are when saving)", entries.len(), plural(entries.len()), plural(comments)));
    for e in entries {
        let shown = all || revealed.contains(&e.key);
        let value = if shown { e.value.clone() } else { mask(&e.value) };
        let k = esc(&e.key);
        let comment = if e.comment.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="{}"/>"#, esc(&e.comment)) };
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="10,6">
  <VBox Spacing="2">
    <HBox Spacing="2">
      <Label Class="mono" Text="{export}{k}" Slot.Fill="1" Slot.VAlign="Center" Selectable="true"/>
      <Button Text="{eye}" Style="Flat" Tooltip="Show / hide the value" OnClicked="tools.env.eye:{k}"/>
      <Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy the value" OnClicked="tools.env.copy:{k}"/>
      <Button Text="&#xf040;" Style="Flat" Tooltip="Edit" OnClicked="tools.env.edit:{k}"/>
      <Button Text="&#xf023;" Style="Flat" Tooltip="Copy into the encrypted vault" OnClicked="tools.env.vault:{k}"/>
      <Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Delete the key" OnClicked="tools.env.delete:{k}"/>
    </HBox>
    <Label Class="{cls}" Text="{v}" Wrap="true" Selectable="{shown}"/>
    {comment}
  </VBox>
</Border>"#,
                export = if e.export { "export " } else { "" },
                eye = if shown { "\u{f070}" } else { "\u{f06e}" },
                cls = if shown { "dim" } else { "muted" },
                v = esc(&value),
            ),
        );
    }
}

/// Reads the file again (an agent may have changed it), applies `f`, writes it back.
fn edit_env(f: impl FnOnce(&mut env::EnvFile)) -> bool {
    let (path, created) = match env_path() {
        Some(p) => (p, false),
        None => {
            let folder = folder();
            if folder.is_empty() {
                ui::alert(app::window(), ".env", "Choose a project first.");
                return false;
            }
            st(|s| s.env_file = ".env".into());
            (Path::new(&folder).join(".env"), true)
        }
    };
    let mut file = match crate::os::fs::read_to_string(&path) {
        Ok(t) => env::parse(&t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => env::EnvFile { trailing_newline: true, ..Default::default() },
        // a file that is there but cannot be read as text (UTF-16, a Latin-1 byte, no permission) is not empty:
        // writing the one new line over it would lose every other variable
        Err(e) => {
            let why = if e.kind() == std::io::ErrorKind::InvalidData { "it is not UTF-8 text".to_string() } else { e.to_string() };
            ui::alert(app::window(), "Not saved", &format!("{} cannot be read ({why}), so it was left as it is.", path.display()));
            return false;
        }
    };
    if file.lines.is_empty() {
        file.trailing_newline = true;
    }
    f(&mut file);
    let text = file.to_text();
    let r = if path.nx_exists() {
        crate::os::fs::write(&path, &text)
    } else {
        use std::io::Write;
        use crate::os::posix::fs::OpenOptionsExt;
        crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path).and_then(|mut h| h.write_all(text.as_bytes()))
    };
    if let Err(e) = r {
        ui::alert(app::window(), "Not saved", &format!("{}: {e}", path.display()));
        return false;
    }
    if created {
        toast(&format!("Created {}", path.display()));
    }
    load_env();
    vars_label();
    true
}

/// Key and value: None when cancelled.
fn kv_dialog(title: &str, key: &str, value: &str, hint: &str) -> Option<(String, String)> {
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="440">
  <VBox Spacing="8">
    <Label Text="{}" TextSize="16"/>
    <Label Class="dim" Text="{}" Wrap="true"/>
    <Label Class="dim" Text="Key"/>
    <TextInput Name="tools.dlg.key" Placeholder="NAME"/>
    <Label Class="dim" Text="Value"/>
    <TextEditor Name="tools.dlg.value" Height="110" Wrap="true" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Save" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(title),
        esc(hint),
    );
    let content = widget_from_xml(&xml);
    let k = find(content, "tools.dlg.key");
    let v = find(content, "tools.dlg.value");
    ui::set_input_text(k, key);
    set_editor(v, value);
    unsafe { Rwidget_focus(if key.is_empty() { k } else { v }) };
    let result = crate::views::run_dialog_widget(content);
    let key = ui::input_text(k).trim().to_string();
    let value = ui::editor_text(v);
    let value = value.strip_suffix('\n').unwrap_or(&value).to_string();
    (result == 1).then_some((key, value))
}

fn env_add() {
    let Some((key, value)) = kv_dialog("Add a key", "", "", "Saved in the .env file shown; comments and order stay.") else { return };
    if !env::is_valid_key(&key) {
        return ui::alert(app::window(), "Key", KEY_RULE);
    }
    if st(|s| s.env.get(&key).is_some()) && !ui::confirm(app::window(), "Replace", &format!("{key} is already set. Replace its value?")) {
        return;
    }
    if edit_env(|f| f.set(&key, &value)) {
        toast(&format!("Saved {key}"));
    }
}

fn env_edit(key: &str) {
    let value = st(|s| s.env.get(key).map(String::from));
    let Some(value) = value else { return };
    let Some((nk, nv)) = kv_dialog(&format!("Edit {key}"), key, &value, "") else { return };
    if nk != key {
        if !env::is_valid_key(&nk) {
            return ui::alert(app::window(), "Key", KEY_RULE);
        }
        if st(|s| s.env.get(&nk).is_some()) {
            return ui::alert(app::window(), "Key", &format!("{nk} is already in the file."));
        }
    }
    let old = key.to_string();
    let renamed = nk.clone();
    if edit_env(move |f| {
        if renamed != old {
            f.rename(&old, &renamed);
        }
        f.set(&renamed, &nv);
    }) {
        toast(&format!("Saved {nk}"));
    }
}

fn render_vault() {
    let list = w("tools.vault.list");
    ui::clear(list);
    let f = folder();
    if f.is_empty() {
        return;
    }
    let mut docs = app::with(|a| tools_core::vault(&a.store, &f));
    let keys = sort::Keys::new(|d: &Value| d["key"].as_str().unwrap_or("").to_string())
        .used(|d: &Value| sort::time_field(d, &["updatedAt", "createdAt"]))
        .created(|d: &Value| sort::time_field(d, &["createdAt"]));
    sort::apply(&mut docs, sort::mode(VAULT_SORT, &VAULT_MODES), &keys);
    let revealed = st(|s| s.vault_revealed.clone());
    if docs.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Wrap="true" Text="No secrets for this folder. Add one, or use the lock button of a .env key."/>"#);
        return;
    }
    for d in docs {
        let raw_id = d["id"].as_str().unwrap_or("");
        let shown = revealed.contains(raw_id);
        let value = if shown { crate::secrets::unprotect(d["value"].as_str().unwrap_or("")).unwrap_or_else(|e| format!("(cannot decrypt: {e})")) } else { "••••••••".into() };
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="10,6">
  <VBox Spacing="2">
    <HBox Spacing="2">
      <Label Class="mono" Text="&#xf023; {k}" Slot.Fill="1" Slot.VAlign="Center"/>
      <Button Text="{eye}" Style="Flat" Tooltip="Show / hide" OnClicked="tools.vault.eye:{id}"/>
      <Button Text="&#xf0c5;" Style="Flat" Tooltip="Copy the value" OnClicked="tools.vault.copy:{id}"/>
      <Button Text="&#xf040;" Style="Flat" Tooltip="Edit" OnClicked="tools.vault.edit:{id}"/>
      <Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Delete" OnClicked="tools.vault.delete:{id}"/>
    </HBox>
    <Label Class="{cls}" Text="{v}" Wrap="true" Selectable="{shown}"/>
  </VBox>
</Border>"#,
                id = esc(raw_id),
                k = esc(d["key"].as_str().unwrap_or("")),
                eye = if shown { "\u{f070}" } else { "\u{f06e}" },
                cls = if shown { "dim" } else { "muted" },
                v = esc(&value),
            ),
        );
    }
}

fn vault_doc(id: &str) -> Option<Value> {
    app::with(|a| a.store.items("envVault")).into_iter().find(|d| d["id"].as_str() == Some(id))
}

fn vault_save(key: &str, value: &str) -> bool {
    let f = folder();
    match app::with(|a| tools_core::vault_put(&a.store, &f, key, value)) {
        Ok(_) => {
            toast(&format!("{key} saved in the vault"));
            render_vault();
            vars_label();
            true
        }
        Err(e) => {
            ui::alert(app::window(), "Vault", &e);
            false
        }
    }
}

fn vault_add() {
    if folder().is_empty() {
        return ui::alert(app::window(), "Vault", "Choose a project first.");
    }
    let Some((key, value)) = kv_dialog("Add a secret", "", "", "Encrypted with the key of Neximus (~/.config/neximus/secret.key); never written into the project.") else { return };
    if !env::is_valid_key(&key) {
        return ui::alert(app::window(), "Key", KEY_RULE);
    }
    vault_save(&key, &value);
}

fn vault_edit(id: &str) {
    let Some(d) = vault_doc(id) else { return };
    let key = d["key"].as_str().unwrap_or("").to_string();
    let value = match crate::secrets::unprotect(d["value"].as_str().unwrap_or("")) {
        Ok(v) => v,
        Err(e) => return ui::alert(app::window(), "Vault", &e),
    };
    let Some((nk, nv)) = kv_dialog(&format!("Edit {key}"), &key, &value, "") else { return };
    if !env::is_valid_key(&nk) {
        return ui::alert(app::window(), "Key", KEY_RULE);
    }
    if vault_save(&nk, &nv) && nk != key {
        app::with(|a| a.store.delete("envVault", id));
        render_vault();
    }
}

fn new_env_file() {
    let f = folder();
    if f.is_empty() {
        return ui::alert(app::window(), ".env", "Choose a project first.");
    }
    let existing = st(|s| s.env_files.clone());
    let suggest = if !existing.iter().any(|x| x == ".env") {
        ".env"
    } else if !existing.iter().any(|x| x == ".env.local") {
        ".env.local"
    } else {
        ".env.development"
    };
    let Some(name) = crate::views::prompt("New .env file", &format!("In {f}"), suggest) else { return };
    let name = name.trim().to_string();
    if !(name == ".env" || name.starts_with(".env.")) || name.contains('/') || name.len() > 64 {
        return ui::alert(app::window(), ".env", "The name is .env or starts with .env. (like .env.local).");
    }
    let path = Path::new(&f).join(&name);
    if !path.nx_exists() {
        use crate::os::posix::fs::OpenOptionsExt;
        if let Err(e) = crate::os::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path) {
            return ui::alert(app::window(), "Not created", &format!("{}: {e}", path.display()));
        }
    }
    st(|s| s.env_file = name);
    load_env();
}

fn add_to_gitignore() {
    let (f, file) = st(|s| (s.folder.clone(), s.env_file.clone()));
    if f.is_empty() || file.is_empty() {
        return;
    }
    let path = Path::new(&f).join(".gitignore");
    if !ui::confirm(app::window(), ".gitignore", &format!("Add {file} to {}?", path.display())) {
        return;
    }
    let mut text = match crate::os::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return ui::alert(app::window(), ".gitignore", &format!("{} cannot be read ({e}), so it was left as it is.", path.display())),
    };
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!("{file}\n"));
    match crate::os::fs::write(&path, text) {
        Ok(_) => {
            toast(&format!("{file} added to .gitignore"));
            load_env();
        }
        Err(e) => ui::alert(app::window(), "Not saved", &e.to_string()),
    }
}

// ---------- actions ----------

fn bind_actions() {
    if BOUND.with(|b| b.get()) {
        return;
    }
    rt::on("tools.refresh", || {
        // the button spins until the ports are read again
        if !st(|s| s.scanning) {
            let b = crate::views::tools::tools_core::lively::busy(w("tools.refreshb"), "");
            st(|s| s.refresh_busy = b);
        }
        fill_projects();
        refresh_all();
    });
    rt::on("tools.folder", || {
        let f = folder();
        if !f.is_empty() {
            if let Err(e) = crate::desktop::open_external(&f) {
                ui::alert(app::window(), "Folder", &e);
            }
        }
    });

    // ports
    rt::on_arg("tools.port.open", |arg, _| {
        if let Some(l) = shown_port(arg) {
            let url = port_url(&l);
            match crate::desktop::open_external(&url) {
                Ok(_) => toast(&format!("Opening {url}")),
                Err(e) => ui::alert(app::window(), "Open", &e),
            }
        }
    });
    rt::on_arg("tools.port.copy", |arg, _| {
        if let Some(l) = shown_port(arg) {
            ui::clipboard_set(&port_url(&l));
            toast("URL copied");
        }
    });
    rt::on_arg("tools.port.info", |arg, _| {
        if let Some(l) = shown_port(arg) {
            process_info(l);
        }
    });
    rt::on_arg("tools.port.stop", |arg, _| {
        if let Some(l) = shown_port(arg) {
            stop_process(l);
        }
    });

    // tasks
    rt::on_arg("tools.task.run", |arg, _| {
        let t = arg.parse::<usize>().ok().and_then(|i| st(|s| s.tasks.get(i).cloned()));
        if let Some(t) = t {
            run_task(t);
        }
    });
    rt::on("tools.task.custom", custom_task);
    rt::on_arg("tools.run.show", |id, _| show_run(id));
    rt::on_arg("tools.run.rerun", |id, _| {
        let doc = app::with(|a| a.store.items("taskRuns")).into_iter().find(|r| r["id"].as_str() == Some(id));
        if let Some(r) = doc {
            let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
            run_task(tasks::Task { name: s("task"), command: s("command"), source: s("source") });
        }
    });
    rt::on("tools.run.stop", || {
        let s = st(|s| s.shown_run.clone().and_then(|id| s.runs.iter().find(|r| r.id == id).map(|r| r.session.clone())));
        if let Some(s) = s {
            s.stop();
        }
    });
    rt::on("tools.run.again", || {
        let t = st(|s| s.shown_run.clone().and_then(|id| s.runs.iter().find(|r| r.id == id).map(|r| r.task.clone())));
        if let Some(t) = t {
            run_task(t);
        }
    });
    rt::on("tools.run.copy", || {
        let s = st(|s| s.term.as_ref().and_then(|t| t.session()));
        if let Some(s) = s {
            ui::clipboard_set(&s.text(20_000));
            toast("Output copied");
        }
    });
    rt::on("tools.runs.clear", || {
        let f = folder();
        if !ui::confirm(app::window(), "Clear runs", "Forget the recent runs of this project?") {
            return;
        }
        app::with(|a| {
            for r in tools_core::runs(&a.store, &f) {
                a.store.delete("taskRuns", r["id"].as_str().unwrap_or(""));
            }
        });
        render_runs();
        render_tasks();
    });

    // http
    rt::on("tools.http.send", send_request);
    rt::on("tools.http.new", || {
        new_request();
        load_requests();
    });
    rt::on("tools.http.save", save_request);
    rt::on("tools.http.delete", delete_request);
    rt::on("tools.http.curl", || {
        let (req, missing) = resolved_request();
        if req.url.is_empty() {
            return toast("Type a URL first");
        }
        ui::clipboard_set(&http::curl(&req));
        toast(if missing.is_empty() { "curl command copied (.env values filled in)" } else { "curl command copied (some {{NAME}} have no value)" });
    });
    rt::on("tools.http.copy-body", || {
        let b = st(|s| s.resp_body.clone());
        if b.is_empty() {
            return toast("No text body to copy");
        }
        ui::clipboard_set(&b);
        toast("Body copied");
    });

    // .env
    rt::on("tools.env.add", env_add);
    rt::on("tools.env.new-file", new_env_file);
    rt::on("tools.env.ignore", add_to_gitignore);
    rt::on("tools.env.open", || {
        if let Some(p) = env_path() {
            if let Err(e) = crate::desktop::open_external(&p.to_string_lossy()) {
                ui::alert(app::window(), "Open", &e);
            }
        }
    });
    rt::on("tools.env.reveal-all", || {
        st(|s| {
            s.reveal_all = !s.reveal_all;
            s.revealed.clear();
        });
        render_env();
    });
    rt::on_arg("tools.env.eye", |key, _| {
        st(|s| {
            if !s.revealed.remove(key) {
                s.revealed.insert(key.to_string());
            }
        });
        render_env();
    });
    rt::on_arg("tools.env.copy", |key, _| {
        if let Some(v) = st(|s| s.env.get(key).map(String::from)) {
            ui::clipboard_set(&v);
            toast(&format!("{key} copied"));
        }
    });
    rt::on_arg("tools.env.edit", |key, _| env_edit(key));
    rt::on_arg("tools.env.delete", |key, _| {
        let file = st(|s| s.env_file.clone());
        if !ui::confirm(app::window(), "Delete key", &format!("Delete {key} from {file}?")) {
            return;
        }
        let k = key.to_string();
        if edit_env(move |f| f.remove(&k)) {
            toast(&format!("{key} deleted"));
        }
    });
    rt::on_arg("tools.env.vault", |key, _| {
        if let Some(v) = st(|s| s.env.get(key).map(String::from)) {
            vault_save(key, &v);
        }
    });

    // vault
    rt::on("tools.vault.add", vault_add);
    rt::on_arg("tools.vault.eye", |id, _| {
        st(|s| {
            if !s.vault_revealed.remove(id) {
                s.vault_revealed.insert(id.to_string());
            }
        });
        render_vault();
    });
    rt::on_arg("tools.vault.copy", |id, _| {
        let Some(d) = vault_doc(id) else { return };
        match crate::secrets::unprotect(d["value"].as_str().unwrap_or("")) {
            Ok(v) => {
                ui::clipboard_set(&v);
                toast(&format!("{} copied", d["key"].as_str().unwrap_or("")));
            }
            Err(e) => ui::alert(app::window(), "Vault", &e),
        }
    });
    rt::on_arg("tools.vault.edit", |id, _| vault_edit(id));
    rt::on_arg("tools.vault.delete", |id, _| {
        let Some(d) = vault_doc(id) else { return };
        // (kept in Neximus: Undo puts it back)
        crate::views::motion::delete_with_undo("envVault", id, &format!("Secret {}", d["key"].as_str().unwrap_or("")), || {
            render_vault();
            vars_label();
        });
    });
}
