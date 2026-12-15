//! The screens of the API menu (ui/api.xml): shared state and small helpers; each page has its own module.
use crate::os::posix::libc;
pub mod editor;
pub mod loadtest;
pub mod mocks;
pub mod realtime;
pub mod runner;
mod selftest;
pub mod side;
pub mod tree;

use super::apicore::cookies::Jar;
use super::apicore::exec::Executed;
use super::apicore::model::{self, Req, Var};
use super::apicore::vars::{Layer, Scope};
use crate::app;
use crate::ui::{self, find};
use raven::*;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;

/// An open request.
#[derive(Clone, Default)]
pub struct Tab {
    pub req: Req,
    /// what is saved (None: never saved)
    pub saved: Option<Req>,
    /// the collection it belongs to
    pub col: Option<String>,
    pub resp: Option<std::rc::Rc<Executed>>,
    pub busy: bool,
    /// opened by a single click in the tree: replaced by the next one while it is unchanged
    pub preview: bool,
}

impl Tab {
    pub fn dirty(&self) -> bool {
        match &self.saved {
            Some(s) => s.to_item() != self.req.to_item(),
            None => true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub col: String,
    /// None: the collection itself
    pub item: Option<String>,
    pub folder: bool,
}

#[derive(Default)]
pub struct St {
    pub filling: u32,
    pub workspace: String,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub nodes: HashMap<Rid, Node>,
    pub expanded: HashSet<String>,
    pub tree_filter: String,
    pub hist_filter: String,
    pub hist_ids: Vec<String>,
    pub env_edit: String,
    pub env_rows: Vec<Var>,
    pub env_ids: Vec<String>,
    pub pick_ids: Vec<String>,
    pub resp_text: String,
    pub narrow: Option<bool>,
    pub runner: runner::RunSt,
    pub rt: realtime::RtSt,
    pub mock: mocks::MockSt,
    pub load: loadtest::LoadSt,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
}

pub fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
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

/// Runs `f` with the "filling" flag up: callbacks fired by widgets set from code see it and do nothing.
pub fn filling<R>(f: impl FnOnce() -> R) -> R {
    st(|s| s.filling += 1);
    let r = f();
    st(|s| s.filling -= 1);
    r
}

pub fn is_filling() -> bool {
    st(|s| s.filling > 0)
}

pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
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

unsafe extern "C" fn table_cb(_t: Rid, row: c_int, d: *mut c_void) {
    (*(d as *const IntFn))(row)
}
pub fn on_table_select(table: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as IntFn)) as *mut c_void;
    unsafe { Rtable_set_selection_changed_callback(table, Some(table_cb), data) };
}
pub fn on_table_activate(table: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as IntFn)) as *mut c_void;
    unsafe { Rtable_set_activated_callback(table, Some(table_cb), data) };
}

type F64Fn = Box<dyn Fn(f64)>;
unsafe extern "C" fn f64_cb(_s: Rid, v: f64, d: *mut c_void) {
    (*(d as *const F64Fn))(v)
}
pub fn on_spin(sb: Rid, f: impl Fn(f64) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as F64Fn)) as *mut c_void;
    unsafe { Rspin_box_set_changed_callback(sb, Some(f64_cb), data) };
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

pub fn combo_set(combo: Rid, i: i32) {
    filling(|| unsafe { Rcombo_box_set_selected(combo, i) });
}

pub fn set_editor(editor: Rid, text: &str) {
    filling(|| unsafe { Rtext_editor_set_text(editor, cstr(text).as_ptr()) });
}

pub fn set_input(input: Rid, text: &str) {
    filling(|| ui::set_input_text(input, text));
}

pub fn checked(cb: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(cb) != 0 }
}

pub fn set_checked(cb: Rid, on: bool) {
    filling(|| unsafe { Rcheckbox_set_checked(cb, on as i32) });
}

pub fn spin(sb: Rid) -> f64 {
    unsafe { Rspin_box_get_value(sb) }
}

pub fn set_spin(sb: Rid, v: f64) {
    filling(|| unsafe { Rspin_box_set_value(sb, v) });
}

