//! The small interactions of the Workspace, Notes, Konsole and Accounts menus: rows that are dragged to a new place,
//! files dropped on them (from the desktop or from an agent's file tree), a right-click menu, a name renamed in place
//! with a double click (Enter saves, Escape cancels), and deletions that wait for their Undo before they are final.
//!
//! The closures given to Raven here belong to their widget: they are freed when it is destroyed (a list drawn again).
use crate::app;
use crate::rt;
use crate::ui::{self, esc};
use raven::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;

/// The drag type of items of an agent's file tree (their data: the tree items' handles).
pub const TREE: &str = "nx-tree";

thread_local! {
    /// What each widget's callbacks hold, freed with the widget.
    static OWNED: RefCell<HashMap<Rid, Vec<Box<dyn FnOnce()>>>> = RefCell::new(HashMap::new());
    /// A left button pressed on a draggable row: (row, x, y) in the window.
    static PRESS: Cell<Option<(Rid, f32, f32)>> = const { Cell::new(None) };
    /// The rows a drag began from: their click must not fire on release.
    static DRAGGED: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
    /// Names being renamed in place (the lists wait before they are drawn again).
    static EDITING: Cell<u32> = const { Cell::new(0) };
}

unsafe extern "C" fn destroyed(widget: Rid, _d: *mut c_void) {
    if let Some(list) = OWNED.with(|o| o.borrow_mut().remove(&widget)) {
        for free in list {
            free();
        }
    }
}

/// Keeps `value` alive as long as `widget`; returns a pointer to it for a C callback.
fn own<T: 'static>(widget: Rid, value: T) -> *mut c_void {
    let p = Box::into_raw(Box::new(value));
    let first = OWNED.with(|o| {
        let mut o = o.borrow_mut();
        let first = !o.contains_key(&widget);
        o.entry(widget).or_default().push(Box::new(move || drop(unsafe { Box::from_raw(p) })));
        first
    });
    if first {
        unsafe { Rwidget_set_destroy_callback(widget, Some(destroyed), std::ptr::null_mut()) };
    }
    p as *mut c_void
}

type EventFn = Box<dyn Fn(&REvent) -> bool>;
unsafe extern "C" fn event_cb(_w: Rid, e: *const REvent, d: *mut c_void) -> c_int {
    (*(d as *const EventFn))(&*e) as c_int
}

/// Sees the input events of `widget` (and of its children that do not take them) first: true takes the event.
pub fn on_event(widget: Rid, f: impl Fn(&REvent) -> bool + 'static) {
    let data = own::<EventFn>(widget, Box::new(f));
    unsafe { Rwidget_set_event_callback(widget, Some(event_cb), data) };
}

/// A drag over a drop target, and what it carries.
pub struct DropEv {
    pub phase: RDropPhase,
    /// in the window, and in the target
    pub x: f32,
    pub y: f32,
    pub lx: f32,
    pub ly: f32,
    /// the files of a drop from the desktop (only known when dropped)
    pub paths: Vec<String>,
    /// dropped text, or the data of a drag inside the app
    pub text: String,
    /// the type of a drag inside the app ("" for one from the desktop)
    pub kind: String,
    pub source: Rid,
}

type DropFn = Box<dyn Fn(&DropEv) -> bool>;
unsafe extern "C" fn drop_cb(_t: Rid, e: *const RDropEvent, d: *mut c_void) -> c_int {
    let e = &*e;
    let paths = if e.paths.is_null() { Vec::new() } else { (0..e.path_count.max(0) as usize).map(|i| text(*e.paths.add(i))).collect() };
    let ev = DropEv {
        phase: e.phase,
        x: e.x,
        y: e.y,
        lx: e.local_x,
        ly: e.local_y,
        paths,
        text: if e.text.is_null() { String::new() } else { text(e.text) },
        kind: if e.drag_type.is_null() { String::new() } else { text(e.drag_type) },
        source: e.drag_source,
    };
    (*(d as *const DropFn))(&ev) as c_int
}

/// Makes `widget` a drop target: `f` returns true to accept (the target is highlighted, the drop goes there).
pub fn on_drop(widget: Rid, f: impl Fn(&DropEv) -> bool + 'static) {
    let data = own::<DropFn>(widget, Box::new(f));
    unsafe { Rwidget_set_drop_callback(widget, Some(drop_cb), data) };
}

