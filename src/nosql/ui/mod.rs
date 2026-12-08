//! The four tabs of the Redis & MongoDB menu for the connection in use (src/views/nosql.rs owns the list and the
//! connections): the browser (rbrowser for Redis, mbrowser for MongoDB), the console, the monitor, import / export.
//! Also what they share: grids, dialogs with an editor, formatting.
pub mod console;
pub mod mbrowser;
pub mod monitor;
pub mod rbrowser;
pub mod transfer;

use crate::ui::{self, esc, find};
use crate::views::nosql as menu;
use crate::views::nosql::nscore::records::{Kind, NoConn};
use crate::views::sql::sqlcore::{Col, Value};
use crate::views::sql::sqlui::grid::{Grid, Hooks};
use crate::views::sql::sqlui::kit::{self, Step};
use raven::*;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

thread_local! {
    static KIND: Cell<Option<Kind>> = const { Cell::new(None) };
    static CONN: RefCell<String> = const { RefCell::new(String::new()) };
}

pub const TABS: [&str; 4] = ["nosql.tab-browser", "nosql.tab-console", "nosql.tab-monitor", "nosql.tab-transfer"];

pub fn w(name: &str) -> Rid {
    kit::w(name)
}

/// The connection the tabs are built for ("" for none).
pub fn conn_id() -> String {
    CONN.with(|c| c.borrow().clone())
}

pub fn kind() -> Option<Kind> {
    KIND.with(|k| k.get())
}

pub fn init() {
    console::init();
    monitor::init();
    transfer::init();
    rbrowser::init();
    mbrowser::init();
}

/// The tab in front (0 browser, 1 console, 2 monitor, 3 import / export).
pub fn active_tab() -> i32 {
    unsafe { Rtab_view_get_active(w("nosql.tabs")) }
}

pub fn show_tab(i: i32) {
    ui::select_tab(w("nosql.tabs"), i);
    shown();
}

/// The tabs for a connected connection.
pub fn build_tabs(c: &NoConn) {
    clear_tabs();
    KIND.with(|k| k.set(Some(c.kind)));
    CONN.with(|x| *x.borrow_mut() = c.id.clone());
    match c.kind {
        Kind::Redis => rbrowser::build(w(TABS[0]), c),
        Kind::Mongo => mbrowser::build(w(TABS[0]), c),
    }
    console::build(w(TABS[1]), c);
    monitor::build(w(TABS[2]), c);
    transfer::build(w(TABS[3]), c);
    shown();
}

pub fn clear_tabs() {
    monitor::stop();
    for t in TABS {
        ui::clear(w(t));
    }
    KIND.with(|k| k.set(None));
    CONN.with(|x| x.borrow_mut().clear());
    rbrowser::reset();
    mbrowser::reset();
}

/// The menu or a tab came to the front.
pub fn shown() {
    if conn_id().is_empty() {
        return;
    }
    let tab = active_tab();
    monitor::visible(tab == 2 && menu::visible());
    match tab {
        0 => match kind() {
            Some(Kind::Redis) => rbrowser::shown(),
            Some(Kind::Mongo) => mbrowser::shown(),
            None => {}
        },
        1 => console::shown(),
        3 => transfer::shown(),
        _ => {}
    }
}

pub fn hidden() {
    monitor::visible(false);
}

/// The database / collection picked in the list changed.
pub fn selection_changed() {
    if conn_id().is_empty() {
        return;
    }
    match kind() {
        Some(Kind::Redis) => rbrowser::db_changed(),
        Some(Kind::Mongo) => mbrowser::selection_changed(),
        None => {}
    }
    console::selection_changed();
    transfer::shown();
}

pub fn databases_loaded(id: &str) {
    if id == conn_id() {
        transfer::shown();
        if kind() == Some(Kind::Redis) {
            rbrowser::db_changed_label();
        }
    }
}

pub fn collections_loaded(id: &str, db: &str) {
    if id == conn_id() && kind() == Some(Kind::Mongo) {
        mbrowser::collections_loaded(db);
        transfer::shown();
    }
}

pub fn width_changed(narrow: bool) {
    rbrowser::width_changed(narrow);
    mbrowser::width_changed(narrow);
}

pub fn disconnecting(id: &str) {
    if id == conn_id() {
        monitor::stop();
    }
}

// ---------- shared pieces ----------

/// Columns named so (text).
pub fn cols(names: &[&str]) -> Vec<Col> {
    names.iter().map(|n| Col { name: n.to_string(), ..Default::default() }).collect()
}

pub fn txt(s: impl Into<String>) -> Value {
    Value::Text(s.into())
}

/// Bytes for a cell: text when they are text, escaped otherwise; cut when long.
pub fn cell(b: &[u8]) -> Value {
    let t = crate::views::nosql::nscore::resp::show_bytes(b);
    if t.chars().count() > 2000 {
        let size = t.chars().count();
        return Value::Cut { text: t.chars().take(2000).collect(), size };
    }
    Value::Text(t)
}

/// A grid in a Custom widget.
pub fn grid(widget: Rid, empty: &str) -> Rc<Grid> {
    let g = Grid::new(widget, Hooks::default());
    g.set_empty_text(empty);
    g
}

