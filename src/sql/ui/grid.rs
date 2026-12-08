//! The result grid of the SQL menu (legacy/public/js/sql-grid.js): a Custom widget that paints only the cells in
//! view (rows and columns), so a result with a hundred thousand rows or hundreds of columns scrolls like a small
//! one. It sorts (Shift+click adds a sort key), filters per column (the funnel in a header: in memory, or on the
//! server when the host has a hook for it), shows, hides, reorders (drag a header) and pins columns, resizes them,
//! selects and copies ranges, and - when the result has a key - stages edits: changed cells, new rows and deleted
//! rows are kept here and highlighted until the caller saves or discards them. Cells are edited in place
//! (double-click, F2, Enter or just type); Ctrl+E opens the row as a form.
use super::kit::{self, Item, Step};
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql::sqlcore::filter::{self, ColPrefs, Cond, Op};
use crate::views::sql::sqlcore::{Cat, Change, Col, ColumnInfo, Ctx, Value};
use rowops::{Field, RunReq};
use raven::*;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::rc::Rc;

#[path = "valuepanel.rs"]
pub mod valuepanel;
#[path = "rowops.rs"]
pub mod rowops;

const ROW: f32 = 22.0;
const HEAD: f32 = 40.0;
const GUTTER: f32 = 54.0;
/// the check box column added to the gutter in the Select mode
const PICK: f32 = 26.0;
const BAR: f32 = 10.0;
const MIN_COL: f32 = 48.0;
const FONT: f32 = 12.0;
/// the funnel at the right of a header cell
const FUNNEL: f32 = 18.0;

/// What a hosting tab does with the grid's events.
#[derive(Default)]
pub struct Hooks {
    /// staged changes or the mode changed
    pub on_changes: Option<Box<dyn Fn()>>,
    pub on_select: Option<Box<dyn Fn()>>,
    /// the caller sorts on the server: (column, descending), None for no order (the first sort key only)
    pub on_sort: Option<Box<dyn Fn(Option<(String, bool)>)>>,
    /// the caller sorts on the server by every key: [(column, descending)], empty for no order
    pub on_sorts: Option<Box<dyn Fn(Vec<(String, bool)>)>>,
    /// the caller filters on the server (table tabs): the column filters, combined with AND
    pub on_filter: Option<Box<dyn Fn(Vec<Cond>)>>,
    /// the columns were reordered, hidden, pinned or resized (to remember them)
    pub on_layout: Option<Box<dyn Fn(ColPrefs)>>,
    /// saves the staged changes (the row form's Save)
    pub on_save: Option<Box<dyn Fn()>>,
    /// more items for the context menu of a cell
    pub menu: Option<Box<dyn Fn(&Col, &Value) -> Vec<Item>>>,
    /// "Generate INSERT / UPDATE / DELETE" for the selected rows: (insert | update | delete, all columns, the rows)
    pub on_generate: Option<Box<dyn Fn(&str, Vec<Col>, Vec<Vec<Value>>)>>,
    /// "Export selected rows…" (columns as shown, the rows); without it the grid opens the export dialog itself
    pub on_export: Option<Box<dyn Fn(Vec<Col>, Vec<Vec<Value>>)>>,
    /// shows or hides the host's value panel (the menu item appears when set)
    pub on_panel: Option<Box<dyn Fn()>>,
    /// runs changes of whole rows at once (the row form's Save, the Select mode's Delete and Duplicate): the host
    /// shows the statements, runs them and loads the rows again. False when nothing runs (refused, cancelled).
    pub on_run: Option<Box<dyn Fn(&RunReq) -> bool>>,
    /// the connection and the table the rows come from (downloads and SQL of the selected rows)
    pub source: Option<Box<dyn Fn() -> (Option<String>, Option<Ctx>)>>,
}

/// An editable result: its key columns, the columns that cannot be set, what each column is.
#[derive(Clone, Default)]
pub struct Editable {
    pub key: Vec<String>,
    pub readonly: Vec<String>,
    pub meta: Vec<ColumnInfo>,
}

struct EditCfg {
    key: Vec<usize>,
    readonly: HashSet<usize>,
    info: Vec<Option<ColumnInfo>>,
}

struct CellEditor {
    ri: usize,
    r: usize,
    /// display position and column
    p: usize,
    c: usize,
    text: String,
    caret: usize,
    /// the value was NULL or unset
    was_empty: bool,
}

#[derive(Clone, Copy)]
enum Drag {
    Select,
    Resize { c: usize, start_x: f32, start_w: f32 },
    VBar { grab: f32 },
    HBar { grab: f32 },
    /// a header pressed: a click (sort) unless it moves, then the column is dragged to another place
    Head { p: usize, x0: f32, x: f32, moved: bool, add: bool },
}

#[derive(Default)]
struct State {
    columns: Vec<Col>,
    /// loaded rows followed by the rows added here (unset cells of added rows are not in `edits`)
    rows: Vec<Vec<Value>>,
    base: usize,
    view: Vec<usize>,
    /// width of each column (by column)
    widths: Vec<f32>,
    /// display position -> column; the first `frozen` are pinned on the left
    disp: Vec<usize>,
    frozen: usize,
    /// left of each display position, the width of them all and of the pinned ones
    lefts: Vec<f32>,
    total: f32,
    fw: f32,
    prefs: ColPrefs,
    /// sort keys: (column, descending)
    sort: Vec<(usize, bool)>,
    filter: String,
    filters: Vec<Cond>,
    /// (r, p, r2, p2) in view rows and display positions
    sel: Option<(usize, usize, usize, usize)>,
    edit: Option<EditCfg>,
    writing: bool,
    edits: HashMap<usize, BTreeMap<usize, Value>>,
    deleted: HashSet<usize>,
    editor: Option<CellEditor>,
    sx: f32,
    sy: f32,
    w: f32,
    h: f32,
    drag: Option<Drag>,
    focused: bool,
    empty_text: String,
    /// the Select mode: a check box per loaded row; the ticked rows (by row index, loaded rows only)
    picking: bool,
    picked: HashSet<usize>,
    /// the row a Shift+click ticks from
    pick_from: Option<usize>,
}

pub struct Grid {
    pub widget: Rid,
    st: RefCell<State>,
    hooks: RefCell<Hooks>,
    cw: Cell<f32>,
    /// the Select mode's bar (rowops::attach), 0: none
    pick_bar: Cell<u64>,
}

thread_local! {
    static FONTS: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
}

fn font() -> Rid {
    FONTS.with(|f| {
        if f.get() == R_INVALID_ID {
            let path = crate::ui_dir().join("fonts/JetBrainsMono-Regular.ttf");
            let mut id = unsafe { Rfont_create_from_file(cstr(&path.to_string_lossy()).as_ptr()) };
            if id == R_INVALID_ID {
                id = unsafe { Rfont_get_monospace() };
            }
            f.set(id);
        }
        f.get()
    })
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

fn cut(s: &str, n: usize) -> String {
    if chars(s) <= n {
        s.to_string()
    } else if n == 0 {
        String::new()
    } else {
        format!("{}…", s.chars().take(n.saturating_sub(1)).collect::<String>())
    }
}

/// Compares two values for sorting: numbers as numbers, the rest as text (NULLs last, handled by the caller).
/// Whether `hay`, lower-cased, holds `needle` (which is lower-cased already). Plain ASCII, which most cells are, is
/// compared in place, without building the lower-cased text.
fn contains_lower(hay: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if hay.is_ascii() {
        let (h, n) = (hay.as_bytes(), needle.as_bytes());
        return needle.is_ascii() && n.len() <= h.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    hay.to_lowercase().contains(needle)
}

fn compare(a: &Value, b: &Value, num: bool) -> std::cmp::Ordering {
    let fa = a.full_text();
    let fb = b.full_text();
    if num {
        if let (Ok(x), Ok(y)) = (fa.parse::<f64>(), fb.parse::<f64>()) {
            return x.partial_cmp(&y).unwrap_or(std::cmp::Ordering::Equal);
        }
    }
    natural(&fa, &fb)
}

/// Text order with numbers inside compared as numbers ("a2" < "a10").
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(p), Some(q)) if p.is_ascii_digit() && q.is_ascii_digit() => {
                let mut n1 = String::new();
                while let Some(c) = x.peek().copied().filter(|c| c.is_ascii_digit()) {
                    n1.push(c);
                    x.next();
                }
                let mut n2 = String::new();
                while let Some(c) = y.peek().copied().filter(|c| c.is_ascii_digit()) {
                    n2.push(c);
                    y.next();
                }
                let (t1, t2) = (n1.trim_start_matches('0'), n2.trim_start_matches('0'));
                let o = t1.len().cmp(&t2.len()).then_with(|| t1.cmp(t2));
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
            }
            (Some(p), Some(q)) => {
                let o = p.to_lowercase().cmp(q.to_lowercase());
                if o != std::cmp::Ordering::Equal {
                    return o;
                }
                x.next();
                y.next();
            }
        }
    }
}

type Rgba = (f32, f32, f32, f32);

struct Colors {
    bg: Rgba,
    text: Rgba,
    dim: Rgba,
    head: Rgba,
    line: Rgba,
    sel: Rgba,
    accent: Rgba,
    good: Rgba,
    warn: Rgba,
    bad: Rgba,
    odd: Rgba,
    /// a mark drawn on the accent colour
    on_accent: Rgba,
}

fn colors() -> Colors {
    let t = kit::theme;
    let text = t(R_COLOR_TEXT);
    Colors {
        bg: t(R_COLOR_INPUT),
        text,
        dim: t(R_COLOR_TEXT_DISABLED),
        head: t(R_COLOR_HEADER),
        line: t(R_COLOR_SEPARATOR),
        sel: t(R_COLOR_SELECTION),
        accent: t(R_COLOR_ACCENT),
        good: t(R_COLOR_SUCCESS),
        warn: t(R_COLOR_WARNING),
        bad: t(R_COLOR_DANGER),
        odd: (text.0, text.1, text.2, 0.035),
        on_accent: t(R_COLOR_ACCENT_TEXT),
    }
}

fn rect(p: *mut RPainter, x: f32, y: f32, w: f32, h: f32, c: Rgba) {
    unsafe { Rdraw_rect(p, x, y, w, h, 0.0, c.0, c.1, c.2, c.3) };
}

fn txt(p: *mut RPainter, size: f32, x: f32, y: f32, s: &str, c: Rgba) {
    unsafe { Rdraw_text(p, font(), size, x, y, cstr(s).as_ptr(), c.0, c.1, c.2, c.3) };
}

fn alpha(c: Rgba, a: f32) -> Rgba {
    (c.0, c.1, c.2, a)
}

/// A check box of the Select mode: 0 empty, 1 ticked, 2 some ticked (a dash).
fn check_box(p: *mut RPainter, x: f32, y: f32, state: u8, k: &Colors) {
    const S: f32 = 14.0;
    if state == 0 {
        unsafe { Rdraw_rect(p, x, y, S, S, 3.0, k.bg.0, k.bg.1, k.bg.2, 1.0) };
        unsafe { Rdraw_rect_outline(p, x, y, S, S, 3.0, 1.3, k.dim.0, k.dim.1, k.dim.2, 0.9) };
        return;
    }
    unsafe { Rdraw_rect(p, x, y, S, S, 3.0, k.accent.0, k.accent.1, k.accent.2, 1.0) };
    if state == 1 {
        txt(p, 10.5, x + 2.0, y + 1.0, "\u{f00c}", k.on_accent);
    } else {
        rect(p, x + 3.5, y + S / 2.0 - 0.75, S - 7.0, 1.5, k.on_accent);
    }
}

impl Grid {
    /// Makes the Custom widget `widget` a grid; it lives as long as the widget.
    pub fn new(widget: Rid, hooks: Hooks) -> Rc<Grid> {
        let g = Rc::new(Grid { widget, st: RefCell::new(State { empty_text: "No rows.".into(), ..Default::default() }), hooks: RefCell::new(hooks), cw: Cell::new(7.2), pick_bar: Cell::new(0) });
        let data = Rc::into_raw(g.clone()) as *mut c_void;
        unsafe {
            Rwidget_set_focusable(widget, 1);
            Rcustom_set_paint_callback(widget, Some(paint_cb), data);
            Rwidget_set_event_callback(widget, Some(event_cb), data);
            Rwidget_set_destroy_callback(widget, Some(destroy_cb), data);
            let (mut w, mut h) = (0.0, 0.0);
            Rfont_measure_text(font(), FONT, cstr("MMMMMMMMMM").as_ptr(), &mut w, &mut h);
            if w > 0.0 {
                g.cw.set(w / 10.0);
            }
        }
        g
    }

    pub fn repaint(&self) {
        unsafe { Rwidget_invalidate(self.widget) };
    }

    pub fn focus(&self) {
        unsafe { Rwidget_focus(self.widget) };
    }

    fn changed(&self) {
        self.repaint();
        if let Some(f) = self.hooks.borrow().on_changes.as_ref() {
            f();
        }
    }

    fn selected(&self) {
        self.repaint();
        if let Some(f) = self.hooks.borrow().on_select.as_ref() {
            f();
        }
    }

    pub fn set_empty_text(&self, t: &str) {
        self.st.borrow_mut().empty_text = t.to_string();
        self.repaint();
    }

    // ----- data -----

    /// New columns and rows. keep_widths: keep the widths, the order and the sort when the columns are the same.
    pub fn set_data(&self, columns: Vec<Col>, rows: Vec<Vec<Value>>, editable: Option<Editable>, keep_widths: bool) {
        {
            let mut s = self.st.borrow_mut();
            s.editor = None;
            let same = keep_widths && columns.len() == s.columns.len() && columns.iter().zip(s.columns.iter()).all(|(a, b)| a.name == b.name);
            // ticked rows stay ticked when the rows come again (found by their key)
            let keep: Option<HashSet<Vec<String>>> = if s.picking { s.edit.as_ref().map(|e| s.picked.iter().filter(|&&ri| ri < s.base).map(|&ri| key_text(&e.key, &s.rows[ri])).collect()) } else { None };
            let index = |n: &str| columns.iter().position(|c| c.name == n);
            s.edit = editable.and_then(|e| {
                let key: Option<Vec<usize>> = e.key.iter().map(|k| index(k)).collect();
                key.map(|key| EditCfg { key, readonly: e.readonly.iter().filter_map(|n| index(n)).collect(), info: columns.iter().map(|c| e.meta.iter().find(|m| m.name == c.name).cloned()).collect() })
            });
            let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
            s.columns = columns;
            s.base = rows.len();
            s.rows = rows;
            s.edits.clear();
            s.deleted.clear();
            s.sel = None;
            let picked: HashSet<usize> = match (&keep, &s.edit) {
                (Some(k), Some(e)) => (0..s.base).filter(|&ri| k.contains(&key_text(&e.key, &s.rows[ri]))).collect(),
                _ => HashSet::new(),
            };
            s.picked = picked;
            s.pick_from = None;
            if !same {
                s.sort.clear();
                s.sx = 0.0;
                // filters of columns that are gone go too (server filters are kept by the host)
                s.filters.retain(|f| names.contains(&f.column));
                self.auto_widths(&mut s);
            }
            s.sy = 0.0;
            if s.edit.is_none() {
                s.writing = false;
            }
            apply_prefs(&mut s);
        }
        self.rebuild(false);
        self.changed();
        self.pick_changed();
    }

