//! What the SQL menu's screens share (the native counterpart of legacy/public/js/sql-api.js): work on threads,
//! dialogs with their own form and buttons, statement confirmations, context menus made of closures, formatting.
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub fn win() -> Rid {
    app::window()
}

/// A widget of the window by name.
pub fn w(name: &str) -> Rid {
    find(app::window(), name)
}

// ---------- work on threads ----------

thread_local! {
    static DONE: RefCell<HashMap<u64, Box<dyn FnOnce(Box<dyn std::any::Any + Send>)>>> = RefCell::new(HashMap::new());
    static NEXT: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn run_done(id: u64, value: Box<dyn std::any::Any + Send>) {
    let f = DONE.with(|d| d.borrow_mut().remove(&id));
    if let Some(f) = f {
        f(value);
    }
}

/// Runs `work` on a thread and `done` with its result on the UI thread.
pub fn bg<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let id = NEXT.with(|n| {
        let v = n.get();
        n.set(v + 1);
        v
    });
    DONE.with(|d| {
        d.borrow_mut().insert(
            id,
            Box::new(move |v: Box<dyn std::any::Any + Send>| {
                if let Ok(t) = v.downcast::<T>() {
                    done(*t);
                }
            }),
        )
    });
    std::thread::spawn(move || {
        let out = work();
        rt::post(move || run_done(id, Box::new(out)));
    });
}

/// Runs `work` on a thread and waits for it while the window keeps drawing (frames run meanwhile, as they do while
/// a dialog is open). For short work started from a click; long statements use `bg`.
pub fn wait<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> T {
    let done = Arc::new(AtomicBool::new(false));
    let slot: Arc<std::sync::Mutex<Option<T>>> = Arc::new(std::sync::Mutex::new(None));
    let (d2, s2) = (done.clone(), slot.clone());
    let handle = std::thread::spawn(move || {
        let v = work();
        *s2.lock().unwrap_or_else(|e| e.into_inner()) = Some(v);
        d2.store(true, Ordering::SeqCst);
        rt::post(|| {});
    });
    while !done.load(Ordering::SeqCst) {
        if unsafe { Rwait_frame(0.05) } == 0 {
            break;
        }
    }
    let _ = handle.join();
    let v = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
    v.expect("the work ended")
}

