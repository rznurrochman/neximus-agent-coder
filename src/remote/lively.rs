//! What makes the remote menus (SSH, SSH Keys, Files, Remote Access, Docker / Podman, VMs, Kubernetes) feel alive,
//! on top of crate::views::motion: pointer hooks on cards (right-click menus, double clicks, dragging a card to
//! reorder), drop targets, in-place renaming (a text input takes the place of a label: Enter saves, Esc cancels),
//! buttons that spin while their work runs even when the list they are in is drawn again, and a saved order of ids.
//!
//! Hooks are kept by widget and freed when the widget goes, so cards drawn again and again leak nothing.
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;
use std::time::Instant;

// ---------- pointer and drop hooks ----------

type EvFn = Rc<dyn Fn(&REvent) -> bool>;
type DropFn = Rc<dyn Fn(&Drop) -> bool>;

#[derive(Default)]
struct Hooks {
    event: Option<EvFn>,
    drop: Option<DropFn>,
}

thread_local! {
    static HOOKS: RefCell<HashMap<Rid, Hooks>> = RefCell::new(HashMap::new());
}

unsafe extern "C" fn event_cb(widget: Rid, event: *const REvent, _d: *mut c_void) -> c_int {
    let f = HOOKS.with(|h| h.borrow().get(&widget).and_then(|x| x.event.clone()));
    match f {
        Some(f) => f(&*event) as c_int,
        None => 0,
    }
}

unsafe extern "C" fn destroy_cb(widget: Rid, _d: *mut c_void) {
    HOOKS.with(|h| h.borrow_mut().remove(&widget));
}

fn hooks(widget: Rid, f: impl FnOnce(&mut Hooks)) {
    let new = HOOKS.with(|h| {
        let mut h = h.borrow_mut();
        let new = !h.contains_key(&widget);
        f(h.entry(widget).or_default());
        new
    });
    if new {
        unsafe { Rwidget_set_destroy_callback(widget, Some(destroy_cb), std::ptr::null_mut()) };
    }
}

/// Sees the input events of `widget` (and those its children let through) before it; true consumes the event.
pub fn on_event(widget: Rid, f: impl Fn(&REvent) -> bool + 'static) {
    if widget == R_INVALID_ID {
        return;
    }
    hooks(widget, |h| h.event = Some(Rc::new(f)));
    unsafe { Rwidget_set_event_callback(widget, Some(event_cb), std::ptr::null_mut()) };
}

/// Like `on_event`, but the hook already on `widget` stays: `f` sees each event first, the old hook gets the events
/// `f` lets through (src/views/bulk.rs puts its row toggling on tables that have a right-click menu).
pub fn also_on_event(widget: Rid, f: impl Fn(&REvent) -> bool + 'static) {
    if widget == R_INVALID_ID {
        return;
    }
    let old = HOOKS.with(|h| h.borrow().get(&widget).and_then(|x| x.event.clone()));
    on_event(widget, move |e| f(e) || old.as_ref().is_some_and(|o| o(e)));
}

/// The name of a widget ("" when it has none).
pub fn name_of(widget: Rid) -> String {
    if widget == R_INVALID_ID {
        return String::new();
    }
    unsafe { text(Rwidget_get_name(widget)) }
}

/// The widget or its nearest ancestor (up to `stop`) whose name starts with `prefix`: (widget, rest of the name).
pub fn named_ancestor(mut widget: Rid, prefix: &str, stop: Rid) -> Option<(Rid, String)> {
    for _ in 0..24 {
        if widget == R_INVALID_ID {
            return None;
        }
        let n = name_of(widget);
        if let Some(rest) = n.strip_prefix(prefix) {
            return Some((widget, rest.to_string()));
        }
        if widget == stop {
            return None;
        }
        widget = unsafe { Rwidget_get_parent(widget) };
    }
    None
}