    /// More rows from the database: they come after the loaded ones, before the rows added here.
    pub fn append(&self, rows: Vec<Vec<Value>>) {
        {
            let mut s = self.st.borrow_mut();
            let shift = rows.len();
            let base = s.base;
            if shift > 0 && s.rows.len() > base {
                let edits: HashMap<usize, BTreeMap<usize, Value>> = s.edits.drain().map(|(ri, m)| (if ri >= base { ri + shift } else { ri }, m)).collect();
                s.edits = edits;
                s.deleted = s.deleted.iter().map(|&ri| if ri >= base { ri + shift } else { ri }).collect();
            }
            let tail: Vec<Vec<Value>> = s.rows.drain(base..).collect();
            s.rows.extend(rows);
            s.rows.extend(tail);
            s.base += shift;
        }
        self.rebuild(true);
    }

    pub fn columns(&self) -> Vec<Col> {
        self.st.borrow().columns.clone()
    }
    /// The rows as shown (filtered and sorted), with what was edited here.
    pub fn shown_rows(&self) -> Vec<Vec<Value>> {
        let s = self.st.borrow();
        s.view.iter().map(|&ri| (0..s.columns.len()).map(|c| Self::value_of(&s, ri, c)).collect()).collect()
    }
    pub fn loaded(&self) -> usize {
        self.st.borrow().base
    }
    pub fn shown(&self) -> usize {
        self.st.borrow().view.len()
    }
    pub fn editable(&self) -> bool {
        self.st.borrow().edit.is_some()
    }
    /// edit mode (cells can be changed)
    pub fn writing(&self) -> bool {
        self.st.borrow().writing
    }

    /// Edit or read-only mode. Back to read-only is refused while changes are staged.
    pub fn set_writing(&self, on: bool) -> bool {
        if !on && self.change_count() > 0 {
            return false;
        }
        {
            let mut s = self.st.borrow_mut();
            if s.edit.is_none() {
                return !on;
            }
            s.editor = None;
            s.writing = on;
        }
        self.changed();
        true
    }

    /// One sort key (what the server sorted by).
    #[allow(dead_code)]
    pub fn set_sort(&self, column: &str, desc: bool) {
        self.set_sorts(&[(column.to_string(), desc)]);
    }

    /// The sort keys by name (shown in the headers; sorted here unless the host sorts on the server).
    pub fn set_sorts(&self, keys: &[(String, bool)]) {
        {
            let mut s = self.st.borrow_mut();
            let keys: Vec<(usize, bool)> = keys.iter().filter_map(|(n, d)| s.columns.iter().position(|c| c.name == *n).map(|c| (c, *d))).collect();
            s.sort = keys;
        }
        if self.server_sort() {
            self.repaint();
        } else {
            self.rebuild(true);
        }
    }

    #[allow(dead_code)]
    pub fn sorts(&self) -> Vec<(String, bool)> {
        let s = self.st.borrow();
        s.sort.iter().map(|(c, d)| (s.columns[*c].name.clone(), *d)).collect()
    }

    fn server_sort(&self) -> bool {
        let h = self.hooks.borrow();
        h.on_sort.is_some() || h.on_sorts.is_some()
    }

    pub fn set_filter(&self, text: &str) {
        {
            let mut s = self.st.borrow_mut();
            s.filter = text.trim().to_lowercase();
            s.sel = None;
        }
        self.rebuild(false);
        self.selected();
    }

    /// The column filters.
    pub fn filters(&self) -> Vec<Cond> {
        self.st.borrow().filters.clone()
    }

    /// Sets the column filters without telling the host (it set them).
    pub fn set_filters(&self, filters: Vec<Cond>) {
        self.st.borrow_mut().filters = filters;
        if self.hooks.borrow().on_filter.is_none() {
            self.st.borrow_mut().sel = None;
            self.rebuild(false);
        } else {
            self.repaint();
        }
    }

    /// A filter of a column replaces the one it had (None: removes it); the host is told / the rows filtered.
    pub fn put_filter(&self, column: &str, cond: Option<Cond>) {
        {
            let mut s = self.st.borrow_mut();
            s.filters.retain(|f| f.column != column);
            if let Some(c) = cond {
                s.filters.push(c);
            }
        }
        self.filters_changed();
    }

    pub fn clear_filters(&self) {
        self.st.borrow_mut().filters.clear();
        self.filters_changed();
    }

    fn filters_changed(&self) {
        let list = self.filters();
        let server = self.hooks.borrow().on_filter.is_some();
        if server {
            self.repaint();
            if let Some(f) = self.hooks.borrow().on_filter.as_ref() {
                f(list);
            }
        } else {
            self.st.borrow_mut().sel = None;
            self.rebuild(false);
            self.selected();
        }
    }

    // ----- columns -----

    /// The column layout (order, hidden, pinned, widths) to apply now and to every later result.
    pub fn set_layout(&self, prefs: ColPrefs) {
        {
            let mut s = self.st.borrow_mut();
            s.prefs = prefs;
            apply_prefs(&mut s);
            s.sel = None;
            clamp_scroll(&mut s);
        }
        self.repaint();
    }

    pub fn layout_prefs(&self) -> ColPrefs {
        self.st.borrow().prefs.clone()
    }

    /// The prefs changed here: apply them and tell the host.
    fn layout_changed(&self) {
        {
            let mut s = self.st.borrow_mut();
            apply_prefs(&mut s);
            s.sel = None;
            s.editor = None;
            clamp_scroll(&mut s);
        }
        self.repaint();
        let prefs = self.layout_prefs();
        if let Some(f) = self.hooks.borrow().on_layout.as_ref() {
            f(prefs);
        }
    }

    /// The names in display order of every column, hidden ones included (where they were last).
    fn order_names(s: &State) -> Vec<String> {
        let names: Vec<String> = s.columns.iter().map(|c| c.name.clone()).collect();
        let mut out: Vec<String> = s.disp.iter().map(|&c| names[c].clone()).collect();
        for n in &s.prefs.order {
            if !out.contains(n) {
                out.push(n.clone());
            }
        }
        for n in names {
            if !out.contains(&n) {
                out.push(n);
            }
        }
        out
    }

    pub fn hide_column(&self, c: usize) {
        {
            let mut s = self.st.borrow_mut();
            let Some(name) = s.columns.get(c).map(|x| x.name.clone()) else { return };
            if s.disp.len() <= 1 {
                return;
            }
            s.prefs.order = Self::order_names(&s);
            if !s.prefs.hidden.contains(&name) {
                s.prefs.hidden.push(name);
            }
        }
        self.layout_changed();
    }

    /// Pins a column on the left (it stays when scrolling sideways) or unpins it.
    pub fn pin_column(&self, c: usize, on: bool) {
        {
            let mut s = self.st.borrow_mut();
            let Some(name) = s.columns.get(c).map(|x| x.name.clone()) else { return };
            s.prefs.order = Self::order_names(&s);
            s.prefs.pinned.retain(|n| *n != name);
            if on {
                s.prefs.pinned.push(name);
            }
        }
        self.layout_changed();
    }

    pub fn reset_columns(&self) {
        {
            let mut s = self.st.borrow_mut();
            s.prefs = ColPrefs::default();
            self.auto_widths(&mut s);
        }
        self.layout_changed();
    }

    /// Moves the column at display position `from` before position `to` (a header dragged). Dropped among the
    /// pinned columns it is pinned, dragged out of them it is not.
    fn move_column(&self, from: usize, to: usize) {
        {
            let mut s = self.st.borrow_mut();
            let n = s.disp.len();
            if from >= n || to > n || to == from || to == from + 1 {
                return;
            }
            let f = s.frozen;
            let pin = to < f || (from < f && to == f);
            let mut disp = s.disp.clone();
            let c = disp.remove(from);
            disp.insert(if to > from { to - 1 } else { to }, c);
            let mut order: Vec<String> = disp.iter().map(|&i| s.columns[i].name.clone()).collect();
            for name in Self::order_names(&s) {
                if !order.contains(&name) {
                    order.push(name);
                }
            }
            let name = s.columns[c].name.clone();
            s.prefs.order = order;
            s.prefs.pinned.retain(|x| *x != name);
            if pin {
                s.prefs.pinned.push(name);
            }
        }
        self.layout_changed();
    }

    fn auto_widths(&self, s: &mut State) {
        let cw = self.cw.get();
        let n = s.rows.len().min(60);
        s.widths = s
            .columns
            .iter()
            .enumerate()
            .map(|(c, col)| {
                let mut len = (chars(&col.name) as f32 + 2.5).max(chars(&col.type_) as f32 * 0.85 + 2.5);
                for r in &s.rows[..n] {
                    len = len.max((chars(&r[c].cell_text()).min(60)) as f32);
                }
                (len * cw + 22.0).clamp(MIN_COL, 440.0).round()
            })
            .collect();
    }

    fn value_of(s: &State, ri: usize, c: usize) -> Value {
        s.edits.get(&ri).and_then(|m| m.get(&c)).cloned().unwrap_or_else(|| s.rows[ri][c].clone())
    }

    fn unset(s: &State, ri: usize, c: usize) -> bool {
        ri >= s.base && !s.edits.get(&ri).is_some_and(|m| m.contains_key(&c))
    }

    fn rebuild(&self, keep_scroll: bool) {
        let mut s = self.st.borrow_mut();
        let mut view: Vec<usize> = (0..s.rows.len()).collect();
        if !s.filter.is_empty() {
            let f = s.filter.clone();
            // a cell is looked at in place: copying it (an edited one aside), writing it out as text and lower-casing
            // that, for every cell of every row at every key typed in the filter, was most of the time of a filter
            let has = |v: &Value| -> bool {
                match v {
                    Value::Null => "null".contains(&f),
                    Value::Text(t) | Value::Cut { text: t, .. } => contains_lower(t, &f),
                    other => contains_lower(&other.full_text(), &f),
                }
            };
            view.retain(|&ri| {
                ri >= s.base
                    || (0..s.columns.len()).any(|c| match s.edits.get(&ri).and_then(|m| m.get(&c)) {
                        Some(edited) => has(edited),
                        None => has(&s.rows[ri][c]),
                    })
            });
        }
        if !s.filters.is_empty() && self.hooks.borrow().on_filter.is_none() {
            let conds: Vec<(usize, bool, Cond)> = s.filters.iter().filter_map(|f| s.columns.iter().position(|c| c.name == f.column).map(|c| (c, s.columns[c].cat == Cat::Num, f.clone()))).collect();
            view.retain(|&ri| ri >= s.base || conds.iter().all(|(c, num, f)| filter::matches(f, &Self::value_of(&s, ri, *c), *num)));
        }
        if !s.sort.is_empty() && !self.server_sort() {
            let keys: Vec<(usize, bool, bool)> = s.sort.iter().filter(|(c, _)| *c < s.columns.len()).map(|(c, d)| (*c, *d, s.columns[*c].cat == Cat::Num)).collect();
            let base = s.base;
            let rows = &s.rows;
            view.sort_by(|&a, &b| {
                if a >= base || b >= base {
                    return (a >= base).cmp(&(b >= base)).then(a.cmp(&b)); // new rows stay last
                }
                for &(c, desc, num) in &keys {
                    let (x, y) = (&rows[a][c], &rows[b][c]);
                    let o = match (x.is_null(), y.is_null()) {
                        (true, true) => std::cmp::Ordering::Equal,
                        (true, false) => std::cmp::Ordering::Greater, // NULLs last
                        (false, true) => std::cmp::Ordering::Less,
                        _ => {
                            let o = compare(x, y, num);
                            if desc {
                                o.reverse()
                            } else {
                                o
                            }
                        }
                    };
                    if o != std::cmp::Ordering::Equal {
                        return o;
                    }
                }
                a.cmp(&b)
            });
        }
        s.view = view;
        if !keep_scroll {
            s.sy = s.sy.min((s.view.len() as f32 * ROW).max(0.0));
        }
        clamp_scroll(&mut s);
        drop(s);
        self.repaint();
    }

    // ----- selection -----

    fn sel_box(s: &State) -> Option<(usize, usize, usize, usize)> {
        s.sel.map(|(r, c, r2, c2)| (r.min(r2), r.max(r2), c.min(c2), c.max(c2)))
    }

    /// rows × columns selected
    pub fn selection(&self) -> Option<(usize, usize)> {
        Self::sel_box(&self.st.borrow()).map(|(r0, r1, c0, c1)| (r1 - r0 + 1, c1 - c0 + 1))
    }

    fn select(&self, r: isize, p: isize, extend: bool) {
        {
            let mut s = self.st.borrow_mut();
            if s.view.is_empty() || s.disp.is_empty() {
                return;
            }
            let rr = r.clamp(0, s.view.len() as isize - 1) as usize;
            let pp = p.clamp(0, s.disp.len() as isize - 1) as usize;
            s.sel = match (extend, s.sel) {
                (true, Some((a, b, _, _))) => Some((a, b, rr, pp)),
                _ => Some((rr, pp, rr, pp)),
            };
            reveal(&mut s, rr, pp);
        }
        self.selected();
    }

    pub fn select_all(&self) {
        {
            let mut s = self.st.borrow_mut();
            if s.view.is_empty() {
                return;
            }
            s.sel = Some((0, 0, s.view.len() - 1, s.disp.len().saturating_sub(1)));
        }
        self.selected();
    }

    /// The selection as tab-separated text (what a spreadsheet pastes as cells), or JSON.
    pub fn selected_text(&self, headers: bool, json: bool) -> String {
        let s = self.st.borrow();
        let Some((r0, r1, c0, c1)) = Self::sel_box(&s) else { return String::new() };
        let cols: Vec<usize> = (c0..=c1).filter_map(|p| s.disp.get(p).copied()).collect();
        if json {
            let rows: Vec<serde_json::Value> = (r0..=r1)
                .map(|r| {
                    let ri = s.view[r];
                    let mut o = serde_json::Map::new();
                    for &c in &cols {
                        let v = Self::value_of(&s, ri, c);
                        o.insert(s.columns[c].name.clone(), if v.is_special() { serde_json::Value::String(v.full_text()) } else { v.to_json() });
                    }
                    serde_json::Value::Object(o)
                })
                .collect();
            return serde_json::to_string_pretty(&rows).unwrap_or_default();
        }
        let clean = |v: &Value| if v.is_null() { "NULL".to_string() } else { v.full_text().split(['\t', '\r', '\n']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" ") };
        let mut lines: Vec<String> = (r0..=r1).map(|r| cols.iter().map(|&c| clean(&Self::value_of(&s, s.view[r], c))).collect::<Vec<_>>().join("\t")).collect();
        if headers {
            lines.insert(0, cols.iter().map(|&c| s.columns[c].name.clone()).collect::<Vec<_>>().join("\t"));
        }
        lines.join("\n")
    }

    /// The rows of the selection (whole rows, every row of the selection's range): with all columns in their
    /// order (all_columns), or the shown columns in display order.
    pub fn selected_rows(&self, all_columns: bool) -> (Vec<Col>, Vec<Vec<Value>>) {
        let s = self.st.borrow();
        let cols: Vec<usize> = if all_columns { (0..s.columns.len()).collect() } else { s.disp.clone() };
        let Some((r0, r1, _, _)) = Self::sel_box(&s) else { return (cols.iter().map(|&c| s.columns[c].clone()).collect(), Vec::new()) };
        let rows = (r0..=r1).filter_map(|r| s.view.get(r)).filter(|ri| !s.deleted.contains(ri)).map(|&ri| cols.iter().map(|&c| Self::value_of(&s, ri, c)).collect()).collect();
        (cols.iter().map(|&c| s.columns[c].clone()).collect(), rows)
    }

