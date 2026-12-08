//! UI pieces the Linux menus share: work on a host off the UI thread (asking for sudo when it is needed), dialogs
//! that stay open while they work, a text viewer, tables with virtual rows, combo boxes, status colours.
use super::host::{self, Error, Host};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_void, CString};
use std::os::raw::{c_char, c_int};
use std::sync::Arc;

// ---------- work on a host ----------

type Job<T> = Arc<dyn Fn(&Host) -> host::Result<T> + Send + Sync>;

/// Runs `job` on the connected host `id` off the UI thread, then `done` on it. When the job needs sudo, the password
/// is asked for (up to three times) and the job runs again.
pub fn task<T: Send + 'static>(id: &str, job: impl Fn(&Host) -> host::Result<T> + Send + Sync + 'static, done: impl FnOnce(Result<T, String>) + 'static) {
    if sync_mode() {
        let r = host::require(id).and_then(|h| job(&h));
        return done(r.map_err(|e| e.to_string()));
    }
    let job: Job<T> = Arc::new(job);
    attempt(id.to_string(), job, Box::new(done), 0);
}

struct UiOnly<T>(T);
// SAFETY: the value only moves to another thread and back inside rt::post, which runs it on the UI thread again.
unsafe impl<T> Send for UiOnly<T> {}

fn attempt<T: Send + 'static>(id: String, job: Job<T>, done: Box<dyn FnOnce(Result<T, String>)>, n: u32) {
    let done = UiOnly(done);
    let j = job.clone();
    let id2 = id.clone();
    std::thread::spawn(move || {
        let result = match host::require(&id2) {
            Ok(h) => j(&h),
            Err(e) => Err(e),
        };
        rt::post(move || {
            let done = done;
            match result {
                Err(Error::NeedsSudo(msg)) if n < 3 => {
                    let id3 = id.clone();
                    ask_sudo(&id, &msg, move |ok| {
                        if ok {
                            attempt(id3, job, done.0, n + 1);
                        } else {
                            (done.0)(Err("Cancelled: this needs root.".into()));
                        }
                    });
                }
                Err(e) => (done.0)(Err(e.to_string())),
                Ok(v) => (done.0)(Ok(v)),
            }
        });
    });
}

/// Asks for the sudo password of a host until it is right or cancelled; `done(true)` when it is set.
pub fn ask_sudo(id: &str, message: &str, done: impl FnOnce(bool) + 'static) {
    let Some(h) = host::get(id) else { return done(false) };
    if h.is_local() {
        let ok = crate::sudo::ask(message);
        return done(ok);
    }
    let user = h.info.user.clone();
    let detail = format!("{message}\n\nPassword of {user}. Neximus keeps it in memory until you disconnect. It is never saved.");
    let Some(pw) = crate::views::prompt_password("sudo password", &detail) else { return done(false) };
    let done = UiOnly(Box::new(done) as Box<dyn FnOnce(bool)>);
    let id = id.to_string();
    std::thread::spawn(move || {
        let r = h.set_sudo_password(&pw);
        rt::post(move || {
            let done = done;
            match r {
                Ok(()) => (done.0)(true),
                Err(e) => ask_sudo(&id, &e, done.0),
            }
        });
    });
}

/// NEXIMUS_LINUX_SYNC=1: work runs on the UI thread at once, so a headless `--test` run draws real data of this
/// machine (only reading commands run that way: lists, crontab -l, /proc).
pub fn sync_mode() -> bool {
    std::env::var("NEXIMUS_LINUX_SYNC").is_ok_and(|v| v == "1")
}

// ---------- dialogs ----------

pub fn window_size() -> (f32, f32) {
    let (mut w, mut h) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut w, &mut h) };
    if w <= 0 {
        (1200.0, 800.0)
    } else {
        (w as f32, h as f32)
    }
}

/// A width that fits the window: at most `max`, and 16 px from each side on a phone.
pub fn fit_width(max: f32) -> f32 {
    max.min(window_size().0 - 32.0).max(280.0)
}

pub fn fit_height(max: f32) -> f32 {
    max.min(window_size().1 - 90.0).max(240.0)
}

