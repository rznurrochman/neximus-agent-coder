//! A list of rows drawn by the app on a Raven `Custom` widget: the commit graph, diffs (unified and split), blame and
//! the conflict panes. Each row has a background and cells of text (plain, monospace or a "pill"), and may have
//! small buttons on its right (hunk actions). Only the visible rows are drawn, so a diff of 20 000 lines scrolls
//! smoothly. Clicks, double-clicks, right-clicks, drags of pills and drops come back as callbacks.
use raven::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

/// A colour of the theme, or a fixed one (status colours of the legacy page).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Col {
    Text,
    Dim,
    Muted,
    Accent,
    Bad,
    Warn,
    Selection,
    Header,
    Control,
    Rgba(f32, f32, f32, f32),
}

fn role(r: RColorRole) -> (f32, f32, f32, f32) {
    let (mut a, mut b, mut c, mut d) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rtheme_get_color(r, &mut a, &mut b, &mut c, &mut d) };
    (a, b, c, d)
}

impl Col {
    pub fn rgba(self) -> (f32, f32, f32, f32) {
        let dark = crate::ui::app_is_dark();
        match self {
            Col::Text => role(R_COLOR_TEXT),
            // the "dim" and "muted" label classes of the Neximus themes
            Col::Dim => if dark { hex(0xA3B2CC, 1.0) } else { hex(0x475569, 1.0) },
            Col::Muted => role(R_COLOR_TEXT_DISABLED),
            Col::Accent => role(R_COLOR_ACCENT),
            Col::Bad => role(R_COLOR_DANGER),
            Col::Warn => role(R_COLOR_WARNING),
            Col::Selection => role(R_COLOR_SELECTION),
            Col::Header => role(R_COLOR_HEADER),
            Col::Control => role(R_COLOR_CONTROL),
            Col::Rgba(r, g, b, a) => (r, g, b, a),
        }
    }
}

pub fn hex(c: u32, a: f32) -> (f32, f32, f32, f32) {
    (((c >> 16) & 255) as f32 / 255.0, ((c >> 8) & 255) as f32 / 255.0, (c & 255) as f32 / 255.0, a)
}

pub fn rgba(c: u32, a: f32) -> Col {
    let (r, g, b, a) = hex(c, a);
    Col::Rgba(r, g, b, a)
}

/// A colour for the light and the dark theme (CSS light-dark()).
pub fn ld(light: u32, dark: u32) -> Col {
    rgba(if crate::ui::app_is_dark() { dark } else { light }, 1.0)
}

/// A position across the row: `frac` of the width plus `px`. `frac` -1: right after the previous cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct X {
    pub frac: f32,
    pub px: f32,
}

pub const fn at(px: f32) -> X {
    X { frac: 0.0, px }
}
/// `px` from the right edge.
pub const fn from_right(px: f32) -> X {
    X { frac: 1.0, px: -px }
}
pub const fn frac(frac: f32, px: f32) -> X {
    X { frac, px }
}
pub const AFTER: X = X { frac: -1.0, px: 0.0 };
pub const END: X = X { frac: 1.0, px: 0.0 };

#[derive(Clone, Debug)]
pub struct Cell {
    pub x: X,
    pub end: X,
    pub text: String,
    pub color: Col,
    pub mono: bool,
    pub bg: Option<Col>,
    pub pill: bool,
    pub border: Option<Col>,
    pub id: i32,
    pub right: bool,
    pub drag: bool,
    /// moves with the horizontal scroll (long lines of code)
    pub scrolls: bool,
    pub bold: bool,
}

impl Cell {
    pub fn new(x: X, end: X, text: impl Into<String>, color: Col) -> Cell {
        Cell { x, end, text: text.into(), color, mono: false, bg: None, pill: false, border: None, id: -1, right: false, drag: false, scrolls: false, bold: false }
    }
    pub fn mono(mut self) -> Cell {
        self.mono = true;
        self
    }
    pub fn bg(mut self, c: Col) -> Cell {
        self.bg = Some(c);
        self
    }
    pub fn pill(mut self, bg: Col, border: Option<Col>) -> Cell {
        self.pill = true;
        self.bg = Some(bg);
        self.border = border;
        self
    }
    pub fn id(mut self, id: i32) -> Cell {
        self.id = id;
        self
    }
    pub fn right(mut self) -> Cell {
        self.right = true;
        self
    }
    pub fn drag(mut self) -> Cell {
        self.drag = true;
        self
    }
    pub fn scrolls(mut self) -> Cell {
        self.scrolls = true;
        self
    }
    pub fn bold(mut self) -> Cell {
        self.bold = true;
        self
    }
}