thread_local! {
    static SAVING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Held while staged changes are being saved. `wait` keeps the window alive, so a second click on Save came through
/// while the first was still on its way: the same changes then ran twice on the one connection, interleaved (rows
/// inserted twice, or the rollback of the second undoing the first, which still said "Saved").
pub struct Saving;

impl Drop for Saving {
    fn drop(&mut self) {
        SAVING.with(|s| s.set(false));
    }
}

/// None while a save is running.
pub fn saving() -> Option<Saving> {
    if SAVING.with(|s| s.replace(true)) {
        None
    } else {
        Some(Saving)
    }
}

// ---------- dialogs ----------

/// What a dialog button does.
pub enum Step {
    /// close the dialog with this result
    Close(i32),
    /// stay open, showing this error (None: no error)
    Stay(Option<String>),
}

type Handler = Rc<dyn Fn(&str, Rid) -> Step>;

thread_local! {
    static DIALOGS: RefCell<Vec<(Rid, Handler)>> = const { RefCell::new(Vec::new()) };
    static MENU: RefCell<Vec<Rc<dyn Fn()>>> = const { RefCell::new(Vec::new()) };
}

pub fn init() {
    rt::on_arg("sqld.btn", |value, _| {
        let top = DIALOGS.with(|d| d.borrow().last().cloned());
        let Some((content, handler)) = top else { return };
        if value == "cancel" {
            unsafe { Rdialog_close(content, 0) };
            return;
        }
        let err = find(content, "sqld.error");
        if err != R_INVALID_ID {
            ui::set_text(err, "");
        }
        match handler(value, content) {
            Step::Close(r) => unsafe { Rdialog_close(content, r) },
            Step::Stay(Some(e)) => {
                if err != R_INVALID_ID {
                    ui::set_text(err, &e);
                    ui::visible(err, true);
                } else {
                    crate::views::toast_error(&e);
                }
            }
            Step::Stay(None) => {}
        }
    });
    rt::on_arg("sqlmenu", |i, _| {
        let f = MENU.with(|m| m.borrow().get(i.parse::<usize>().unwrap_or(usize::MAX)).cloned());
        if let Some(f) = f {
            // after the menu has closed
            rt::later(0.0, move || f());
        }
    });
}

/// A dialog: `body` is the XML of its form, `buttons` (value, label, style) come before Cancel; a click runs
/// `handler(value, content)`. Fields are read inside the handler (the content is gone once the dialog closed).
/// Returns the result given to Step::Close (0 for Cancel / Escape).
pub fn dialog(title: &str, width: u32, body: &str, buttons: &[(&str, &str, &str)], cancel: &str, setup: impl FnOnce(Rid), handler: impl Fn(&str, Rid) -> Step + 'static) -> i32 {
    let mut bar = String::new();
    for (value, label, style) in buttons {
        let (style, class) = match *style {
            "danger" => ("Primary", " Class=\"danger\""),
            "primary" => ("Primary", ""),
            _ => ("Default", ""),
        };
        bar.push_str(&format!(r#"<Button Name="sqld.b.{}" Text="{}" Style="{style}"{class} OnClicked="sqld.btn:{}"/>"#, esc(value), esc(label), esc(value)));
    }
    if !cancel.is_empty() {
        bar.push_str(&format!(r#"<Button Text="{}" OnClicked="sqld.btn:cancel"/>"#, esc(cancel)));
    }
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}" MaxHeight="760">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    <ScrollBox Slot.Fill="1" MaxHeight="600"><VBox Spacing="8" Slot.Padding="0,0,8,0">{body}</VBox></ScrollBox>
    <Label Name="sqld.error" Class="bad" Text="" Wrap="true" Visibility="Collapsed" Selectable="true"/>
    <WrapBox Spacing="8">{bar}</WrapBox>
  </VBox>
</Border>"#,
        esc(title)
    );
    let content = widget_from_xml(&xml);
    DIALOGS.with(|d| d.borrow_mut().push((content, Rc::new(handler))));
    setup(content);
    if std::env::var_os("NEXIMUS_SQL_SELFTEST").is_some() {
        // the self-test only builds dialogs: each closes by itself
        rt::later(0.05, move || unsafe { Rdialog_close(content, 0) });
    }
    let r = unsafe { Rdialog_run(app::window(), content) };
    DIALOGS.with(|d| {
        let mut d = d.borrow_mut();
        if let Some(i) = d.iter().rposition(|(c, _)| *c == content) {
            d.remove(i);
        }
    });
    r
}

/// "These statements will run": the statements listed; true when confirmed.
pub fn confirm_statements(title: &str, intro: &str, statements: &[String], label: &str, danger: bool, note: &str) -> bool {
    let text = if statements.is_empty() { "-- nothing to change".to_string() } else { statements.iter().map(|s| format!("{};", s.trim_end().trim_end_matches(';'))).collect::<Vec<_>>().join("\n\n") };
    let body = format!(
        r#"{}<TextEditor Name="sqld.sql" Language="SQL" ReadOnly="true" Height="260" LineNumbers="false" Wrap="true"/>{}"#,
        if intro.is_empty() { String::new() } else { format!(r#"<Label Text="{}" Wrap="true"/>"#, esc(intro)) },
        if note.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(note)) }
    );
    let buttons: Vec<(&str, &str, &str)> = if statements.is_empty() { vec![] } else { vec![("yes", label, if danger { "danger" } else { "primary" })] };
    dialog(title, 620, &body, &buttons, if statements.is_empty() { "Close" } else { "Cancel" }, |c| unsafe { Rtext_editor_set_text(find(c, "sqld.sql"), cstr(&text).as_ptr()) }, |_, _| Step::Close(1)) == 1
}

/// A question with one action button.
pub fn confirm_action(title: &str, text: &str, label: &str, danger: bool) -> bool {
    let body = format!(r#"<Label Text="{}" Wrap="true"/>"#, esc(text));
    dialog(title, 460, &body, &[("yes", label, if danger { "danger" } else { "primary" })], "Cancel", |_| {}, |_, _| Step::Close(1)) == 1
}

/// Shows a long text (an error, a log) that can be selected and copied.
pub fn show_text(title: &str, text: &str) {
    let body = r#"<TextEditor Name="sqld.text" ReadOnly="true" Wrap="true" Height="320"/>"#;
    dialog(title, 620, body, &[], "Close", |c| unsafe { Rtext_editor_set_text(find(c, "sqld.text"), cstr(text).as_ptr()) }, |_, _| Step::Close(0));
}

// ---------- reading forms ----------

pub fn text_of(scope: Rid, name: &str) -> String {
    let wid = find(scope, name);
    if wid == R_INVALID_ID {
        return String::new();
    }
    ui::input_text(wid)
}

pub fn set_text_of(scope: Rid, name: &str, value: &str) {
    let wid = find(scope, name);
    if wid != R_INVALID_ID {
        ui::set_input_text(wid, value);
    }
}

pub fn checked(scope: Rid, name: &str) -> bool {
    let wid = find(scope, name);
    wid != R_INVALID_ID && unsafe { Rcheckbox_is_checked(wid) } != 0
}

pub fn set_checked(scope: Rid, name: &str, on: bool) {
    let wid = find(scope, name);
    if wid != R_INVALID_ID {
        unsafe { Rcheckbox_set_checked(wid, on as i32) };
    }
}

pub fn combo(scope: Rid, name: &str) -> i32 {
    let wid = find(scope, name);
    if wid == R_INVALID_ID {
        return -1;
    }
    unsafe { Rcombo_box_get_selected(wid) }
}

pub fn set_combo(scope: Rid, name: &str, index: i32) {
    let wid = find(scope, name);
    if wid != R_INVALID_ID {
        unsafe { Rcombo_box_set_selected(wid, index) };
    }
}

/// Replaces the items of a combo box.
pub fn fill_combo(combo: Rid, items: &[String], selected: i32) {
    unsafe {
        Rcombo_box_clear_items(combo);
        for i in items {
            Rcombo_box_add_item(combo, cstr(i).as_ptr());
        }
        if !items.is_empty() {
            Rcombo_box_set_selected(combo, selected.clamp(0, items.len() as i32 - 1));
        }
    }
}

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: i32, d: *mut std::ffi::c_void) {
    (*(d as *const ComboFn))(index)
}
/// Called when the user picks another item (the closure lives as long as the program).
pub fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut std::ffi::c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

/// `<ComboBox Items=...>` with the items escaped.
pub fn combo_xml(name: &str, items: &[&str], selected: usize, extra: &str) -> String {
    let items: Vec<String> = items.iter().map(|i| esc(&i.replace('|', "/"))).collect();
    format!(r#"<ComboBox Name="{name}" Items="{}" Selected="{selected}" {extra}/>"#, items.join("|"))
}

/// A labelled field: the label over the control.
pub fn field(label: &str, control: &str) -> String {
    format!(r#"<VBox Spacing="3"><Label Class="dim" Text="{}"/>{control}</VBox>"#, esc(label))
}

// ---------- context menus ----------

/// A menu item: a label and what it does (None: disabled), or a separator ("-").
pub type Item = (String, Option<Rc<dyn Fn()>>);

pub fn item(label: &str, f: impl Fn() + 'static) -> Item {
    (label.to_string(), Some(Rc::new(f)))
}

pub fn sep() -> Item {
    ("-".to_string(), None)
}

pub fn menu_at(x: f32, y: f32, items: Vec<Item>) {
    // no separators at the ends or twice in a row
    let mut clean: Vec<Item> = Vec::new();
    for it in items {
        if it.0 == "-" && (clean.is_empty() || clean.last().is_some_and(|l| l.0 == "-")) {
            continue;
        }
        clean.push(it);
    }
    while clean.last().is_some_and(|l| l.0 == "-") {
        clean.pop();
    }
    if clean.is_empty() {
        return;
    }
    let mut actions: Vec<(String, String)> = Vec::new();
    MENU.with(|m| {
        let mut m = m.borrow_mut();
        m.clear();
        for (label, f) in &clean {
            match f {
                Some(f) => {
                    m.push(f.clone());
                    actions.push((label.clone(), format!("sqlmenu:{}", m.len() - 1)));
                }
                None => actions.push((label.clone(), String::new())),
            }
        }
    });
    let refs: Vec<(&str, String)> = actions.iter().map(|(l, a)| (l.as_str(), a.clone())).collect();
    ui::context_menu(app::window(), x, y, &refs);
}

pub fn mouse() -> (f32, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { Rwindow_get_mouse_position(app::window(), &mut x, &mut y) };
    (x, y)
}

// ---------- files ----------

/// The desktop's save dialog. None when cancelled.
pub fn save_file(title: &str, name: &str, dir: &str) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let n = cstr(name);
        let d = cstr(dir);
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.file_name = n.as_ptr();
        if !dir.is_empty() {
            desc.directory = d.as_ptr();
        }
        let r = text(crate::os::dialog::Rfile_dialog_save(&desc));
        (!r.is_empty()).then_some(r)
    }
}

/// The desktop's open dialog. None when cancelled.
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

// ---------- text ----------

pub fn format_ms(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{:.*} s", if ms < 10_000 { 2 } else { 1 }, ms as f64 / 1000.0)
    } else {
        format!("{} min {} s", ms / 60_000, ((ms % 60_000) as f64 / 1000.0).round() as u64)
    }
}

/// 1,234,567
pub fn count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn bytes(n: u64) -> String {
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < units.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{:.1} {}", v, units[u])
    }
}

pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", count(n as u64), if n == 1 { one } else { many })
}