/// The bounds of a widget in its window.
pub fn rect(widget: Rid) -> (f32, f32, f32, f32) {
    let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(widget, &mut x, &mut y, &mut w, &mut h) };
    (x, y, w, h)
}

/// Whether a point of the window is on `widget`.
pub fn hit(widget: Rid, x: f32, y: f32) -> bool {
    if widget == R_INVALID_ID {
        return false;
    }
    let (rx, ry, w, h) = rect(widget);
    x >= rx && x <= rx + w && y >= ry && y <= ry + h
}

/// The files a drop carries: from the desktop, or items of an agent's file tree.
pub fn files_of(e: &DropEv) -> Vec<String> {
    if e.kind == TREE {
        super::tree_paths(&e.text)
    } else if e.kind.is_empty() {
        let mut v = e.paths.clone();
        if v.is_empty() {
            // text/uri-list from some file managers
            v = e.text.lines().filter_map(|l| l.trim().strip_prefix("file://").map(percent_decode)).collect();
        }
        v
    } else {
        Vec::new()
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            // (on the bytes: a "%" followed by a character of several bytes is not a place a &str can be cut)
            if let Some(v) = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether a drag may carry files (from the desktop: only known on the drop).
pub fn may_carry_files(e: &DropEv) -> bool {
    e.kind == TREE || e.kind.is_empty()
}

// ---------- rows: drag to reorder, drop files, right click, double click ----------

type MenuFn = Box<dyn Fn(f32, f32)>;
type DoubleFn = Box<dyn Fn(f32, f32) -> bool>;
type ReorderFn = Box<dyn Fn(String, bool)>;
type FilesFn = Box<dyn Fn(Vec<String>, f32, f32)>;
type ClickFn = Box<dyn Fn()>;
type PressFn = Box<dyn Fn(&REvent) -> bool>;

/// A row (or a card) of a list the user orders and acts on.
pub struct Row {
    widget: Rid,
    kind: &'static str,
    id: String,
    label: String,
    horizontal: bool,
    menu: Option<MenuFn>,
    double: Option<DoubleFn>,
    reorder: Option<ReorderFn>,
    files: Option<FilesFn>,
    click: Option<ClickFn>,
    press: Option<PressFn>,
}

impl Row {
    /// `kind`: the drag type of rows of this list (a row only takes rows of its own kind); `label` follows the pointer.
    pub fn new(widget: Rid, kind: &'static str, id: &str, label: &str) -> Row {
        Row { widget, kind, id: id.to_string(), label: label.to_string(), horizontal: false, menu: None, double: None, reorder: None, files: None, click: None, press: None }
    }
    /// The rows flow left to right (cards of a grid, tabs): before / after is decided by the x of the pointer.
    pub fn horizontal(mut self) -> Row {
        self.horizontal = true;
        self
    }
    pub fn menu(mut self, f: impl Fn(f32, f32) + 'static) -> Row {
        self.menu = Some(Box::new(f));
        self
    }
    /// A double click at a point of the window: true when it was taken.
    pub fn double(mut self, f: impl Fn(f32, f32) -> bool + 'static) -> Row {
        self.double = Some(Box::new(f));
        self
    }
    /// Another row of this list dropped on this one: its id, and whether it goes after this one.
    pub fn reorder(mut self, f: impl Fn(String, bool) + 'static) -> Row {
        self.reorder = Some(Box::new(f));
        self
    }
    /// Files dropped on the row (from the desktop or an agent's file tree), with the point of the drop.
    pub fn files(mut self, f: impl Fn(Vec<String>, f32, f32) + 'static) -> Row {
        self.files = Some(Box::new(f));
        self
    }
    /// A click (released without dragging) on the row, not on one of its buttons.
    pub fn click(mut self, f: impl Fn() + 'static) -> Row {
        self.click = Some(Box::new(f));
        self
    }

    /// A left press on the row, seen first: true takes it (no click, no drag follows). For a bulk selection
    /// (src/views/bulk.rs `card_click`: while rows are selected, or with Ctrl, a click toggles the row).
    pub fn press(mut self, f: impl Fn(&REvent) -> bool + 'static) -> Row {
        self.press = Some(Box::new(f));
        self
    }

    pub fn build(self) {
        let widget = self.widget;
        if widget == R_INVALID_ID {
            return;
        }
        let row = Rc::new(self);
        let r = row.clone();
        on_event(widget, move |e| {
            let left = e.button == R_MOUSE_LEFT;
            match e.type_ {
                R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_RIGHT => {
                    if r.menu.is_some() {
                        let (x, y, rr) = (e.x, e.y, r.clone());
                        rt::later(0.0, move || (rr.menu.as_ref().unwrap())(x, y));
                        return true;
                    }
                    false
                }
                R_EVENT_MOUSE_DOWN if left && e.clicks >= 2 => {
                    PRESS.with(|p| p.set(None));
                    r.double.as_ref().is_some_and(|d| d(e.x, e.y))
                }
                R_EVENT_MOUSE_DOWN if left && r.press.as_ref().is_some_and(|f| f(e)) => {
                    PRESS.with(|p| p.set(None));
                    true
                }
                R_EVENT_MOUSE_DOWN if left => {
                    PRESS.with(|p| p.set(Some((widget, e.x, e.y))));
                    DRAGGED.with(|d| d.set(R_INVALID_ID));
                    false
                }
                R_EVENT_MOUSE_MOVE => {
                    let Some((w, x, y)) = PRESS.with(|p| p.get()) else { return false };
                    if w != widget || r.reorder.is_none() {
                        return false;
                    }
                    if unsafe { Rwindow_is_mouse_button_down(app::window(), R_MOUSE_LEFT) } == 0 {
                        PRESS.with(|p| p.set(None));
                        return false;
                    }
                    if (e.x - x).abs() + (e.y - y).abs() < 7.0 {
                        return false;
                    }
                    PRESS.with(|p| p.set(None));
                    DRAGGED.with(|d| d.set(widget));
                    unsafe { Rdrag_begin(widget, cstr(r.kind).as_ptr(), cstr(&r.id).as_ptr(), cstr(&r.label).as_ptr()) };
                    true
                }
                R_EVENT_MOUSE_UP if left => {
                    let pressed = PRESS.with(|p| p.take()).is_some_and(|(w, _, _)| w == widget);
                    let dragged = DRAGGED.with(|d| d.replace(R_INVALID_ID)) == widget;
                    if pressed && !dragged && hit(widget, e.x, e.y) {
                        if let Some(c) = r.click.as_ref() {
                            c();
                        }
                    }
                    false
                }
                _ => false,
            }
        });
        if row.reorder.is_none() && row.files.is_none() {
            return;
        }
        let r = row;
        on_drop(widget, move |e| {
            let (_, _, w, h) = rect(widget);
            if e.kind == r.kind && r.reorder.is_some() {
                if e.source == widget || e.text == r.id {
                    return false;
                }
                let after = if r.horizontal { e.lx > w / 2.0 } else { e.ly > h / 2.0 };
                match e.phase {
                    R_DROP_ENTER | R_DROP_MOVE => unsafe {
                        // a bar where the row would go
                        if r.horizontal {
                            Rdrop_set_highlight_rect(if after { (w - 3.0).max(0.0) } else { 0.0 }, 0.0, 3.0, h);
                        } else {
                            Rdrop_set_highlight_rect(0.0, if after { (h - 3.0).max(0.0) } else { 0.0 }, w, 3.0);
                        }
                    },
                    R_DROP_DROPPED => {
                        let (rr, dragged) = (r.clone(), e.text.clone());
                        rt::later(0.0, move || (rr.reorder.as_ref().unwrap())(dragged, after));
                    }
                    _ => {}
                }
                return true;
            }
            if r.files.is_some() && may_carry_files(e) {
                if e.phase == R_DROP_DROPPED {
                    let paths = files_of(e);
                    if paths.is_empty() {
                        return false;
                    }
                    let (rr, x, y) = (r.clone(), e.x, e.y);
                    rt::later(0.0, move || (rr.files.as_ref().unwrap())(paths, x, y));
                }
                return true;
            }
            false
        });
    }
}

/// A list's new order: `ids` with `dragged` moved before (or after) `over`.
pub fn moved(ids: &[String], dragged: &str, over: &str, after: bool) -> Vec<String> {
    let mut v: Vec<String> = ids.iter().filter(|x| *x != dragged).cloned().collect();
    if !ids.iter().any(|x| x == dragged) {
        return ids.to_vec();
    }
    match v.iter().position(|x| x == over) {
        Some(at) => v.insert(at + after as usize, dragged.to_string()),
        None => v.push(dragged.to_string()),
    }
    v
}

// ---------- renaming in place ----------

/// Whether a name is being edited in place (lists drawn again by a timer wait for it).
pub fn editing() -> bool {
    EDITING.with(|e| e.get() > 0)
}

/// Puts a text box over `label` (in its place) to rename it: Enter or leaving the box saves, Escape cancels.
/// `slot`: the layout attributes the box takes (those of the label, e.g. `Slot.Fill="1"`). `save` gets the new name
/// (trimmed, not empty, changed).
pub fn rename_in_place(label: Rid, current: &str, slot: &str, save: impl Fn(String) + 'static) {
    if label == R_INVALID_ID {
        return;
    }
    let parent = unsafe { Rwidget_get_parent(label) };
    if parent == R_INVALID_ID {
        return;
    }
    let n = unsafe { Rwidget_get_child_count(parent) };
    let Some(index) = (0..n).find(|i| unsafe { Rwidget_get_child(parent, *i) } == label) else { return };
    // (the Slot.* of a widget made alone are not applied: they are set once it is in its parent)
    let attrs: String = slot.split_whitespace().filter(|a| !a.starts_with("Slot.")).collect::<Vec<_>>().join(" ");
    let input = widget_from_xml(&format!(r#"<TextInput Text="{}" MaxLength="200" Tooltip="Enter saves, Escape cancels" {attrs}/>"#, esc(current)));
    unsafe {
        Rwidget_insert_child(parent, input, index);
        if slot.contains("Slot.Fill") {
            Rslot_set_fill(input, 1.0);
        }
        if slot.contains(r#"Slot.VAlign="Center""#) {
            Rslot_set_valign(input, R_VALIGN_CENTER);
        }
    }
    ui::visible(label, false);
    EDITING.with(|e| e.set(e.get() + 1));
    let done = Rc::new(Cell::new(false));
    // the box may go with its list (drawn again meanwhile): the edit ends then too
    struct Gone(Rc<Cell<bool>>);
    impl Drop for Gone {
        fn drop(&mut self) {
            if !self.0.replace(true) {
                EDITING.with(|e| e.set(e.get().saturating_sub(1)));
            }
        }
    }
    let gone = Gone(done.clone());
    let current = current.to_string();
    let save = Rc::new(save);
    let finish = Rc::new(move |keep: bool| {
        if done.replace(true) {
            return;
        }
        EDITING.with(|e| e.set(e.get().saturating_sub(1)));
        let value = ui::input_text(input).split_whitespace().collect::<Vec<_>>().join(" ");
        let changed = keep && !value.is_empty() && value != current;
        // (not inside the event of the box itself)
        let save = save.clone();
        rt::later(0.0, move || {
            if unsafe { Rwidget_is_valid(input) } != 0 {
                unsafe { Rwidget_destroy(input) };
            }
            if unsafe { Rwidget_is_valid(label) } != 0 {
                if changed {
                    ui::set_text(label, &value);
                }
                ui::visible(label, true);
            }
            if changed {
                save(value);
            }
        });
    });
    on_event(input, move |e| match (&gone, e.type_).1 {
        R_EVENT_KEY_DOWN if e.key == R_KEY_ENTER || e.key == R_KEY_KP_ENTER => {
            finish(true);
            true
        }
        R_EVENT_KEY_DOWN if e.key == R_KEY_ESCAPE => {
            finish(false);
            true
        }
        R_EVENT_FOCUS_LOST => {
            finish(true);
            false
        }
        _ => false,
    });
    unsafe {
        Rwidget_focus(input);
        Rtext_input_select_all(input);
    }
}

// ---------- undo ----------

/// A deletion shown with an Undo button: `undo` puts the thing back; `finish` (what cannot be put back: a program
/// ended, files removed) runs once the Undo is no longer offered, unless Undo was pressed.
pub fn undoable(text: &str, undo: impl FnOnce() + 'static, finish: impl FnOnce() + 'static) {
    let undone = Rc::new(Cell::new(false));
    let u = undone.clone();
    crate::views::motion::toast_undo(text, move || {
        u.set(true);
        undo();
    });
    rt::later(7.0, move || {
        if !undone.get() {
            finish();
        }
    });
}

/// The window point of the pointer (for a menu opened by a button).
pub fn mouse() -> (f32, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    (x, y)
}

// ---------- scripted checks ----------

/// NEXIMUS_LIVELY_INPUT (after NEXIMUS_LIVELY_INPUT_AT seconds, default 4): steps separated by ";":
/// "rclick:X:Y", "dbl:X:Y", "click:X:Y", "press:X:Y", "move:X:Y", "release:X:Y", "drop:X:Y:PATH|PATH",
/// "type:TEXT", "key:Enter|Escape", "shot:FILE.png" (the window's frame), "wait:SECONDS".
pub fn script() {
    let Ok(spec) = std::env::var("NEXIMUS_LIVELY_INPUT") else { return };
    let at = std::env::var("NEXIMUS_LIVELY_INPUT_AT").ok().and_then(|v| v.parse().ok()).unwrap_or(4.0);
    let steps: Vec<String> = spec.split(';').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    // the waits are slept in a thread that posts each batch of steps (a posted task wakes the loop; a timer made
    // inside a timer may not, in a menu that waits for events without a deadline)
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs_f64(at));
        let mut batch = Vec::new();
        for step in steps {
            if let Some(secs) = step.strip_prefix("wait:") {
                let b = std::mem::take(&mut batch);
                rt::post(move || run(b));
                std::thread::sleep(std::time::Duration::from_secs_f64(secs.parse().unwrap_or(0.5)));
            } else {
                batch.push(step);
            }
        }
        rt::post(move || run(batch));
    });
}

fn run(steps: Vec<String>) {
    let win = app::window();
    for step in steps.iter() {
        let parts: Vec<&str> = step.splitn(4, ':').collect();
        let num = |i: usize| parts.get(i).and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        unsafe {
            match parts[0] {
                "rclick" => {
                    Rwindow_inject_mouse_move(win, num(1), num(2));
                    Rwindow_inject_mouse_button(win, R_MOUSE_RIGHT, 1);
                    Rwindow_inject_mouse_button(win, R_MOUSE_RIGHT, 0);
                }
                "click" | "dbl" => {
                    Rwindow_inject_mouse_move(win, num(1), num(2));
                    for _ in 0..if parts[0] == "dbl" { 2 } else { 1 } {
                        Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 1);
                        Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 0);
                    }
                }
                "press" => {
                    Rwindow_inject_mouse_move(win, num(1), num(2));
                    Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 1);
                }
                "move" => Rwindow_inject_mouse_move(win, num(1), num(2)),
                "release" => {
                    Rwindow_inject_mouse_move(win, num(1), num(2));
                    Rwindow_inject_mouse_button(win, R_MOUSE_LEFT, 0);
                }
                "drop" => {
                    let paths: Vec<std::ffi::CString> = parts.get(3).unwrap_or(&"").split('|').filter(|p| !p.is_empty()).map(cstr).collect();
                    let ptrs: Vec<*const std::os::raw::c_char> = paths.iter().map(|p| p.as_ptr()).collect();
                    Rwindow_inject_drag(win, num(1), num(2), 1);
                    let took = Rwindow_inject_drop(win, num(1), num(2), ptrs.as_ptr(), ptrs.len() as i32, std::ptr::null());
                    eprintln!("lively: drop at {},{} taken: {took}", num(1), num(2));
                }
                "shot" => {
                    // the frame as drawn (not the screen: other windows may lie over this one)
                    let path = step[5..].to_string();
                    let (mut w, mut h) = (0, 0);
                    let px = Rwindow_capture(win, &mut w, &mut h);
                    if !px.is_null() {
                        let data = std::slice::from_raw_parts(px, (w.max(0) * h.max(0) * 4) as usize).to_vec();
                        Rpixels_free(px);
                        let _ = crate::os::fs::write(&path, png(&data, w as usize, h as usize));
                        eprintln!("lively: shot {path}");
                    }
                    // (the capture paints a frame outside the loop's pace: the loop waits for the window system
                    // until something is drawn again; a nudge of the pointer draws again)
                    let (mut mx, mut my) = (0.0, 0.0);
                    Rwindow_get_mouse_position(win, &mut mx, &mut my);
                    Rwindow_inject_mouse_move(win, mx + 1.0, my);
                    Rwindow_inject_mouse_move(win, mx, my);
                    Rwidget_invalidate(crate::ui::find(win, "toast"));

                }
                "type" => {
                    Rwindow_inject_key(win, R_KEY_UNKNOWN, 0, 0);
                    Rwindow_inject_text(win, cstr(&step[5..]).as_ptr());
                }
                "key" => {
                    // "key:Enter", or with modifiers "key:Ctrl+Shift+O", "key:Alt+Backslash", "key:Ctrl+Grave"
                    let spec = parts.get(1).copied().unwrap_or("");
                    let mut mods = 0u32;
                    let mut key = R_KEY_UNKNOWN;
                    for t in spec.split('+') {
                        match t {
                            "Ctrl" => mods |= R_MOD_CTRL as u32,
                            "Shift" => mods |= R_MOD_SHIFT as u32,
                            "Alt" => mods |= R_MOD_ALT as u32,
                            "Enter" => key = R_KEY_ENTER,
                            "Escape" => key = R_KEY_ESCAPE,
                            "Delete" => key = R_KEY_DELETE,
                            "Tab" => key = R_KEY_TAB,
                            "Space" => key = R_KEY_SPACE,
                            "End" => key = R_KEY_END,
                            "Right" => key = R_KEY_RIGHT,
                            "Backslash" => key = R_KEY_BACKSLASH,
                            "Grave" => key = R_KEY_GRAVE,
                            "Period" => key = R_KEY_PERIOD,
                            "F2" => key = R_KEY_F2,
                            "F12" => key = R_KEY_F12,
                            k if k.len() == 1 => key = k.to_ascii_uppercase().as_bytes()[0] as RKey,
                            _ => {}
                        }
                    }
                    Rwindow_inject_key(win, key, 1, mods);
                    Rwindow_inject_key(win, key, 0, mods);
                }
                // fires an action, as a button or a shortcut would ("act:aw.focus")
                "act" => Raction_fire(cstr(&step[4..]).as_ptr(), R_INVALID_ID),
                _ => {}
            }
        }
    }
}

