//! What makes the lists of the developer menus (Git, Publish, SQL, Redis & MongoDB, API, Code, Debug, Quality,
//! Tools, DevToys) feel direct: rows that are dragged to reorder (the order is saved), a double click that renames
//! in place (Enter saves, Escape cancels), a right-click menu on a row, targets that take files dropped from the
//! desktop or from the app's file trees, and a double click on a tab that renames it.
//!
//! The closures given here live as long as their widget (freed with it): a list rebuilt often does not leak.
#[allow(unused_imports)]
use crate::os::NxPath;
use crate::app;
use crate::rt;
use crate::ui;
use raven::*;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

/// What a row of a list carries when it is dragged (`kind` is matched by the list's drop target).
#[derive(Clone)]
pub struct Drag {
    pub kind: String,
    pub data: String,
    pub label: String,
}

type Act = Rc<dyn Fn()>;
type At = Rc<dyn Fn(f32, f32)>;

/// The pointer actions of one row: drag (to reorder), double click, right click. `item` is the widget whose bounds
/// stand for the row (the card) when the events come to a widget inside it (the button over the card).
#[derive(Default, Clone)]
pub struct Row {
    drag: Option<Drag>,
    dbl: Option<Act>,
    menu: Option<At>,
    item: Option<Rid>,
}

impl Row {
    pub fn new() -> Row {
        Row::default()
    }
    pub fn drag(mut self, kind: &str, data: &str, label: &str) -> Row {
        self.drag = Some(Drag { kind: kind.into(), data: data.into(), label: label.into() });
        self
    }
    /// A double click (it opens after the button is released, so the release does not close what it opened).
    pub fn dbl(mut self, f: impl Fn() + 'static) -> Row {
        self.dbl = Some(Rc::new(f));
        self
    }
    /// A right click, at the pointer (window coordinates, for `ui::context_menu`).
    pub fn menu(mut self, f: impl Fn(f32, f32) + 'static) -> Row {
        self.menu = Some(Rc::new(f));
        self
    }
    pub fn item(mut self, card: Rid) -> Row {
        self.item = Some(card);
        self
    }
    /// Gives these actions to `widget` (the events of its children come to it too, unless a child takes them).
    pub fn attach(self, widget: Rid) {
        if widget == R_INVALID_ID {
            return;
        }
        if let Some(d) = &self.drag {
            REG.with(|r| r.borrow_mut().insert(self.item.unwrap_or(widget), (d.kind.clone(), d.data.clone())));
        }
        let data = Box::into_raw(Box::new(RowState { row: self, dragged: false, dbl_up: false, widget })) as *mut c_void;
        unsafe {
            Rwidget_set_event_callback(widget, Some(row_event), data);
            Rwidget_set_destroy_callback(widget, Some(row_free), data);
        }
    }
}

struct RowState {
    row: Row,
    widget: Rid,
    dragged: bool,
    dbl_up: bool,
}

thread_local! {
    /// rows that can be dragged: their card -> (kind, data)
    static REG: RefCell<HashMap<Rid, (String, String)>> = RefCell::new(HashMap::new());
    /// the line that shows where a dragged row would land
    static MARK: RefCell<Rid> = const { RefCell::new(R_INVALID_ID) };
}

unsafe extern "C" fn row_free(w: Rid, data: *mut c_void) {
    REG.with(|r| r.borrow_mut().remove(&w));
    let st = Box::from_raw(data as *mut RowState);
    if let Some(item) = st.row.item {
        REG.with(|r| r.borrow_mut().remove(&item));
    }
}

thread_local! {
    /// the row pressed last (a drag may start over another row: a card does not hold the pointer as a button does)
    static PRESS: RefCell<Option<(Rid, Option<Rid>, Drag, f32, f32)>> = const { RefCell::new(None) };
}