pub fn enable(widget: Rid, on: bool) {
    unsafe { Rwidget_set_enabled(widget, on as i32) };
}

pub fn table_fill(table: Rid, rows: &[Vec<String>]) {
    filling(|| unsafe {
        Rtable_clear_rows(table);
        for r in rows {
            let row = Rtable_add_row(table, std::ptr::null());
            for (i, t) in r.iter().enumerate() {
                Rtable_set_cell(table, row, i as c_int, cstr(t).as_ptr());
            }
        }
        Rwidget_invalidate(table);
    });
}

pub fn table_add(table: Rid, cells: &[String]) {
    unsafe {
        let row = Rtable_add_row(table, std::ptr::null());
        for (i, t) in cells.iter().enumerate() {
            Rtable_set_cell(table, row, i as c_int, cstr(t).as_ptr());
        }
        Rwidget_invalidate(table);
    }
}

pub fn table_selected(table: Rid) -> i32 {
    unsafe { Rtable_get_selected(table) }
}

/// A menu under a button (the sender of an action).
pub fn menu_under(sender: Rid, items: &[(&str, String)]) {
    let (mut x, mut y, mut wd, mut h) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(sender, &mut x, &mut y, &mut wd, &mut h) };
    let _ = wd;
    ui::context_menu(app::window(), x, y + h, items);
}

pub fn open_file(title: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        let r = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!r.is_empty()).then_some(r)
    }
}