/// True when the event started on a button (or something inside one) below `card`: its own click, not the card's.
pub fn on_control(target: Rid, card: Rid) -> bool {
    let mut w = target;
    for _ in 0..24 {
        if w == R_INVALID_ID || w == card {
            return false;
        }
        let t = unsafe { Rwidget_get_type(w) };
        if t == R_WIDGET_BUTTON || t == R_WIDGET_TEXT_INPUT || t == R_WIDGET_CHECKBOX || t == R_WIDGET_COMBO_BOX {
            return true;
        }
        w = unsafe { Rwidget_get_parent(w) };
    }
    false
}

/// What a card does with the pointer: a menu on right click, something on a double click (given the widget clicked),
/// and, with `drag`, being dragged elsewhere (type, data, label) once the pointer moved a few units.
pub struct CardHooks {
    pub menu: Option<Rc<dyn Fn(f32, f32)>>,
    pub double: Option<Rc<dyn Fn(Rid)>>,
    pub drag: Option<(String, String, String)>,
    /// a single left click on the card itself (not on a control): true consumes it (src/views/bulk.rs toggles the
    /// row's selection this way)
    pub click: Option<Rc<dyn Fn(&REvent) -> bool>>,
}

impl CardHooks {
    pub fn new() -> CardHooks {
        CardHooks { menu: None, double: None, drag: None, click: None }
    }
    pub fn click(mut self, f: impl Fn(&REvent) -> bool + 'static) -> CardHooks {
        self.click = Some(Rc::new(f));
        self
    }
    pub fn menu(mut self, f: impl Fn(f32, f32) + 'static) -> CardHooks {
        self.menu = Some(Rc::new(f));
        self
    }
    pub fn double(mut self, f: impl Fn(Rid) + 'static) -> CardHooks {
        self.double = Some(Rc::new(f));
        self
    }
    pub fn drag(mut self, kind: &str, data: &str, label: &str) -> CardHooks {
        self.drag = Some((kind.to_string(), data.to_string(), label.to_string()));
        self
    }
}

thread_local! {
    /// the card pressed with the left button (it may be dragged): (card, x, y, (type, data, label))
    static PRESS: RefCell<Option<(Rid, f32, f32, (String, String, String))>> = const { RefCell::new(None) };
}

/// Puts the hooks on a card (a Border drawn from XML).
pub fn card(card: Rid, h: CardHooks) {
    if card == R_INVALID_ID {
        return;
    }
    unsafe { Rwidget_set_attribute(card, cstr("HitTestable").as_ptr(), cstr("true").as_ptr()) };
    on_event(card, move |e| {
        match e.type_ {
            R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_RIGHT => {
                if let Some(f) = h.menu.clone() {
                    let (x, y) = (e.x, e.y);
                    rt::later(0.0, move || f(x, y));
                    return true;
                }
            }
            R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_LEFT => {
                if on_control(e.target, card) {
                    return false;
                }
                if e.clicks >= 2 {
                    PRESS.with(|p| *p.borrow_mut() = None);
                    if let Some(f) = h.double.clone() {
                        let t = e.target;
                        rt::later(0.0, move || f(t));
                        return true;
                    }
                    return false;
                }
                if let Some(f) = h.click.clone() {
                    if f(e) {
                        return true;
                    }
                }
                PRESS.with(|p| *p.borrow_mut() = h.drag.clone().map(|d| (card, e.x, e.y, d)));
            }
            R_EVENT_MOUSE_UP => PRESS.with(|p| *p.borrow_mut() = None),
            R_EVENT_MOUSE_MOVE => {
                // the pressed card is dragged once the pointer moved a few units (the move may reach another card)
                let start = PRESS.with(|p| p.borrow().clone());
                if let Some((src, x, y, (kind, data, label))) = start {
                    let held = unsafe { Rwindow_is_mouse_button_down(e.window, R_MOUSE_LEFT) } != 0;
                    if !held || unsafe { Rwidget_is_valid(src) } == 0 {
                        PRESS.with(|p| *p.borrow_mut() = None);
                    } else if (e.x - x).abs() > 6.0 || (e.y - y).abs() > 6.0 {
                        PRESS.with(|p| *p.borrow_mut() = None);
                        unsafe { Rdrag_begin(src, cstr(&kind).as_ptr(), cstr(&data).as_ptr(), cstr(&label).as_ptr()) };
                        return true;
                    }
                }
            }
            _ => {}
        }
        false
    });
}