unsafe extern "C" fn row_event(_w: Rid, e: *const REvent, data: *mut c_void) -> i32 {
    let e = &*e;
    let st = &mut *(data as *mut RowState);
    match e.type_ {
        R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_RIGHT => {
            if let Some(f) = st.row.menu.clone() {
                let (x, y) = (e.x, e.y);
                rt::later(0.0, move || f(x, y));
                return 1;
            }
            0
        }
        R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_LEFT => {
            if e.clicks >= 2 && st.row.dbl.is_some() {
                st.dbl_up = true;
                PRESS.with(|p| *p.borrow_mut() = None);
                return 1;
            }
            st.dragged = false;
            let press = st.row.drag.clone().map(|d| (st.widget, st.row.item, d, e.x, e.y));
            PRESS.with(|p| *p.borrow_mut() = press);
            0
        }
        R_EVENT_MOUSE_MOVE => {
            let Some((source, item, d, px, py)) = PRESS.with(|p| p.borrow().clone()) else { return 0 };
            if Rwindow_is_mouse_button_down(e.window, R_MOUSE_LEFT) == 0 || Rwidget_is_valid(source) == 0 {
                PRESS.with(|p| *p.borrow_mut() = None);
                return 0;
            }
            if (e.x - px).abs() < 6.0 && (e.y - py).abs() < 6.0 {
                return 0;
            }
            PRESS.with(|p| *p.borrow_mut() = None);
            st.dragged = true;
            if Rdrag_begin(source, cstr(&d.kind).as_ptr(), cstr(&d.data).as_ptr(), cstr(&d.label).as_ptr()) != 0 {
                dim_while_dragging(item.unwrap_or(source), e.window);
            }
            1
        }
        R_EVENT_MOUSE_UP if e.button == R_MOUSE_LEFT => {
            PRESS.with(|p| *p.borrow_mut() = None);
            if std::mem::take(&mut st.dbl_up) {
                if let Some(f) = st.row.dbl.clone() {
                    rt::later(0.0, move || f());
                }
                return 1;
            }
            if std::mem::take(&mut st.dragged) {
                return 1;
            }
            0
        }
        _ => 0,
    }
}

/// The dragged row is dimmed while the drag lasts (it ends with a drop, Escape or a release elsewhere).
fn dim_while_dragging(source: Rid, window: Rid) {
    unsafe { Rwidget_set_opacity(source, 0.45) };
    rt::every(0.1, move || {
        if unsafe { Rdrag_is_active(window) } != 0 {
            return true;
        }
        if unsafe { Rwidget_is_valid(source) } != 0 {
            unsafe { Rwidget_set_opacity(source, 1.0) };
        }
        remove_mark();
        false
    });
}

fn remove_mark() {
    let m = MARK.with(|m| std::mem::replace(&mut *m.borrow_mut(), R_INVALID_ID));
    if m != R_INVALID_ID && unsafe { Rwidget_is_valid(m) } != 0 {
        unsafe { Rwidget_destroy(m) };
    }
}

fn is_inside(mut w: Rid, ancestor: Rid) -> bool {
    for _ in 0..40 {
        if w == ancestor {
            return true;
        }
        if w == R_INVALID_ID {
            return false;
        }
        w = unsafe { Rwidget_get_parent(w) };
    }
    false
}

fn rect(w: Rid) -> (f32, f32, f32, f32) {
    let (mut x, mut y, mut wd, mut h) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(w, &mut x, &mut y, &mut wd, &mut h) };
    (x, y, wd, h)
}

/// The rows of `kind` in `list`, top to bottom: (card, data, y, height).
fn rows_in(list: Rid, kind: &str) -> Vec<(Rid, String, f32, f32)> {
    let mut v: Vec<(Rid, String, f32, f32)> = REG.with(|r| {
        r.borrow()
            .iter()
            .filter(|(w, (k, _))| k == kind && unsafe { Rwidget_is_valid(**w) } != 0 && is_inside(**w, list))
            .map(|(w, (_, d))| {
                let (_, y, _, h) = rect(*w);
                (*w, d.clone(), y, h)
            })
            .collect()
    });
    v.sort_by(|a, b| a.2.partial_cmp(&b.2).unwrap_or(std::cmp::Ordering::Equal));
    v
}

/// The direct child of `list` that holds `w`.
fn child_of(list: Rid, w: Rid) -> Option<(Rid, i32)> {
    let mut cur = w;
    for _ in 0..40 {
        let p = unsafe { Rwidget_get_parent(cur) };
        if p == R_INVALID_ID {
            return None;
        }
        if p == list {
            let n = unsafe { Rwidget_get_child_count(list) };
            return (0..n).find(|i| unsafe { Rwidget_get_child(list, *i) } == cur).map(|i| (cur, i));
        }
        cur = p;
    }
    None
}

