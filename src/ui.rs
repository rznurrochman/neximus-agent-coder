//! Small safe helpers over the Raven C API (vendor/raven/bindings/rust).
use raven::*;

pub fn find(scope: Rid, name: &str) -> Rid {
    widget_find(scope, name)
}

pub fn set_text(widget: Rid, value: &str) {
    unsafe { Rwidget_set_attribute(widget, cstr("Text").as_ptr(), cstr(value).as_ptr()) };
}

thread_local! {
    static LAST: std::cell::RefCell<std::collections::HashMap<(Rid, &'static str), String>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// `set_attr` for a long-lived widget that a timer sets again and again (a top bar chip): only a change reaches Raven,
/// so an unchanged value draws no frame. Only for attributes that nothing but this call changes.
pub fn set_attr_changed(widget: Rid, attr: &'static str, value: &str) {
    let same = LAST.with(|l| l.borrow().get(&(widget, attr)).is_some_and(|v| v == value));
    if !same {
        LAST.with(|l| l.borrow_mut().insert((widget, attr), value.to_string()));
        set_attr(widget, attr, value);
    }
}

pub fn set_attr(widget: Rid, attr: &str, value: &str) {
    unsafe { Rwidget_set_attribute(widget, cstr(attr).as_ptr(), cstr(value).as_ptr()) };
}

pub fn clear(widget: Rid) {
    unsafe { Rwidget_clear_children(widget) };
}

pub fn add_xml(parent: Rid, xml: &str) -> Rid {
    let child = widget_from_xml(xml);
    unsafe { Rwidget_add_child(parent, child) };
    child
}

/// Text for an XML attribute or element.
pub fn esc(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

pub fn clipboard_set(text: &str) {
    unsafe { Rclipboard_set_text(cstr(text).as_ptr()) };
}

pub fn clipboard_get() -> String {
    unsafe { text(Rclipboard_get_text()) }
}

/// The file of an installed font family (fontconfig), when there is one with that exact family.
pub fn font_file(family: &str) -> Option<String> {
    let out = crate::os::process::Command::new("fc-match").args(["-f", "%{family}\n%{file}", family]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).to_string();
    let (fam, file) = s.split_once('\n')?;
    fam.split(',').any(|f| f.trim().eq_ignore_ascii_case(family)).then(|| file.trim().to_string()).filter(|f| !f.is_empty())
}

thread_local! {
    static DARK: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

pub fn set_app_dark(dark: bool) {
    DARK.with(|d| d.set(dark));
}

pub fn app_is_dark() -> bool {
    DARK.with(|d| d.get())
}

// ---------- callbacks as closures (the closure lives as long as the program; widgets here are long-lived) ----------
use std::ffi::c_void;
use std::os::raw::{c_char, c_int};

fn leak<T>(v: T) -> *mut c_void {
    Box::into_raw(Box::new(v)) as *mut c_void
}

type TreeFn = Box<dyn Fn(Rid)>;
unsafe extern "C" fn tree_cb(_t: Rid, item: Rid, d: *mut c_void) {
    (*(d as *const TreeFn))(item)
}
pub fn on_tree_select(tree: Rid, f: impl Fn(Rid) + 'static) {
    unsafe { Rtree_view_set_selection_changed_callback(tree, Some(tree_cb), leak::<TreeFn>(Box::new(f))) };
}
pub fn on_tree_activate(tree: Rid, f: impl Fn(Rid) + 'static) {
    unsafe { Rtree_view_set_activated_callback(tree, Some(tree_cb), leak::<TreeFn>(Box::new(f))) };
}
/// A branch opened or closed by the user (its arrow, a double click, Enter, Left/Right).
pub fn on_tree_expand(tree: Rid, f: impl Fn(Rid) + 'static) {
    unsafe { Rtree_view_set_expanded_callback(tree, Some(tree_cb), leak::<TreeFn>(Box::new(f))) };
}
type TreeCtxFn = Box<dyn Fn(Rid, f32, f32)>;
unsafe extern "C" fn tree_ctx_cb(_t: Rid, item: Rid, x: f32, y: f32, d: *mut c_void) {
    (*(d as *const TreeCtxFn))(item, x, y)
}
pub fn on_tree_context(tree: Rid, f: impl Fn(Rid, f32, f32) + 'static) {
    unsafe { Rtree_view_set_context_callback(tree, Some(tree_ctx_cb), leak::<TreeCtxFn>(Box::new(f))) };
}

type TextFn = Box<dyn Fn(String)>;
unsafe extern "C" fn text_cb(_w: Rid, t: *const c_char, d: *mut c_void) {
    (*(d as *const TextFn))(text(t))
}
pub fn on_text_changed(input: Rid, f: impl Fn(String) + 'static) {
    unsafe { Rtext_input_set_changed_callback(input, Some(text_cb), leak::<TextFn>(Box::new(f))) };
}
pub fn on_text_committed(input: Rid, f: impl Fn(String) + 'static) {
    unsafe { Rtext_input_set_committed_callback(input, Some(text_cb), leak::<TextFn>(Box::new(f))) };
}
pub fn input_text(input: Rid) -> String {
    unsafe { text(Rtext_input_get_text(input)) }
}
pub fn set_input_text(input: Rid, value: &str) {
    unsafe { Rtext_input_set_text(input, cstr(value).as_ptr()) };
}

type EditorFn = Box<dyn Fn()>;
unsafe extern "C" fn editor_cb(_e: Rid, d: *mut c_void) {
    (*(d as *const EditorFn))()
}
pub fn on_editor_changed(editor: Rid, f: impl Fn() + 'static) {
    unsafe { Rtext_editor_set_changed_callback(editor, Some(editor_cb), leak::<EditorFn>(Box::new(f))) };
}
/// The text of a button (its label), "" when it has another content.
pub fn text_of(button: Rid) -> String {
    unsafe {
        let label = Rwidget_get_child(button, 0);
        if label == R_INVALID_ID || Rwidget_get_type(label) != R_WIDGET_LABEL {
            return String::new();
        }
        text(Rlabel_get_text(label))
    }
}

/// Sets the whole text of a TextEditor.
pub fn set_editor_text(editor: Rid, text: &str) {
    unsafe { Rtext_editor_set_text(editor, cstr(text).as_ptr()) };
}

pub fn editor_text(editor: Rid) -> String {
    unsafe { text(Rtext_editor_get_text(editor)) }
}

type TabCloseFn = Box<dyn Fn(i32, Rid) -> bool>;
unsafe extern "C" fn tab_close_cb(_t: Rid, index: c_int, content: Rid, d: *mut c_void) -> c_int {
    (*(d as *const TabCloseFn))(index, content) as c_int
}
/// `f` returns true to let the tab close.
pub fn on_tab_close(tabs: Rid, f: impl Fn(i32, Rid) -> bool + 'static) {
    unsafe { Rtab_view_set_close_callback(tabs, Some(tab_close_cb), leak::<TabCloseFn>(Box::new(f))) };
}
type TabFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn tab_changed_cb(_t: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const TabFn))(index)
}
pub fn on_tab_changed(tabs: Rid, f: impl Fn(i32) + 'static) {
    let data = leak::<TabFn>(Box::new(f));
    TAB_FNS.with(|m| m.borrow_mut().insert(tabs, data as usize));
    unsafe { Rtab_view_set_changed_callback(tabs, Some(tab_changed_cb), data) };
}

thread_local! {
    /// the callbacks given to on_tab_changed (leaked: they live as long as the app), by tab view
    static TAB_FNS: std::cell::RefCell<std::collections::HashMap<Rid, usize>> = std::cell::RefCell::new(std::collections::HashMap::new());
}

/// Shows a tab from code as a click on it would: the callback of on_tab_changed runs too.
pub fn select_tab(tabs: Rid, index: i32) {
    unsafe { Rtab_view_set_active(tabs, index) };
    if let Some(data) = TAB_FNS.with(|m| m.borrow().get(&tabs).copied()) {
        unsafe { (*(data as *const TabFn))(index) };
    }
}

type CheckFn = Box<dyn Fn(bool)>;
unsafe extern "C" fn check_cb(_w: Rid, checked: c_int, d: *mut c_void) {
    (*(d as *const CheckFn))(checked != 0)
}
pub fn on_check(checkbox: Rid, f: impl Fn(bool) + 'static) {
    unsafe { Rcheckbox_set_changed_callback(checkbox, Some(check_cb), leak::<CheckFn>(Box::new(f))) };
}

/// A message box: returns true for OK / Yes.
pub fn confirm(window: Rid, title: &str, message: &str) -> bool {
    unsafe { Rmessage_box(window, cstr(title).as_ptr(), cstr(message).as_ptr(), R_MESSAGE_OK_CANCEL) == R_MESSAGE_RESULT_OK }
}

pub fn alert(window: Rid, title: &str, message: &str) {
    unsafe { Rmessage_box(window, cstr(title).as_ptr(), cstr(message).as_ptr(), R_MESSAGE_OK) };
}

pub fn visible(widget: Rid, shown: bool) {
    set_attr(widget, "Visibility", if shown { "Visible" } else { "Collapsed" });
}

/// Whether the widget itself is shown (not collapsed nor hidden; its parents are not looked at).
pub fn is_visible(widget: Rid) -> bool {
    widget != R_INVALID_ID && unsafe { Rwidget_get_visibility(widget) } == R_VISIBLE
}

/// A context menu at a point of the window: (label, action) items; "-" is a separator.
pub fn context_menu(window: Rid, x: f32, y: f32, items: &[(&str, String)]) {
    unsafe {
        let menu = Rwidget_create(R_WIDGET_MENU);
        for (label, action) in items {
            if *label == "-" {
                Rmenu_add_separator(menu);
                continue;
            }
            let item = Rmenu_add_item(menu, cstr(label).as_ptr());
            if action.is_empty() {
                Rwidget_set_enabled(item, 0);
            } else {
                Rwidget_set_action(item, cstr(action).as_ptr());
            }
        }
        Rmenu_open(menu, window, x, y);
    }
}

/// Fades a widget out over `seconds`, then runs `then` (which usually collapses it) and restores its opacity.
/// `cancel` stops it (and restores the opacity) when it returns true, e.g. when the widget was opened again.
pub fn fade_out(widget: Rid, seconds: f64, cancel: impl Fn() -> bool + 'static, then: impl FnOnce() + 'static) {
    let start = std::time::Instant::now();
    let mut then = Some(then);
    crate::rt::every(1.0 / 60.0, move || {
        if cancel() {
            unsafe { Rwidget_set_opacity(widget, 1.0) };
            return false;
        }
        let f = (start.elapsed().as_secs_f64() / seconds).min(1.0) as f32;
        let eased = 1.0 - (1.0 - f) * (1.0 - f);
        unsafe { Rwidget_set_opacity(widget, 1.0 - eased) };
        if f >= 1.0 {
            if let Some(t) = then.take() {
                t();
            }
            unsafe { Rwidget_set_opacity(widget, 1.0) };
            return false;
        }
        true
    });
}

/// Plays one of Raven's appear transitions on a widget now.
pub fn play(widget: Rid, transition: RTransition) {
    unsafe { Rwidget_play_transition(widget, transition, 0.0) };
}
