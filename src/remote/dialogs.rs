//! Dialogs and small UI pieces the SSH, SSH Keys and Files menus share (and the other menus that reach a server):
//! a dialog whose buttons call back with their value, a question with buttons and an optional field, the host key
//! question, ComboBox callbacks and the desktop's file dialogs. UI thread only.
use super::ssh::HostKey;
use crate::app;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;

type Handler = Rc<dyn Fn(&str, Rid)>;

thread_local! {
    static STACK: RefCell<Vec<(Rid, Handler)>> = const { RefCell::new(Vec::new()) };
}

/// Shows `xml` as a dialog and waits. Its buttons fire `rd:VALUE`: `handler(value, content)` runs (read the fields
/// there: the content is deleted once the dialog closes) and closes it with `close(content, n)` when it is done.
/// Returns the result given to `close` (0: Escape).
pub fn run(xml: &str, handler: impl Fn(&str, Rid) + 'static) -> i32 {
    let content = widget_from_xml(xml);
    run_content(content, handler)
}

pub fn run_content(content: Rid, handler: impl Fn(&str, Rid) + 'static) -> i32 {
    crate::rt::on_arg("rd", |value, _sender| {
        let top = STACK.with(|s| s.borrow().last().map(|(c, h)| (*c, h.clone())));
        if let Some((c, h)) = top {
            h(value, c);
        }
    });
    STACK.with(|s| s.borrow_mut().push((content, Rc::new(handler))));
    let r = unsafe { Rdialog_run(app::window(), content) };
    STACK.with(|s| {
        s.borrow_mut().retain(|(c, _)| *c != content);
    });
    r
}

/// The dialog is still on screen (a background job may update it).
pub fn is_open(content: Rid) -> bool {
    STACK.with(|s| s.borrow().iter().any(|(c, _)| *c == content))
}

pub fn close(content: Rid, result: i32) {
    unsafe { Rdialog_close(content, result) };
}

/// The width a dialog can take in the window (it fits a phone-size window).
pub fn width(desired: f32) -> f32 {
    let (mut w, mut h) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut w, &mut h) };
    if w <= 0 {
        return desired;
    }
    desired.min(w as f32 - 28.0).max(280.0)
}

/// The height a dialog can take.
pub fn height(desired: f32) -> f32 {
    let (mut w, mut h) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut w, &mut h) };
    if h <= 0 {
        return desired;
    }
    desired.min(h as f32 - 60.0).max(240.0)
}

pub struct Input<'a> {
    pub label: &'a str,
    pub value: &'a str,
    pub password: bool,
}