/// An RGBA image as a PNG (stored, not compressed: for scripted checks only).
fn png(rgba: &[u8], w: usize, h: usize) -> Vec<u8> {
    fn crc(data: &[u8]) -> u32 {
        let mut c = 0xffff_ffffu32;
        for b in data {
            c ^= *b as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            }
        }
        !c
    }
    fn chunk(out: &mut Vec<u8>, kind: &[u8], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc(&body).to_be_bytes());
    }
    let mut raw = Vec::with_capacity((w * 4 + 1) * h);
    for row in rgba.chunks(w * 4).take(h) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let mut blocks = raw.chunks(65535).peekable();
    while let Some(b) = blocks.next() {
        z.push(blocks.peek().is_none() as u8);
        z.extend_from_slice(&(b.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(b.len() as u16)).to_le_bytes());
        z.extend_from_slice(b);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for x in &raw {
        a = (a + *x as u32) % 65521;
        b = (b + a) % 65521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&(w as u32).to_be_bytes());
    ihdr.extend_from_slice(&(h as u32).to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::moved;

    fn v(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn reorders() {
        let ids = v(&["a", "b", "c", "d"]);
        assert_eq!(moved(&ids, "a", "c", false), v(&["b", "a", "c", "d"]));
        assert_eq!(moved(&ids, "a", "c", true), v(&["b", "c", "a", "d"]));
        assert_eq!(moved(&ids, "d", "a", false), v(&["d", "a", "b", "c"]));
        assert_eq!(moved(&ids, "b", "d", true), v(&["a", "c", "d", "b"]));
        // unknown ids change nothing / go last
        assert_eq!(moved(&ids, "x", "a", false), ids);
        assert_eq!(moved(&ids, "a", "x", false), v(&["b", "c", "d", "a"]));
    }

    #[test]
    fn decodes_uri_lists() {
        assert_eq!(super::percent_decode("/home/me/My%20File.txt"), "/home/me/My File.txt");
    }
}
