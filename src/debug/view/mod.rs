//! The screens of the Debug menu (ui/debug.xml): shared state, small widget helpers, the project and the launch
//! configurations. The debugger is in session.rs, the source pane and its lists in panes.rs, the log viewer in
//! logview.rs, the dialogs in dialogs.rs.
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod dialogs;
pub mod logview;
pub mod panes;
pub mod session;
mod selftest;

use super::debugcore::launch;
use super::debugcore::project::{self, Project};
use crate::app;
use crate::ui::{self, find};
use crate::views::sort::{self, Mode};
use crate::views::gitmenu::gitkit::rows::RowView;
use raven::*;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;

/// The list views drawn by the app.
pub struct Views {
    pub src: Rc<RowView>,
    pub vars: Rc<RowView>,
    pub watch: Rc<RowView>,
    pub stack: Rc<RowView>,
    pub bps: Rc<RowView>,
    pub console: Rc<RowView>,
    pub log: Rc<RowView>,
}

#[derive(Default)]
pub struct St {
    pub filling: u32,
    pub project: String,
    /// the folders in the project dropdown
    pub projects: Vec<String>,
    /// launch.json's configurations first, then the suggested ones
    pub configs: Vec<Value>,
    /// the order of the configuration dropdown (indexes in `configs`, sorted as the sort dropdown says)
    pub config_order: Vec<usize>,
    pub n_launch: usize,
    pub launch_error: String,
    pub proj: Project,
    pub sess: Option<session::Sess>,
    /// the number of the last session (late messages of an older one are dropped)
    pub gen: u64,
    pub src: panes::Src,
    pub console: Vec<(u8, String)>,
    pub var_rows: Vec<Vec<usize>>,
    pub expanded: std::collections::HashSet<String>,
    pub watch_vals: Vec<(String, bool)>,
    pub bp_rows: Vec<panes::BpRow>,
    pub narrow: Option<bool>,
    pub logs: logview::LogSt,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    static VIEWS: RefCell<Option<Rc<Views>>> = const { RefCell::new(None) };
    static BOUND: Cell<bool> = const { Cell::new(false) };
}

pub fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

pub fn views() -> Option<Rc<Views>> {
    VIEWS.with(|v| v.borrow().clone())
}

pub fn root() -> Rid {
    ROOT.with(|r| {
        let id = r.get();
        if id != R_INVALID_ID && unsafe { Rwidget_is_valid(id) } == 0 {
            r.set(R_INVALID_ID);
        }
        r.get()
    })
}

pub fn w(name: &str) -> Rid {
    let r = root();
    if r == R_INVALID_ID {
        return R_INVALID_ID;
    }
    find(r, name)
}

#[track_caller]
pub fn toast(t: &str) {
    crate::views::toast(t);
}

#[track_caller]
pub fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

pub fn filling<R>(f: impl FnOnce() -> R) -> R {
    st(|s| s.filling += 1);
    let r = f();
    st(|s| s.filling -= 1);
    r
}

pub fn is_filling() -> bool {
    st(|s| s.filling > 0)
}

/// Runs `f` on the next turn of the loop (dialogs cannot open inside a widget's callback).
pub fn defer(f: impl FnOnce() + 'static) {
    crate::rt::later(0.0, f);
}

// ---------- widget helpers ----------

type IntFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn int_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const IntFn))(index)
}
pub fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as IntFn)) as *mut c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(int_cb), data) };
}

pub fn combo_fill(combo: Rid, items: &[String], selected: i32) {
    filling(|| unsafe {
        Rcombo_box_clear_items(combo);
        for i in items {
            Rcombo_box_add_item(combo, cstr(i).as_ptr());
        }
        if !items.is_empty() {
            Rcombo_box_set_selected(combo, selected.clamp(0, items.len() as i32 - 1));
        }
    });
}

pub fn combo_get(combo: Rid) -> i32 {
    unsafe { Rcombo_box_get_selected(combo) }
}

pub fn checked(cb: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(cb) != 0 }
}

pub fn enable(widget: Rid, on: bool) {
    unsafe { Rwidget_set_enabled(widget, on as i32) };
}

/// A menu under a button (the sender of an action); at the pointer when there is no sender.
pub fn menu_under(sender: Rid, items: &[(&str, String)]) {
    let (mut x, mut y, mut wd, mut h) = (40.0, 80.0, 0.0, 0.0);
    if sender != R_INVALID_ID {
        unsafe { Rwidget_get_rect(sender, &mut x, &mut y, &mut wd, &mut h) };
    }
    let _ = wd;
    ui::context_menu(app::window(), x, y + h, items);
}

pub fn open_file_dialog(title: &str, dir: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let d = cstr(dir);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        if !dir.is_empty() {
            desc.directory = d.as_ptr();
        }
        let r = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!r.is_empty()).then_some(r)
    }
}