/// A right click on a row of a Table: the row is selected first (as a left click would, the Table has no hit test
/// of its own), then `f` opens the menu of the selected row at the pointer.
pub fn table_menu(table: Rid, f: impl Fn(f32, f32) + 'static) {
    let last_left: Rc<Cell<Option<Instant>>> = Rc::new(Cell::new(None));
    let f: Rc<dyn Fn(f32, f32)> = Rc::new(f);
    on_event(table, move |e| {
        if e.type_ != R_EVENT_MOUSE_DOWN {
            return false;
        }
        if e.button == R_MOUSE_LEFT {
            last_left.set(Some(Instant::now()));
            return false;
        }
        if e.button != R_MOUSE_RIGHT {
            return false;
        }
        let (x, y) = (e.x, e.y);
        // a left click just before already selected the row (and a second one now would count as a double click)
        let recent = last_left.get().is_some_and(|t| t.elapsed().as_secs_f32() < 0.7);
        let f = f.clone();
        rt::later(0.0, move || {
            if !recent {
                let win = app::window();
                unsafe {
                    Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 1);
                    Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 0);
                }
            }
            rt::later(0.0, move || f(x, y));
        });
        true
    });
}

thread_local! {
    static TEST_ACTIONS: Cell<bool> = const { Cell::new(false) };
}

/// For scripted checks (NEXIMUS_ACTIONS): "remote.rclick:X:Y" is a right click at a point of the window, as
/// NEXIMUS_INPUT's "click" is a left one. Bound once, by the first remote menu built.
pub fn test_actions() {
    if TEST_ACTIONS.with(|t| t.replace(true)) {
        return;
    }
    rt::on_arg("remote.rclick", |xy, _| {
        let mut it = xy.split(':').filter_map(|v| v.parse::<f32>().ok());
        let (Some(x), Some(y)) = (it.next(), it.next()) else { return };
        let win = app::window();
        unsafe {
            Rwindow_inject_mouse_move(win, x, y);
            Rwindow_inject_mouse_button(win, R_MOUSE_RIGHT, 1);
            Rwindow_inject_mouse_button(win, R_MOUSE_RIGHT, 0);
        }
    });
}

/// What a drop target is told.
pub struct Drop {
    pub phase: RDropPhase,
    pub local_x: f32,
    pub local_y: f32,
    /// files and folders from the desktop (R_DROP_DROPPED only)
    pub paths: Vec<String>,
    /// the data of a drag inside the app, or dropped text
    pub text: String,
    /// "" for what comes from other applications
    pub kind: String,
}

impl Drop {
    pub fn dropped(&self) -> bool {
        self.phase == R_DROP_DROPPED
    }
}

unsafe extern "C" fn drop_cb(target: Rid, event: *const RDropEvent, _d: *mut c_void) -> c_int {
    let e = &*event;
    let Some(f) = HOOKS.with(|h| h.borrow().get(&target).and_then(|x| x.drop.clone())) else { return 0 };
    let d = Drop {
        phase: e.phase,
        local_x: e.local_x,
        local_y: e.local_y,
        paths: if e.phase == R_DROP_DROPPED && !e.paths.is_null() { (0..e.path_count.max(0)).map(|i| text(*e.paths.add(i as usize))).filter(|p| !p.is_empty()).collect() } else { Vec::new() },
        text: if e.text.is_null() { String::new() } else { text(e.text) },
        kind: if e.drag_type.is_null() { String::new() } else { text(e.drag_type) },
    };
    f(&d) as c_int
}