type MoveFn = Box<dyn Fn(String, Option<String>)>;
struct Reorder {
    kind: String,
    on_move: MoveFn,
    /// files dropped on the list too (the deepest drop target takes every drop)
    files: Option<*mut c_void>,
}

unsafe extern "C" fn reorder_drop(list: Rid, e: *const RDropEvent, data: *mut c_void) -> i32 {
    let e = &*e;
    let r = &*(data as *const Reorder);
    if e.drag_type.is_null() || text(e.drag_type) != r.kind {
        return match r.files {
            Some(f) => files_drop(list, e, f),
            None => 0,
        };
    }
    if e.phase == R_DROP_LEAVE {
        remove_mark();
        return 0;
    }
    let rows = rows_in(list, &r.kind);
    let before = rows.iter().find(|row| e.y < row.2 + row.3 / 2.0).map(|row| (row.0, row.1.clone()));
    if e.phase == R_DROP_DROPPED {
        remove_mark();
        let dragged = text(e.text);
        let target = before.map(|b| b.1);
        if target.as_deref() != Some(dragged.as_str()) {
            let f = &r.on_move;
            f(dragged, target);
        }
        return 1;
    }
    // where it would land: a line before that row (or after the last one)
    let anchor = before.as_ref().map(|b| b.0).or_else(|| rows.last().map(|l| l.0));
    if let Some((child, i)) = anchor.and_then(|a| child_of(list, a)) {
        let at = if before.is_some() { i } else { i + 1 };
        let mark = MARK.with(|m| *m.borrow());
        let mark = if mark != R_INVALID_ID && Rwidget_is_valid(mark) != 0 && Rwidget_get_parent(mark) == list {
            mark
        } else {
            remove_mark();
            let m = widget_from_xml(r##"<Border Background="#3B82F6" CornerRadius="2" Height="3"/>"##);
            MARK.with(|x| *x.borrow_mut() = m);
            m
        };
        let _ = child;
        // (the line itself counts as a child: inserting it after where it is moves it one too far)
        let n = Rwidget_get_child_count(list);
        let cur = (0..n).find(|k| Rwidget_get_child(list, *k) == mark);
        let at = match cur {
            Some(c) if c < at => at - 1,
            _ => at,
        };
        if cur != Some(at) {
            if cur.is_some() {
                Rwidget_remove_child(list, mark);
            }
            Rwidget_insert_child(list, mark, at);
        }
    }
    1
}

unsafe extern "C" fn reorder_free(_w: Rid, data: *mut c_void) {
    let r = Box::from_raw(data as *mut Reorder);
    if let Some(f) = r.files {
        drop(Box::from_raw(f as *mut Files));
    }
}

/// `list` (a VBox of rows given `Row::drag(kind, ..)`) takes its rows dropped on it: `on_move(dragged, before)`,
/// `before` the data of the row it goes before (None: at the end). A blue line shows where it lands.
#[allow(dead_code)]
pub fn reorder_list(list: Rid, kind: &str, on_move: impl Fn(String, Option<String>) + 'static) {
    if list == R_INVALID_ID {
        return;
    }
    let data = Box::into_raw(Box::new(Reorder { kind: kind.into(), on_move: Box::new(on_move), files: None })) as *mut c_void;
    unsafe {
        Rwidget_set_drop_callback(list, Some(reorder_drop), data);
        Rwidget_set_destroy_callback(list, Some(reorder_free), data);
    }
}

/// `reorder_list`, and the list also takes files as `file_target` does.
pub fn reorder_list_and_files(list: Rid, kind: &str, on_move: impl Fn(String, Option<String>) + 'static, accept: impl Fn(&str) -> bool + 'static, on_drop: impl Fn(Vec<String>, f32, f32) + 'static) {
    if list == R_INVALID_ID {
        return;
    }
    let files = Box::into_raw(Box::new(Files { accept: Box::new(accept), on_drop: Box::new(on_drop) })) as *mut c_void;
    let data = Box::into_raw(Box::new(Reorder { kind: kind.into(), on_move: Box::new(on_move), files: Some(files) })) as *mut c_void;
    unsafe {
        Rwidget_set_drop_callback(list, Some(reorder_drop), data);
        Rwidget_set_destroy_callback(list, Some(reorder_free), data);
    }
}

// ---------- files dropped ----------

type FilesFn = Box<dyn Fn(Vec<String>, f32, f32)>;
type AcceptFn = Box<dyn Fn(&str) -> bool>;
struct Files {
    accept: AcceptFn,
    on_drop: FilesFn,
}

/// The paths of a drop: files from the desktop, or a drag of the app's own file trees (its data: paths, one per line).
unsafe fn dropped_paths(e: &RDropEvent) -> Vec<String> {
    let mut out = Vec::new();
    if !e.paths.is_null() {
        for i in 0..e.path_count.max(0) {
            let p = *e.paths.add(i as usize);
            if !p.is_null() {
                out.push(text(p));
            }
        }
    }
    if out.is_empty() && !e.text.is_null() {
        for l in text(e.text).lines() {
            let l = l.trim();
            let l = l.strip_prefix("file://").unwrap_or(l);
            if l.starts_with('/') {
                out.push(l.to_string());
            }
        }
    }
    out
}

unsafe extern "C" fn files_drop(_w: Rid, e: *const RDropEvent, data: *mut c_void) -> i32 {
    let e = &*e;
    let f = &*(data as *const Files);
    // the app's own drags: only those of its file trees carry paths
    if !e.drag_type.is_null() && !text(e.drag_type).starts_with("nx-files") {
        return 0;
    }
    if e.phase != R_DROP_DROPPED {
        // before the drop the paths are not known (a desktop drag): accept, and check them on the drop
        let known = dropped_paths(e);
        return (known.is_empty() || known.iter().any(|p| (f.accept)(p))) as i32;
    }
    let paths: Vec<String> = dropped_paths(e).into_iter().filter(|p| (f.accept)(p)).collect();
    if paths.is_empty() {
        crate::views::toast_error("Nothing here takes that file.");
        return 0;
    }
    // after the drop (a dialog may open); the target may be gone by then
    let (x, y) = (e.x, e.y);
    let (ptr, target) = (data as usize, _w);
    rt::later(0.0, move || {
        if Rwidget_is_valid(target) != 0 {
            let f = &*(ptr as *const Files);
            (f.on_drop)(paths, x, y);
        }
    });
    1
}

unsafe extern "C" fn files_free(_w: Rid, data: *mut c_void) {
    drop(Box::from_raw(data as *mut Files));
}

/// `target` takes files dropped from the desktop or from the app's file trees: `accept(path)` says which paths it
/// takes (by extension…), `on_drop(paths, x, y)` gets them after the drop.
pub fn file_target(target: Rid, accept: impl Fn(&str) -> bool + 'static, on_drop: impl Fn(Vec<String>, f32, f32) + 'static) {
    if target == R_INVALID_ID {
        return;
    }
    let data = Box::into_raw(Box::new(Files { accept: Box::new(accept), on_drop: Box::new(on_drop) })) as *mut c_void;
    unsafe {
        Rwidget_set_drop_callback(target, Some(files_drop), data);
        Rwidget_set_destroy_callback(target, Some(files_free), data);
    }
}

/// `file_target` for a widget that keeps its own destroy callback (the root of a menu, which lives as long as the app):
/// the closures are not freed with it.
pub fn file_target_keep(target: Rid, accept: impl Fn(&str) -> bool + 'static, on_drop: impl Fn(Vec<String>, f32, f32) + 'static) {
    if target == R_INVALID_ID {
        return;
    }
    let data = Box::into_raw(Box::new(Files { accept: Box::new(accept), on_drop: Box::new(on_drop) })) as *mut c_void;
    unsafe { Rwidget_set_drop_callback(target, Some(files_drop), data) };
}

/// True for a path whose extension is one of `exts` (lower case, without the dot).
pub fn has_ext(path: &str, exts: &[&str]) -> bool {
    let e = std::path::Path::new(path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    exts.contains(&e.as_str())
}

/// The text of a dropped file (refused above 8 MB, or when it is not text).
pub fn read_text(path: &str) -> Result<String, String> {
    let meta = crate::os::fs::metadata(path).map_err(|e| format!("{path}: {e}"))?;
    if meta.nx_is_dir() {
        return Err(format!("{path} is a folder."));
    }
    if meta.len() > 8 * 1024 * 1024 {
        return Err(format!("{path} is too large ({} MB).", meta.len() / 1024 / 1024));
    }
    let bytes = crate::os::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    String::from_utf8(bytes).map_err(|_| format!("{path} is not a text file."))
}

// ---------- renaming in place ----------

struct Rename {
    content: Rid,
    input: Rid,
    save: Box<dyn Fn(String)>,
    current: String,
}

unsafe extern "C" fn rename_committed(_w: Rid, t: *const std::os::raw::c_char, data: *mut c_void) {
    let r = &*(data as *const Rename);
    let value = text(t).trim().to_string();
    let content = r.content;
    if !value.is_empty() && value != r.current {
        (r.save)(value);
    }
    if Rwidget_is_valid(content) != 0 {
        Rpopup_close(content, 1);
    }
}

unsafe extern "C" fn rename_closed(content: Rid, _result: i32, data: *mut c_void) {
    let r = Box::from_raw(data as *mut Rename);
    let _ = r.input;
    // the popup keeps its content: it goes once the popup is closed
    rt::later(0.0, move || {
        if Rwidget_is_valid(content) != 0 {
            Rwidget_destroy(content);
        }
        drop(r);
    });
}

/// A field over the name at x, y (window coordinates) to rename it: Enter saves (`save` gets the new name, trimmed,
/// when it changed), Escape or a click elsewhere cancels.
pub fn rename_at(x: f32, y: f32, width: f32, current: &str, save: impl Fn(String) + 'static) {
    let width = width.clamp(160.0, 420.0);
    let content = widget_from_xml(&format!(
        r#"<Border Class="card" Padding="4" Width="{width}" Shadow="14,0,4"><TextInput Name="lively.rename" Text="{}" Tooltip="Enter saves, Esc cancels"/></Border>"#,
        ui::esc(current)
    ));
    let input = ui::find(content, "lively.rename");
    let data = Box::into_raw(Box::new(Rename { content, input, save: Box::new(save), current: current.to_string() })) as *mut c_void;
    unsafe {
        Rtext_input_set_committed_callback(input, Some(rename_committed), data);
        Rpopup_open(app::window(), content, x, y, Some(rename_closed), data);
        Rwidget_focus(input);
        Rtext_input_select_all(input);
    }
}

/// Renames in place over a label (its bounds give where the field goes).
pub fn rename_label(label: Rid, current: &str, save: impl Fn(String) + 'static) {
    if label == R_INVALID_ID || unsafe { Rwidget_is_valid(label) } == 0 {
        return rename_at_pointer(current, save);
    }
    let (x, y, w, _) = rect(label);
    if w <= 0.0 {
        return rename_at_pointer(current, save);
    }
    rename_at(x - 6.0, y - 6.0, w + 60.0, current, save);
}

/// Renames in place at the pointer (a row of a tree, from its menu or a double click).
pub fn rename_at_pointer(current: &str, save: impl Fn(String) + 'static) {
    let (mut x, mut y) = (0.0f32, 0.0f32);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    rename_at((x - 40.0).max(4.0), (y - 16.0).max(4.0), 260.0, current, save);
}

// ---------- double clicks on trees and tabs ----------

#[allow(dead_code)]
type DblFn = Box<dyn Fn(f32, f32, f32, f32) -> bool>;

#[allow(dead_code)]
unsafe extern "C" fn dbl_event(_w: Rid, e: *const REvent, data: *mut c_void) -> i32 {
    let e = &*e;
    if e.type_ == R_EVENT_MOUSE_DOWN && e.button == R_MOUSE_LEFT && e.clicks == 2 {
        let f = &*(data as *const DblFn);
        return f(e.local_x, e.local_y, e.x, e.y) as i32;
    }
    0
}

#[allow(dead_code)]
unsafe extern "C" fn dbl_free(_w: Rid, data: *mut c_void) {
    drop(Box::from_raw(data as *mut DblFn));
}

/// A double click on `widget` (a tree, a tab view): `f(local_x, local_y, x, y)` returns true when it took it (the
/// widget then does not see the click). Replaces an event callback the widget had.
#[allow(dead_code)]
pub fn on_double_click(widget: Rid, f: impl Fn(f32, f32, f32, f32) -> bool + 'static) {
    if widget == R_INVALID_ID {
        return;
    }
    let data = Box::into_raw(Box::new(Box::new(f) as DblFn)) as *mut c_void;
    unsafe {
        Rwidget_set_event_callback(widget, Some(dbl_event), data);
        Rwidget_set_destroy_callback(widget, Some(dbl_free), data);
    }
}

/// A double click on the tab strip of `tabs` (the first click made that tab the active one): `f(active index)`.
/// (Only clicks on the strip itself: those inside a tab's content are left alone.)
pub fn on_tab_double_click(tabs: Rid, f: impl Fn(i32) + 'static) {
    on_event(tabs, move |e| {
        if e.type_ != R_EVENT_MOUSE_DOWN || e.button != R_MOUSE_LEFT || e.clicks != 2 || e.target != tabs || e.local_y > 44.0 {
            return false;
        }
        let i = unsafe { Rtab_view_get_active(tabs) };
        if i < 0 {
            return false;
        }
        f(i);
        true
    });
}

// ---------- trees: rename by clicking the selected row again, or F2 ----------

thread_local! {
    /// per tree: the number of the last click (a later click or a double click cancels a pending rename)
    static SLOW: RefCell<HashMap<Rid, u64>> = RefCell::new(HashMap::new());
}

/// For the event callback of a tree whose double click opens its rows: a click on the row that is already selected
/// (not part of a double click) renames it in place after a moment, as in a file manager; F2 renames the selected
/// row. `rename(item, x, y)` gets the row and where the field goes (x, y: window). Returns true when it took the event.
pub fn tree_rename_event(tree: Rid, e: &REvent, rename: Rc<dyn Fn(Rid, f32, f32)>) -> bool {
    let bump = || {
        SLOW.with(|m| {
            let mut m = m.borrow_mut();
            let n = m.entry(tree).or_insert(0);
            *n += 1;
            *n
        })
    };
    match e.type_ {
        R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_LEFT => {
            let gen = bump();
            if e.clicks != 1 {
                return false;
            }
            let item = unsafe { Rtree_view_get_item_at(tree, e.local_x, e.local_y) };
            let selected = unsafe { Rtree_view_get_selected_item(tree) };
            if item == R_INVALID_ID || item != selected {
                return false;
            }
            let (x, y) = (e.x, e.y);
            rt::later(0.6, move || {
                let still = SLOW.with(|m| m.borrow().get(&tree).copied()) == Some(gen);
                if still && unsafe { Rwidget_is_valid(tree) } != 0 && unsafe { Rtree_view_get_selected_item(tree) } == item {
                    rename(item, x, y);
                }
            });
            false
        }
        R_EVENT_KEY_DOWN if e.key == R_KEY_F2 => {
            let item = unsafe { Rtree_view_get_selected_item(tree) };
            if item == R_INVALID_ID {
                return false;
            }
            let (mut x, mut y, mut _w, mut _h) = (0.0, 0.0, 0.0, 0.0);
            unsafe { Rwidget_get_rect(tree, &mut x, &mut y, &mut _w, &mut _h) };
            let (mut mx, mut my) = (0.0f32, 0.0f32);
            unsafe { Rwindow_get_mouse_position(app::window(), &mut mx, &mut my) };
            // (the row is not known on screen: near the pointer when it is over the tree, else the tree's top)
            let inside = mx >= x && my >= y && mx <= x + _w && my <= y + _h;
            let (px, py) = if inside { (mx, my) } else { (x + 40.0, y + 30.0) };
            rt::later(0.0, move || rename(item, px, py));
            true
        }
        _ => false,
    }
}

/// Where the rename field of a tree row goes, from the click.
pub fn rename_tree_at(x: f32, y: f32, current: &str, save: impl Fn(String) + 'static) {
    rename_at((x - 60.0).max(4.0), (y - 17.0).max(4.0), 280.0, current, save);
}

type EvFn = Box<dyn Fn(&REvent) -> bool>;
unsafe extern "C" fn ev_cb(_w: Rid, e: *const REvent, data: *mut c_void) -> i32 {
    (*(data as *const EvFn))(&*e) as i32
}
unsafe extern "C" fn ev_free(_w: Rid, data: *mut c_void) {
    drop(Box::from_raw(data as *mut EvFn));
}

/// The raw input of a widget (its children's too, as they bubble up): `f` returns true to take the event. Replaces an
/// event callback the widget had; freed with the widget.
pub fn on_event(widget: Rid, f: impl Fn(&REvent) -> bool + 'static) {
    if widget == R_INVALID_ID {
        return;
    }
    let data = Box::into_raw(Box::new(Box::new(f) as EvFn)) as *mut c_void;
    unsafe {
        Rwidget_set_event_callback(widget, Some(ev_cb), data);
        Rwidget_set_destroy_callback(widget, Some(ev_free), data);
    }
}

// ---------- the saved order of a list ----------

/// The order the user gave a list (ids), kept in the setting `key`.
pub fn order(key: &str) -> Vec<String> {
    app::with(|a| a.store.setting(key)).and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())).unwrap_or_default()
}