pub fn save_file_dialog(title: &str, name: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let (t, n) = (cstr(title), cstr(name));
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.file_name = n.as_ptr();
        let r = text(crate::os::dialog::Rfile_dialog_save(&desc));
        (!r.is_empty()).then_some(r)
    }
}

/// A card that says what is missing, with Help's install button when Help knows the item.
pub fn show_hint(area: &str, dep: &str, message: &str) {
    let host = w(area);
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    if !dep.is_empty() && crate::views::help::helpcore::deps::dep(dep).is_some() {
        ui::add_xml(host, &crate::views::help::missing_hint_xml(dep));
        let hint = crate::views::help::install_hint(dep);
        ui::add_xml(host, &format!(r#"<Label Class="dim" Wrap="true" TextSize="12" Text="{}"/>"#, ui::esc(&format!("{message}  ·  {hint}"))));
    } else {
        ui::add_xml(
            host,
            &format!(
                r#"<Border Class="card" Padding="10,8"><HBox Spacing="8"><Label Class="bad" Text="&#xf071;" Slot.VAlign="Top"/><Label Text="{}" Wrap="true" Slot.Fill="1"/><Button Text="&#xf00d;" Style="Flat" Tooltip="Hide" OnClicked="debug.hint.hide:{}"/></HBox></Border>"#,
                ui::esc(message),
                area
            ),
        );
    }
    ui::visible(host, true);
}

pub fn hide_hint(area: &str) {
    let host = w(area);
    if host != R_INVALID_ID {
        ui::clear(host);
        ui::visible(host, false);
    }
}

// ---------- the store ----------

pub fn setting(key: &str) -> Value {
    app::with(|a| a.store.setting(key)).unwrap_or(Value::Null)
}

pub fn set_setting(key: &str, v: &Value) {
    app::with(|a| a.store.set_setting(key, v));
}

fn load_project(folder: &str) -> Project {
    let id = project::doc_id(folder);
    app::with(|a| a.store.items(project::COLLECTION)).into_iter().find(|d| d["id"].as_str() == Some(&id)).map(|d| Project::from_json(&d)).unwrap_or_else(|| Project::new(folder))
}

/// Saves the breakpoints and watches of the project.
pub fn save_project() {
    let p = st(|s| s.proj.clone());
    if p.folder.is_empty() {
        return;
    }
    let v = p.to_json();
    let id = v["id"].as_str().unwrap_or("").to_string();
    app::with(|a| a.store.put(project::COLLECTION, &id, &v));
}

// ---------- project and configurations ----------

/// The folders offered: the agents' folders, the folders chosen before, the current one.
fn project_list(current: &str) -> Vec<String> {
    let mut v: Vec<String> = Vec::new();
    let mut add = |f: &str| {
        let f = f.trim_end_matches('/').to_string();
        if !f.is_empty() && !f.starts_with('\u{0}') && !v.contains(&f) {
            v.push(f);
        }
    };
    add(current);
    for a in app::with(|a| a.agents.iter().map(|g| g.folder()).collect::<Vec<_>>()) {
        add(&a);
    }
    for r in setting("debugRecent").as_array().cloned().unwrap_or_default() {
        if let Some(r) = r.as_str() {
            add(r);
        }
    }
    v
}

pub fn short(folder: &str) -> String {
    let home = crate::store::home().to_string_lossy().into_owned();
    match folder.strip_prefix(&home) {
        Some(r) if !home.is_empty() => format!("~{r}"),
        _ => folder.to_string(),
    }
}

pub fn render_projects() {
    let cur = st(|s| s.project.clone());
    let list = project_list(&cur);
    let names: Vec<String> = list
        .iter()
        .map(|f| {
            let agent = app::with(|a| a.agents.iter().find(|g| g.folder().trim_end_matches('/') == f).map(|g| g.name()));
            match agent {
                Some(n) => format!("{n} — {}", short(f)),
                None => short(f),
            }
        })
        .collect();
    let sel = list.iter().position(|f| *f == cur).unwrap_or(0) as i32;
    st(|s| s.projects = list.clone());
    if names.is_empty() {
        combo_fill(w("debug.project"), &["(no project: choose a folder)".to_string()], 0);
    } else {
        combo_fill(w("debug.project"), &names, sel);
    }
}

/// Makes `folder` the project: its breakpoints, watches and configurations.
pub fn set_project(folder: &str) {
    let folder = folder.trim_end_matches('/').to_string();
    if st(|s| s.project == folder) && !folder.is_empty() {
        return;
    }
    if st(|s| s.sess.is_some()) {
        toast("Stop the running session to switch projects");
        render_projects();
        return;
    }
    let proj = if folder.is_empty() { Project::new("") } else { load_project(&folder) };
    st(|s| {
        s.project = folder.clone();
        s.proj = proj;
    });
    if !folder.is_empty() {
        set_setting("debugProject", &json!(folder));
        // remembered for the next time
        let mut recent: Vec<Value> = setting("debugRecent").as_array().cloned().unwrap_or_default();
        recent.retain(|r| r.as_str() != Some(&folder));
        recent.insert(0, json!(folder));
        recent.truncate(12);
        set_setting("debugRecent", &Value::Array(recent));
    }
    render_projects();
    load_configs();
    panes::render_bps();
    panes::render_watch();
}

/// Reads the project's launch.json again and fills the configuration dropdown.
pub fn load_configs() {
    let (project, file) = st(|s| (s.project.clone(), s.src.path.clone()));
    let (mut configs, err) = if project.is_empty() {
        (vec![], String::new())
    } else {
        match launch::load(&project) {
            Ok(c) => (c, String::new()),
            Err(e) => (vec![], e),
        }
    };
    let n = configs.len();
    let suggested = if project.is_empty() { vec![] } else { launch::suggested(&project, &file) };
    for s in suggested {
        if !configs.iter().any(|c| c["name"] == s["name"]) {
            configs.push(s);
        }
    }
    let last = st(|s| s.proj.last_config.clone());
    let order = config_order(&project, &configs, n);
    let names: Vec<String> = order.iter().map(|&i| format!("{}{}", configs[i]["name"].as_str().unwrap_or("(no name)"), if i >= n { "  (suggested)" } else { "" })).collect();
    let sel = order.iter().position(|&i| configs[i]["name"].as_str() == Some(&last)).unwrap_or(0) as i32;
    st(|s| {
        s.configs = configs;
        s.config_order = order;
        s.n_launch = n;
        s.launch_error = err.clone();
    });
    if names.is_empty() {
        combo_fill(w("debug.config"), &["(no configuration: ⚙ → New)".to_string()], 0);
    } else {
        combo_fill(w("debug.config"), &names, sel);
    }
    if !err.is_empty() {
        show_hint("debug.hint", "", &err);
    }
}

/// The configuration picked in the dropdown (and its index in `configs`: launch.json's order).
pub fn picked_config() -> Option<(usize, Value)> {
    let i = config_at(combo_get(w("debug.config")));
    st(|s| s.configs.get(i).cloned().map(|c| (i, c)))
}

/// The index in `configs` of the row `row` of the configuration dropdown.
fn config_at(row: i32) -> usize {
    let row = row.max(0) as usize;
    st(|s| s.config_order.get(row).copied().unwrap_or(row))
}

// ---------- sorting of the configurations (src/views/sort.rs) ----------

pub const SORT_KEY: &str = "debug.configs";
const SORT_MODES: [Mode; 4] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Manual];

/// The key of a configuration in the last uses (`sort::touch_setting`): its project and its name.
pub fn used_key(project: &str, name: &str) -> String {
    format!("{project}|{name}")
}

/// The order of the dropdown: launch.json's configurations sorted, then the suggested ones sorted ("File order":
/// as launch.json has them).
fn config_order(project: &str, configs: &[Value], n: usize) -> Vec<usize> {
    let mode = sort::mode(SORT_KEY, &SORT_MODES);
    let used = sort::used_map(SORT_KEY);
    let keys = sort::Keys::new(|i: &usize| configs[*i]["name"].as_str().unwrap_or("").to_string()).used(|i: &usize| used.get(&used_key(project, configs[*i]["name"].as_str().unwrap_or(""))).copied());
    let mut a: Vec<usize> = (0..n.min(configs.len())).collect();
    let mut b: Vec<usize> = (n.min(configs.len())..configs.len()).collect();
    sort::apply(&mut a, mode, &keys);
    sort::apply(&mut b, mode, &keys);
    a.extend(b);
    a
}

// ---------- the menu ----------

pub fn show(host: Rid) {
    if host == R_INVALID_ID {
        return;
    }
    let built = root() != R_INVALID_ID && unsafe { Rwidget_get_parent(root()) } == host;
    if !built {
        let file = crate::ui_dir().join("debug.xml");
        let r = unsafe { Rwidget_create_from_xml_file(cstr(&file.to_string_lossy()).as_ptr()) };
        if r == R_INVALID_ID {
            return;
        }
        unsafe { Rwidget_add_child(host, r) };
        ROOT.with(|x| x.set(r));
        build();
        if let Ok(dir) = std::env::var("NEXIMUS_DEBUG_SELFTEST") {
            selftest::run(&dir);
        }
    } else {
        render_projects();
    }
}

pub fn bind() {
    if BOUND.with(|b| b.replace(true)) {
        return;
    }
    crate::rt::on_arg("debug.hint.hide", |area, _| hide_hint(area));
    session::bind();
    panes::bind();
    logview::bind();
    dialogs::bind();
    crate::rt::on("debug.folder", || {
        let start = st(|s| s.project.clone());
        if let Some(f) = crate::views::pick_folder("Project folder", &start) {
            set_project(&f);
        }
    });
    // the palette's entries: show the menu first
    crate::rt::on_arg("debug.palette", |what, _| {
        crate::show_view("debug");
        let what = what.to_string();
        defer(move || match what.as_str() {
            "start" => session::start_picked(),
            "logs" => ui::select_tab(w("debug.main"), 1),
            "new" => dialogs::new_config(),
            "attach" => dialogs::attach(),
            "source" => {
                ui::select_tab(w("debug.main"), 1);
                logview::add_menu(R_INVALID_ID);
            }
            _ => {}
        });
    });
}

fn build() {
    bind();
    let mk = |name: &str, h: f32| RowView::new(w(name), h);
    let v = Rc::new(Views {
        src: mk("debug.src", 20.0),
        vars: mk("debug.vars", 22.0),
        watch: mk("debug.watch", 22.0),
        stack: mk("debug.stack", 24.0),
        bps: mk("debug.bps", 24.0),
        console: mk("debug.console", 19.0),
        log: mk("debug.log.view", 20.0),
    });
    VIEWS.with(|x| *x.borrow_mut() = Some(v));
    sort::add_to_with(w("debug.cfg.sort"), SORT_KEY, &SORT_MODES, &[(Mode::Manual, "File order")], load_configs);
    panes::make_views();
    logview::make();
    on_combo(w("debug.project"), |i| {
        if is_filling() {
            return;
        }
        let f = st(|s| s.projects.get(i.max(0) as usize).cloned());
        if let Some(f) = f {
            set_project(&f);
        }
    });
    on_combo(w("debug.config"), |i| {
        if is_filling() {
            return;
        }
        let i = config_at(i);
        let name = st(|s| s.configs.get(i).and_then(|c| c["name"].as_str().map(String::from)));
        if let Some(n) = name {
            st(|s| s.proj.last_config = n);
            save_project();
        }
    });
    ui::on_tab_changed(w("debug.main"), |i| {
        if i == 1 {
            logview::first_show();
        }
    });
    {
        use crate::views::responsive::{tab_picker, PHONE};
        tab_picker(w("debug.main.pick"), w("debug.main"), &["Debugger", "Logs"], PHONE);
        tab_picker(w("debug.side.pick"), w("debug.side"), &["Variables", "Watch", "Stack", "Breakpoints"], PHONE);
    }
    let start = setting("debugProject").as_str().map(String::from).filter(|p| std::path::Path::new(p).nx_is_dir());
    let start = start.or_else(|| app::with(|a| a.agents.first().map(|g| g.folder()))).unwrap_or_default();
    // set_project skips the folder it already has: start from nothing
    st(|s| s.project = "\u{0}".into());
    set_project(&start);
    session::update_controls();
    crate::rt::every(0.25, tick);
}

fn tick() -> bool {
    if root() == R_INVALID_ID {
        return true;
    }
    if app::with(|a| a.view != "debug") {
        return true;
    }
    // side by side on a wide menu, one above the other on a narrow one
    let (mut x, mut y, mut wd, mut h) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(root(), &mut x, &mut y, &mut wd, &mut h) };
    if wd > 0.0 {
        let narrow = wd < 760.0;
        if st(|s| s.narrow != Some(narrow)) {
            st(|s| s.narrow = Some(narrow));
            ui::set_attr(w("debug.hsplit"), "Orientation", if narrow { "Vertical" } else { "Horizontal" });
            ui::set_attr(w("debug.goto"), "Width", if narrow { "120" } else { "170" });
            for name in ["debug.project", "debug.config"] {
                ui::set_attr(w(name), "Width", if narrow { "190" } else { "240" });
            }
        }
    }
    logview::tick();
    true
}

/// The "+" action of the menu (the top bar has none for Debug; the palette and action() use it): a new launch
/// configuration.
pub fn action() {
    if root() == R_INVALID_ID {
        return;
    }
    ui::select_tab(w("debug.main"), 0);
    dialogs::new_config();
}

/// For the command palette.
pub fn palette_entries() -> Vec<(String, String)> {
    bind();
    vec![
        ("Debug: start the launch configuration".into(), "debug.palette:start".into()),
        ("Debug: attach to a process".into(), "debug.palette:attach".into()),
        ("Debug: new launch configuration".into(), "debug.palette:new".into()),
        ("Debug: combined logs".into(), "debug.palette:logs".into()),
        ("Debug: follow a log source".into(), "debug.palette:source".into()),
    ]
}