/// A colour #rrggbb as floats.
pub fn rgb(hex: &str) -> (f32, f32, f32) {
    let h = hex.trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("80"), 16).unwrap_or(128) as f32 / 255.0;
    (p(0), p(2), p(4))
}

/// A colour of the theme in use as #rrggbb (for a label's Color).
pub fn role_hex(role: RColorRole) -> String {
    let (r, g, b, _) = theme(role);
    format!("#{:02x}{:02x}{:02x}", (r * 255.0) as u8, (g * 255.0) as u8, (b * 255.0) as u8)
}

/// A colour of the theme in use.
pub fn theme(role: RColorRole) -> (f32, f32, f32, f32) {
    let (mut r, mut g, mut b, mut a) = (0.0, 0.0, 0.0, 1.0);
    unsafe { Rtheme_get_color(role, &mut r, &mut g, &mut b, &mut a) };
    (r, g, b, a)
}

// ---------- the SQL language of the editors ----------

pub const KEYWORDS: &str = "select from where and or not in is null like ilike between exists as on join inner left right full outer cross natural using group by order having limit offset union all distinct insert into values update set delete create alter drop table view index unique primary key foreign references constraint default check column add rename to database schema if replace temporary temp begin commit rollback transaction savepoint release start work case when then else end returning with recursive asc desc nulls first last grant revoke truncate explain analyze vacuum pragma show describe use procedure function trigger sequence declare cursor fetch execute call return returns language plpgsql do loop while for each row before after instead of cascade restrict no action collate engine auto_increment autoincrement identity generated always stored virtual comment over partition window lateral filter within ilike similar escape any some true false unknown current_date current_time current_timestamp localtime localtimestamp interval extract cast convert coalesce nullif greatest least count sum avg min max exists delimiter go top";

