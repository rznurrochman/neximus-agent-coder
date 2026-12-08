//! Small Raven helpers the three menus share (closures for combo boxes and widget events, the window's event hook,
//! file dialogs), next to the ones of src/ui.rs.
use raven::*;
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::raw::c_int;

fn leak<T>(v: T) -> *mut c_void {
    Box::into_raw(Box::new(v)) as *mut c_void
}

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ComboFn))(index)
}
pub fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), leak::<ComboFn>(Box::new(f))) };
}
pub fn combo_selected(combo: Rid) -> i32 {
    unsafe { Rcombo_box_get_selected(combo) }
}
pub fn set_combo(combo: Rid, index: i32) {
    unsafe { Rcombo_box_set_selected(combo, index) };
}

pub fn checked(checkbox: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(checkbox) != 0 }
}

pub fn enable(widget: Rid, on: bool) {
    unsafe { Rwidget_set_enabled(widget, on as c_int) };
}

pub fn focus(widget: Rid) {
    unsafe { Rwidget_focus(widget) };
}

/// The size of the main window, in logical units.
pub fn window_size() -> (i32, i32) {
    let (mut w, mut h) = (0, 0);
    unsafe { Rwindow_get_size(crate::app::window(), &mut w, &mut h) };
    (w, h)
}

pub fn name_of(widget: Rid) -> String {
    unsafe { text(Rwidget_get_name(widget)) }
}

pub fn parent(widget: Rid) -> Rid {
    unsafe { Rwidget_get_parent(widget) }
}

/// The first widget from `widget` up whose name starts with `prefix`, and the rest of its name.
pub fn named_ancestor(mut widget: Rid, prefix: &str) -> Option<(Rid, String)> {
    for _ in 0..40 {
        if widget == R_INVALID_ID {
            return None;
        }
        let n = name_of(widget);
        if let Some(rest) = n.strip_prefix(prefix) {
            return Some((widget, rest.to_string()));
        }
        widget = parent(widget);
    }
    None
}

/// The deepest widget of `root` under a point of the window (labels and panels too).
pub fn pick(root: Rid, x: f32, y: f32) -> Rid {
    unsafe { Rwidget_pick(root, x, y) }
}

pub fn is_text_field(widget: Rid) -> bool {
    if widget == R_INVALID_ID {
        return false;
    }
    let t = unsafe { Rwidget_get_type(widget) };
    t == R_WIDGET_TEXT_INPUT || t == R_WIDGET_TEXT_EDITOR
}

pub fn focused() -> Rid {
    unsafe { Rwindow_get_focused_widget(crate::app::window()) }
}

pub fn popups_open() -> bool {
    unsafe { Rwindow_get_popup_count(crate::app::window()) > 0 }
}

// ---------- the window's event hook, shared by the menus that need one ----------

/// A handler of the hook: true consumes the event.
type HookFn = Box<dyn Fn(&REvent) -> bool>;

thread_local! {
    static HOOKS: RefCell<Vec<std::rc::Rc<HookFn>>> = const { RefCell::new(Vec::new()) };
    static HOOKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

unsafe extern "C" fn hook_cb(_w: Rid, e: *const REvent, _d: *mut c_void) -> c_int {
    let Some(e) = e.as_ref() else { return 0 };
    let hooks: Vec<std::rc::Rc<HookFn>> = HOOKS.with(|h| h.borrow().clone());
    for h in hooks {
        if h(e) {
            return 1;
        }
    }
    0
}

/// Adds a handler to the window's event hook (it sees every input event before the widgets).
pub fn add_hook(f: impl Fn(&REvent) -> bool + 'static) {
    HOOKS.with(|h| h.borrow_mut().push(std::rc::Rc::new(Box::new(f))));
    if !HOOKED.with(|h| h.replace(true)) {
        unsafe { Rwindow_set_event_hook(crate::app::window(), Some(hook_cb), std::ptr::null_mut()) };
    }
}

/// The same, before the handlers added so far: for a handler that only watches (the Ctrl hints) and must also see
/// the keys another handler consumes.
pub fn add_hook_first(f: impl Fn(&REvent) -> bool + 'static) {
    HOOKS.with(|h| h.borrow_mut().insert(0, std::rc::Rc::new(Box::new(f))));
    if !HOOKED.with(|h| h.replace(true)) {
        unsafe { Rwindow_set_event_hook(crate::app::window(), Some(hook_cb), std::ptr::null_mut()) };
    }
}

// ---------- files ----------

/// A file to save, with the desktop's dialog. None when cancelled.
pub fn save_file(title: &str, name: &str, filter: (&str, &str), ext: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let (t, n, e, fname, fpat) = (cstr(title), cstr(name), cstr(ext), cstr(filter.0), cstr(filter.1));
        let filters = [RFileFilter { name: fname.as_ptr(), patterns: fpat.as_ptr() }];
        desc.parent = crate::app::window();
        desc.title = t.as_ptr();
        desc.file_name = n.as_ptr();
        desc.default_extension = e.as_ptr();
        desc.filters = filters.as_ptr();
        desc.filter_count = 1;
        let r = text(crate::os::dialog::Rfile_dialog_save(&desc));
        (!r.is_empty()).then_some(r)
    }
}

/// A file to open. None when cancelled.
pub fn open_file(title: &str, filter: (&str, &str)) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let (t, fname, fpat, all, allp) = (cstr(title), cstr(filter.0), cstr(filter.1), cstr("All files"), cstr("*"));
        let filters = [RFileFilter { name: fname.as_ptr(), patterns: fpat.as_ptr() }, RFileFilter { name: all.as_ptr(), patterns: allp.as_ptr() }];
        desc.parent = crate::app::window();
        desc.title = t.as_ptr();
        desc.filters = filters.as_ptr();
        desc.filter_count = 2;
        let r = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!r.is_empty()).then_some(r)
    }
}

/// "#rrggbb" -> (r, g, b) in 0..1.
pub fn rgb(hex: &str) -> (f32, f32, f32) {
    let v = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap_or(0x94a3b8);
    (((v >> 16) & 255) as f32 / 255.0, ((v >> 8) & 255) as f32 / 255.0, (v & 255) as f32 / 255.0)
}

/// "#rrggbb" of a terminal palette colour.
pub fn hex_of(c: crate::term::palette::Rgb) -> String {
    format!("#{:02x}{:02x}{:02x}", (c.0 * 255.0).round() as u8, (c.1 * 255.0).round() as u8, (c.2 * 255.0).round() as u8)
}