pub fn save_file(title: &str, name: &str) -> Option<String> {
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

/// Writes a file the user chose, with a toast either way.
pub fn write_out(title: &str, name: &str, data: &[u8]) {
    if let Some(path) = save_file(title, name) {
        match crate::os::fs::write(&path, data) {
            Ok(_) => toast(&format!("Saved {path}")),
            Err(e) => toast_error(&format!("{path}: {e}")),
        }
    }
}

/// A file name made of a title.
pub fn file_name(title: &str, ext: &str) -> String {
    let s: String = title.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    format!("{}.{ext}", if s.is_empty() { "export".to_string() } else { s })
}

/// "14:03:07" (local time) of a moment in ms.
pub fn clock(ms: i64) -> String {
    unsafe {
        let t = (ms / 1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}:{:02}:{:02}", tm.tm_hour, tm.tm_min, tm.tm_sec)
    }
}

/// "11-16 14:03" (local time).
pub fn when(ms: i64) -> String {
    unsafe {
        let t = (ms / 1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}-{:02} {:02}:{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    }
}

/// A colour for the dark or the light theme.
pub fn tone(dark: (f32, f32, f32), light: (f32, f32, f32)) -> (f32, f32, f32) {
    if ui::app_is_dark() {
        dark
    } else {
        light
    }
}

// ---------- the store ----------

pub const COLS: &str = "apiCollections";
pub const ENVS: &str = "apiEnvironments";
pub const HIST: &str = "apiHistory";

pub fn collections() -> Vec<Value> {
    app::with(|a| a.store.items(COLS))
}

pub fn ws_collections() -> Vec<Value> {
    let ws = st(|s| s.workspace.clone());
    collections().into_iter().filter(|c| c["workspace"].as_str().unwrap_or(model::DEFAULT_WORKSPACE) == ws).collect()
}

pub fn collection(id: &str) -> Option<Value> {
    collections().into_iter().find(|c| c["id"].as_str() == Some(id))
}

pub fn put_collection(c: &Value) {
    let id = c["id"].as_str().unwrap_or_default().to_string();
    app::with(|a| a.store.put(COLS, &id, c));
}

/// The environments (not the globals), by name (natural order: "env 2" before "env 10").
pub fn environments() -> Vec<Value> {
    let mut v: Vec<Value> = app::with(|a| a.store.items(ENVS)).into_iter().filter(|e| e["id"].as_str() != Some(model::GLOBALS_ID)).collect();
    crate::views::sort::sort_records(&mut v, crate::views::sort::Mode::NameAsc, "name", "", "");
    v
}

pub fn env_doc(id: &str) -> Option<Value> {
    app::with(|a| a.store.items(ENVS)).into_iter().find(|e| e["id"].as_str() == Some(id))
}

pub fn globals_doc() -> Value {
    env_doc(model::GLOBALS_ID).unwrap_or_else(|| json!({"id": model::GLOBALS_ID, "name": "Globals", "values": [], "_postman_variable_scope": "globals", "cookies": []}))
}

pub fn put_env(e: &Value) {
    let id = e["id"].as_str().unwrap_or_default().to_string();
    app::with(|a| a.store.put(ENVS, &id, e));
}

pub fn setting(key: &str) -> Value {
    app::with(|a| a.store.setting(key)).unwrap_or(Value::Null)
}

pub fn set_setting(key: &str, v: &Value) {
    app::with(|a| a.store.set_setting(key, v));
}

pub fn seal(t: &str) -> String {
    crate::secrets::protect(t).unwrap_or_else(|_| t.to_string())
}

pub fn unseal(t: &str) -> String {
    crate::secrets::unprotect(t).unwrap_or_default()
}

/// The environment picked in the top bar (None: no environment).
pub fn active_env() -> Option<String> {
    setting("apiEnvironment").as_str().filter(|s| !s.is_empty()).map(String::from).filter(|id| env_doc(id).is_some())
}

/// The doc that holds the cookies: the active environment, else the globals.
pub fn jar_doc() -> Value {
    active_env().and_then(|id| env_doc(&id)).unwrap_or_else(globals_doc)
}

pub fn jar() -> Jar {
    Jar::from_json(&jar_doc()["cookies"])
}

pub fn put_jar(j: &Jar) {
    let mut d = jar_doc();
    d["cookies"] = j.to_json();
    put_env(&d);
}

/// The variables a request sees: the globals, its collection's, the active environment's.
pub fn scope_for(col: Option<&Value>) -> Scope {
    let mut s = Scope::default();
    for v in model::vars_from(&globals_doc(), &unseal).into_iter().filter(|v| v.enabled) {
        s.set(Layer::Global, &v.key, &v.current);
    }
    if let Some(c) = col {
        for v in c["variable"].as_array().into_iter().flatten() {
            if !v["disabled"].as_bool().unwrap_or(false) {
                s.set(Layer::Collection, &model::s(&v["key"]), &model::s(&v["value"]));
            }
        }
    }
    if let Some(e) = active_env().and_then(|id| env_doc(&id)) {
        for v in model::vars_from(&e, &unseal).into_iter().filter(|v| v.enabled) {
            s.set(Layer::Env, &v.key, &v.current);
        }
    }
    s
}

/// Writes a variable a script set (or unset) into the environment, the globals or the collection.
pub fn store_var(layer: Layer, key: &str, value: Option<&str>, col_id: Option<&str>) {
    match layer {
        Layer::Env | Layer::Global => {
            let doc = if layer == Layer::Env { active_env().and_then(|id| env_doc(&id)) } else { Some(globals_doc()) };
            let Some(mut doc) = doc else { return };
            let mut vars = model::vars_from(&doc, &unseal);
            match value {
                Some(v) => match vars.iter_mut().find(|x| x.key == key) {
                    Some(x) => x.current = v.to_string(),
                    None => vars.push(Var { key: key.into(), initial: v.into(), current: v.into(), enabled: true, secret: false }),
                },
                None => vars.retain(|x| x.key != key),
            }
            doc["values"] = model::vars_to(&vars, &seal);
            put_env(&doc);
        }
        Layer::Collection => {
            let Some(mut c) = col_id.and_then(collection) else { return };
            let mut list: Vec<Value> = c["variable"].as_array().cloned().unwrap_or_default();
            list.retain(|v| v["key"].as_str() != Some(key));
            if let Some(v) = value {
                list.push(json!({"key": key, "value": v}));
            }
            c["variable"] = Value::Array(list);
            put_collection(&c);
        }
        _ => {}
    }
}

/// Writes back the layers a run changed (what differs from `before`).
pub fn store_changes(before: &Scope, after: &Scope, col_id: Option<&str>) {
    if active_env().is_none() && before.layer(Layer::Env) != after.layer(Layer::Env) {
        toast_error("No environment is picked: what `set env` gave was not kept. Pick one in the top bar, or use `set global`.");
    }
    for layer in [Layer::Global, Layer::Collection, Layer::Env] {
        let (a, b) = (before.layer(layer), after.layer(layer));
        for (k, v) in &b {
            if a.get(k) != Some(v) {
                store_var(layer, k, Some(v), col_id);
            }
        }
        for k in a.keys() {
            if !b.contains_key(k) {
                store_var(layer, k, None, col_id);
            }
        }
    }
}

// ---------- the menu ----------

pub fn show(host: Rid) {
    if host == R_INVALID_ID {
        return;
    }
    let built = root() != R_INVALID_ID && unsafe { Rwidget_get_parent(root()) } == host;
    if !built {
        let file = crate::ui_dir().join("api.xml");
        let r = unsafe { Rwidget_create_from_xml_file(cstr(&file.to_string_lossy()).as_ptr()) };
        if r == R_INVALID_ID {
            return;
        }
        unsafe { Rwidget_add_child(host, r) };
        ROOT.with(|x| x.set(r));
        build();
        if std::env::var("NEXIMUS_API_SELFTEST").is_ok() {
            side::env_picker();
            selftest::run();
        }
    }
    side::env_picker();
    tree::render();
    side::render_history();
}

fn build() {
    let ws = setting("apiWorkspace").as_str().map(String::from).unwrap_or_else(|| model::DEFAULT_WORKSPACE.into());
    st(|s| {
        s.workspace = ws;
        s.env_edit = model::GLOBALS_ID.into();
    });
    tree::bind();
    side::bind();
    editor::bind();
    runner::bind();
    realtime::bind();
    mocks::bind();
    loadtest::bind();
    ui::on_tab_changed(w("api.main"), |i| match i {
        1 => runner::refresh_choices(),
        4 => loadtest::render_runs(),
        _ => {}
    });
    {
        use crate::views::responsive::{tab_picker, PHONE};
        tab_picker(w("api.main.pick"), w("api.main"), &["Requests", "Runner", "WS · SSE", "Mock", "Load"], PHONE);
        tab_picker(w("api.r.pick"), w("api.r.tabs"), &["Params", "Headers", "Auth", "Body", "Pre-request", "Tests", "Settings"], PHONE);
        tab_picker(w("api.resp.pick"), w("api.resp.tabs"), &["Pretty", "Raw", "Preview", "Headers", "Cookies", "Tests", "Console"], PHONE);
    }
    tree::render_workspaces();
    runner::refresh_choices();
    side::render_env_editor();
    editor::restore_tabs();
    mocks::load_routes();
    loadtest::render_runs();
    crate::rt::every(0.25, tick);
}

fn tick() -> bool {
    if root() == R_INVALID_ID {
        return true;
    }
    if app::with(|a| a.view != "api") {
        return true;
    }
    // side by side on a wide window, one above the other on a narrow one
    let (mut x, mut y, mut wd, mut h) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(root(), &mut x, &mut y, &mut wd, &mut h) };
    if wd > 0.0 {
        let narrow = wd < 820.0;
        if st(|s| s.narrow != Some(narrow)) {
            st(|s| s.narrow = Some(narrow));
            let o = if narrow { "Vertical" } else { "Horizontal" };
            for name in ["api.split", "api.rt.split", "api.mock.split", "api.run.split2"] {
                ui::set_attr(w(name), "Orientation", o);
            }
        }
    }
    loadtest::tick();
    true
}

/// The "+ New request" button of the top bar.
pub fn action() {
    if root() == R_INVALID_ID {
        return;
    }
    unsafe { Rtab_view_set_active(w("api.main"), 0) };
    editor::new_tab(Req::new("New request"), None, false);
}

/// Runs `f` on the next turn of the loop (after the callback that asks for it: dialogs cannot open inside one).
pub fn defer(f: impl FnOnce() + 'static) {
    crate::rt::later(0.0, f);
}

/// Ctrl+S in the menu.
#[allow(dead_code)]
pub fn save_shortcut() {
    if root() != R_INVALID_ID {
        defer(editor::save);
    }
}