#[derive(Clone, Debug)]
pub struct Btn {
    pub label: String,
    pub id: i32,
    pub danger: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Line {
    pub bg: Option<Col>,
    /// a thin bar on the left (a selected row, a blame block)
    pub bar: Option<Col>,
    pub cells: Vec<Cell>,
    pub buttons: Vec<Btn>,
    /// drawn lighter (rows that do not match a search)
    pub faded: bool,
    /// a line between this row and the one above
    pub rule: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct Click {
    pub row: usize,
    pub cell: i32,
    pub btn: i32,
    pub mouse: RMouseButton,
    pub clicks: i32,
    pub shift: bool,
    pub wx: f32,
    pub wy: f32,
}

#[derive(Clone, Debug)]
pub struct DropAt {
    pub cell: i32,
    pub drag_type: String,
    pub data: String,
    /// files dropped from the desktop (known on the drop)
    pub paths: Vec<String>,
    pub dropped: bool,
    pub wx: f32,
    pub wy: f32,
}

/// Draws over the backgrounds of the visible rows (the lanes of the graph): (painter, first row, last row, y of the
/// first row, row height, horizontal offset).
pub type Extra = Box<dyn Fn(*mut RPainter, usize, usize, f32, f32)>;

#[derive(Clone, Copy)]
struct Hit {
    row: usize,
    cell: i32,
    btn: i32,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    drag: bool,
}

#[derive(Default)]
struct St {
    lines: Vec<Line>,
    header: Option<Line>,
    row_h: f32,
    scroll: f32,
    sx: f32,
    hover: i32,
    w: f32,
    h: f32,
    hits: Vec<Hit>,
    press: Option<(f32, f32, Hit, i32)>,
    bar_drag: Option<f32>,
    empty: String,
    drop_row: i32,
    max_w: f32,
    measured: HashMap<(String, bool), f32>,
    last_w: f32,
}

type ClickFn = Rc<dyn Fn(Click)>;
type DropFn = Rc<dyn Fn(&DropAt) -> bool>;
type DragFn = Rc<dyn Fn(usize, i32) -> Option<(String, String)>>;
type KeyFn = Rc<dyn Fn(RKey, u32) -> bool>;
type SizeFn = Rc<dyn Fn(f32)>;

pub struct RowView {
    pub widget: Rid,
    st: RefCell<St>,
    click: RefCell<Option<ClickFn>>,
    drop: RefCell<Option<DropFn>>,
    drag: RefCell<Option<DragFn>>,
    key: RefCell<Option<KeyFn>>,
    resized: RefCell<Option<SizeFn>>,
    extra: RefCell<Option<Extra>>,
}

thread_local! {
    static MONO: std::cell::Cell<Rid> = const { std::cell::Cell::new(R_INVALID_ID) };
}

pub fn mono_font() -> Rid {
    MONO.with(|m| {
        if m.get() == R_INVALID_ID {
            let path = crate::ui_dir().join("fonts/JetBrainsMono-Regular.ttf");
            let mut f = unsafe { Rfont_create_from_file(cstr(&path.to_string_lossy()).as_ptr()) };
            if f == R_INVALID_ID {
                f = unsafe { Rfont_get_monospace() };
            }
            m.set(f);
        }
        m.get()
    })
}

fn ui_font() -> Rid {
    unsafe { Rtheme_get_font() }
}

pub fn font_size() -> f32 {
    let s = unsafe { Rtheme_get_metric(R_METRIC_FONT_SIZE) };
    if s > 0.0 { s } else { 13.0 }
}

const MONO_SIZE: f32 = 12.0;
const BAR: f32 = 8.0;

impl RowView {
    /// Makes the `Custom` widget `widget` a row view with rows `row_h` high. It lives as long as the widget.
    pub fn new(widget: Rid, row_h: f32) -> Rc<RowView> {
        let v = Rc::new(RowView {
            widget,
            st: RefCell::new(St { row_h, hover: -1, drop_row: -1, ..Default::default() }),
            click: RefCell::new(None),
            drop: RefCell::new(None),
            drag: RefCell::new(None),
            key: RefCell::new(None),
            resized: RefCell::new(None),
            extra: RefCell::new(None),
        });
        let data = Rc::into_raw(v.clone()) as *mut c_void;
        unsafe {
            Rwidget_set_focusable(widget, 1);
            Rcustom_set_paint_callback(widget, Some(paint_cb), data);
            Rwidget_set_event_callback(widget, Some(event_cb), data);
            Rwidget_set_drop_callback(widget, Some(drop_cb), data);
            Rwidget_set_destroy_callback(widget, Some(destroy_cb), data);
        }
        v
    }

    pub fn on_click(&self, f: impl Fn(Click) + 'static) {
        *self.click.borrow_mut() = Some(Rc::new(f));
    }
    /// `f` says whether a drop is welcome there (and does it when `dropped`).
    pub fn on_drop(&self, f: impl Fn(&DropAt) -> bool + 'static) {
        *self.drop.borrow_mut() = Some(Rc::new(f));
    }
    /// What dragging the cell `id` of a row carries: (data, label).
    pub fn on_drag(&self, f: impl Fn(usize, i32) -> Option<(String, String)> + 'static) {
        *self.drag.borrow_mut() = Some(Rc::new(f));
    }
    pub fn on_key(&self, f: impl Fn(RKey, u32) -> bool + 'static) {
        *self.key.borrow_mut() = Some(Rc::new(f));
    }
    pub fn on_resize(&self, f: impl Fn(f32) + 'static) {
        *self.resized.borrow_mut() = Some(Rc::new(f));
    }
    pub fn set_extra(&self, f: Option<Extra>) {
        *self.extra.borrow_mut() = f;
        self.repaint();
    }

    pub fn set_lines(&self, lines: Vec<Line>) {
        {
            let mut s = self.st.borrow_mut();
            s.lines = lines;
            s.hover = -1;
            s.press = None;
            s.max_w = 0.0;
        }
        self.clamp();
        self.repaint();
    }

    /// Replaces the rows and keeps the scroll position (a refresh of the same list).
    pub fn update_lines(&self, lines: Vec<Line>) {
        self.st.borrow_mut().lines = lines;
        self.clamp();
        self.repaint();
    }

    pub fn set_header(&self, header: Option<Line>) {
        self.st.borrow_mut().header = header;
        self.repaint();
    }

    pub fn set_empty(&self, text: &str) {
        self.st.borrow_mut().empty = text.to_string();
        self.repaint();
    }

    pub fn width(&self) -> f32 {
        self.st.borrow().w
    }

    pub fn scroll_pos(&self) -> f32 {
        self.st.borrow().scroll
    }

    pub fn set_scroll_pos(&self, y: f32) {
        self.st.borrow_mut().scroll = y;
        self.clamp();
        self.repaint();
    }

    /// Scrolls so that row `i` is in view.
    pub fn scroll_to(&self, i: usize) {
        {
            let mut s = self.st.borrow_mut();
            let head = if s.header.is_some() { s.row_h } else { 0.0 };
            let top = i as f32 * s.row_h;
            let view = (s.h - head).max(s.row_h);
            if top < s.scroll {
                s.scroll = top;
            } else if top + s.row_h > s.scroll + view {
                s.scroll = top + s.row_h - view;
            }
        }
        self.clamp();
        self.repaint();
    }

    pub fn repaint(&self) {
        unsafe { Rwidget_invalidate(self.widget) };
    }

    fn clamp(&self) {
        let mut s = self.st.borrow_mut();
        let head = if s.header.is_some() { s.row_h } else { 0.0 };
        let content = s.lines.len() as f32 * s.row_h;
        let max = (content - (s.h - head)).max(0.0);
        s.scroll = s.scroll.clamp(0.0, max);
        let maxx = (s.max_w - s.w + 40.0).max(0.0);
        s.sx = s.sx.clamp(0.0, maxx);
    }

    fn measure(s: &mut St, text: &str, mono: bool) -> f32 {
        if let Some(w) = s.measured.get(&(text.to_string(), mono)) {
            return *w;
        }
        let (mut w, mut h) = (0.0f32, 0.0f32);
        let (font, size) = if mono { (mono_font(), MONO_SIZE) } else { (ui_font(), font_size()) };
        unsafe { Rfont_measure_text(font, size, cstr(text).as_ptr(), &mut w, &mut h) };
        if s.measured.len() > 4000 {
            s.measured.clear();
        }
        s.measured.insert((text.to_string(), mono), w);
        w
    }

    fn paint(&self, p: *mut RPainter, width: f32, height: f32) {
        let resized = {
            let mut s = self.st.borrow_mut();
            s.w = width;
            s.h = height;
            let changed = (s.last_w - width).abs() > 0.5;
            s.last_w = width;
            changed
        };
        self.clamp();
        if resized {
            if let Some(f) = self.resized.borrow().clone() {
                crate::rt::later(0.0, move || f(width));
            }
        }
        let mut s = self.st.borrow_mut();
        let rh = s.row_h;
        let head = if s.header.is_some() { rh } else { 0.0 };
        unsafe { Rdraw_push_clip_rect(p, 0.0, 0.0, width, height) };
        let n = s.lines.len();
        s.hits.clear();
        // while it loads ("Loading…"): placeholder bars where the rows will be, instead of the text
        if n == 0 && s.empty.starts_with("Loading") {
            let (r, g, b, _) = Col::Muted.rgba();
            let rows = (((height - head) / rh) as usize).clamp(1, 6);
            for i in 0..rows {
                let y = head + 6.0 + i as f32 * rh;
                let w = (width - 24.0) * [0.62, 0.48, 0.74, 0.55, 0.68, 0.5][i % 6];
                unsafe {
                    Rdraw_rect(p, 12.0, y + rh * 0.28, 14.0, rh * 0.44, rh * 0.22, r, g, b, 0.16);
                    Rdraw_rect(p, 34.0, y + rh * 0.28, (w - 22.0).max(20.0), rh * 0.44, rh * 0.22, r, g, b, 0.13);
                }
            }
        } else if n == 0 && !s.empty.is_empty() {
            let text = s.empty.clone();
            let tw = Self::measure(&mut s, &text, false);
            let (r, g, b, a) = Col::Muted.rgba();
            unsafe { Rdraw_text(p, ui_font(), font_size(), ((width - tw) / 2.0).max(8.0), head + 24.0, cstr(&text).as_ptr(), r, g, b, a) };
        }
        let first = (s.scroll / rh).floor().max(0.0) as usize;
        let visible = ((height - head) / rh).ceil() as usize + 1;
        let last = (first + visible).min(n);
        let y0 = head + first as f32 * rh - s.scroll;
        // backgrounds
        for i in first..last {
            let y = y0 + (i - first) as f32 * rh;
            let line = &s.lines[i];
            if let Some(bg) = line.bg {
                let (r, g, b, a) = bg.rgba();
                unsafe { Rdraw_rect(p, 0.0, y, width, rh, 0.0, r, g, b, a) };
            } else if s.hover == i as i32 {
                let (r, g, b, a) = role(R_COLOR_ROW_HOVERED);
                unsafe { Rdraw_rect(p, 0.0, y, width, rh, 0.0, r, g, b, a) };
            }
            if s.drop_row == i as i32 {
                let (r, g, b, _) = Col::Accent.rgba();
                unsafe { Rdraw_rect_outline(p, 1.0, y + 1.0, width - 2.0, rh - 2.0, 4.0, 1.5, r, g, b, 1.0) };
            }
            if let Some(bar) = line.bar {
                let (r, g, b, a) = bar.rgba();
                unsafe { Rdraw_rect(p, 0.0, y, 3.0, rh, 0.0, r, g, b, a) };
            }
            if line.rule {
                let (r, g, b, a) = role(R_COLOR_SEPARATOR);
                unsafe { Rdraw_rect(p, 0.0, y, width, 1.0, 0.0, r, g, b, a) };
            }
        }
        if let Some(extra) = self.extra.borrow().as_ref() {
            if last > first {
                extra(p, first, last, y0, rh);
            }
        }
        // cells
        let sx = s.sx;
        let mut max_w = s.max_w;
        for i in first..last {
            let y = y0 + (i - first) as f32 * rh;
            let line = s.lines[i].clone();
            let mut prev_end = 0.0f32;
            let mut btn_left = width - BAR - 4.0;
            // buttons on the right, from the right edge
            for b in line.buttons.iter().rev() {
                let tw = Self::measure(&mut s, &b.label, false);
                let bw = tw + 14.0;
                let bx = btn_left - bw;
                let by = y + 3.0;
                let bh = rh - 6.0;
                let (r, g, bb, a) = Col::Control.rgba();
                let (br, bg2, bb2, ba) = role(R_COLOR_CONTROL_BORDER);
                let (tr, tg, tb, ta) = if b.danger { Col::Bad.rgba() } else { Col::Text.rgba() };
                unsafe {
                    Rdraw_rect(p, bx, by, bw, bh, 5.0, r, g, bb, a.max(0.9));
                    Rdraw_rect_outline(p, bx, by, bw, bh, 5.0, 1.0, br, bg2, bb2, ba);
                    Rdraw_text(p, ui_font(), font_size() - 1.0, bx + 7.0, by + (bh - (font_size() - 1.0) * 1.25) / 2.0, cstr(&b.label).as_ptr(), tr, tg, tb, ta);
                }
                s.hits.push(Hit { row: i, cell: -1, btn: b.id, x: bx, y: by, w: bw, h: bh, drag: false });
                btn_left = bx - 4.0;
            }
            let right_limit = if line.buttons.is_empty() { width } else { btn_left };
            for c in &line.cells {
                let mut x0 = if c.x.frac < 0.0 { prev_end + 6.0 + c.x.px } else { width * c.x.frac + c.x.px };
                let mut x1 = (width * c.end.frac + c.end.px).min(right_limit);
                if c.scrolls {
                    x0 -= sx;
                }
                let size = if c.mono { MONO_SIZE } else { font_size() };
                let font = if c.mono { mono_font() } else { ui_font() };
                let tw = if c.pill || c.right || !c.scrolls { Self::measure(&mut s, &c.text, c.mono) } else { c.text.chars().count() as f32 * MONO_SIZE * 0.6 };
                if c.scrolls {
                    max_w = max_w.max(x0 + sx + tw);
                    x1 = right_limit;
                }
                let ty = y + (rh - size * 1.25) / 2.0;
                if c.pill {
                    let pw = (tw + 12.0).min((right_limit - x0).max(0.0));
                    if pw <= 12.0 {
                        continue;
                    }
                    let ph = (rh - 10.0).max(size + 4.0);
                    let py = y + (rh - ph) / 2.0;
                    if let Some(bg) = c.bg {
                        let (r, g, b, a) = bg.rgba();
                        unsafe { Rdraw_rect(p, x0, py, pw, ph, 5.0, r, g, b, a) };
                    }
                    if let Some(bc) = c.border {
                        let (r, g, b, a) = bc.rgba();
                        unsafe { Rdraw_rect_outline(p, x0, py, pw, ph, 5.0, 1.0, r, g, b, a) };
                    }
                    let (r, g, b, a) = c.color.rgba();
                    unsafe {
                        Rdraw_push_clip_rect(p, x0, py, pw, ph);
                        Rdraw_text(p, font, size, x0 + 6.0, ty, cstr(&c.text).as_ptr(), r, g, b, a * if line.faded { 0.45 } else { 1.0 });
                        Rdraw_pop_clip_rect(p);
                    }
                    if c.id >= 0 {
                        s.hits.push(Hit { row: i, cell: c.id, btn: -1, x: x0, y: py, w: pw, h: ph, drag: c.drag });
                    }
                    prev_end = x0 + pw;
                    continue;
                }
                let cw = (x1 - x0).max(0.0);
                if let Some(bg) = c.bg {
                    let (r, g, b, a) = bg.rgba();
                    unsafe { Rdraw_rect(p, x0, y, cw, rh, 0.0, r, g, b, a) };
                }
                if cw > 2.0 && !c.text.is_empty() {
                    let (r, g, b, a) = c.color.rgba();
                    let tx = if c.right { x1 - tw - 4.0 } else { x0 };
                    unsafe {
                        Rdraw_push_clip_rect(p, x0.max(0.0), y, cw, rh);
                        Rdraw_text(p, font, size, tx, ty, cstr(&c.text).as_ptr(), r, g, b, a * if line.faded { 0.45 } else { 1.0 });
                        if c.bold {
                            Rdraw_text(p, font, size, tx + 0.5, ty, cstr(&c.text).as_ptr(), r, g, b, a * if line.faded { 0.45 } else { 1.0 });
                        }
                        Rdraw_pop_clip_rect(p);
                    }
                }
                if c.id >= 0 {
                    s.hits.push(Hit { row: i, cell: c.id, btn: -1, x: x0, y, w: cw, h: rh, drag: c.drag });
                }
                prev_end = x0 + tw.min(cw);
            }
        }
        s.max_w = max_w;
        // the sticky header
        if let Some(h) = s.header.clone() {
            let (r, g, b, a) = Col::Header.rgba();
            unsafe { Rdraw_rect(p, 0.0, 0.0, width, rh, 0.0, r, g, b, a.max(0.95)) };
            let (r, g, b, a) = role(R_COLOR_SEPARATOR);
            unsafe { Rdraw_rect(p, 0.0, rh - 1.0, width, 1.0, 0.0, r, g, b, a) };
            for c in &h.cells {
                let x0 = width * c.x.frac + c.x.px;
                let x1 = width * c.end.frac + c.end.px;
                let (r, g, b, a) = c.color.rgba();
                unsafe {
                    Rdraw_push_clip_rect(p, x0, 0.0, (x1 - x0).max(0.0), rh);
                    Rdraw_text(p, ui_font(), font_size() - 1.0, x0, (rh - (font_size() - 1.0) * 1.25) / 2.0, cstr(&c.text).as_ptr(), r, g, b, a);
                    Rdraw_pop_clip_rect(p);
                }
            }
        }
        // the scroll bar
        let content = n as f32 * rh;
        let view = height - head;
        if content > view && view > 0.0 {
            let th = (view * view / content).max(24.0);
            let ty = head + (s.scroll / (content - view)) * (view - th);
            let (r, g, b, _) = role(R_COLOR_HANDLE);
            unsafe { Rdraw_rect(p, width - BAR + 2.0, ty, BAR - 4.0, th, 3.0, r, g, b, if s.bar_drag.is_some() { 0.9 } else { 0.55 }) };
        }
        unsafe { Rdraw_pop_clip_rect(p) };
    }

    fn row_at(&self, y: f32) -> i32 {
        let s = self.st.borrow();
        let head = if s.header.is_some() { s.row_h } else { 0.0 };
        if y < head {
            return -1;
        }
        let i = ((y - head + s.scroll) / s.row_h).floor() as i32;
        if i >= 0 && (i as usize) < s.lines.len() {
            i
        } else {
            -1
        }
    }

    fn hit_at(&self, x: f32, y: f32) -> Option<Hit> {
        let s = self.st.borrow();
        s.hits.iter().rev().find(|h| x >= h.x && x < h.x + h.w && y >= h.y && y < h.y + h.h).copied()
    }

    fn fire(&self, c: Click) {
        let f = self.click.borrow().clone();
        if let Some(f) = f {
            f(c);
        }
    }

    fn event(&self, e: &REvent) -> bool {
        let shift = e.modifiers & R_MOD_SHIFT as u32 != 0;
        match e.type_ {
            R_EVENT_MOUSE_WHEEL => {
                {
                    let mut s = self.st.borrow_mut();
                    let step = s.row_h * 3.0;
                    if shift || e.wheel_x.abs() > e.wheel_y.abs() {
                        let d = if e.wheel_x != 0.0 { e.wheel_x } else { e.wheel_y };
                        s.sx -= d * 40.0;
                    } else {
                        s.scroll -= e.wheel_y * step;
                    }
                }
                self.clamp();
                self.repaint();
                true
            }
            R_EVENT_MOUSE_MOVE => {
                let (bar, press) = {
                    let s = self.st.borrow();
                    (s.bar_drag, s.press)
                };
                if let Some(start) = bar {
                    {
                        let mut s = self.st.borrow_mut();
                        let head = if s.header.is_some() { s.row_h } else { 0.0 };
                        let content = s.lines.len() as f32 * s.row_h;
                        let view = s.h - head;
                        let th = (view * view / content.max(1.0)).max(24.0);
                        let ratio = (e.local_y - head - start) / (view - th).max(1.0);
                        s.scroll = ratio * (content - view).max(0.0);
                    }
                    self.clamp();
                    self.repaint();
                    return true;
                }
                if let Some((px, py, hit, _)) = press {
                    if hit.drag && ((e.local_x - px).abs() > 5.0 || (e.local_y - py).abs() > 5.0) {
                        self.st.borrow_mut().press = None;
                        let f = self.drag.borrow().clone();
                        if let Some((data, label)) = f.and_then(|f| f(hit.row, hit.cell)) {
                            unsafe { Rdrag_begin(self.widget, cstr("gitref").as_ptr(), cstr(&data).as_ptr(), cstr(&label).as_ptr()) };
                        }
                        return true;
                    }
                }
                let row = self.row_at(e.local_y);
                let changed = {
                    let mut s = self.st.borrow_mut();
                    let c = s.hover != row;
                    s.hover = row;
                    c
                };
                if changed {
                    self.repaint();
                }
                false
            }
            R_EVENT_MOUSE_LEAVE => {
                self.st.borrow_mut().hover = -1;
                self.repaint();
                false
            }
            R_EVENT_MOUSE_DOWN => {
                unsafe { Rwidget_focus(self.widget) };
                let (w, h, head, content) = {
                    let s = self.st.borrow();
                    let head = if s.header.is_some() { s.row_h } else { 0.0 };
                    (s.w, s.h, head, s.lines.len() as f32 * s.row_h)
                };
                if e.button == R_MOUSE_LEFT && e.local_x > w - BAR && content > h - head {
                    // the scroll bar: grab the thumb where it was pressed
                    let (scroll, view) = {
                        let s = self.st.borrow();
                        (s.scroll, s.h - head)
                    };
                    let th = (view * view / content).max(24.0);
                    let ty = head + (scroll / (content - view).max(1.0)) * (view - th);
                    let grab = if e.local_y >= ty && e.local_y <= ty + th { e.local_y - ty } else { th / 2.0 };
                    self.st.borrow_mut().bar_drag = Some(head + grab - head);
                    let _ = self.event(&REvent { type_: R_EVENT_MOUSE_MOVE, ..*e });
                    return true;
                }
                let row = self.row_at(e.local_y);
                let hit = self.hit_at(e.local_x, e.local_y);
                if row < 0 {
                    return true;
                }
                let click = Click { row: row as usize, cell: hit.map(|h| h.cell).unwrap_or(-1), btn: hit.map(|h| h.btn).unwrap_or(-1), mouse: e.button, clicks: e.clicks, shift, wx: e.x, wy: e.y };
                if e.button == R_MOUSE_RIGHT || e.clicks >= 2 {
                    self.st.borrow_mut().press = None;
                    self.fire(click);
                    return true;
                }
                if e.button == R_MOUSE_LEFT {
                    let h = hit.unwrap_or(Hit { row: row as usize, cell: -1, btn: -1, x: 0.0, y: 0.0, w: 0.0, h: 0.0, drag: false });
                    self.st.borrow_mut().press = Some((e.local_x, e.local_y, h, row));
                }
                true
            }
            R_EVENT_MOUSE_UP => {
                if self.st.borrow_mut().bar_drag.take().is_some() {
                    self.repaint();
                    return true;
                }
                let press = self.st.borrow_mut().press.take();
                if let Some((_, _, hit, row)) = press {
                    if e.button == R_MOUSE_LEFT && self.row_at(e.local_y) == row {
                        self.fire(Click { row: row as usize, cell: hit.cell, btn: hit.btn, mouse: R_MOUSE_LEFT, clicks: 1, shift, wx: e.x, wy: e.y });
                    }
                    return true;
                }
                false
            }
            R_EVENT_KEY_DOWN => {
                let f = self.key.borrow().clone();
                if let Some(f) = f {
                    if f(e.key, e.modifiers) {
                        return true;
                    }
                }
                let step = {
                    let s = self.st.borrow();
                    match e.key {
                        R_KEY_UP => Some(-s.row_h),
                        R_KEY_DOWN => Some(s.row_h),
                        R_KEY_PAGE_UP => Some(-(s.h - s.row_h)),
                        R_KEY_PAGE_DOWN => Some(s.h - s.row_h),
                        R_KEY_HOME => Some(-1e9),
                        R_KEY_END => Some(1e9),
                        _ => None,
                    }
                };
                if let Some(d) = step {
                    self.st.borrow_mut().scroll += d;
                    self.clamp();
                    self.repaint();
                    return true;
                }
                false
            }
            _ => false,
        }
    }

    fn drop_event(&self, e: &RDropEvent) -> bool {
        let text_of = |p: *const std::os::raw::c_char| if p.is_null() { String::new() } else { unsafe { text(p) } };
        let drag_type = text_of(e.drag_type);
        if e.phase == R_DROP_LEAVE {
            self.st.borrow_mut().drop_row = -1;
            self.repaint();
            return false;
        }
        let Some(f) = self.drop.borrow().clone() else { return false };
        let row = self.row_at(e.local_y);
        let cell = self.hit_at(e.local_x, e.local_y).map(|h| h.cell).unwrap_or(-1);
        let paths: Vec<String> = (0..e.path_count.max(0)).filter_map(|i| unsafe { let p = *e.paths.add(i as usize); (!p.is_null()).then(|| text(p)) }).collect();
        let at = DropAt { cell, drag_type, data: text_of(e.text), paths, dropped: e.phase == R_DROP_DROPPED, wx: e.x, wy: e.y };
        let ok = f(&at);
        self.st.borrow_mut().drop_row = if ok && !at.dropped { row } else { -1 };
        self.repaint();
        ok
    }
}

unsafe extern "C" fn paint_cb(_w: Rid, painter: *mut RPainter, width: f32, height: f32, data: *mut c_void) {
    let v = &*(data as *const RowView);
    v.paint(painter, width, height);
}

unsafe extern "C" fn event_cb(_w: Rid, event: *const REvent, data: *mut c_void) -> i32 {
    let v = &*(data as *const RowView);
    v.event(&*event) as i32
}

unsafe extern "C" fn drop_cb(_w: Rid, event: *const RDropEvent, data: *mut c_void) -> i32 {
    let v = &*(data as *const RowView);
    v.drop_event(&*event) as i32
}

unsafe extern "C" fn destroy_cb(_w: Rid, data: *mut c_void) {
    drop(Rc::from_raw(data as *const RowView));
}

// ---------- small helpers for ordinary widgets ----------

type MouseFn = Box<dyn Fn(&REvent) -> bool>;

unsafe extern "C" fn mouse_cb(_w: Rid, event: *const REvent, data: *mut c_void) -> i32 {
    (*(data as *const MouseFn))(&*event) as i32
}

unsafe extern "C" fn mouse_free(_w: Rid, data: *mut c_void) {
    drop(Box::from_raw(data as *mut MouseFn));
}

/// Raw input of a widget (its children's too, as they bubble up). The closure is freed with the widget.
pub fn on_event(widget: Rid, f: impl Fn(&REvent) -> bool + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as MouseFn)) as *mut c_void;
    unsafe {
        Rwidget_set_event_callback(widget, Some(mouse_cb), data);
        Rwidget_set_destroy_callback(widget, Some(mouse_free), data);
    }
}