/// New rows for a grid whose first column ("#") is the row's number in the caller's list: that column is hidden
/// (the grid numbers its rows itself) but stays readable by selected_index.
pub fn set_rows(g: &Grid, head: &[&str], rows: Vec<Vec<Value>>) {
    g.set_data(cols(head), rows, None, true);
    if head.first() == Some(&"#") {
        g.hide_column(0);
    }
}

/// The row number (first column, "#") of the selected row.
pub fn selected_index(g: &Grid) -> Option<usize> {
    let (_, rows) = g.selected_rows(true);
    rows.first().and_then(|r| r.first()).and_then(|v| match v {
        Value::Int(i) => Some(*i as usize),
        other => other.full_text().parse().ok(),
    })
}

/// The row numbers of every selected row.
pub fn selected_indexes(g: &Grid) -> Vec<usize> {
    let (_, rows) = g.selected_rows(true);
    rows.iter().filter_map(|r| r.first()).filter_map(|v| match v {
        Value::Int(i) => Some(*i as usize),
        other => other.full_text().parse().ok(),
    }).collect()
}

/// A field of a form dialog.
pub struct Field {
    pub label: String,
    pub value: String,
    /// editor lines (0: a one-line input)
    pub lines: u32,
    pub language: &'static str,
    pub hint: String,
}

impl Field {
    pub fn line(label: &str, value: &str) -> Field {
        Field { label: label.into(), value: value.into(), lines: 0, language: "None", hint: String::new() }
    }
    pub fn text(label: &str, value: &str, lines: u32, language: &'static str) -> Field {
        Field { label: label.into(), value: value.into(), lines, language, hint: String::new() }
    }
    pub fn hint(mut self, h: &str) -> Field {
        self.hint = h.into();
        self
    }
}

/// A dialog of fields; `check` reads the values (in order) and returns an error to stay open, or the result.
pub fn form<T: 'static>(title: &str, intro: &str, fields: Vec<Field>, ok: &str, check: impl Fn(Vec<String>) -> Result<T, String> + 'static) -> Option<T> {
    let mut body = String::new();
    if !intro.is_empty() {
        body.push_str(&format!(r#"<Label Class="dim" Text="{}" Wrap="true"/>"#, esc(intro)));
    }
    for (i, f) in fields.iter().enumerate() {
        let control = if f.lines == 0 {
            format!(r#"<TextInput Name="nsf.{i}" Text="{}"/>"#, esc(&f.value))
        } else {
            format!(r#"<TextEditor Name="nsf.{i}" Language="{}" Height="{}" LineNumbers="false" Wrap="true"/>"#, f.language, (f.lines * 18 + 12).min(420))
        };
        let hint = if f.hint.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&f.hint)) };
        body.push_str(&format!(r#"<VBox Spacing="3"><Label Class="dim" Text="{}"/>{control}{hint}</VBox>"#, esc(&f.label)));
    }
    let n = fields.len();
    let lines: Vec<u32> = fields.iter().map(|f| f.lines).collect();
    let values: Vec<String> = fields.iter().map(|f| f.value.clone()).collect();
    let out: Rc<RefCell<Option<T>>> = Rc::new(RefCell::new(None));
    let o2 = out.clone();
    let read = move |c: Rid| -> Vec<String> {
        (0..n).map(|i| {
            let wid = find(c, &format!("nsf.{i}"));
            if lines[i] == 0 { ui::input_text(wid) } else { ui::editor_text(wid) }
        }).collect()
    };
    let width = if fields.iter().any(|f| f.lines > 0) { 640 } else { 480 };
    kit::dialog(
        title,
        width,
        &body,
        &[("ok", ok, "primary")],
        "Cancel",
        move |c| {
            for (i, v) in values.iter().enumerate() {
                let wid = find(c, &format!("nsf.{i}"));
                unsafe {
                    if Rwidget_get_type(wid) == R_WIDGET_TEXT_EDITOR {
                        Rtext_editor_set_text(wid, cstr(v).as_ptr());
                    }
                }
            }
            unsafe { Rwidget_focus(find(c, "nsf.0")) };
        },
        move |_, c| match check(read(c)) {
            Ok(v) => {
                *o2.borrow_mut() = Some(v);
                Step::Close(1)
            }
            Err(e) => Step::Stay(Some(e)),
        },
    );
    let v = out.borrow_mut().take();
    v
}

/// "12 s", "3.4 ms" for microseconds.
pub fn micros(us: i64) -> String {
    if us < 1000 {
        format!("{us} µs")
    } else if us < 1_000_000 {
        format!("{:.1} ms", us as f64 / 1000.0)
    } else {
        format!("{:.2} s", us as f64 / 1_000_000.0)
    }
}

pub fn uptime(s: i64) -> String {
    let s = s.max(0);
    if s < 3600 {
        format!("{} min", s / 60)
    } else if s < 86400 {
        format!("{} h {} min", s / 3600, s % 3600 / 60)
    } else {
        format!("{} d {} h", s / 86400, s % 86400 / 3600)
    }
}