/// Makes `widget` a drop target: `f` says whether the drop is welcome (and does it when `d.dropped()`).
pub fn on_drop(widget: Rid, f: impl Fn(&Drop) -> bool + 'static) {
    if widget == R_INVALID_ID {
        return;
    }
    hooks(widget, |h| h.drop = Some(Rc::new(f)));
    unsafe { Rwidget_set_drop_callback(widget, Some(drop_cb), std::ptr::null_mut()) };
}

/// The files of a desktop drop whose names end with one of `exts` (lower case, with the dot); all with `exts` empty.
pub fn files_with(paths: &[String], exts: &[&str]) -> Vec<String> {
    paths.iter().filter(|p| exts.is_empty() || exts.iter().any(|x| p.to_lowercase().ends_with(x))).cloned().collect()
}

// ---------- in-place editing ----------

thread_local! {
    static EDITING: Cell<u32> = const { Cell::new(0) };
}

/// A name is being edited in place: the menus do not draw their lists again meanwhile (it would close the editor).
pub fn editing() -> bool {
    EDITING.with(|e| e.get() > 0)
}

fn editor(input: Rid, value: &str, finish: impl Fn() + 'static, save: impl Fn(String) + 'static) {
    EDITING.with(|e| e.set(e.get() + 1));
    let done = Rc::new(Cell::new(false));
    let save: Rc<dyn Fn(String)> = Rc::new(save);
    let finish: Rc<dyn Fn()> = Rc::new(finish);
    let original = value.to_string();
    let end = {
        let (done, finish, save) = (done.clone(), finish.clone(), save.clone());
        Rc::new(move |text: Option<String>| {
            if done.replace(true) {
                return;
            }
            EDITING.with(|e| e.set(e.get().saturating_sub(1)));
            let (finish, save, original) = (finish.clone(), save.clone(), original.clone());
            // after the event that ended it (the input goes away)
            rt::later(0.0, move || {
                finish();
                if let Some(t) = text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty() && *t != original) {
                    save(t);
                }
            });
        })
    };
    let e2 = end.clone();
    ui::on_text_committed(input, move |t| e2(Some(t)));
    let e3 = end.clone();
    on_event(input, move |e| {
        match e.type_ {
            R_EVENT_KEY_DOWN if e.key == R_KEY_ESCAPE => {
                e3(None);
                true
            }
            R_EVENT_FOCUS_LOST => {
                e3(Some(ui::input_text(input)));
                false
            }
            _ => false,
        }
    });
    unsafe {
        Rwidget_focus(input);
        Rtext_input_select_all(input);
    }
}