    /// The rows as shown, with the shown columns in display order (an export of "what I see").
    pub fn shown_table(&self) -> (Vec<Col>, Vec<Vec<Value>>) {
        let s = self.st.borrow();
        let rows = s.view.iter().map(|&ri| s.disp.iter().map(|&c| Self::value_of(&s, ri, c)).collect()).collect();
        (s.disp.iter().map(|&c| s.columns[c].clone()).collect(), rows)
    }

    fn copy(&self, headers: bool, json: bool) {
        let t = self.selected_text(headers, json);
        if !t.is_empty() {
            ui::clipboard_set(&t);
            crate::views::toast("Copied");
        }
    }

    fn copy_as(&self, format: &str) {
        let (cols, rows) = {
            let s = self.st.borrow();
            let Some((r0, r1, c0, c1)) = Self::sel_box(&s) else { return };
            let cols: Vec<usize> = (c0..=c1).filter_map(|p| s.disp.get(p).copied()).collect();
            let rows: Vec<Vec<Value>> = (r0..=r1).map(|r| cols.iter().map(|&c| Self::value_of(&s, s.view[r], c)).collect()).collect();
            (cols.iter().map(|&c| s.columns[c].clone()).collect::<Vec<_>>(), rows)
        };
        let d = crate::views::sql::sqlcore::dialect::dialect(crate::views::sql::sqlcore::Kind::Postgres);
        let opts = crate::views::sql::sqlcore::transfer::ExportOpts { format: format.into(), header: true, batch: 100, title: "Rows".into(), delimiter: ",".into(), ..Default::default() };
        match crate::views::sql::sqlcore::transfer::export_text(d, &cols, &rows, &opts) {
            Ok(t) => {
                ui::clipboard_set(&t);
                crate::views::toast("Copied");
            }
            Err(e) => crate::views::toast_error(&e.message),
        }
    }

    /// The active cell for a value panel: its column, its value, whether it can be set, whether the value is
    /// complete (not cut off for the grid).
    pub fn current(&self) -> Option<(Col, Value, bool, bool)> {
        let s = self.st.borrow();
        let (r, p, _, _) = s.sel?;
        let ri = *s.view.get(r)?;
        let c = *s.disp.get(p)?;
        let v = Self::value_of(&s, ri, c);
        let full = match &v {
            Value::Bin { bytes, size } => bytes.len() >= *size,
            Value::Cut { .. } => false,
            _ => true,
        };
        let can = s.edit.as_ref().is_some_and(|e| s.writing && !e.readonly.contains(&c) && !s.deleted.contains(&ri));
        Some((s.columns[c].clone(), v, can, full))
    }

    /// Sets the active cell from a value panel (also a binary value, replacing one the grid only had the start of).
    pub fn set_current(&self, value: Value) -> bool {
        let ok = {
            let mut s = self.st.borrow_mut();
            let Some((r, p, _, _)) = s.sel else { return false };
            let (Some(&ri), Some(&c)) = (s.view.get(r), s.disp.get(p)) else { return false };
            Self::set_cell_any(&mut s, ri, c, value, true)
        };
        if ok {
            self.changed();
        }
        ok
    }

    // ----- staged changes -----

    pub fn change_count(&self) -> usize {
        let s = self.st.borrow();
        let mut n = s.deleted.iter().filter(|ri| **ri < s.base).count() + (s.rows.len() - s.base) - s.deleted.iter().filter(|ri| **ri >= s.base).count();
        for (ri, m) in &s.edits {
            if *ri < s.base && !s.deleted.contains(ri) && !m.is_empty() {
                n += 1;
            }
        }
        n
    }

    /// What to save, by column name: deletes, updates, inserts.
    pub fn changes(&self) -> Vec<crate::views::sql::sqlcore::Change> {
        use crate::views::sql::sqlcore::Change;
        let s = self.st.borrow();
        let Some(e) = &s.edit else { return Vec::new() };
        let name = |c: usize| s.columns[c].name.clone();
        let key_of = |ri: usize| e.key.iter().map(|&c| (name(c), s.rows[ri][c].clone())).collect::<Vec<_>>();
        let mut out = Vec::new();
        let mut deleted: Vec<usize> = s.deleted.iter().copied().filter(|ri| *ri < s.base).collect();
        deleted.sort();
        for ri in deleted {
            out.push(Change::Delete { key: key_of(ri) });
        }
        let mut edited: Vec<(&usize, &BTreeMap<usize, Value>)> = s.edits.iter().filter(|(ri, m)| **ri < s.base && !s.deleted.contains(ri) && !m.is_empty()).collect();
        edited.sort_by_key(|(ri, _)| **ri);
        for (ri, m) in edited {
            out.push(Change::Update { key: key_of(*ri), set: m.iter().map(|(c, v)| (name(*c), v.clone())).collect() });
        }
        for ri in s.base..s.rows.len() {
            if s.deleted.contains(&ri) {
                continue;
            }
            let values = s.edits.get(&ri).map(|m| m.iter().map(|(c, v)| (name(*c), v.clone())).collect()).unwrap_or_default();
            out.push(Change::Insert { values });
        }
        out
    }

    pub fn discard(&self) {
        {
            let mut s = self.st.borrow_mut();
            s.editor = None;
            let base = s.base;
            s.rows.truncate(base);
            s.edits.clear();
            s.deleted.clear();
            s.sel = None;
        }
        self.rebuild(true);
        self.changed();
    }

    fn set_cell(s: &mut State, ri: usize, c: usize, value: Value) -> bool {
        Self::set_cell_any(s, ri, c, value, false)
    }

    /// replace: a binary or cut-off value may be replaced by a whole new one
    fn set_cell_any(s: &mut State, ri: usize, c: usize, value: Value, replace: bool) -> bool {
        let Some(e) = &s.edit else { return false };
        if !s.writing || e.readonly.contains(&c) || s.deleted.contains(&ri) {
            return false;
        }
        let original = s.rows[ri][c].clone();
        if original.is_special() && ri < s.base && !replace {
            return false; // binary and cut-off values are not edited here
        }
        let same = ri < s.base && (value == original || (!value.is_null() && !original.is_null() && !original.is_special() && value.full_text() == original.full_text()));
        if same {
            if let Some(m) = s.edits.get_mut(&ri) {
                m.remove(&c);
                if m.is_empty() {
                    s.edits.remove(&ri);
                }
            }
        } else {
            s.edits.entry(ri).or_default().insert(c, value);
        }
        true
    }

    /// Sets every selected cell (Del: NULL).
    pub fn set_selected(&self, value: Value) {
        {
            let mut s = self.st.borrow_mut();
            let Some((r0, r1, c0, c1)) = Self::sel_box(&s) else { return };
            if !s.writing {
                return;
            }
            for r in r0..=r1 {
                for p in c0..=c1 {
                    let (Some(&ri), Some(&c)) = (s.view.get(r), s.disp.get(p)) else { continue };
                    Self::set_cell(&mut s, ri, c, value.clone());
                }
            }
        }
        self.changed();
    }

    /// Adds a row at the end; copy: with the values of the active row (without its key).
    pub fn add_row(&self, copy: bool) {
        let (r, p) = {
            let mut s = self.st.borrow_mut();
            if s.edit.is_none() || !s.writing {
                return;
            }
            let width = s.columns.len();
            s.rows.push(vec![Value::Null; width]);
            let ri = s.rows.len() - 1;
            if let (true, Some((r, _, _, _))) = (copy, s.sel) {
                let from = s.view[r];
                let mut m = BTreeMap::new();
                let e = s.edit.as_ref().unwrap_or_else(|| unreachable!());
                for c in 0..width {
                    if Self::unset(&s, from, c) {
                        continue;
                    }
                    let v = Self::value_of(&s, from, c);
                    if !v.is_special() && !e.key.contains(&c) && !e.readonly.contains(&c) {
                        m.insert(c, v);
                    }
                }
                if !m.is_empty() {
                    s.edits.insert(ri, m);
                }
            }
            (ri, s.sel.map(|x| x.1).unwrap_or(0))
        };
        self.rebuild(true);
        let at = self.st.borrow().view.iter().position(|&x| x == r).unwrap_or(0);
        self.select(at as isize, p as isize, false);
        self.changed();
    }

    /// Marks the selected rows deleted (again: not deleted); rows added here just go.
    pub fn delete_selected(&self) {
        {
            let mut s = self.st.borrow_mut();
            if s.edit.is_none() || !s.writing {
                return;
            }
            let Some((r0, r1, _, _)) = Self::sel_box(&s) else { return };
            let rows: Vec<usize> = (r0..=r1).map(|r| s.view[r]).collect();
            for ri in rows {
                if ri >= s.base || !s.deleted.contains(&ri) {
                    s.deleted.insert(ri);
                } else {
                    s.deleted.remove(&ri);
                }
            }
        }
        self.changed();
    }

    fn start_edit(&self, r: usize, p: usize, initial: Option<String>) -> bool {
        let mut s = self.st.borrow_mut();
        let Some(&ri) = s.view.get(r) else { return false };
        let Some(&c) = s.disp.get(p) else { return false };
        let Some(e) = &s.edit else { return false };
        if !s.writing || e.readonly.contains(&c) || s.deleted.contains(&ri) {
            return false;
        }
        let current = Self::value_of(&s, ri, c);
        if current.is_special() {
            return false;
        }
        let empty = current.is_null() || Self::unset(&s, ri, c);
        let text = initial.unwrap_or_else(|| if empty { String::new() } else { current.full_text() });
        let caret = text.len();
        s.editor = Some(CellEditor { ri, r, p, c, text, caret, was_empty: empty });
        drop(s);
        self.repaint();
        true
    }

    fn close_editor(&self, commit: bool) {
        let ed = self.st.borrow_mut().editor.take();
        let Some(ed) = ed else { return };
        self.repaint();
        if !commit {
            return;
        }
        // leaving an empty NULL / unset cell untouched keeps it NULL / unset
        if ed.text.is_empty() && ed.was_empty {
            return;
        }
        let ok = Self::set_cell(&mut self.st.borrow_mut(), ed.ri, ed.c, Value::Text(ed.text));
        if ok {
            self.changed();
        }
    }

    fn open_value(&self, r: usize, p: usize) {
        let (value, col, can, ri, c) = {
            let s = self.st.borrow();
            let Some(&ri) = s.view.get(r) else { return };
            let Some(&c) = s.disp.get(p) else { return };
            let can = s.edit.as_ref().is_some_and(|e| s.writing && !e.readonly.contains(&c) && !s.deleted.contains(&ri) && !s.rows[ri][c].is_special());
            (Self::value_of(&s, ri, c), s.columns[c].clone(), can, ri, c)
        };
        if let Some(v) = super::tools::view_value(&value, &col, can) {
            if Self::set_cell(&mut self.st.borrow_mut(), ri, c, v) {
                self.changed();
            }
        }
    }

    // ----- the row form -----

    /// One row as a form (None: a new row): a field per column fitting its type. A loaded row of an editable result
    /// is saved at once (an UPDATE by its key, confirmed first) or staged like cell edits; a new row is staged.
    pub fn row_form(self: &Rc<Self>, r: Option<usize>) {
        self.row_form_with(r, Vec::new());
    }