/// Sorts `items` by the saved order; the ones not in it keep their place after them (their order as given).
#[allow(dead_code)] // (the menus sort through views::sort now)
pub fn sort_by_order<T>(key: &str, items: &mut [T], id: impl Fn(&T) -> String) {
    let o = order(key);
    if o.is_empty() {
        return;
    }
    let pos: HashMap<&str, usize> = o.iter().enumerate().map(|(i, s)| (s.as_str(), i)).collect();
    items.sort_by_key(|t| pos.get(id(t).as_str()).copied().unwrap_or(usize::MAX));
}

/// Moves `id` before `before` (None: to the end) in `ids`.
pub fn moved(ids: &[String], id: &str, before: Option<&str>) -> Vec<String> {
    if before == Some(id) {
        return ids.to_vec();
    }
    let mut v: Vec<String> = ids.iter().filter(|x| *x != id).cloned().collect();
    let at = before.and_then(|b| v.iter().position(|x| x == b)).unwrap_or(v.len());
    v.insert(at, id.to_string());
    v
}

/// Saves the order after a move: `shown` is the list as it is shown now.
pub fn save_move(key: &str, shown: &[String], id: &str, before: Option<&str>) {
    let v = moved(shown, id, before);
    app::with(|a| a.store.set_setting(key, &Value::Array(v.into_iter().map(Value::String).collect())));
}