pub const TYPES: &str = "int integer bigint smallint tinyint mediumint serial bigserial decimal numeric real double precision float bool boolean char varchar character varying text tinytext mediumtext longtext blob tinyblob mediumblob longblob bytea binary varbinary date time timestamp timestamptz datetime year interval json jsonb uuid xml inet cidr macaddr money enum bit array point";

/// Registers the SQL language once (keywords whatever their case, -- comments, quotes).
pub fn register_sql() {
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let up = |s: &str| s.split_whitespace().map(|w| format!("{w} {}", w.to_uppercase())).collect::<Vec<_>>().join(" ");
    let name = cstr("SQL");
    let ext = cstr("sql");
    let kw = cstr(&up(KEYWORDS));
    let ty = cstr(&up(TYPES));
    let consts = cstr("NULL null TRUE true FALSE false");
    let line = cstr("--");
    let bs = cstr("/*");
    let be = cstr("*/");
    let quotes = cstr("'\"`");
    let multi = cstr("$$");
    unsafe {
        let mut desc: RLanguageDesc = std::mem::zeroed();
        desc.name = name.as_ptr();
        desc.extensions = ext.as_ptr();
        desc.keywords = kw.as_ptr();
        desc.types = ty.as_ptr();
        desc.constants = consts.as_ptr();
        desc.line_comment = line.as_ptr();
        desc.block_comment_start = bs.as_ptr();
        desc.block_comment_end = be.as_ptr();
        desc.string_quotes = quotes.as_ptr();
        desc.multiline_strings = multi.as_ptr();
        desc.flags = R_LANGUAGE_IGNORE_CASE as u32;
        Rlanguage_register(&desc);
    }
}

// ---------- offsets in a text editor ----------

/// (line, byte column) of a byte offset.
pub fn line_col(text: &str, offset: usize) -> (i32, i32) {
    let offset = offset.min(text.len());
    let before = &text[..floor_char(text, offset)];
    let line = before.matches('\n').count();
    let start = before.rfind('\n').map(|i| i + 1).unwrap_or(0);
    (line as i32, (before.len() - start) as i32)
}

/// The byte offset of (line, byte column).
pub fn offset_of(text: &str, line: i32, col: i32) -> usize {
    let mut off = 0;
    for (i, l) in text.split('\n').enumerate() {
        if i as i32 == line {
            return floor_char(text, off + (col.max(0) as usize).min(l.len()));
        }
        off += l.len() + 1;
    }
    text.len()
}

pub fn floor_char(text: &str, mut i: usize) -> usize {
    i = i.min(text.len());
    while i > 0 && !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// The first `n` characters of a text on one line.
pub fn one_line(s: &str, n: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() > n {
        format!("{}…", flat.chars().take(n).collect::<String>())
    } else {
        flat
    }
}