    /// typed: values to show instead of the row's (what was typed when the confirmation was cancelled)
    fn row_form_with(self: &Rc<Self>, r: Option<usize>, typed: Vec<(usize, Value)>) {
        let (columns, values, info, key, readonly, can_edit, adding, title, note, ri, loaded) = {
            let s = self.st.borrow();
            let adding = r.is_none();
            let ri = match r {
                Some(r) => match s.view.get(r) {
                    Some(&ri) => Some(ri),
                    None => return,
                },
                None => None,
            };
            let loaded = ri.is_some_and(|ri| ri < s.base);
            let can_edit = s.edit.is_some() && ri.is_none_or(|ri| !s.deleted.contains(&ri));
            let values: Vec<Option<Value>> = (0..s.columns.len()).map(|c| ri.filter(|ri| !Self::unset(&s, *ri, c)).map(|ri| Self::value_of(&s, ri, c))).collect();
            let info: Vec<Option<ColumnInfo>> = s.edit.as_ref().map(|e| e.info.clone()).unwrap_or_else(|| vec![None; s.columns.len()]);
            let key: Vec<usize> = s.edit.as_ref().map(|e| e.key.clone()).unwrap_or_default();
            let readonly: HashSet<usize> = s.edit.as_ref().map(|e| e.readonly.clone()).unwrap_or_default();
            let title = if adding {
                "Add row".to_string()
            } else {
                let ri = ri.unwrap_or(0);
                format!("{} row {}", if can_edit { "Edit" } else { "View" }, if ri >= s.base { "(new)".to_string() } else { (r.unwrap_or(0) + 1).to_string() })
            };
            let note = if s.edit.is_none() {
                "This result cannot be edited (no key, a view, or a read-only connection); the form only shows the row."
            } else if loaded && self.hooks.borrow().on_run.is_some() {
                "Save writes this row at once (the UPDATE is shown first); Stage keeps the change in the grid with the others."
            } else if !s.writing {
                "The result is in read-only mode: applying switches it to edit mode with these changes staged."
            } else {
                ""
            };
            (s.columns.clone(), values, info, key, readonly, can_edit, adding, title, note, ri, loaded)
        };
        let direct = can_edit && loaded && self.hooks.borrow().on_run.is_some();
        let mut body = String::new();
        if !note.is_empty() {
            body.push_str(&format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(note)));
        }
        body.push_str(&format!(r#"<HBox Spacing="8"><TextInput Name="sgf.find" Placeholder="Find a column..." Slot.Fill="1"/><Label Class="muted" Text="{} columns" Slot.VAlign="Center"/></HBox>"#, columns.len()));
        // what each field showed: (text, NULL, locked, the field, ticked)
        let mut originals: Vec<(String, bool, bool, Field, bool)> = Vec::new();
        for (c, col) in columns.iter().enumerate() {
            let inf = info[c].as_ref();
            let shown = values[c].clone();
            let value = typed.iter().find(|(tc, _)| *tc == c).map(|(_, v)| Some(v.clone())).unwrap_or_else(|| shown.clone());
            let special = shown.as_ref().is_some_and(|v| v.is_special());
            let auto = inf.is_some_and(|i| i.auto_increment || i.generated.is_some()) || readonly.contains(&c);
            let is_key = key.contains(&c);
            // the key finds a loaded row: it is shown, not changed here (as computed and read-only columns)
            let locked = !can_edit || readonly.contains(&c) || special || inf.is_some_and(|i| i.generated.is_some()) || (is_key && loaded);
            let text_of = |v: &Option<Value>| v.as_ref().map(|v| if v.is_null() { String::new() } else { v.full_text() }).unwrap_or_default();
            let text = text_of(&value);
            let null = value.as_ref().is_some_and(|v| v.is_null());
            let type_ = inf.map(|i| i.type_.clone()).filter(|t| !t.is_empty()).unwrap_or_else(|| col.type_.clone());
            let field = Field::of(&type_, col.cat, &text);
            let on = value.as_ref().is_some_and(rowops::truthy);
            let mut flags: Vec<String> = Vec::new();
            if is_key {
                flags.push("key".into());
            }
            if inf.is_some_and(|i| i.auto_increment) {
                flags.push("auto".into());
            }
            if inf.is_some_and(|i| i.generated.is_some()) {
                flags.push("generated".into());
            } else if readonly.contains(&c) {
                flags.push("read-only".into());
            }
            if inf.is_some_and(|i| !i.nullable) {
                flags.push("required".into());
            }
            if let Some(d) = inf.map(|i| i.default.clone()).filter(|d| !d.is_empty()) {
                flags.push(format!("default {d}"));
            }
            if special {
                flags.push(if matches!(shown, Some(Value::Bin { .. })) { "binary".into() } else { "cut off".into() });
            }
            let placeholder = if adding {
                if auto {
                    "(set by the database)"
                } else if inf.is_some_and(|i| !i.default.is_empty()) {
                    "(default)"
                } else {
                    ""
                }
            } else if value.is_none() {
                "(not set)"
            } else {
                ""
            };
            let nullable = !is_key && inf.is_none_or(|i| i.nullable);
            let input = rowops::field_xml(c, field, &text, on, null, locked, nullable, placeholder);
            body.push_str(&format!(
                r#"<Border Name="sgf.row{c}" Class="card" Padding="8"><VBox Spacing="4"><WrapBox Spacing="6"><Label Text="{}" TextSize="14"/><Label Class="mono" Text="{}"/><Label Class="muted" Text="{}"/></WrapBox>{input}</VBox></Border>"#,
                esc(&col.name),
                esc(if type_.is_empty() { "unknown type" } else { &type_ }),
                esc(&flags.join(" · "))
            ));
            // a field filled from `typed` counts as changed against the row's own value
            let shown_text = text_of(&shown);
            let shown_null = shown.as_ref().is_some_and(|v| v.is_null());
            let shown_on = shown.as_ref().is_some_and(rowops::truthy);
            originals.push((shown_text, shown_null, locked, field, shown_on));
        }
        let mut buttons: Vec<(&str, &str, &str)> = Vec::new();
        let has_save = self.hooks.borrow().on_save.is_some();
        if direct {
            buttons.push(("save", "Save", "primary"));
            buttons.push(("apply", "Stage in the grid", ""));
        } else if can_edit {
            if has_save {
                buttons.push(("save", "Save", "primary"));
            }
            buttons.push(("apply", "Apply (stage)", if has_save { "" } else { "primary" }));
        }
        let me = self.clone();
        let n = columns.len();
        let texts: Vec<(String, Field)> = columns.iter().enumerate().map(|(c, _)| {
            let v = typed.iter().find(|(tc, _)| *tc == c).map(|(_, v)| Some(v.clone())).unwrap_or_else(|| values[c].clone());
            (v.map(|v| if v.is_null() { String::new() } else { v.full_text() }).unwrap_or_default(), originals[c].3)
        }).collect();
        let names: Vec<String> = columns.iter().map(|c| c.name.to_lowercase()).collect();
        let setup = move |content: Rid| {
            for (c, (t, field)) in texts.iter().enumerate() {
                let w = find(content, &format!("sgf.v{c}"));
                if w != R_INVALID_ID && field.multi_line() {
                    unsafe { Rtext_editor_set_text(w, cstr(t).as_ptr()) };
                }
            }
            for c in 0..n {
                let nb = find(content, &format!("sgf.n{c}"));
                if nb != R_INVALID_ID {
                    let field = find(content, &format!("sgf.v{c}"));
                    let now = find(content, &format!("sgf.now{c}"));
                    ui::on_check(nb, move |on| unsafe {
                        Rwidget_set_enabled(field, (!on) as i32);
                        if now != R_INVALID_ID {
                            Rwidget_set_enabled(now, (!on) as i32);
                        }
                    });
                }
            }
            let fields: Vec<Field> = texts.iter().map(|t| t.1).collect();
            rt::on_arg("sgf.now", move |c, _| {
                let Ok(c) = c.parse::<usize>() else { return };
                if let Some(f) = fields.get(c) {
                    ui::set_input_text(find(content, &format!("sgf.v{c}")), &f.now());
                }
            });
            let names = names.clone();
            ui::on_text_changed(find(content, "sgf.find"), move |q| {
                let q = q.trim().to_lowercase();
                for (c, name) in names.iter().enumerate() {
                    ui::visible(find(content, &format!("sgf.row{c}")), q.is_empty() || name.contains(&q));
                }
            });
        };
        // a direct Save: the UPDATE and what was typed, run after the form has closed
        let pending: Rc<RefCell<Option<(Change, Vec<(usize, Value)>)>>> = Rc::new(RefCell::new(None));
        let pend = pending.clone();
        let colnames: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
        kit::dialog(&title, 640, &body, &buttons, if can_edit { "Cancel" } else { "Close" }, setup, move |button, content| {
            if !can_edit {
                return Step::Close(0);
            }
            // what the form says now, against what it showed
            let mut dirty: Vec<(usize, Value)> = Vec::new();
            for (c, (orig_text, orig_null, locked, field, orig_on)) in originals.iter().enumerate() {
                if *locked {
                    continue;
                }
                let null = kit::checked(content, &format!("sgf.n{c}"));
                let wgt = find(content, &format!("sgf.v{c}"));
                if *field == Field::Bool {
                    let on = kit::checked(content, &format!("sgf.v{c}"));
                    if null != *orig_null || (!null && on != *orig_on) {
                        dirty.push((c, if null { Value::Null } else { Value::Bool(on) }));
                    }
                    continue;
                }
                let text = if field.multi_line() { ui::editor_text(wgt) } else { ui::input_text(wgt) };
                if null != *orig_null || (!null && text != *orig_text) {
                    if null {
                        dirty.push((c, Value::Null));
                        continue;
                    }
                    match field.parse(&text) {
                        Ok(v) => dirty.push((c, v)),
                        // an empty field of a number or a date: NULL when the column allows it
                        Err(_) if text.trim().is_empty() && find(content, &format!("sgf.n{c}")) != R_INVALID_ID => dirty.push((c, Value::Null)),
                        Err(e) => return Step::Stay(Some(format!("{}: {e}", colnames[c]))),
                    }
                }
            }
            if dirty.is_empty() && !adding {
                return Step::Close(0);
            }
            if button == "save" && direct {
                let Some(ri) = ri else { return Step::Close(0) };
                let others = me.change_count() - me.st.borrow().edits.get(&ri).is_some_and(|m| !m.is_empty()) as usize;
                if others > 0 {
                    return Step::Stay(Some(format!("Save or cancel the other {} in the grid first, or stage this one with them.", kit::plural(others, "staged change", "staged changes"))));
                }
                let change = {
                    let s = me.st.borrow();
                    let Some(e) = &s.edit else { return Step::Close(0) };
                    // the row's staged cells go with it
                    let mut set: BTreeMap<usize, Value> = s.edits.get(&ri).cloned().unwrap_or_default();
                    set.extend(dirty.iter().cloned());
                    rowops::update_change(&colnames, &e.key, &s.rows[ri], set)
                };
                return match change {
                    Some(ch) => {
                        *pend.borrow_mut() = Some((ch, dirty));
                        Step::Close(2)
                    }
                    None => Step::Close(0),
                };
            }
            let was_read = !me.writing();
            if was_read {
                me.set_writing(true);
            }
            let row = {
                let mut s = me.st.borrow_mut();
                let row = match ri {
                    Some(ri) => ri,
                    None => {
                        let width = s.columns.len();
                        s.rows.push(vec![Value::Null; width]);
                        s.rows.len() - 1
                    }
                };
                for (c, v) in dirty {
                    Self::set_cell(&mut s, row, c, v);
                }
                row
            };
            if adding {
                me.rebuild(true);
                let at = me.st.borrow().view.iter().position(|&x| x == row).unwrap_or(0);
                me.select(at as isize, 0, false);
            }
            me.changed();
            if button == "save" {
                let save = me.hooks.borrow().on_save.is_some();
                if save {
                    // after the dialog closed: saving may ask questions of its own
                    let me2 = me.clone();
                    crate::rt::later(0.0, move || {
                        if let Some(f) = me2.hooks.borrow().on_save.as_ref() {
                            f();
                        }
                        if was_read && me2.change_count() == 0 {
                            me2.set_writing(false);
                        }
                    });
                }
            }
            Step::Close(1)
        });
        let saved = pending.borrow_mut().take();
        if let Some((change, typed)) = saved {
            let ran = self.run_changes(RunReq { what: "update", changes: vec![change], note: String::new() });
            if !ran {
                // cancelled or refused: the form again, with what was typed
                self.row_form_with(r, typed);
            }
        }
    }

    // ----- filters and columns (dialogs) -----

    /// The filter of one column: an operator and its values, or a pick of the values loaded.
    pub fn filter_dialog(self: &Rc<Self>, c: usize) {
        let (col, current, values) = {
            let s = self.st.borrow();
            let Some(col) = s.columns.get(c).cloned() else { return };
            let current = s.filters.iter().find(|f| f.column == col.name).cloned();
            // the most frequent values among the loaded rows
            let mut counts: HashMap<String, usize> = HashMap::new();
            for ri in 0..s.base {
                let v = &s.rows[ri][c];
                if !v.is_null() && !v.is_special() {
                    *counts.entry(v.full_text()).or_default() += 1;
                }
            }
            let mut values: Vec<(String, usize)> = counts.into_iter().collect();
            values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| natural(&a.0, &b.0)));
            values.truncate(40);
            values.sort_by(|a, b| if col.cat == Cat::Num { compare(&Value::Text(a.0.clone()), &Value::Text(b.0.clone()), true) } else { natural(&a.0, &b.0) });
            (col, current, values)
        };
        let num = col.cat == Cat::Num;
        let op = current.as_ref().map(|f| f.op).unwrap_or(if num || col.cat == Cat::Date { Op::Eq } else { Op::Contains });
        let ops: Vec<&str> = Op::ALL.iter().map(|o| o.label()).collect();
        let picked: Vec<String> = current.as_ref().filter(|f| f.op == Op::In).map(|f| filter::parse_list(&f.a)).unwrap_or_default();
        let mut boxes = String::new();
        for (i, (v, n)) in values.iter().enumerate() {
            boxes.push_str(&format!(r#"<Checkbox Name="sqlgf.v{i}" Text="{}" Checked="{}" Tooltip="{n} rows"/>"#, esc(&kit::one_line(v, 60)), picked.contains(v)));
        }
        let server = self.hooks.borrow().on_filter.is_some();
        let body = format!(
            r#"<Label Class="muted" Wrap="true" Text="{}"/>
{}
<VBox Name="sqlgf.one" Spacing="6"><TextInput Name="sqlgf.a" Text="{}" Placeholder="value"/></VBox>
<VBox Name="sqlgf.two" Spacing="6"><Label Class="dim" Text="and"/><TextInput Name="sqlgf.b" Text="{}" Placeholder="up to (included)"/></VBox>
<VBox Name="sqlgf.list" Spacing="4"><Label Class="dim" Wrap="true" Text="Values separated by commas or lines (quote a value that has a comma), or tick values below."/><TextEditor Name="sqlgf.items" Height="70" Wrap="true"/>
{}</VBox>"#,
            esc(&format!("{} · {}{}", col.name, if col.type_.is_empty() { col.cat.as_str() } else { &col.type_ }, if server { " · filtered by the database (all rows of the table)" } else { " · filters the rows of this result" })),
            kit::field("Show rows where the value", &kit::combo_xml("sqlgf.op", &ops, Op::ALL.iter().position(|o| *o == op).unwrap_or(0), r#"Width="240""#)),
            esc(&current.as_ref().filter(|f| f.op.arity() == 1 || f.op.arity() == 2).map(|f| f.a.clone()).unwrap_or_default()),
            esc(&current.as_ref().map(|f| f.b.clone()).unwrap_or_default()),
            if values.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Text="Values in the loaded rows"/><WrapBox Spacing="8">{boxes}</WrapBox>"#) },
        );
        let list_text = current.as_ref().filter(|f| f.op == Op::In).map(|f| f.a.clone()).unwrap_or_default();
        let setup = move |content: Rid| {
            unsafe { Rtext_editor_set_text(find(content, "sqlgf.items"), cstr(&list_text).as_ptr()) };
            let sync = move |i: i32| {
                let op = Op::ALL[i.clamp(0, Op::ALL.len() as i32 - 1) as usize];
                ui::visible(find(content, "sqlgf.one"), op.arity() == 1 || op.arity() == 2);
                ui::visible(find(content, "sqlgf.two"), op.arity() == 2);
                ui::visible(find(content, "sqlgf.list"), op.arity() == 3);
            };
            sync(kit::combo(content, "sqlgf.op"));
            kit::on_combo(find(content, "sqlgf.op"), sync);
        };
        let me = self.clone();
        let name = col.name.clone();
        let n_values = values.len();
        let vals: Vec<String> = values.into_iter().map(|v| v.0).collect();
        let mut buttons = vec![("apply", "Apply", "primary")];
        if current.is_some() {
            buttons.push(("clear", "Remove this filter", ""));
        }
        kit::dialog(&format!("Filter {}", col.name), 460, &body, &buttons, "Cancel", setup, move |button, content| {
            if button == "clear" {
                me.put_filter(&name, None);
                return Step::Close(1);
            }
            let op = Op::ALL[kit::combo(content, "sqlgf.op").clamp(0, Op::ALL.len() as i32 - 1) as usize];
            let a = kit::text_of(content, "sqlgf.a");
            let b = kit::text_of(content, "sqlgf.b");
            let cond = match op.arity() {
                0 => Cond::new(&name, op, ""),
                3 => {
                    let mut items = filter::parse_list(&ui::editor_text(find(content, "sqlgf.items")));
                    for i in 0..n_values {
                        if kit::checked(content, &format!("sqlgf.v{i}")) && !items.contains(&vals[i]) {
                            items.push(vals[i].clone());
                        }
                    }
                    if items.is_empty() {
                        return Step::Stay(Some("Type or tick at least one value.".into()));
                    }
                    Cond::new(&name, op, &filter::format_list(&items))
                }
                2 => {
                    if a.trim().is_empty() || b.trim().is_empty() {
                        return Step::Stay(Some("Type both ends.".into()));
                    }
                    Cond { column: name.clone(), op, a, b }
                }
                _ => {
                    if a.is_empty() && !matches!(op, Op::Eq | Op::Ne) {
                        return Step::Stay(Some("Type a value.".into()));
                    }
                    Cond::new(&name, op, &a)
                }
            };
            me.put_filter(&name, Some(cond));
            Step::Close(1)
        });
    }

    /// Which columns are shown, in which order, which are pinned.
    pub fn columns_dialog(self: &Rc<Self>) {
        let names = {
            let s = self.st.borrow();
            if s.columns.is_empty() {
                return;
            }
            Self::order_names(&s)
        };
        let state: Rc<RefCell<(Vec<String>, HashSet<String>, HashSet<String>)>> = {
            let s = self.st.borrow();
            let hidden = s.prefs.hidden.iter().cloned().collect();
            let pinned = s.prefs.pinned.iter().cloned().collect();
            Rc::new(RefCell::new((names, hidden, pinned)))
        };
        let render = {
            let state = state.clone();
            Rc::new(move |content: Rid| {
                let host = find(content, "sqlgc.list");
                ui::clear(host);
                let st = state.borrow();
                let mut x = String::new();
                for (i, n) in st.0.iter().enumerate() {
                    x.push_str(&format!(
                        r#"<Border Class="card" Padding="4"><WrapBox Spacing="6"><Checkbox Name="sqlgc.show{i}" Text="{}" Checked="{}" Tooltip="Shown" Width="200"/><Checkbox Name="sqlgc.pin{i}" Text="Pinned" Checked="{}" Tooltip="Stays on the left when scrolling sideways"/><Button Text="▲" Style="Flat" Tooltip="Move up" OnClicked="sqlgc.up:{i}"/><Button Text="▼" Style="Flat" Tooltip="Move down" OnClicked="sqlgc.down:{i}"/></WrapBox></Border>"#,
                        esc(n),
                        !st.1.contains(n),
                        st.2.contains(n)
                    ));
                }
                ui::add_xml(host, &format!(r#"<VBox Spacing="4">{x}</VBox>"#));
            })
        };
        // reads the check boxes back before a move or at the end
        let read = {
            let state = state.clone();
            Rc::new(move |content: Rid| {
                let mut st = state.borrow_mut();
                let names = st.0.clone();
                for (i, n) in names.iter().enumerate() {
                    if find(content, &format!("sqlgc.show{i}")) == R_INVALID_ID {
                        continue;
                    }
                    if kit::checked(content, &format!("sqlgc.show{i}")) {
                        st.1.remove(n);
                    } else {
                        st.1.insert(n.clone());
                    }
                    if kit::checked(content, &format!("sqlgc.pin{i}")) {
                        st.2.insert(n.clone());
                    } else {
                        st.2.remove(n);
                    }
                }
            })
        };
        let body = r#"<Label Class="muted" Wrap="true" Text="Tick the columns to show; pinned columns stay on the left. Dragging a header in the grid moves a column too."/><VBox Name="sqlgc.list" Spacing="4"/>"#;
        let (r1, rd1, st1) = (render.clone(), read.clone(), state.clone());
        let setup = move |content: Rid| {
            r1(content);
            for (act, delta) in [("sqlgc.up", -1isize), ("sqlgc.down", 1)] {
                let (r2, rd2, st2) = (r1.clone(), rd1.clone(), st1.clone());
                rt::on_arg(act, move |i, _| {
                    let Ok(i) = i.parse::<isize>() else { return };
                    rd2(content);
                    {
                        let mut st = st2.borrow_mut();
                        let to = i + delta;
                        if to < 0 || to as usize >= st.0.len() {
                            return;
                        }
                        st.0.swap(i as usize, to as usize);
                    }
                    r2(content);
                });
            }
        };
        let me = self.clone();
        let st3 = state.clone();
        let rd3 = read.clone();
        kit::dialog("Columns", 460, body, &[("apply", "Apply", "primary"), ("reset", "Reset", "")], "Cancel", setup, move |button, content| {
            if button == "reset" {
                me.reset_columns();
                return Step::Close(1);
            }
            rd3(content);
            let st = st3.borrow();
            if st.0.iter().all(|n| st.1.contains(n)) {
                return Step::Stay(Some("Show at least one column.".into()));
            }
            {
                let mut s = me.st.borrow_mut();
                s.prefs.order = st.0.clone();
                s.prefs.hidden = st.0.iter().filter(|n| st.1.contains(*n)).cloned().collect();
                s.prefs.pinned = st.0.iter().filter(|n| st.2.contains(*n)).cloned().collect();
            }
            me.layout_changed();
            Step::Close(1)
        });
    }

    // ----- painting -----

    fn paint(&self, p: *mut RPainter, width: f32, height: f32) {
        {
            let mut s = self.st.borrow_mut();
            s.w = width;
            s.h = height;
            clamp_scroll(&mut s);
        }
        let s = self.st.borrow();
        let k = colors();
        let cw = self.cw.get();
        rect(p, 0.0, 0.0, width, height, k.bg);
        if s.columns.is_empty() {
            txt(p, 13.0, 16.0, 16.0, &s.empty_text, k.dim);
            return;
        }
        let body_w = width - BAR;
        let body_h = height - BAR;
        let (r0, r1, scrolled) = range(&s);
        let frozen: Vec<usize> = (0..s.frozen.min(s.disp.len())).collect();
        let sel = Self::sel_box(&s);
        let edit_key: Vec<usize> = s.edit.as_ref().map(|e| e.key.clone()).unwrap_or_default();
        let fx = gw(&s) + s.fw;
        // the cells: the scrolled columns, then the pinned ones over them
        for (positions, clip_x, clip_w) in [(&scrolled, fx, body_w - fx), (&frozen, gw(&s), s.fw)] {
            if positions.is_empty() || clip_w <= 0.0 {
                continue;
            }
            unsafe { Rdraw_push_clip_rect(p, clip_x, HEAD, clip_w, body_h - HEAD) };
            if clip_x == gw(&s) {
                rect(p, gw(&s), HEAD, s.fw, body_h - HEAD, k.bg);
            }
            for r in r0..r1 {
                let ri = s.view[r];
                let y = HEAD + r as f32 * ROW - s.sy;
                let added = ri >= s.base;
                let gone = s.deleted.contains(&ri);
                if r % 2 == 1 {
                    rect(p, clip_x, y, clip_w, ROW, k.odd);
                }
                if s.picking && s.picked.contains(&ri) {
                    rect(p, clip_x, y, clip_w, ROW, alpha(k.accent, 0.13));
                }
                for &pos in positions.iter() {
                    let c = s.disp[pos];
                    let x = col_x(&s, pos);
                    let w = s.widths[c];
                    let edited = s.edits.get(&ri).is_some_and(|m| m.contains_key(&c));
                    let unset = Self::unset(&s, ri, c);
                    let v = Self::value_of(&s, ri, c);
                    let in_sel = sel.is_some_and(|(a, b, cc0, cc1)| r >= a && r <= b && pos >= cc0 && pos <= cc1);
                    if gone {
                        rect(p, x, y, w, ROW, alpha(k.bad, 0.16));
                    } else if added {
                        rect(p, x, y, w, ROW, alpha(k.good, 0.13));
                    } else if edited {
                        rect(p, x, y, w, ROW, alpha(k.warn, 0.2));
                    }
                    if in_sel {
                        rect(p, x, y, w, ROW, k.sel);
                    }
                    let (shown, color) = if unset {
                        ("default".to_string(), k.dim)
                    } else if v.is_null() {
                        ("NULL".to_string(), k.dim)
                    } else if v.is_special() {
                        (v.cell_text(), alpha(k.accent, 0.95))
                    } else {
                        (v.cell_text().replace("\r\n", "↵").replace('\n', "↵"), k.text)
                    };
                    let max = ((w - 12.0) / cw).floor().max(0.0) as usize;
                    let shown = cut(&shown, max);
                    let right = !unset && !v.is_null() && (matches!(v, Value::Int(_) | Value::Float(_)) || s.columns[c].cat == Cat::Num);
                    let tx = if right { x + w - 6.0 - chars(&shown) as f32 * cw } else { x + 6.0 };
                    unsafe { Rdraw_push_clip_rect(p, x, y, w, ROW) };
                    txt(p, FONT, tx, y + 4.0, &shown, color);
                    unsafe { Rdraw_pop_clip_rect(p) };
                    if gone {
                        rect(p, x + 4.0, y + ROW / 2.0, w - 8.0, 1.0, alpha(k.bad, 0.8));
                    }
                    rect(p, x + w - 1.0, y, 1.0, ROW, k.line);
                }
                rect(p, clip_x, y + ROW - 1.0, clip_w, 1.0, alpha(k.line, 0.6));
            }
            // the active cell, and the cell being edited
            if let Some((r, pos, _, _)) = s.sel {
                if r >= r0 && r < r1 && positions.contains(&pos) {
                    let c = s.disp[pos];
                    let x = col_x(&s, pos);
                    let y = HEAD + r as f32 * ROW - s.sy;
                    let a = if s.focused { k.accent } else { alpha(k.accent, 0.5) };
                    unsafe { Rdraw_rect_outline(p, x, y, s.widths[c], ROW, 0.0, 1.5, a.0, a.1, a.2, a.3) };
                }
            }
            unsafe { Rdraw_pop_clip_rect(p) };
        }
        if let Some(ed) = &s.editor {
            if ed.p < s.disp.len() {
                let x = col_x(&s, ed.p);
                let y = HEAD + ed.r as f32 * ROW - s.sy;
                let w = s.widths[ed.c].max(160.0);
                unsafe { Rdraw_push_clip_rect(p, gw(&s), HEAD, body_w - gw(&s), body_h - HEAD) };
                rect(p, x, y, w, ROW, k.bg);
                rect(p, x, y, w, ROW, alpha(k.accent, 0.12));
                unsafe { Rdraw_rect_outline(p, x, y, w, ROW, 2.0, 2.0, k.accent.0, k.accent.1, k.accent.2, 1.0) };
                let max = ((w - 12.0) / cw).floor().max(1.0) as usize;
                let caret_chars = ed.text[..ed.caret].chars().count();
                let skip = caret_chars.saturating_sub(max.saturating_sub(1));
                let visible: String = ed.text.chars().skip(skip).take(max).collect();
                unsafe { Rdraw_push_clip_rect(p, x, y, w, ROW) };
                txt(p, FONT, x + 6.0, y + 4.0, &visible.replace('\n', "↵"), k.text);
                let cx = x + 6.0 + (caret_chars - skip) as f32 * cw;
                rect(p, cx, y + 3.0, 1.5, ROW - 6.0, k.text);
                unsafe { Rdraw_pop_clip_rect(p) };
                unsafe { Rdraw_pop_clip_rect(p) };
            }
        }

        // the header
        rect(p, 0.0, 0.0, body_w, HEAD, k.head);
        let many_sorts = s.sort.len() > 1;
        let dragging = match s.drag {
            Some(Drag::Head { p, x, moved: true, .. }) => Some((p, x)),
            _ => None,
        };
        for (positions, clip_x, clip_w) in [(&scrolled, fx, body_w - fx), (&frozen, gw(&s), s.fw)] {
            if positions.is_empty() || clip_w <= 0.0 {
                continue;
            }
            unsafe { Rdraw_push_clip_rect(p, clip_x, 0.0, clip_w, HEAD) };
            if clip_x == gw(&s) {
                rect(p, gw(&s), 0.0, s.fw, HEAD, k.head);
            }
            for &pos in positions.iter() {
                let c = s.disp[pos];
                let x = col_x(&s, pos);
                let w = s.widths[c];
                let col = &s.columns[c];
                if sel.is_some_and(|(_, _, a, b)| pos >= a && pos <= b) {
                    rect(p, x, 0.0, w, HEAD, alpha(k.accent, 0.12));
                }
                if dragging.is_some_and(|(dp, _)| dp == pos) {
                    rect(p, x, 0.0, w, HEAD, alpha(k.accent, 0.25));
                }
                let arrow = match s.sort.iter().position(|(sc, _)| *sc == c) {
                    Some(i) => {
                        let a = if s.sort[i].1 { "▼" } else { "▲" };
                        if many_sorts {
                            format!(" {a}{}", i + 1)
                        } else {
                            format!(" {a}")
                        }
                    }
                    None => String::new(),
                };
                let key = if edit_key.contains(&c) { "\u{f084} " } else { "" };
                let pin = if pos < s.frozen { "\u{f08d} " } else { "" };
                let max = ((w - 12.0) / cw).floor().max(0.0) as usize;
                let filtered = s.filters.iter().any(|f| f.column == col.name);
                unsafe { Rdraw_push_clip_rect(p, x, 0.0, w, HEAD) };
                txt(p, FONT, x + 6.0, 4.0, &cut(&format!("{pin}{key}{}{arrow}", col.name), max), k.text);
                let tmax = ((w - 12.0 - FUNNEL) / (cw * 0.875)).floor().max(0.0) as usize;
                txt(p, 10.5, x + 6.0, 22.0, &cut(&col.type_, tmax), k.dim);
                // the funnel that opens the column's filter
                if w >= MIN_COL {
                    let fc = if filtered { k.accent } else { alpha(k.dim, 0.55) };
                    if filtered {
                        rect(p, x + w - FUNNEL - 2.0, 20.0, FUNNEL, 17.0, alpha(k.accent, 0.18));
                    }
                    txt(p, 11.0, x + w - FUNNEL + 2.0, 22.0, "\u{f0b0}", fc);
                }
                unsafe { Rdraw_pop_clip_rect(p) };
                rect(p, x + w - 1.0, 4.0, 1.0, HEAD - 8.0, k.line);
            }
            unsafe { Rdraw_pop_clip_rect(p) };
        }
        // where a dragged column goes
        if let Some((_, mx)) = dragging {
            let to = drop_pos(&s, mx);
            let x = if to < s.disp.len() { col_x(&s, to) } else { s.disp.last().map(|&l| col_x(&s, s.disp.len() - 1) + s.widths[l]).unwrap_or(gw(&s)) };
            rect(p, x.clamp(gw(&s), body_w) - 1.5, 0.0, 3.0, body_h, k.accent);
        }
        if s.frozen > 0 {
            rect(p, fx - 1.0, 0.0, 2.0, body_h, alpha(k.accent, 0.45));
        }
        rect(p, 0.0, HEAD - 1.0, body_w, 1.0, k.line);

        // the gutter
        rect(p, 0.0, HEAD, gw(&s), body_h - HEAD, k.head);
        unsafe { Rdraw_push_clip_rect(p, 0.0, HEAD, gw(&s), body_h - HEAD) };
        for r in r0..r1 {
            let ri = s.view[r];
            let y = HEAD + r as f32 * ROW - s.sy;
            let added = ri >= s.base;
            let gone = s.deleted.contains(&ri);
            let changed = !added && s.edits.get(&ri).is_some_and(|m| !m.is_empty());
            if sel.is_some_and(|(a, b, _, _)| r >= a && r <= b) {
                rect(p, 0.0, y, gw(&s), ROW, alpha(k.accent, 0.14));
            }
            if s.picking && !added {
                check_box(p, 7.0, y + (ROW - 14.0) / 2.0, if s.picked.contains(&ri) { 1 } else { 0 }, &k);
            }
            let (label, color) = if added {
                ("+".to_string(), k.good)
            } else if gone {
                ("−".to_string(), k.bad)
            } else {
                ((r + 1).to_string(), if changed { k.warn } else { k.dim })
            };
            txt(p, 11.0, gw(&s) - 8.0 - chars(&label) as f32 * cw * 0.92, y + 5.0, &label, color);
        }
        unsafe { Rdraw_pop_clip_rect(p) };
        rect(p, gw(&s) - 1.0, 0.0, 1.0, body_h, k.line);
        if s.picking {
            // the box that ticks every row shown: empty, ticked, or some (a dash)
            let loaded = s.view.iter().filter(|&&ri| ri < s.base).count();
            let ticked = s.view.iter().filter(|ri| s.picked.contains(ri)).count();
            check_box(p, 7.0, (HEAD - 14.0) / 2.0, if ticked == 0 { 0 } else if ticked == loaded { 1 } else { 2 }, &k);
            txt(p, FONT, PICK + 8.0, 4.0, if s.writing { "✎" } else { "" }, k.accent);
        } else {
            txt(p, FONT, 8.0, 4.0, if s.writing { "✎" } else { "" }, k.accent);
        }
        if !s.filters.is_empty() {
            txt(p, 11.0, 8.0, 22.0, &format!("\u{f0b0}{}", s.filters.len()), k.accent);
        }

        // the scroll bars
        let content_h = s.view.len() as f32 * ROW;
        let view_h = body_h - HEAD;
        rect(p, body_w, 0.0, BAR, height, k.head);
        rect(p, 0.0, body_h, width, BAR, k.head);
        if content_h > view_h && view_h > 0.0 {
            let (top, len) = thumb(s.sy, content_h, view_h, body_h - HEAD);
            rect(p, body_w + 2.0, HEAD + top, BAR - 4.0, len, alpha(k.text, 0.3));
        }
        let view_w = scroll_w(&s);
        let content_w = s.total - s.fw;
        if content_w > view_w && view_w > 0.0 {
            let (left, len) = thumb(s.sx, content_w, view_w, view_w);
            rect(p, fx + left, body_h + 2.0, len, BAR - 4.0, alpha(k.text, 0.3));
        }
        if s.view.is_empty() {
            let why = if s.rows.is_empty() {
                s.empty_text.clone()
            } else if !s.filters.is_empty() {
                "No row matches the filters.".to_string()
            } else {
                "No row matches the filter.".to_string()
            };
            txt(p, 13.0, gw(&s) + 12.0, HEAD + 10.0, &why, k.dim);
        }
    }

    // ----- events -----

    fn event(self: &Rc<Self>, e: &REvent) -> bool {
        let shift = e.modifiers & R_MOD_SHIFT as u32 != 0;
        let ctrl = e.modifiers & R_MOD_CTRL as u32 != 0;
        let alt = e.modifiers & R_MOD_ALT as u32 != 0;
        let (x, y) = (e.local_x, e.local_y);
        match e.type_ {
            R_EVENT_FOCUS_GAINED | R_EVENT_FOCUS_LOST => {
                let gained = e.type_ == R_EVENT_FOCUS_GAINED;
                self.st.borrow_mut().focused = gained;
                if !gained {
                    self.close_editor(true);
                }
                self.repaint();
                false
            }
            R_EVENT_MOUSE_WHEEL => {
                let mut s = self.st.borrow_mut();
                let (dx, dy) = if e.wheel_precise != 0 { (e.wheel_x * 48.0, e.wheel_y * 48.0) } else { (e.wheel_x * ROW * 3.0, e.wheel_y * ROW * 3.0) };
                if shift && dx == 0.0 {
                    s.sx -= dy;
                } else {
                    s.sy -= dy;
                    s.sx -= dx;
                }
                clamp_scroll(&mut s);
                drop(s);
                self.repaint();
                true
            }
            R_EVENT_MOUSE_DOWN => {
                self.focus();
                let (hit, drag) = {
                    let s = self.st.borrow();
                    let body_w = s.w - BAR;
                    let body_h = s.h - BAR;
                    if x >= body_w && y < body_h {
                        let content_h = s.view.len() as f32 * ROW;
                        let (top, len) = thumb(s.sy, content_h, body_h - HEAD, body_h - HEAD);
                        (None, Some(if y - HEAD >= top && y - HEAD <= top + len { Drag::VBar { grab: y - HEAD - top } } else { Drag::VBar { grab: len / 2.0 } }))
                    } else if y >= body_h {
                        let view_w = scroll_w(&s);
                        let fx = gw(&s) + s.fw;
                        let (left, len) = thumb(s.sx, s.total - s.fw, view_w, view_w);
                        (None, Some(if x - fx >= left && x - fx <= left + len { Drag::HBar { grab: x - fx - left } } else { Drag::HBar { grab: len / 2.0 } }))
                    } else if y < HEAD {
                        // a column edge resizes it, the funnel filters, a click sorts, a drag moves; the corner selects all
                        match edge_at(&s, x) {
                            Some(pos) => (None, Some(Drag::Resize { c: s.disp[pos], start_x: x, start_w: s.widths[s.disp[pos]] })),
                            None => match head_at(&s, x) {
                                Some(pos) => {
                                    let c = s.disp[pos];
                                    let right = col_x(&s, pos) + s.widths[c];
                                    if y >= 18.0 && x >= right - FUNNEL - 2.0 {
                                        (Some(("funnel", 0, pos)), None)
                                    } else {
                                        (Some(("head", 0, pos)), Some(Drag::Head { p: pos, x0: x, x, moved: false, add: shift }))
                                    }
                                }
                                None => (Some(("corner", 0, usize::MAX)), None),
                            },
                        }
                    } else if x < gw(&s) {
                        let r = ((y - HEAD + s.sy) / ROW).floor() as usize;
                        (Some(("gutter", r, 0)), None)
                    } else {
                        (cell_at(&s, x, y).map(|(r, c)| ("cell", r, c)), Some(Drag::Select))
                    }
                };
                if e.button == R_MOUSE_RIGHT {
                    match hit {
                        Some(("cell", r, pos)) => {
                            let inside = Self::sel_box(&self.st.borrow()).is_some_and(|(a, b, c0, c1)| r >= a && r <= b && pos >= c0 && pos <= c1);
                            if !inside {
                                self.close_editor(true);
                                self.select(r as isize, pos as isize, false);
                            }
                            let me = self.clone();
                            rt::later(0.0, move || me.context_menu(r, pos, kit::mouse()));
                        }
                        Some(("head" | "funnel", _, pos)) => {
                            let me = self.clone();
                            rt::later(0.0, move || me.header_menu(pos, kit::mouse()));
                        }
                        Some(("gutter", r, _)) => {
                            // the row's menu: the whole row selected unless it is in the selection already
                            let (inside, len, last, first) = {
                                let s = self.st.borrow();
                                let first = s.sel.map(|x| x.1.min(x.3)).unwrap_or(0);
                                (Self::sel_box(&s).is_some_and(|(a, b, _, _)| r >= a && r <= b), s.view.len(), s.disp.len().saturating_sub(1), first)
                            };
                            if r < len {
                                let pos = if inside {
                                    first
                                } else {
                                    self.close_editor(true);
                                    self.st.borrow_mut().sel = Some((r, 0, r, last));
                                    self.selected();
                                    0
                                };
                                let me = self.clone();
                                rt::later(0.0, move || me.context_menu(r, pos, kit::mouse()));
                            }
                        }
                        _ => {}
                    }
                    return true;
                }
                if e.button != R_MOUSE_LEFT {
                    return false;
                }
                match hit {
                    Some(("funnel", _, pos)) => {
                        let c = self.st.borrow().disp.get(pos).copied();
                        if let Some(c) = c {
                            let me = self.clone();
                            rt::later(0.0, move || me.filter_dialog(c));
                        }
                    }
                    Some(("corner", _, _)) => {
                        let (gutter, picking) = {
                            let s = self.st.borrow();
                            (gw(&s), s.picking)
                        };
                        if x < gutter {
                            if picking {
                                // the header box: all rows shown, or none when they all are
                                let all = {
                                    let s = self.st.borrow();
                                    s.view.iter().filter(|&&ri| ri < s.base).all(|ri| s.picked.contains(ri))
                                };
                                self.pick_all(!all);
                            } else {
                                self.select_all();
                            }
                        }
                    }
                    Some(("gutter", r, _)) if self.picking() => self.pick_click(r, shift),
                    Some(("gutter", r, _)) => {
                        let mut s = self.st.borrow_mut();
                        if r < s.view.len() {
                            let last = s.disp.len().saturating_sub(1);
                            s.sel = match (shift, s.sel) {
                                (true, Some((a, _, _, _))) => Some((a, 0, r, last)),
                                _ => Some((r, 0, r, last)),
                            };
                            drop(s);
                            self.selected();
                        }
                    }
                    Some(("cell", r, pos)) => {
                        let editing_here = self.st.borrow().editor.as_ref().is_some_and(|ed| ed.r == r && ed.p == pos);
                        if editing_here {
                            return true;
                        }
                        self.close_editor(true);
                        if e.clicks >= 2 {
                            if !self.start_edit(r, pos, None) {
                                let me = self.clone();
                                rt::later(0.0, move || me.open_value(r, pos));
                            }
                        } else {
                            self.select(r as isize, pos as isize, shift);
                        }
                    }
                    _ => {}
                }
                self.st.borrow_mut().drag = drag;
                if let Some(Drag::VBar { .. } | Drag::HBar { .. }) = drag {
                    self.drag_to(x, y);
                }
                true
            }
            R_EVENT_MOUSE_MOVE => {
                let drag = self.st.borrow().drag;
                if drag.is_some() && unsafe { Rwindow_is_mouse_button_down(e.window, R_MOUSE_LEFT) } != 0 {
                    self.drag_to(x, y);
                    return true;
                }
                if drag.is_some() {
                    // the button went up where we did not see it
                    self.end_drag();
                }
                let s = self.st.borrow();
                let on_edge = y < HEAD && edge_at(&s, x).is_some();
                unsafe { Rwidget_set_cursor(self.widget, if on_edge { R_CURSOR_RESIZE_H } else { R_CURSOR_ARROW }) };
                false
            }
            R_EVENT_MOUSE_UP => {
                self.end_drag();
                true
            }
            R_EVENT_KEY_DOWN => self.key(e.key, ctrl, shift, alt),
            R_EVENT_TEXT => {
                let Some(ch) = char::from_u32(e.codepoint) else { return true };
                if ch.is_control() || (ctrl && !alt) {
                    return true;
                }
                if ch == ' ' && self.picking() && self.st.borrow().editor.is_none() {
                    return true;
                }
                let editing = self.st.borrow().editor.is_some();
                if editing {
                    let mut s = self.st.borrow_mut();
                    if let Some(ed) = s.editor.as_mut() {
                        ed.text.insert(ed.caret, ch);
                        ed.caret += ch.len_utf8();
                    }
                    drop(s);
                    self.repaint();
                    return true;
                }
                // typing over a cell starts editing it with that character
                let at = self.st.borrow().sel.map(|(r, c, _, _)| (r, c));
                if let Some((r, c)) = at {
                    if self.writing() && self.start_edit(r, c, Some(ch.to_string())) {
                        return true;
                    }
                }
                false
            }
            _ => false,
        }
    }

    /// The end of a drag: a header click sorts, a dragged header moves its column, a resized column is kept.
    fn end_drag(&self) {
        let drag = self.st.borrow_mut().drag.take();
        match drag {
            Some(Drag::Head { p, moved: false, add, .. }) => self.header_click(p, add),
            Some(Drag::Head { p, x, moved: true, .. }) => {
                let to = drop_pos(&self.st.borrow(), x);
                self.move_column(p, to);
                self.repaint();
            }
            Some(Drag::Resize { c, .. }) => {
                {
                    let mut s = self.st.borrow_mut();
                    if let (Some(name), Some(w)) = (s.columns.get(c).map(|x| x.name.clone()), s.widths.get(c).copied()) {
                        s.prefs.widths.insert(name, w);
                    }
                }
                let prefs = self.layout_prefs();
                if let Some(f) = self.hooks.borrow().on_layout.as_ref() {
                    f(prefs);
                }
            }
            _ => {}
        }
    }

    fn drag_to(&self, x: f32, y: f32) {
        let drag = self.st.borrow().drag;
        match drag {
            Some(Drag::Select) => {
                let hit = cell_at(&self.st.borrow(), x, y);
                if let Some((r, c)) = hit {
                    let mut s = self.st.borrow_mut();
                    if let Some(sel) = s.sel.as_mut() {
                        if (sel.2, sel.3) != (r, c) {
                            sel.2 = r;
                            sel.3 = c;
                            drop(s);
                            self.selected();
                        }
                    }
                }
            }
            Some(Drag::Head { p, x0, add, moved, .. }) => {
                let moved = moved || (x - x0).abs() > 6.0;
                self.st.borrow_mut().drag = Some(Drag::Head { p, x0, x, moved, add });
                self.repaint();
            }
            Some(Drag::Resize { c, start_x, start_w }) => {
                let mut s = self.st.borrow_mut();
                if c < s.widths.len() {
                    s.widths[c] = (start_w + x - start_x).max(MIN_COL);
                    layout(&mut s);
                }
                drop(s);
                self.repaint();
            }
            Some(Drag::VBar { grab }) => {
                let mut s = self.st.borrow_mut();
                let view = s.h - BAR - HEAD;
                let content = s.view.len() as f32 * ROW;
                let (_, len) = thumb(s.sy, content, view, view);
                let track = (view - len).max(1.0);
                s.sy = ((y - HEAD - grab) / track).clamp(0.0, 1.0) * (content - view).max(0.0);
                clamp_scroll(&mut s);
                drop(s);
                self.repaint();
            }
            Some(Drag::HBar { grab }) => {
                let mut s = self.st.borrow_mut();
                let view = scroll_w(&s);
                let content = s.total - s.fw;
                let (_, len) = thumb(s.sx, content, view, view);
                let track = (view - len).max(1.0);
                s.sx = ((x - gw(&s) - s.fw - grab) / track).clamp(0.0, 1.0) * (content - view).max(0.0);
                clamp_scroll(&mut s);
                drop(s);
                self.repaint();
            }
            None => {}
        }
    }

    /// A click on a header: sorts by that column (Shift: adds it as one more sort key).
    fn header_click(&self, pos: usize, add: bool) {
        let keys = {
            let mut s = self.st.borrow_mut();
            let Some(&c) = s.disp.get(pos) else { return };
            s.sort = filter::toggle_sort(&s.sort, c, add);
            s.sort.iter().map(|(c, d)| (s.columns[*c].name.clone(), *d)).collect::<Vec<_>>()
        };
        self.sorted(keys);
    }

    fn sorted(&self, keys: Vec<(String, bool)>) {
        if self.server_sort() {
            let h = self.hooks.borrow();
            if let Some(f) = h.on_sorts.as_ref() {
                f(keys);
            } else if let Some(f) = h.on_sort.as_ref() {
                f(keys.first().cloned());
            }
            drop(h);
            self.repaint();
        } else {
            self.rebuild(true);
        }
    }

    fn set_sort_keys(&self, keys: Vec<(usize, bool)>) {
        let names = {
            let mut s = self.st.borrow_mut();
            s.sort = keys;
            s.sort.iter().map(|(c, d)| (s.columns[*c].name.clone(), *d)).collect::<Vec<_>>()
        };
        self.sorted(names);
    }

    fn key(self: &Rc<Self>, key: RKey, ctrl: bool, shift: bool, alt: bool) -> bool {
        // the cell editor first
        let editing = self.st.borrow().editor.is_some();
        if editing {
            let mut s = self.st.borrow_mut();
            let ed = s.editor.as_mut().unwrap_or_else(|| unreachable!());
            let prev = |t: &str, i: usize| t[..i].char_indices().next_back().map(|(j, _)| j).unwrap_or(0);
            let next = |t: &str, i: usize| t[i..].chars().next().map(|c| i + c.len_utf8()).unwrap_or(i);
            match key {
                R_KEY_LEFT => ed.caret = prev(&ed.text, ed.caret),
                R_KEY_RIGHT => ed.caret = next(&ed.text, ed.caret),
                R_KEY_HOME => ed.caret = 0,
                R_KEY_END => ed.caret = ed.text.len(),
                R_KEY_BACKSPACE => {
                    if ed.caret > 0 {
                        let p = prev(&ed.text, ed.caret);
                        ed.text.replace_range(p..ed.caret, "");
                        ed.caret = p;
                    }
                }
                R_KEY_DELETE => {
                    let n = next(&ed.text, ed.caret);
                    ed.text.replace_range(ed.caret..n, "");
                }
                R_KEY_V if ctrl => {
                    let clip = ui::clipboard_get();
                    ed.text.insert_str(ed.caret, &clip);
                    ed.caret += clip.len();
                }
                R_KEY_C if ctrl => ui::clipboard_set(&ed.text),
                R_KEY_ENTER | R_KEY_KP_ENTER => {
                    let (r, c) = (ed.r, ed.p);
                    drop(s);
                    self.close_editor(true);
                    self.select(r as isize + 1, c as isize, false);
                    return true;
                }
                R_KEY_TAB => {
                    let (r, c) = (ed.r, ed.p);
                    drop(s);
                    self.close_editor(true);
                    self.select(r as isize, c as isize + if shift { -1 } else { 1 }, false);
                    return true;
                }
                R_KEY_ESCAPE => {
                    drop(s);
                    self.close_editor(false);
                    return true;
                }
                _ => return true,
            }
            drop(s);
            self.repaint();
            return true;
        }
        if key == R_KEY_ESCAPE && self.picking() {
            self.set_picking(false);
            return true;
        }
        if key == R_KEY_SPACE && self.picking() {
            let rows: Vec<usize> = {
                let s = self.st.borrow();
                Self::sel_box(&s).map(|(r0, r1, _, _)| (r0..=r1).filter_map(|r| s.view.get(r).copied()).filter(|ri| *ri < s.base).collect()).unwrap_or_default()
            };
            if !rows.is_empty() {
                let on = !rows.iter().all(|ri| self.st.borrow().picked.contains(ri));
                {
                    let mut s = self.st.borrow_mut();
                    for ri in rows {
                        if on {
                            s.picked.insert(ri);
                        } else {
                            s.picked.remove(&ri);
                        }
                    }
                }
                self.pick_changed();
            }
            return true;
        }
        if ctrl && key == R_KEY_A {
            self.select_all();
            return true;
        }
        let (sel, view_len, cols, page) = {
            let s = self.st.borrow();
            (s.sel, s.view.len(), s.disp.len(), (((s.h - BAR - HEAD) / ROW).floor() as isize - 1).max(1))
        };
        let Some((r, c, r2, c2)) = sel else { return false };
        let (cr, cc) = if shift { (r2 as isize, c2 as isize) } else { (r as isize, c as isize) };
        let mv = |rr: isize, ccol: isize| {
            self.select(rr, ccol, shift);
            true
        };
        match key {
            R_KEY_UP => return mv(if ctrl { 0 } else { cr - 1 }, cc),
            R_KEY_DOWN => return mv(if ctrl { view_len as isize - 1 } else { cr + 1 }, cc),
            R_KEY_LEFT => return mv(cr, if ctrl { 0 } else { cc - 1 }),
            R_KEY_RIGHT => return mv(cr, if ctrl { cols as isize - 1 } else { cc + 1 }),
            R_KEY_PAGE_UP => return mv(cr - page, cc),
            R_KEY_PAGE_DOWN => return mv(cr + page, cc),
            R_KEY_HOME => return mv(if ctrl { 0 } else { cr }, 0),
            R_KEY_END => return mv(if ctrl { view_len as isize - 1 } else { cr }, cols as isize - 1),
            R_KEY_TAB => return mv(cr, cc + if shift { -1 } else { 1 }),
            R_KEY_ENTER | R_KEY_KP_ENTER | R_KEY_F2 => {
                if !self.start_edit(r, c, None) && key != R_KEY_F2 {
                    let me = self.clone();
                    rt::later(0.0, move || me.open_value(r, c));
                }
                return true;
            }
            R_KEY_F4 => {
                let me = self.clone();
                rt::later(0.0, move || me.open_value(r, c));
                return true;
            }
            R_KEY_DELETE => {
                if self.writing() {
                    if ctrl {
                        self.delete_selected();
                    } else {
                        self.set_selected(Value::Null);
                    }
                    return true;
                }
                return false;
            }
            _ => {}
        }
        if ctrl && key == R_KEY_C {
            self.copy(shift, false);
            return true;
        }
        if ctrl && key == R_KEY_E {
            let me = self.clone();
            rt::later(0.0, move || me.row_form(Some(r)));
            return true;
        }
        let _ = alt;
        false
    }

    /// The menu of a column header: sort, filter, hide, pin, the columns dialog.
    fn header_menu(self: &Rc<Self>, pos: usize, at: (f32, f32)) {
        let (c, name, pinned, filtered, any_filter, sorted_here, nshown) = {
            let s = self.st.borrow();
            let Some(&c) = s.disp.get(pos) else { return };
            let name = s.columns[c].name.clone();
            (c, name.clone(), pos < s.frozen, s.filters.iter().any(|f| f.column == name), !s.filters.is_empty(), s.sort.iter().any(|k| k.0 == c), s.disp.len())
        };
        let me = self.clone();
        let mut items: Vec<Item> = Vec::new();
        for (label, desc, add) in [("Sort ascending", false, false), ("Sort descending", true, false), ("Add to the sort, ascending\tShift+click", false, true), ("Add to the sort, descending", true, true)] {
            let me = me.clone();
            items.push(kit::item(label, move || {
                let mut keys = if add { me.st.borrow().sort.clone() } else { Vec::new() };
                keys.retain(|k| k.0 != c);
                keys.push((c, desc));
                me.set_sort_keys(keys);
            }));
        }
        if sorted_here || !self.st.borrow().sort.is_empty() {
            let me = me.clone();
            items.push(kit::item("Clear the sort", move || me.set_sort_keys(Vec::new())));
        }
        items.push(kit::sep());
        {
            let me = me.clone();
            items.push(kit::item(&format!("Filter {name}…"), move || me.filter_dialog(c)));
        }
        if filtered {
            let (me, n) = (me.clone(), name.clone());
            items.push(kit::item("Remove this filter", move || me.put_filter(&n, None)));
        }
        if any_filter {
            let me = me.clone();
            items.push(kit::item("Remove all filters", move || me.clear_filters()));
        }
        items.push(kit::sep());
        if nshown > 1 {
            let me = me.clone();
            items.push(kit::item("Hide this column", move || me.hide_column(c)));
        }
        {
            let me = me.clone();
            items.push(kit::item(if pinned { "Unpin (scrolls again)" } else { "Pin on the left (freeze)" }, move || me.pin_column(c, !pinned)));
        }
        {
            let me = me.clone();
            items.push(kit::item("Columns…", move || me.columns_dialog()));
        }
        items.push(kit::item("Fit the columns to their content", move || {
            {
                let mut s = me.st.borrow_mut();
                me.auto_widths(&mut s);
                s.prefs.widths.clear();
            }
            me.layout_changed();
        }));
        kit::menu_at(at.0, at.1, items);
    }

    fn context_menu(self: &Rc<Self>, r: usize, pos: usize, at: (f32, f32)) {
        let (many, writing, editable, added, gone, col, value, nrows) = {
            let s = self.st.borrow();
            let Some(&ri) = s.view.get(r) else { return };
            let Some(&c) = s.disp.get(pos) else { return };
            let many = Self::sel_box(&s).is_some_and(|(a, b, c0, c1)| (b - a + 1) * (c1 - c0 + 1) > 1);
            let nrows = Self::sel_box(&s).map(|(a, b, _, _)| b - a + 1).unwrap_or(1);
            (many, s.writing, s.edit.is_some(), ri >= s.base, s.deleted.contains(&ri), s.columns[c].clone(), Self::value_of(&s, ri, c), nrows)
        };
        let me = self.clone();
        let mut items: Vec<Item> = vec![
            kit::item(if many { "Copy cells\tCtrl+C" } else { "Copy\tCtrl+C" }, {
                let me = me.clone();
                move || me.copy(false, false)
            }),
            kit::item("Copy with column names\tCtrl+Shift+C", {
                let me = me.clone();
                move || me.copy(true, false)
            }),
            kit::item("Copy as JSON", {
                let me = me.clone();
                move || me.copy(false, true)
            }),
            kit::item("Copy as Markdown table", {
                let me = me.clone();
                move || me.copy_as("md")
            }),
            kit::item("Copy as SQL INSERT", {
                let me = me.clone();
                move || me.copy_as("sql")
            }),
            kit::item("View value…\tF4", {
                let me = me.clone();
                move || me.open_value(r, pos)
            }),
        ];
        if self.hooks.borrow().on_panel.is_some() {
            let me = me.clone();
            items.push(kit::item("Value panel", move || {
                if let Some(f) = me.hooks.borrow().on_panel.as_ref() {
                    f();
                }
            }));
        }
        // filter by this value
        if !value.is_special() {
            items.push(kit::sep());
            let (me1, n1) = (me.clone(), col.name.clone());
            if value.is_null() {
                items.push(kit::item(&format!("Filter: {} is NULL", col.name), move || me1.put_filter(&n1, Some(Cond::new(&n1, Op::IsNull, "")))));
            } else {
                let v = value.full_text();
                let short = kit::one_line(&v, 24);
                let v1 = v.clone();
                items.push(kit::item(&format!("Filter: {} = {short}", col.name), move || me1.put_filter(&n1, Some(Cond::new(&n1, Op::Eq, &v1)))));
                let (me2, n2) = (me.clone(), col.name.clone());
                items.push(kit::item(&format!("Filter: {} ≠ {short}", col.name), move || me2.put_filter(&n2, Some(Cond::new(&n2, Op::Ne, &v)))));
            }
            let (me3, c3) = (me.clone(), self.st.borrow().disp[pos]);
            items.push(kit::item(&format!("Filter {}…", col.name), move || me3.filter_dialog(c3)));
        }
        if let Some(extra) = self.hooks.borrow().menu.as_ref() {
            items.extend(extra(&col, &value));
        }
        items.push(kit::sep());
        {
            let me = me.clone();
            items.push(kit::item(&format!("Export {}…", kit::plural(nrows, "selected row", "selected rows")), move || me.export_selected()));
        }
        if self.hooks.borrow().on_generate.is_some() {
            for (what, label) in [("insert", "Generate INSERT for the selected rows"), ("update", "Generate UPDATE for the selected rows"), ("delete", "Generate DELETE for the selected rows")] {
                let me = me.clone();
                items.push(kit::item(label, move || {
                    let (cols, rows) = me.selected_rows(true);
                    if let Some(f) = me.hooks.borrow().on_generate.as_ref() {
                        f(what, cols, rows);
                    }
                }));
            }
        }
        items.push(kit::sep());
        if editable && !gone {
            items.push(kit::item(if added { "Edit new row…\tCtrl+E" } else { "Edit row…\tCtrl+E" }, {
                let me = me.clone();
                move || me.row_form(Some(r))
            }));
        } else {
            items.push(kit::item("View row…\tCtrl+E", {
                let me = me.clone();
                move || me.row_form(Some(r))
            }));
        }
        if editable {
            items.push(kit::item("Add row with form…", {
                let me = me.clone();
                move || me.row_form(None)
            }));
        }
        if writing {
            items.push(kit::sep());
            items.push(kit::item("Edit cell\tF2", {
                let me = me.clone();
                move || {
                    me.start_edit(r, pos, None);
                    me.focus();
                }
            }));
            items.push(kit::item("Set NULL\tDel", {
                let me = me.clone();
                move || me.set_selected(Value::Null)
            }));
            items.push(kit::sep());
            items.push(kit::item("Add row", {
                let me = me.clone();
                move || me.add_row(false)
            }));
            items.push(kit::item("Duplicate row", {
                let me = me.clone();
                move || me.add_row(true)
            }));
            items.push(kit::item("Delete row\tCtrl+Del", move || me.delete_selected()));
        }
        kit::menu_at(at.0, at.1, items);
    }

    // ----- the Select mode -----

    pub fn picking(&self) -> bool {
        self.st.borrow().picking
    }

    /// The Select mode on or off (off unticks every row).
    pub fn set_picking(&self, on: bool) {
        {
            let mut s = self.st.borrow_mut();
            if s.picking == on {
                return;
            }
            s.picking = on;
            s.picked.clear();
            s.pick_from = None;
            clamp_scroll(&mut s);
        }
        self.pick_changed();
        if on {
            self.focus();
        }
    }

    /// The number of the Select mode's action bar (its actions are "sqlpick.*:N"; scripted shots).
    #[allow(dead_code)]
    pub fn pick_bar(&self) -> u64 {
        self.pick_bar.get()
    }

    pub(crate) fn set_pick_bar(&self, n: u64) {
        self.pick_bar.set(n);
    }

    fn pick_changed(&self) {
        self.repaint();
        let n = self.pick_bar.get();
        if n != 0 {
            rowops::refresh(n);
        }
    }

    pub fn picked_count(&self) -> usize {
        self.st.borrow().picked.len()
    }

    /// Ticks (or unticks) every loaded row shown.
    pub fn pick_all(&self, on: bool) {
        {
            let mut s = self.st.borrow_mut();
            if !s.picking {
                return;
            }
            let rows: Vec<usize> = s.view.iter().copied().filter(|ri| *ri < s.base).collect();
            for ri in rows {
                if on {
                    s.picked.insert(ri);
                } else {
                    s.picked.remove(&ri);
                }
            }
        }
        self.pick_changed();
    }

    /// A click on a row's box: ticks or unticks it; with Shift, ticks every row from the last one clicked.
    fn pick_click(&self, r: usize, shift: bool) {
        {
            let mut s = self.st.borrow_mut();
            let Some(&ri) = s.view.get(r) else { return };
            if ri >= s.base {
                return;
            }
            let from = s.pick_from.and_then(|f| s.view.iter().position(|&x| x == f));
            match (shift, from) {
                (true, Some(f)) => {
                    let rows: Vec<usize> = s.view[f.min(r)..=f.max(r)].iter().copied().filter(|x| *x < s.base).collect();
                    s.picked.extend(rows);
                }
                _ => {
                    if !s.picked.remove(&ri) {
                        s.picked.insert(ri);
                    }
                }
            }
            s.pick_from = Some(ri);
        }
        self.pick_changed();
    }

    /// Ticks rows by their index in the rows loaded (the self-test).
    #[allow(dead_code)]
    pub fn pick_rows(&self, rows: &[usize]) {
        {
            let mut s = self.st.borrow_mut();
            let base = s.base;
            s.picked.extend(rows.iter().copied().filter(|r| *r < base));
        }
        self.pick_changed();
    }

    /// The ticked rows in the order shown, then those a filter hides now.
    fn picked_order(s: &State) -> Vec<usize> {
        let mut out: Vec<usize> = s.view.iter().copied().filter(|ri| s.picked.contains(ri)).collect();
        let shown: HashSet<usize> = out.iter().copied().collect();
        let mut rest: Vec<usize> = s.picked.iter().copied().filter(|ri| !shown.contains(ri)).collect();
        rest.sort();
        out.extend(rest);
        out
    }

    /// The ticked rows: with all columns in their order (all_columns), or the shown columns in display order.
    pub fn picked_rows(&self, all_columns: bool) -> (Vec<Col>, Vec<Vec<Value>>) {
        let s = self.st.borrow();
        let cols: Vec<usize> = if all_columns { (0..s.columns.len()).collect() } else { s.disp.clone() };
        let rows = Self::picked_order(&s).into_iter().map(|ri| cols.iter().map(|&c| Self::value_of(&s, ri, c)).collect()).collect();
        (cols.iter().map(|&c| s.columns[c].clone()).collect(), rows)
    }

    /// DELETE ("delete") or INSERT copies ("insert") of the ticked rows, and how many values the copies leave out.
    /// None: the result cannot be edited.
    pub fn picked_changes(&self, what: &str) -> Option<(Vec<Change>, usize)> {
        let s = self.st.borrow();
        let e = s.edit.as_ref()?;
        let names: Vec<String> = s.columns.iter().map(|c| c.name.clone()).collect();
        let order = Self::picked_order(&s);
        let rows: Vec<&[Value]> = order.iter().map(|&ri| s.rows[ri].as_slice()).collect();
        if what == "delete" {
            return Some((rowops::delete_changes(&names, &e.key, &rows), 0));
        }
        // the key, and what the database fills or computes, are left to it
        let mut skip: HashSet<usize> = e.key.iter().copied().collect();
        skip.extend(e.readonly.iter().copied());
        for (c, inf) in e.info.iter().enumerate() {
            if inf.as_ref().is_some_and(|i| i.auto_increment || i.generated.is_some()) {
                skip.insert(c);
            }
        }
        Some(rowops::insert_changes(&names, &skip, &rows))
    }

    /// Hands changes of whole rows to the host (it confirms and runs them). False when nothing runs.
    pub fn run_changes(&self, req: RunReq) -> bool {
        let h = self.hooks.borrow();
        match h.on_run.as_ref() {
            Some(f) => f(&req),
            None => {
                crate::views::toast_error("Rows cannot be changed from here.");
                false
            }
        }
    }

    /// The connection and table the rows come from, when the host knows them.
    pub fn source(&self) -> (Option<String>, Option<Ctx>) {
        self.hooks.borrow().source.as_ref().map(|f| f()).unwrap_or((None, None))
    }

    /// The key columns of an editable result.
    pub fn key_names(&self) -> Option<Vec<String>> {
        let s = self.st.borrow();
        s.edit.as_ref().map(|e| e.key.iter().map(|&c| s.columns[c].name.clone()).collect())
    }

    /// The columns the database computes (they are never written).
    pub fn readonly_names(&self) -> Vec<String> {
        let s = self.st.borrow();
        s.edit.as_ref().map(|e| e.readonly.iter().map(|&c| s.columns[c].name.clone()).collect()).unwrap_or_default()
    }

    /// The selected rows (the shown columns) to a file.
    pub fn export_selected(&self) {
        let (cols, rows) = self.selected_rows(false);
        if rows.is_empty() {
            return crate::views::toast("Select rows first");
        }
        if let Some(f) = self.hooks.borrow().on_export.as_ref() {
            return f(cols, rows);
        }
        super::tools::export_rows_dialog(None, None, cols, rows, "rows");
    }
}

/// The key of a row as text (to find the row again in new rows).
fn key_text(key: &[usize], row: &[Value]) -> Vec<String> {
    key.iter().map(|&c| row.get(c).map(|v| if v.is_null() { "\u{0}".to_string() } else { v.full_text() }).unwrap_or_default()).collect()
}

/// The width of the gutter (row numbers, and the check boxes in the Select mode).
fn gw(s: &State) -> f32 {
    if s.picking {
        GUTTER + PICK
    } else {
        GUTTER
    }
}

/// Puts the prefs into the display order and the widths.
fn apply_prefs(s: &mut State) {
    let names: Vec<String> = s.columns.iter().map(|c| c.name.clone()).collect();
    let (disp, frozen) = s.prefs.display(&names);
    s.disp = disp;
    s.frozen = frozen;
    if s.widths.len() != s.columns.len() {
        s.widths.resize(s.columns.len(), 120.0);
    }
    for (c, n) in names.iter().enumerate() {
        if let Some(w) = s.prefs.widths.get(n) {
            s.widths[c] = w.max(MIN_COL);
        }
    }
    layout(s);
}

fn layout(s: &mut State) {
    let mut x = 0.0;
    let mut lefts = Vec::with_capacity(s.disp.len());
    let mut fw = 0.0;
    for (pos, &c) in s.disp.iter().enumerate() {
        lefts.push(x);
        x += s.widths.get(c).copied().unwrap_or(120.0);
        if pos + 1 == s.frozen {
            fw = x;
        }
    }
    s.lefts = lefts;
    s.total = x;
    // pinned columns never take more than most of the width
    s.fw = if s.frozen == 0 { 0.0 } else { fw };
}

/// Where a display position is drawn (pinned ones do not scroll).
fn col_x(s: &State, pos: usize) -> f32 {
    gw(&s) + s.lefts.get(pos).copied().unwrap_or(0.0) - if pos < s.frozen { 0.0 } else { s.sx }
}

/// The width of the part that scrolls sideways.
fn scroll_w(s: &State) -> f32 {
    (s.w - BAR - gw(&s) - s.fw).max(0.0)
}

fn clamp_scroll(s: &mut State) {
    let view_h = (s.h - BAR - HEAD).max(0.0);
    s.sy = s.sy.clamp(0.0, (s.view.len() as f32 * ROW - view_h).max(0.0));
    s.sx = s.sx.clamp(0.0, (s.total - s.fw - scroll_w(s)).max(0.0));
}

/// The rows in view (end exclusive) and the scrolled display positions in view.
fn range(s: &State) -> (usize, usize, Vec<usize>) {
    let r0 = (s.sy / ROW).floor() as usize;
    let r1 = (((s.sy + s.h - HEAD) / ROW).ceil() as usize + 1).min(s.view.len());
    let left = s.sx;
    let right = s.sx + scroll_w(s);
    let cols = (s.frozen..s.disp.len())
        .filter(|&p| {
            let l = s.lefts[p] - s.fw;
            l + s.widths[s.disp[p]] >= left && l <= right
        })
        .collect();
    (r0.min(r1), r1, cols)
}

/// The display position under x in the header or the cells.
fn head_at(s: &State, x: f32) -> Option<usize> {
    if x < gw(&s) || x > s.w - BAR {
        return None;
    }
    if x < gw(&s) + s.fw {
        return (0..s.frozen).find(|&p| x >= col_x(s, p) && x < col_x(s, p) + s.widths[s.disp[p]]);
    }
    (s.frozen..s.disp.len()).find(|&p| x >= col_x(s, p) && x < col_x(s, p) + s.widths[s.disp[p]])
}

/// The column whose right edge is under x (to resize it).
fn edge_at(s: &State, x: f32) -> Option<usize> {
    if x <= gw(&s) {
        return None;
    }
    let near = |p: usize| (col_x(s, p) + s.widths[s.disp[p]] - x).abs() <= 4.0;
    if x <= gw(&s) + s.fw + 4.0 {
        if let Some(p) = (0..s.frozen).find(|&p| near(p)) {
            return Some(p);
        }
    }
    (s.frozen..s.disp.len()).find(|&p| near(p) && col_x(s, p) + s.widths[s.disp[p]] > gw(&s) + s.fw)
}

fn cell_at(s: &State, x: f32, y: f32) -> Option<(usize, usize)> {
    if y < HEAD || y > s.h - BAR {
        return None;
    }
    let r = ((y - HEAD + s.sy) / ROW).floor() as usize;
    let p = head_at(s, x)?;
    (r < s.view.len()).then_some((r, p))
}

/// The display position a dragged header goes before (the end: the count).
fn drop_pos(s: &State, x: f32) -> usize {
    for p in 0..s.disp.len() {
        let mid = col_x(s, p) + s.widths[s.disp[p]] / 2.0;
        let visible = p < s.frozen || col_x(s, p) + s.widths[s.disp[p]] > gw(&s) + s.fw;
        if visible && x < mid {
            return p;
        }
    }
    s.disp.len()
}

/// Where the thumb of a scroll bar is: (offset, length) along a track.
fn thumb(pos: f32, content: f32, view: f32, track: f32) -> (f32, f32) {
    if content <= 0.0 || view >= content {
        return (0.0, track);
    }
    let len = (track * view / content).max(24.0).min(track);
    let max = (content - view).max(1.0);
    ((track - len) * (pos / max).clamp(0.0, 1.0), len)
}

fn reveal(s: &mut State, r: usize, pos: usize) {
    let view_h = s.h - BAR - HEAD;
    let top = r as f32 * ROW;
    if top < s.sy {
        s.sy = top;
    } else if top + ROW > s.sy + view_h {
        s.sy = top + ROW - view_h;
    }
    if pos >= s.frozen && pos < s.lefts.len() {
        let view_w = scroll_w(s);
        let left = s.lefts[pos] - s.fw;
        let w = s.widths[s.disp[pos]];
        if left < s.sx {
            s.sx = left;
        } else if left + w > s.sx + view_w {
            s.sx = left + w - view_w;
        }
    }
    clamp_scroll(s);
}

unsafe extern "C" fn paint_cb(_w: Rid, painter: *mut RPainter, width: f32, height: f32, data: *mut c_void) {
    let g = &*(data as *const Grid);
    g.paint(painter, width, height);
}

unsafe extern "C" fn event_cb(_w: Rid, event: *const REvent, data: *mut c_void) -> i32 {
    // a clone of the Rc for the duration of the event (the closures it starts keep the grid alive)
    let ptr = data as *const Grid;
    Rc::increment_strong_count(ptr);
    let g = Rc::from_raw(ptr);
    g.event(&*event) as i32
}

unsafe extern "C" fn destroy_cb(_w: Rid, data: *mut c_void) {
    drop(Rc::from_raw(data as *const Grid));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_match_without_a_copy() {
        assert!(contains_lower("Hello World", "lo wo"));
        assert!(contains_lower("ÀBC déf", "àbc d"));
        assert!(!contains_lower("abc", "abcd"));
        assert!(!contains_lower("abc", "é"));
        assert!(contains_lower("", ""));
    }

    fn state(widths: &[f32], prefs: ColPrefs) -> State {
        let mut s = State { columns: widths.iter().enumerate().map(|(i, _)| Col { name: format!("c{i}"), ..Default::default() }).collect(), widths: widths.to_vec(), prefs, w: 400.0, h: 300.0, ..Default::default() };
        apply_prefs(&mut s);
        s
    }

    #[test]
    fn sql_grid_geometry() {
        assert_eq!(natural("a2", "a10"), std::cmp::Ordering::Less);
        assert_eq!(natural("B", "a"), std::cmp::Ordering::Greater);
        assert_eq!(compare(&Value::Text("10".into()), &Value::Text("9".into()), true), std::cmp::Ordering::Greater);
        assert_eq!(cut("abcdef", 4), "abc…");
        assert_eq!(thumb(0.0, 100.0, 200.0, 50.0), (0.0, 50.0));
        // c2 pinned: shown first, does not scroll
        let mut s = state(&[100.0, 100.0, 100.0, 100.0, 100.0], ColPrefs { pinned: vec!["c2".into()], hidden: vec!["c4".into()], ..Default::default() });
        assert_eq!((s.disp.clone(), s.frozen, s.fw, s.total), (vec![2, 0, 1, 3], 1, 100.0, 400.0));
        s.sx = 50.0;
        clamp_scroll(&mut s);
        assert_eq!(s.sx, 50.0);
        assert_eq!(col_x(&s, 0), GUTTER);
        assert_eq!(col_x(&s, 1), GUTTER + 100.0 - 50.0);
        // the pinned column is hit over the scrolled one under it
        assert_eq!(head_at(&s, GUTTER + 60.0), Some(0));
        assert_eq!(head_at(&s, GUTTER + 120.0), Some(1));
        assert_eq!(edge_at(&s, GUTTER + 100.0), Some(0));
        assert_eq!(drop_pos(&s, GUTTER + 10.0), 0);
        assert_eq!(drop_pos(&s, 1000.0), 4);
        let (_, _, cols) = range(&s);
        assert_eq!(cols, vec![1, 2, 3]);
        reveal(&mut s, 0, 3);
        assert!(s.sx >= 300.0 - scroll_w(&s) - 0.01);
    }
}

/// Headless self-test hook (sqlui::selftest): a grid with filters, pinned columns, the filter and columns dialogs
/// and the value panel, on the throwaway SQLite connection's sample rows.
pub fn selftest(conn: &str) {
    selftest_run(conn);
}

fn selftest_run(conn: &str) {
    let fail = |what: &str| eprintln!("sql selftest grid: {what}");
    // a result grid of its own: filters and sorts in memory
    let host = widget_from_xml(r#"<Custom Clip="true"/>"#);
    let g = Grid::new(host, Hooks::default());
    let col = |n: &str, cat: Cat, t: &str| Col { name: n.into(), cat, type_: t.into(), ..Default::default() };
    let png: Vec<u8> = super::chart::chartdraw::png(&[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255], 2, 2);
    let rows = vec![
        vec![Value::Int(1), Value::Text("Ann".into()), Value::Float(150.5), Value::Text("{\"tags\": [\"a\", \"b\"], \"n\": 1}".into()), Value::Bin { size: png.len(), bytes: png.clone() }],
        vec![Value::Int(2), Value::Text("Bob".into()), Value::Int(20), Value::Null, Value::Null],
        vec![Value::Int(3), Value::Text("Cleo, Jr.".into()), Value::Int(75), Value::Text("[1, 2, 3]".into()), Value::Null],
    ];
    g.set_data(vec![col("id", Cat::Num, "integer"), col("name", Cat::Text, "text"), col("total", Cat::Num, "real"), col("doc", Cat::Json, "json"), col("pic", Cat::Bin, "blob")], rows, None, false);
    g.put_filter("total", Some(Cond::new("total", Op::Gt, "50")));
    if g.shown() != 2 {
        fail(&format!("filter total > 50 shows {} rows", g.shown()));
    }
    g.put_filter("name", Some(Cond::new("name", Op::In, &filter::format_list(&["Cleo, Jr.".to_string()]))));
    if g.shown() != 1 {
        fail(&format!("two filters show {} rows", g.shown()));
    }
    g.clear_filters();
    g.set_sorts(&[("total".into(), true)]);
    if g.shown_rows().first().map(|r| r[0].clone()) != Some(Value::Int(1)) {
        fail("sort by total descending");
    }
    g.pin_column(1, true);
    g.hide_column(4);
    g.move_column(3, 1);
    let (cols, _) = g.shown_table();
    let names: Vec<String> = cols.iter().map(|c| c.name.clone()).collect();
    if names.first().map(|s| s.as_str()) != Some("name") || names.contains(&"pic".to_string()) {
        fail(&format!("pinned / hidden / moved columns: {names:?}"));
    }
    g.reset_columns();
    g.filter_dialog(1);
    g.filter_dialog(2);
    g.columns_dialog();
    g.select(0, 3, false);
    let vhost = widget_from_xml(r#"<VBox/>"#);
    let panel = valuepanel::ValuePanel::new(vhost, g.clone());
    panel.refresh();
    g.select(0, 4, false);
    panel.refresh();
    g.select(1, 1, false);
    panel.refresh();
    panel.close();
    g.select_all();
    let (_, sel) = g.selected_rows(true);
    if sel.len() != 3 {
        fail("selected rows");
    }
    g.copy_as("md");
    // the table tab: server filters, the filter bar, the value panel, remembered columns
    super::table::selftest(conn);
    super::tools::selftest_io(conn);
}