/// Drops the saved order (sorting by name again).
#[allow(dead_code)]
pub fn clear_order(key: &str) {
    app::with(|a| a.store.set_setting(key, &json!([])));
}

/// `motion::busy` for a button that may be started again while it works (Enter in a field, a refresh timer): None
/// when it is already busy (a second spinner would keep the first one's text as its label).
pub fn busy(button: Rid, working: &str) -> Option<crate::views::motion::Busy> {
    if button == R_INVALID_ID || unsafe { Rwidget_is_valid(button) } == 0 || unsafe { Rwidget_is_enabled(button) } == 0 {
        return None;
    }
    Some(crate::views::motion::busy(button, working))
}

/// Ends a busy button started with `busy`.
pub fn done(b: Option<crate::views::motion::Busy>, ok: bool) {
    if let Some(b) = b {
        b.done(ok);
    }
}

/// "Name (Ctrl+S)": the tooltip of a button with its shortcut.
#[allow(dead_code)]
pub fn tip(text: &str, keys: &str) -> String {
    format!("{text} ({keys})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_in_a_list() {
        let ids: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        assert_eq!(moved(&ids, "d", Some("b")), ["a", "d", "b", "c"]);
        assert_eq!(moved(&ids, "a", None), ["b", "c", "d", "a"]);
        assert_eq!(moved(&ids, "a", Some("c")), ["b", "a", "c", "d"]);
        assert_eq!(moved(&ids, "c", Some("c")), ["a", "b", "c", "d"]);
        assert_eq!(moved(&ids, "x", Some("a")), ["x", "a", "b", "c", "d"]);
    }

    #[test]
    fn extensions() {
        assert!(has_ext("/tmp/q.SQL", &["sql"]));
        assert!(!has_ext("/tmp/q.sqlx", &["sql"]));
        assert!(has_ext("a.yaml", &["yml", "yaml"]));
    }
}