/// A question: `body` (plain text, may hold several lines), an optional field, and buttons (label, value, style:
/// "Primary", "danger" or ""). Cancel is always there. Returns the button's value and the field's text.
pub fn ask(title: &str, body: &str, input: Option<Input>, buttons: &[(&str, &str, &str)]) -> Option<(String, String)> {
    let field = input.as_ref().map(|i| format!(r#"<Label Class="dim" Text="{}" Wrap="true"/><TextInput Name="rd.value" Text="{}" Password="{}"/>"#, esc(i.label), esc(i.value), i.password)).unwrap_or_default();
    let buttons_xml: String = buttons
        .iter()
        .map(|(label, value, style)| match *style {
            "danger" => format!(r#"<Button Text="{}" Class="danger" Style="Primary" OnClicked="rd:{}"/>"#, esc(label), esc(value)),
            "Primary" => format!(r#"<Button Text="{}" Style="Primary" OnClicked="rd:{}"/>"#, esc(label), esc(value)),
            _ => format!(r#"<Button Text="{}" OnClicked="rd:{}"/>"#, esc(label), esc(value)),
        })
        .collect();
    let body_xml = if body.is_empty() { String::new() } else { format!(r#"<Label Text="{}" Wrap="true"/>"#, esc(body)) };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{w}">
  <VBox Spacing="10">
    <Label Text="{t}" TextSize="16"/>
    {body_xml}
    {field}
    <WrapBox Spacing="8" Slot.HAlign="Right"><Button Text="Cancel" OnClicked="rd:"/>{buttons_xml}</WrapBox>
  </VBox>
</Border>"#,
        w = width(460.0),
        t = esc(title),
    );
    let content = widget_from_xml(&xml);
    let result: Rc<RefCell<Option<(String, String)>>> = Rc::new(RefCell::new(None));
    let first = buttons.first().map(|b| b.1.to_string());
    let input_w = find(content, "rd.value");
    if input_w != R_INVALID_ID {
        let r = result.clone();
        let first = first.clone();
        ui::on_text_committed(input_w, move |text| {
            if let Some(v) = &first {
                *r.borrow_mut() = Some((v.clone(), text));
                close(content, 1);
            }
        });
        unsafe { Rwidget_focus(input_w) };
        unsafe { Rtext_input_select_all(input_w) };
    }
    let r = result.clone();
    run_content(content, move |value, c| {
        if value.is_empty() {
            return close(c, 0);
        }
        let text = if input_w != R_INVALID_ID { ui::input_text(input_w) } else { String::new() };
        if input_w != R_INVALID_ID {
            ui::set_input_text(input_w, "");
        }
        *r.borrow_mut() = Some((value.to_string(), text));
        close(c, 1);
    });
    let out = result.borrow_mut().take();
    out
}

/// "Trust this server?" with its fingerprint (or a warning when the key changed).
pub fn confirm_host_key(key: &HostKey) -> bool {
    let body = if key.changed {
        format!("WARNING: the host key of {} has changed.\nSomeone could be intercepting the connection, or the server was reinstalled. Only continue if you know why it changed.\n\n{}\n{}", key.host, key.key_type, key.fingerprint)
    } else {
        format!("This is the first connection to {}:{} from Neximus. Check that the fingerprint matches the server's before trusting it.\n\n{}\n{}", key.host, key.port, key.key_type, key.fingerprint)
    };
    let (title, label, style) = if key.changed { ("Host key changed", "Trust the new key", "danger") } else { ("Trust this server?", "Trust and connect", "Primary") };
    ask(title, &body, None, &[(label, "yes", style)]).is_some()
}

// ---------- widgets ----------

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ComboFn))(index)
}

/// Calls `f` with the new index when the ComboBox changes. (The closure lives as long as the program.)
pub fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

pub fn combo_selected(combo: Rid) -> i32 {
    unsafe { Rcombo_box_get_selected(combo) }
}

pub fn set_combo_items(combo: Rid, items: &[String], selected: i32) {
    unsafe {
        Rcombo_box_clear_items(combo);
        for i in items {
            Rcombo_box_add_item(combo, cstr(i).as_ptr());
        }
        Rcombo_box_set_selected(combo, selected);
    }
}

pub fn checked(checkbox: Rid) -> bool {
    unsafe { Rcheckbox_is_checked(checkbox) != 0 }
}

pub fn set_checked(checkbox: Rid, on: bool) {
    unsafe { Rcheckbox_set_checked(checkbox, on as i32) };
}

pub fn enable(widget: Rid, on: bool) {
    unsafe { Rwidget_set_enabled(widget, on as i32) };
}

/// A file chosen with the desktop's dialog.
pub fn open_file(title: &str, start: &str, hidden: bool) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let s = cstr(start);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.directory = s.as_ptr();
        if hidden {
            desc.flags = R_FILE_DIALOG_SHOW_HIDDEN as u32;
        }
        let path = text(crate::os::dialog::Rfile_dialog_open(&desc));
        (!path.is_empty()).then_some(path)
    }
}

/// Files chosen with the desktop's dialog (several).
pub fn open_files(title: &str, start: &str) -> Vec<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let s = cstr(start);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.directory = s.as_ptr();
        desc.flags = R_FILE_DIALOG_MULTIPLE as u32;
        let first = text(crate::os::dialog::Rfile_dialog_open(&desc));
        if first.is_empty() {
            return Vec::new();
        }
        let n = crate::os::dialog::Rfile_dialog_get_result_count();
        if n <= 1 {
            return vec![first];
        }
        (0..n).map(|i| text(crate::os::dialog::Rfile_dialog_get_result(i))).filter(|p| !p.is_empty()).collect()
    }
}

/// A path to save to, chosen with the desktop's dialog.
pub fn save_file(title: &str, start: &str, name: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let s = cstr(start);
        let n = cstr(name);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.directory = s.as_ptr();
        desc.file_name = n.as_ptr();
        let path = text(crate::os::dialog::Rfile_dialog_save(&desc));
        (!path.is_empty()).then_some(path)
    }
}

/// "#22d3ee" as 0..1 channels.
pub fn rgb(hex: &str) -> (f32, f32, f32) {
    let h = hex.trim_start_matches('#');
    if h.len() != 6 {
        return (0.13, 0.83, 0.93);
    }
    let c = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap_or(0) as f32 / 255.0;
    (c(0), c(2), c(4))
}

/// The window width (logical units).
pub fn window_width() -> f32 {
    let (mut w, mut h) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut w, &mut h) };
    w as f32
}

/// The mouse position in the window, for a context menu under the pointer.
pub fn mouse() -> (f32, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    (x, y)
}