/// Shows a dialog built from `xml` and waits for it to close; `wire` gets its content first (to bind its widgets).
/// Close it with `close(content, result)`.
pub fn run(xml: &str, wire: impl FnOnce(Rid)) -> i32 {
    let content = widget_from_xml(xml);
    wire(content);
    unsafe { Rdialog_run(app::window(), content) }
}

pub fn close(content: Rid, result: i32) {
    unsafe { Rdialog_close(content, result) };
}

/// A long text (status, logs, command output) in a wide dialog with an optional Refresh button that calls `refresh`
/// with the editor to fill. `follow`: a "Follow" switch that refreshes every 2 s while it is on.
pub fn show_text(title: &str, text: &str, refresh: Option<Arc<dyn Fn(Rid)>>, follow: bool) {
    let w = fit_width(980.0);
    let h = fit_height(680.0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{w}" Height="{h}">
  <VBox Spacing="10">
    <HBox Spacing="8"><Label Text="{title}" TextSize="16" Slot.Fill="1" Slot.VAlign="Center"/>{follow}</HBox>
    <TextEditor Name="lx.text" ReadOnly="true" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Slot.Fill="1"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/>{refresh}<Button Name="lx.text.close" Text="Close"/></HBox>
  </VBox>
</Border>"#,
        title = esc(title),
        follow = if follow && refresh.is_some() { r#"<Checkbox Name="lx.text.follow" Text="Follow" Style="Switch" Tooltip="Refresh every 2 s and stay at the end" Slot.VAlign="Center"/>"# } else { "" },
        refresh = if refresh.is_some() { r#"<Button Name="lx.text.refresh" Text="Refresh" Style="Primary"/>"# } else { "" },
    );
    let timer = std::rc::Rc::new(std::cell::Cell::new(R_INVALID_ID));
    let t2 = timer.clone();
    run(&xml, move |c| {
        let ed = find(c, "lx.text");
        set_editor(ed, text, false);
        on_click(find(c, "lx.text.close"), move || close(c, 0));
        if let Some(r) = refresh {
            let r2 = r.clone();
            on_click(find(c, "lx.text.refresh"), move || r2(ed));
            let fb = find(c, "lx.text.follow");
            if fb != R_INVALID_ID {
                ui::on_check(fb, move |on| {
                    FOLLOW.with(|f| f.set(on));
                    if t2.get() != R_INVALID_ID {
                        crate::rt::cancel(t2.get());
                        t2.set(R_INVALID_ID);
                    }
                    if on {
                        r(ed);
                        let r3 = r.clone();
                        t2.set(rt::every(2.0, move || {
                            r3(ed);
                            true
                        }));
                    }
                });
            }
        }
    });
    if timer.get() != R_INVALID_ID {
        crate::rt::cancel(timer.get());
    }
    FOLLOW.with(|f| f.set(false));
}

thread_local! {
    static FOLLOW: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Whether the Follow switch of the open text viewer is on.
pub fn following() -> bool {
    FOLLOW.with(|f| f.get())
}

/// Sets the text of an editor; `end`: scrolls to the last line.
pub fn set_editor(editor: Rid, text: &str, end: bool) {
    unsafe {
        Rtext_editor_set_text(editor, cstr(text).as_ptr());
        if end {
            let lines = text.lines().count() as i32;
            Rtext_editor_scroll_to_line(editor, lines.max(1) - 1);
        }
    }
}

/// A yes / no question. True for yes.
pub fn confirm(title: &str, message: &str) -> bool {
    ui::confirm(app::window(), title, message)
}

// ---------- clicks and changes as closures ----------

type ClickFn = Box<dyn Fn()>;
unsafe extern "C" fn click_cb(_w: Rid, _action: *const c_char, d: *mut c_void) {
    (*(d as *const ClickFn))()
}

thread_local! {
    static CLICKS: RefCell<HashMap<Rid, Box<ClickFn>>> = RefCell::new(HashMap::new());
    static NEXT_ACTION: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Calls `f` when the button (or check box, combo box...) fires its action. Rebinding a widget replaces the closure.
pub fn on_click(widget: Rid, f: impl Fn() + 'static) {
    if widget == R_INVALID_ID {
        return;
    }
    let n = NEXT_ACTION.with(|c| {
        c.set(c.get() + 1);
        c.get()
    });
    let name = format!("lx.click.{n}");
    let boxed: Box<ClickFn> = Box::new(Box::new(f));
    let ptr = &*boxed as *const ClickFn as *mut c_void;
    CLICKS.with(|c| c.borrow_mut().insert(widget, boxed));
    unsafe {
        Raction_bind(cstr(&name).as_ptr(), Some(click_cb), ptr);
        Rwidget_set_action(widget, cstr(&name).as_ptr());
    }
}

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ComboFn))(index)
}
pub fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

pub fn combo_set(combo: Rid, items: &[String], selected: i32) {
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

pub fn combo_get(combo: Rid) -> i32 {
    unsafe { Rcombo_box_get_selected(combo) }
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

// ---------- tables with virtual rows ----------

pub type ColorFn = Box<dyn Fn(usize, usize) -> Option<(f32, f32, f32)>>;

struct TableData {
    rows: Vec<Vec<String>>,
    color: Option<ColorFn>,
    on_sort: Option<Box<dyn Fn(i32, bool)>>,
    on_select: Option<Box<dyn Fn(i32)>>,
    on_activate: Option<Box<dyn Fn(i32)>>,
}

thread_local! {
    static TABLES: RefCell<HashMap<Rid, TableData>> = RefCell::new(HashMap::new());
    static CELL: RefCell<CString> = RefCell::new(CString::default());
}

unsafe extern "C" fn cell_text(table: Rid, row: c_int, col: c_int, _d: *mut c_void) -> *const c_char {
    let text = TABLES.with(|t| t.borrow().get(&table).and_then(|d| d.rows.get(row as usize)).and_then(|r| r.get(col as usize)).cloned()).unwrap_or_default();
    CELL.with(|c| {
        *c.borrow_mut() = cstr(&text);
        c.borrow().as_ptr()
    })
}

unsafe extern "C" fn cell_color(table: Rid, row: c_int, col: c_int, r: *mut f32, g: *mut f32, b: *mut f32, a: *mut f32, _d: *mut c_void) -> c_int {
    let c = TABLES.with(|t| t.borrow().get(&table).and_then(|d| d.color.as_ref().and_then(|f| f(row as usize, col as usize))));
    match c {
        Some((cr, cg, cb)) => {
            *r = cr;
            *g = cg;
            *b = cb;
            *a = 1.0;
            1
        }
        None => 0,
    }
}

unsafe extern "C" fn table_sort(table: Rid, col: c_int, desc: c_int, _d: *mut c_void) {
    let f = TABLES.with(|t| t.borrow_mut().get_mut(&table).and_then(|d| d.on_sort.take()));
    if let Some(f) = f {
        f(col, desc != 0);
        TABLES.with(|t| {
            if let Some(d) = t.borrow_mut().get_mut(&table) {
                d.on_sort = Some(f);
            }
        });
    }
}

unsafe extern "C" fn table_select_cb(table: Rid, row: c_int, _d: *mut c_void) {
    let f = TABLES.with(|t| t.borrow_mut().get_mut(&table).and_then(|d| d.on_select.take()));
    if let Some(f) = f {
        f(row);
        TABLES.with(|t| {
            if let Some(d) = t.borrow_mut().get_mut(&table) {
                d.on_select = Some(f);
            }
        });
    }
}

unsafe extern "C" fn table_activate(table: Rid, row: c_int, _d: *mut c_void) {
    let f = TABLES.with(|t| t.borrow_mut().get_mut(&table).and_then(|d| d.on_activate.take()));
    if let Some(f) = f {
        f(row);
        TABLES.with(|t| {
            if let Some(d) = t.borrow_mut().get_mut(&table) {
                d.on_activate = Some(f);
            }
        });
    }
}

/// Makes `table` (a `<Table>` with its `<Column>`s) virtual: its rows come from `set_rows`.
pub fn table_init(table: Rid, color: Option<ColorFn>, on_sort: Option<Box<dyn Fn(i32, bool)>>, on_select: Option<Box<dyn Fn(i32)>>, on_activate: Option<Box<dyn Fn(i32)>>) {
    TABLES.with(|t| t.borrow_mut().insert(table, TableData { rows: Vec::new(), color, on_sort, on_select, on_activate }));
    unsafe {
        Rtable_set_virtual_rows(table, 0, Some(cell_text), std::ptr::null_mut());
        Rtable_set_cell_color_callback(table, Some(cell_color), std::ptr::null_mut());
        Rtable_set_sort_callback(table, Some(table_sort), std::ptr::null_mut());
        Rtable_set_selection_changed_callback(table, Some(table_select_cb), std::ptr::null_mut());
        Rtable_set_activated_callback(table, Some(table_activate), std::ptr::null_mut());
    }
}

thread_local! {
    static COLS: RefCell<HashMap<Rid, String>> = RefCell::new(HashMap::new());
}

/// Gives a table these columns (header, width, fill share, alignment 0 left .. 1 right), when it has others.
pub fn table_columns(table: Rid, cols: &[(&str, f32, f32, f32)]) {
    let sig = cols.iter().map(|c| c.0).collect::<Vec<_>>().join("|");
    if COLS.with(|c| c.borrow().get(&table) == Some(&sig)) {
        return;
    }
    COLS.with(|c| c.borrow_mut().insert(table, sig));
    unsafe {
        Rtable_clear_columns(table);
        for (h, width, fill, align) in cols {
            let i = Rtable_add_column(table, cstr(h).as_ptr(), *width);
            Rtable_set_column_fill(table, i, *fill);
            Rtable_set_column_align(table, i, *align);
        }
    }
}

/// A window too narrow for the wide tables (a phone): they show fewer columns.
pub fn narrow() -> bool {
    window_size().0 < 760.0
}

pub fn table_set_rows(table: Rid, rows: Vec<Vec<String>>) {
    let n = rows.len() as i32;
    TABLES.with(|t| {
        if let Some(d) = t.borrow_mut().get_mut(&table) {
            d.rows = rows;
        }
    });
    unsafe {
        Rtable_set_virtual_rows(table, n, Some(cell_text), std::ptr::null_mut());
        Rwidget_invalidate(table);
    }
}

pub fn table_selected(table: Rid) -> i32 {
    unsafe { Rtable_get_selected(table) }
}

pub fn table_select(table: Rid, row: i32) {
    unsafe { Rtable_set_selected(table, row) };
}

// ---------- colours ----------

/// The status colours of the legacy page, a little darker on the light theme so they read on white.
pub fn status_rgb(kind: &str) -> (f32, f32, f32) {
    let dark = ui::app_is_dark();
    let hex = match (kind, dark) {
        ("good", true) => "#4ade80",
        ("good", false) => "#059669",
        ("bad", true) => "#f87171",
        ("bad", false) => "#e11d48",
        ("warn", true) => "#fb923c",
        ("warn", false) => "#c2410c",
        (_, true) => "#9ca3af",
        (_, false) => "#64748b",
    };
    rgb(hex)
}

pub fn status_hex(kind: &str) -> &'static str {
    match (kind, ui::app_is_dark()) {
        ("good", true) => "#4ade80",
        ("good", false) => "#059669",
        ("bad", true) => "#f87171",
        ("bad", false) => "#e11d48",
        ("warn", true) => "#fb923c",
        ("warn", false) => "#c2410c",
        (_, true) => "#9ca3af",
        (_, false) => "#64748b",
    }
}

pub fn rgb(hex: &str) -> (f32, f32, f32) {
    let h = hex.trim_start_matches('#');
    let p = |i: usize| u8::from_str_radix(h.get(i..i + 2).unwrap_or("80"), 16).unwrap_or(128) as f32 / 255.0;
    (p(0), p(2), p(4))
}

/// A two-click delete: the first click arms it (the button says "Sure?") for 3 s, the second one does it.
pub struct Armed {
    key: RefCell<Option<(String, f64)>>,
}

impl Armed {
    pub const fn new() -> Armed {
        Armed { key: RefCell::new(None) }
    }

    /// True on the second click within 3 s.
    pub fn fire(&self, key: &str) -> bool {
        let now = super::now_ms() as f64;
        let mut k = self.key.borrow_mut();
        if let Some((armed, at)) = k.as_ref() {
            if armed == key && now - at < 3000.0 {
                *k = None;
                return true;
            }
        }
        *k = Some((key.to_string(), now));
        false
    }

    pub fn is(&self, key: &str) -> bool {
        self.key.borrow().as_ref().is_some_and(|(k, at)| k == key && (super::now_ms() as f64 - at) < 3000.0)
    }
}

impl Default for Armed {
    fn default() -> Self {
        Armed::new()
    }
}