/// Edits the text of `label` in place: a text input takes its place in its parent; Enter (or clicking elsewhere)
/// saves through `save` when the text changed and is not empty, Esc cancels. `save` usually draws the list again.
pub fn rename_label(label: Rid, value: &str, save: impl Fn(String) + 'static) {
    if label == R_INVALID_ID {
        return;
    }
    let parent = unsafe { Rwidget_get_parent(label) };
    if parent == R_INVALID_ID {
        return;
    }
    let n = unsafe { Rwidget_get_child_count(parent) };
    let index = (0..n).find(|i| unsafe { Rwidget_get_child(parent, *i) } == label).unwrap_or(n - 1);
    let input = widget_from_xml(&format!(r#"<TextInput Text="{}" MinWidth="120" Slot.Fill="1" Slot.VAlign="Center"/>"#, esc(value)));
    unsafe { Rwidget_insert_child(parent, input, index + 1) };
    ui::visible(label, false);
    editor(
        input,
        value,
        move || unsafe {
            if Rwidget_is_valid(input) != 0 {
                Rwidget_destroy(input);
            }
            if Rwidget_is_valid(label) != 0 {
                ui::visible(label, true);
            }
        },
        save,
    );
}

/// Edits a name in a text input laid over `overlay` (an Overlay) at x, y (relative to it), w wide.
pub fn rename_over(overlay: Rid, x: f32, y: f32, w: f32, value: &str, save: impl Fn(String) + 'static) {
    if overlay == R_INVALID_ID {
        return;
    }
    let input = widget_from_xml(&format!(r#"<TextInput Text="{}" Width="{}" Slot.HAlign="Left" Slot.VAlign="Top" Slot.Padding="{},{},0,0"/>"#, esc(value), w.max(120.0) as i32, x.max(0.0) as i32, y.max(0.0) as i32));
    unsafe { Rwidget_add_child(overlay, input) };
    editor(
        input,
        value,
        move || unsafe {
            if Rwidget_is_valid(input) != 0 {
                Rwidget_destroy(input);
            }
        },
        save,
    );
}

// ---------- buttons that work, by name ----------

const SPIN: [&str; 8] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧"];

struct BusyEntry {
    working: String,
    /// the text of the button when the work started (given back at the end, before `restore`)
    label: String,
    started: Instant,
    /// Some((ok, when)) once the work ended: the tick or the cross shows for a moment
    ended: Option<(bool, Instant)>,
    restore: Rc<dyn Fn()>,
}

thread_local! {
    static BUSY: RefCell<HashMap<String, BusyEntry>> = RefCell::new(HashMap::new());
    static BUSY_TIMER: Cell<bool> = const { Cell::new(false) };
    static FRAME: Cell<usize> = const { Cell::new(0) };
}

/// The button named `name` turns into a spinner and `working` until `busy_done(name, ok)`, even when the list it is
/// in is drawn again meanwhile (it is found by its name). `restore` draws its menu again at the end (the button gets
/// its real text back). Like crate::views::motion::busy, for buttons of lists that are redrawn.
pub fn busy_named(name: &str, working: &str, restore: impl Fn() + 'static) {
    let w = find(app::window(), name);
    let label = BUSY.with(|b| b.borrow().get(name).map(|e| e.label.clone())).unwrap_or_else(|| if w != R_INVALID_ID { ui::text_of(w) } else { String::new() });
    BUSY.with(|b| b.borrow_mut().insert(name.to_string(), BusyEntry { working: working.to_string(), label, started: Instant::now(), ended: None, restore: Rc::new(restore) }));
    apply_busy();
    if !BUSY_TIMER.with(|t| t.replace(true)) {
        rt::every(0.08, || {
            FRAME.with(|f| f.set(f.get() + 1));
            let more = apply_busy();
            if !more {
                BUSY_TIMER.with(|t| t.set(false));
            }
            more
        });
    }
}

/// The work of `busy_named(name, ..)` ended.
pub fn busy_done(name: &str, ok: bool) {
    BUSY.with(|b| {
        if let Some(e) = b.borrow_mut().get_mut(name) {
            e.ended = Some((ok, Instant::now()));
        }
    });
    apply_busy();
}

pub fn is_busy(name: &str) -> bool {
    BUSY.with(|b| b.borrow().get(name).is_some_and(|e| e.ended.is_none()))
}

/// Draws the busy buttons as they are now (call it after drawing a list again, so they do not blink).
/// Returns false when no button is busy any more.
pub fn apply_busy() -> bool {
    let flash = if crate::views::motion::mode() == "off" { 0.6 } else { 1.2 };
    let frame = FRAME.with(|f| f.get());
    let win = app::window();
    let mut finished: Vec<(String, String, Rc<dyn Fn()>)> = Vec::new();
    let more = BUSY.with(|b| {
        let mut b = b.borrow_mut();
        b.retain(|name, e| {
            let w = find(win, name);
            match e.ended {
                Some((_, at)) if at.elapsed().as_secs_f64() >= flash => {
                    finished.push((name.clone(), e.label.clone(), e.restore.clone()));
                    false
                }
                // a safety: nothing spins for ever
                None if e.started.elapsed().as_secs() > 900 => {
                    finished.push((name.clone(), e.label.clone(), e.restore.clone()));
                    false
                }
                Some((ok, _)) => {
                    if w != R_INVALID_ID {
                        ui::set_text(w, if ok { "\u{f00c}  Done" } else { "\u{f00d}  Failed" });
                        unsafe { Rwidget_set_enabled(w, 0) };
                    }
                    true
                }
                None => {
                    if w != R_INVALID_ID {
                        ui::set_text(w, &format!("{}  {}", SPIN[frame % SPIN.len()], e.working));
                        unsafe { Rwidget_set_enabled(w, 0) };
                    }
                    true
                }
            }
        });
        !b.is_empty()
    });
    // the button as it was, then its menu draws what is true now
    for (name, label, f) in finished {
        let w = find(win, &name);
        if w != R_INVALID_ID {
            ui::set_text(w, &label);
            unsafe { Rwidget_set_enabled(w, 1) };
        }
        f();
    }
    more
}

// ---------- a saved order ----------

/// Sorts `items` by the ids saved under the setting `key` (the ones not in it keep their order, after the others).
pub fn ordered<T>(key: &str, mut items: Vec<T>, id: impl Fn(&T) -> String) -> Vec<T> {
    let order: Vec<String> = app::with(|a| a.store.setting(key)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    if order.is_empty() {
        return items;
    }
    let pos = |x: &T| order.iter().position(|o| *o == id(x)).unwrap_or(usize::MAX);
    items.sort_by_key(|x| pos(x));
    items
}

/// Moves `moved` to the place of `target` (before it, or after it with `after`) in the order `ids`, and saves it
/// under `key`. Ids that are no longer there stay in the saved order (an Undo can bring them back at their place).
pub fn move_in_order(key: &str, ids: &[String], moved: &str, target: &str, after: bool) {
    let saved: Vec<String> = app::with(|a| a.store.setting(key)).and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default();
    let next = reorder(&saved, ids, moved, target, after);
    app::with(|a| a.store.set_setting(key, &serde_json::json!(next)));
}

/// The new order: the ids shown (in their order), with the saved ones that are not shown kept after them.
pub fn reorder(saved: &[String], shown: &[String], moved: &str, target: &str, after: bool) -> Vec<String> {
    if moved == target {
        let mut list = shown.to_vec();
        list.extend(saved.iter().filter(|s| !shown.contains(s)).cloned());
        return list;
    }
    let mut list: Vec<String> = shown.iter().filter(|x| *x != moved).cloned().collect();
    let at = list.iter().position(|x| x == target).map(|i| if after { i + 1 } else { i }).unwrap_or(list.len());
    list.insert(at.min(list.len()), moved.to_string());
    for s in saved {
        if !list.contains(s) {
            list.push(s.clone());
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: &[&str]) -> Vec<String> {
        x.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn reorder_moves_before_and_after() {
        let shown = v(&["a", "b", "c", "d"]);
        assert_eq!(reorder(&[], &shown, "d", "b", false), v(&["a", "d", "b", "c"]));
        assert_eq!(reorder(&[], &shown, "a", "c", true), v(&["b", "c", "a", "d"]));
        assert_eq!(reorder(&[], &shown, "b", "b", false), v(&["a", "b", "c", "d"]));
        // a saved id that is not shown (deleted, maybe back with Undo) is kept
        assert_eq!(reorder(&v(&["x", "a"]), &shown, "c", "a", false), v(&["c", "a", "b", "d", "x"]));
    }

    #[test]
    fn files_with_extensions() {
        let p = v(&["/a/b.ISO", "/a/c.qcow2", "/a/d.txt"]);
        assert_eq!(files_with(&p, &[".iso", ".qcow2"]), v(&["/a/b.ISO", "/a/c.qcow2"]));
        assert_eq!(files_with(&p, &[]).len(), 3);
    }
}
