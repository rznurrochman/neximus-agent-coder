//! A terminal on screen: a Raven `Custom` widget that paints a Session's screen and sends it keys, text, the mouse
//! and pastes. It replaces xterm.js of the Electron app.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::palette::{self, Palette, Rgb};
use super::session::Session;
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::TermMode;
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor};
use raven::*;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::Arc;

/// The terminal font in its four styles, and the file of each (for the ligatures), "" when Raven derives it.
#[derive(Clone)]
struct Fonts {
    family: String,
    rid: [Rid; 4],
    file: [String; 4],
}

thread_local! {
    /// the loaded fonts and the family they were loaded for
    static FONTS: RefCell<Option<Fonts>> = const { RefCell::new(None) };
    static SETTINGS: RefCell<(String, f32)> = RefCell::new(("auto".into(), 14.0));
    /// the font family of Settings > Terminal: "" is the built-in JetBrains Mono, "monospace" the system's
    static FAMILY: RefCell<String> = const { RefCell::new(String::new()) };
    /// every terminal view alive, for "which terminal has the keyboard focus"
    static LIVE: RefCell<Vec<std::rc::Weak<TermView>>> = const { RefCell::new(Vec::new()) };
}

/// The terminal view that has the keyboard focus in `window`, if a terminal has it.
pub fn focused_in(window: Rid) -> Option<Rc<TermView>> {
    let focus = unsafe { Rwindow_get_focused_widget(window) };
    if focus == R_INVALID_ID {
        return None;
    }
    LIVE.with(|l| {
        let mut l = l.borrow_mut();
        l.retain(|v| v.strong_count() > 0);
        l.iter().filter_map(|v| v.upgrade()).find(|v| v.widget == focus)
    })
}

/// The font file fontconfig gives for `pattern`, only when it really is `family` (not a substitute).
fn match_file(pattern: &str, family: &str) -> Option<String> {
    let out = crate::os::process::Command::new("fc-match").args(["-f", "%{family}\n%{file}", pattern]).output().ok()?;
    let s = String::from_utf8_lossy(&out.stdout).to_string();
    let (fam, file) = s.split_once('\n')?;
    (family == "monospace" || fam.split(',').any(|f| f.trim().eq_ignore_ascii_case(family)))
        .then(|| file.trim().to_string())
        .filter(|f| !f.is_empty())
}

/// Sets the terminal font family (Settings > Terminal); terminals use it from their next paint.
pub fn set_font(family: &str) {
    let family = if family.eq_ignore_ascii_case("JetBrains Mono") { "" } else { family.trim() };
    FAMILY.with(|f| *f.borrow_mut() = family.to_string());
}

/// The terminal font (the family of the settings, else JetBrains Mono, Nerd Font build, in ui/fonts) in its regular,
/// bold, italic and bold italic styles, with system fallbacks for the symbols it lacks (and colour emoji).
fn fonts() -> Fonts {
    let family = FAMILY.with(|f| f.borrow().clone());
    FONTS.with(|f| {
        if let Some(fs) = &*f.borrow() {
            if fs.family == family {
                return fs.clone();
            }
        }
        let dir = crate::ui_dir().join("fonts");
        let load = |path: &str| unsafe { Rfont_create_from_file(cstr(path).as_ptr()) };
        let mut files: [String; 4] = Default::default();
        if !family.is_empty() {
            if let Some(file) = match_file(&family, &family) {
                files[0] = file.clone();
                for (i, style) in [(1, "Bold"), (2, "Italic"), (3, "Bold Italic")] {
                    if let Some(f2) = match_file(&format!("{family}:style={style}"), &family).filter(|b| *b != file) {
                        files[i] = f2;
                    }
                }
            }
        }
        if files[0].is_empty() {
            // the built-in font: chosen, or the chosen one is not on this device
            for (i, name) in ["JetBrainsMono-Regular.ttf", "JetBrainsMono-Bold.ttf", "JetBrainsMono-Italic.ttf", "JetBrainsMono-BoldItalic.ttf"].iter().enumerate() {
                let p = dir.join(name);
                files[i] = if p.nx_exists() { p.to_string_lossy().into_owned() } else { String::new() };
            }
        }
        let mut rid = [R_INVALID_ID; 4];
        for i in 0..4 {
            if !files[i].is_empty() {
                rid[i] = load(&files[i]);
                if rid[i] == R_INVALID_ID {
                    files[i].clear();
                }
            }
        }
        if rid[0] == R_INVALID_ID {
            rid[0] = unsafe { Rfont_get_monospace() };
            files[0].clear();
        }
        unsafe {
            for (i, style) in [(1, R_FONT_BOLD), (2, R_FONT_ITALIC), (3, R_FONT_BOLD_ITALIC)] {
                if rid[i] != R_INVALID_ID {
                    Rfont_set_variant(rid[0], style, rid[i]);
                } else {
                    // Raven draws the style from the regular font (thicker, slanted): its glyphs are the regular ones
                    rid[i] = Rfont_get_variant(rid[0], style);
                    files[i] = files[0].clone();
                }
            }
            // symbols the font lacks (Claude Code's ⏺ ✻, powerline glyphs): JetBrains Mono Nerd Font, then the
            // system's symbol fonts and its colour emoji
            let mut chain: Vec<String> = Vec::new();
            if !family.is_empty() {
                chain.push(dir.join("JetBrainsMono-Regular.ttf").to_string_lossy().into_owned());
            }
            for fam in ["Noto Sans Symbols 2", "Noto Sans Symbols", "DejaVu Sans", "Noto Emoji"] {
                if let Some(path) = crate::ui::font_file(fam) {
                    chain.push(path);
                }
            }
            // one chain, loaded once, behind each style that is a font of its own
            let mut first = R_INVALID_ID;
            let mut last = R_INVALID_ID;
            for path in &chain {
                let fb = Rfont_create_from_file(cstr(path).as_ptr());
                if fb == R_INVALID_ID {
                    continue;
                }
                if first == R_INVALID_ID {
                    first = fb;
                } else {
                    Rfont_set_fallback(last, fb);
                }
                last = fb;
            }
            if first != R_INVALID_ID {
                for (i, base) in rid.iter().enumerate() {
                    if i == 0 || files[i] != files[0] {
                        Rfont_set_fallback(*base, first);
                    }
                }
            }
        }
        let fs = Fonts { family: family.clone(), rid, file: files };
        *f.borrow_mut() = Some(fs.clone());
        fs
    })
}

/// The colour scheme and font size of every terminal (Settings > Terminal).
pub fn set_settings(theme: &str, size: f32) {
    SETTINGS.with(|s| *s.borrow_mut() = (theme.to_string(), size.clamp(8.0, 32.0)));
}

fn settings() -> (String, f32) {
    SETTINGS.with(|s| s.borrow().clone())
}

/// A search query as a regex matching it literally (the scrollback search finds text, not patterns).
fn regex_escape(q: &str) -> String {
    regex::escape(q)
}

pub struct TermView {
    pub widget: Rid,
    session: RefCell<Option<Arc<Session>>>,
    /// a colour scheme of its own (Konsole tabs), else the one of the settings
    pub theme: RefCell<Option<String>>,
    cell: Cell<(f32, f32)>,
    grid: Cell<(u16, u16)>,
    resize_timer: Cell<Rid>,
    selecting: Cell<bool>,
    focused: Cell<bool>,
    origin: Cell<(f32, f32)>,
    /// Ctrl+= / Ctrl+- / Ctrl+0 (and Ctrl+wheel): this terminal's text size, a factor of the settings' size
    zoom: Cell<f32>,
    /// wheel and touchpad scrolling below one line, kept for the next event
    scroll_acc: Cell<f32>,
    /// Ctrl+Shift+F: the search in the scrollback
    search: RefCell<Option<Search>>,
    /// the link or file path under the pointer (underlined; Ctrl+click opens it)
    link: RefCell<Option<Link>>,
}

struct Search {
    query: String,
    /// the match shown (the newest first; Enter goes to older ones)
    current: Option<std::ops::RangeInclusive<Point>>,
    failed: bool,
}

#[derive(Clone, PartialEq)]
struct Link {
    start: Point,
    end: Point,
    /// a URL, or a file (absolute path) and its line
    target: LinkTarget,
}

#[derive(Clone, PartialEq)]
enum LinkTarget {
    Url(String),
    File(String, usize),
}

const PAD_X: f32 = 8.0;
const PAD_Y: f32 = 6.0;

impl TermView {
    /// Makes the `Custom` widget `widget` a terminal. It lives as long as the widget.
    pub fn new(widget: Rid) -> Rc<TermView> {
        let view = Rc::new(TermView {
            widget,
            session: RefCell::new(None),
            theme: RefCell::new(None),
            cell: Cell::new((8.0, 16.0)),
            grid: Cell::new((0, 0)),
            resize_timer: Cell::new(R_INVALID_ID),
            selecting: Cell::new(false),
            focused: Cell::new(false),
            origin: Cell::new((0.0, 0.0)),
            zoom: Cell::new(1.0),
            scroll_acc: Cell::new(0.0),
            search: RefCell::new(None),
            link: RefCell::new(None),
        });
        LIVE.with(|l| l.borrow_mut().push(Rc::downgrade(&view)));
        let data = Rc::into_raw(view.clone()) as *mut c_void;
        unsafe {
            Rwidget_set_focusable(widget, 1);
            Rcustom_set_paint_callback(widget, Some(paint_cb), data);
            Rwidget_set_event_callback(widget, Some(event_cb), data);
            Rwidget_set_destroy_callback(widget, Some(destroy_cb), data);
        }
        view
    }

    pub fn attach(self: &Rc<Self>, session: Option<Arc<Session>>) {
        let widget = self.widget;
        if let Some(s) = &session {
            s.set_on_change(move || unsafe { Rwidget_invalidate(widget) });
            self.grid.set((0, 0)); // sends its size at the next paint
        }
        *self.session.borrow_mut() = session;
        unsafe { Rwidget_invalidate(widget) };
    }

    pub fn session(&self) -> Option<Arc<Session>> {
        self.session.borrow().clone()
    }

    pub fn focus(&self) {
        unsafe { Rwidget_focus(self.widget) };
    }

    pub fn repaint(&self) {
        unsafe { Rwidget_invalidate(self.widget) };
    }

    fn palette(&self) -> Palette {
        let key = self.theme.borrow().clone().unwrap_or_else(|| settings().0);
        palette::get(&key, crate::ui::app_is_dark())
    }

    /// What is selected, or everything the terminal shows when nothing is.
    pub fn selection_text(&self) -> Option<String> {
        let s = self.session()?;
        let t = s.term.lock().selection_to_string();
        t.filter(|t| !t.is_empty())
    }

    pub fn copy(&self) -> bool {
        if let Some(t) = self.selection_text() {
            crate::ui::clipboard_set(&t);
            return true;
        }
        false
    }

    /// Types text as a paste: bracketed when the program asked for it, so line breaks don't submit early.
    pub fn paste(&self, text: &str) {
        let Some(s) = self.session() else { return };
        let bracketed = s.term.lock().mode().contains(TermMode::BRACKETED_PASTE);
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if bracketed {
            s.write(format!("\x1b[200~{}\x1b[201~", text.replace("\x1b[201~", "")).as_bytes());
        } else {
            s.write(text.as_bytes());
        }
        s.term.lock().scroll_display(Scroll::Bottom);
    }

    /// The text size of this terminal: the settings' size times its zoom.
    fn text_size(&self) -> f32 {
        (settings().1 * self.zoom.get()).clamp(6.0, 48.0)
    }

    fn measure(&self, size: f32) -> (f32, f32) {
        let font = fonts().rid[0];
        let (mut w, mut h) = (0.0f32, 0.0f32);
        unsafe { Rfont_measure_text(font, size, cstr("MMMMMMMMMM").as_ptr(), &mut w, &mut h) };
        let cw = if w > 0.0 { w / 10.0 } else { size * 0.6 };
        let ch = if h > 0.0 { h.ceil() } else { (size * 1.25).ceil() };
        (cw, ch)
    }

    fn paint(&self, painter: *mut RPainter, width: f32, height: f32) {
        let size = self.text_size();
        let (cw, ch) = self.measure(size);
        self.cell.set((cw, ch));
        let p = self.palette();
        let bg = p.background;
        unsafe { Rdraw_rect(painter, 0.0, 0.0, width, height, 0.0, bg.0, bg.1, bg.2, 1.0) };
        let Some(session) = self.session() else { return };

        // the size the program gets: once the widget stops changing size (a drag resizes it every frame)
        let cols = (((width - PAD_X * 2.0) / cw).floor() as i32).clamp(10, 500) as u16;
        let rows = (((height - PAD_Y * 2.0) / ch).floor() as i32).clamp(4, 300) as u16;
        if self.grid.get() != (cols, rows) {
            let first = self.grid.get() == (0, 0);
            self.grid.set((cols, rows));
            let s = session.clone();
            let cell = (cw.round() as u16, ch as u16);
            let apply = move || s.resize(cols, rows, cell.0, cell.1);
            if first {
                apply();
            } else {
                let old = self.resize_timer.get();
                if old != R_INVALID_ID {
                    crate::rt::cancel(old);
                }
                self.resize_timer.set(crate::rt::later(0.09, apply));
            }
        }

        let fs = fonts();
        let font = fs.rid[0];
        // the matches of the search on the screen, and the link under the pointer
        let search_hits = self.visible_matches(&session);
        let current_hit = self.search.borrow().as_ref().and_then(|x| x.current.clone());
        let link = self.link.borrow().clone();
        let term = session.term.lock();
        let content = term.renderable_content();
        let offset = content.display_offset as i32;
        let colors = content.colors;
        let resolve = |c: Color, bold: bool| -> Rgb {
            match c {
                Color::Spec(rgb) => Rgb::from_u8(rgb.r, rgb.g, rgb.b),
                Color::Indexed(i) => {
                    let i = if bold && i < 8 { i + 8 } else { i };
                    colors[i as usize].map(|c| Rgb::from_u8(c.r, c.g, c.b)).unwrap_or_else(|| palette::indexed(&p, i))
                }
                Color::Named(n) => match n {
                    NamedColor::Foreground | NamedColor::BrightForeground => p.foreground,
                    NamedColor::Background => p.background,
                    NamedColor::Cursor => p.cursor,
                    NamedColor::DimForeground => p.foreground.dim(),
                    n => {
                        let i = n as usize;
                        if i < 16 {
                            let i = if bold && i < 8 { i + 8 } else { i };
                            colors[i].map(|c| Rgb::from_u8(c.r, c.g, c.b)).unwrap_or(p.ansi[i])
                        } else if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) {
                            p.ansi[i - NamedColor::DimBlack as usize].dim()
                        } else {
                            p.foreground
                        }
                    }
                },
            }
        };
        let selection = content.selection;
        let cursor = content.cursor;
        let mode = content.mode;
        let (ox, oy) = (PAD_X, PAD_Y);
        self.origin.set((ox, oy));

        // runs of cells with the same look on a row: one background rectangle and one text draw each
        struct Run {
            row: i32,
            col: usize,
            cells: usize,
            text: String,
            fg: Rgb,
            bg: Option<Rgb>,
            bold: bool,
            italic: bool,
            underline: bool,
            strike: bool,
        }
        let flush = |run: &Run| unsafe {
            let x = ox + run.col as f32 * cw;
            let y = oy + run.row as f32 * ch;
            if let Some(b) = run.bg {
                Rdraw_rect(painter, x, y, run.cells as f32 * cw, ch, 0.0, b.0, b.1, b.2, 1.0);
            }
            if !run.text.trim().is_empty() {
                let style = run.bold as usize + 2 * run.italic as usize;
                let f = fs.rid[style];
                // ligatures (-> => != …): the shaped glyphs, one per cell
                match super::shape::shape(&fs.file[style], &run.text) {
                    Some((glyphs, places)) => {
                        let xs: Vec<f32> = places.iter().map(|(cell, off)| *cell as f32 * cw + off * size).collect();
                        Rdraw_glyphs(painter, f, size, x, y, glyphs.as_ptr(), xs.as_ptr(), glyphs.len() as i32, run.fg.0, run.fg.1, run.fg.2, 1.0);
                    }
                    None => Rdraw_text(painter, f, size, x, y, cstr(&run.text).as_ptr(), run.fg.0, run.fg.1, run.fg.2, 1.0),
                }
            }
            if run.underline {
                Rdraw_rect(painter, x, y + ch - 1.5, run.cells as f32 * cw, 1.0, 0.0, run.fg.0, run.fg.1, run.fg.2, 1.0);
            }
            if run.strike {
                Rdraw_rect(painter, x, y + ch / 2.0, run.cells as f32 * cw, 1.0, 0.0, run.fg.0, run.fg.1, run.fg.2, 1.0);
            }
        };
        let same = |a: &Rgb, b: &Rgb| (a.0 - b.0).abs() < 0.002 && (a.1 - b.1).abs() < 0.002 && (a.2 - b.2).abs() < 0.002;
        let mut run: Option<Run> = None;
        for item in content.display_iter {
            let cell = item.cell;
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let row = item.point.line.0 + offset;
            let col = item.point.column.0;
            let bold = cell.flags.contains(Flags::BOLD);
            let italic = cell.flags.contains(Flags::ITALIC);
            let mut fg = resolve(cell.fg, bold);
            let mut bg = resolve(cell.bg, false);
            if cell.flags.contains(Flags::DIM) {
                fg = fg.dim();
            }
            if cell.flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if selection.is_some_and(|s| s.contains(item.point)) {
                bg = p.selection;
            }
            // search: every match on the screen, the one found brighter
            if current_hit.as_ref().is_some_and(|m| m.contains(&item.point)) {
                bg = Rgb(0.98, 0.62, 0.15);
                fg = Rgb(0.05, 0.05, 0.08);
            } else if search_hits.iter().any(|m| m.contains(&item.point)) {
                bg = Rgb(0.55, 0.45, 0.12);
            }
            let in_link = link.as_ref().is_some_and(|l| item.point >= l.start && item.point <= l.end);
            if in_link {
                fg = Rgb(0.38, 0.65, 1.0);
            }
            let bg = if same(&bg, &p.background) { None } else { Some(bg) };
            let wide = cell.flags.contains(Flags::WIDE_CHAR);
            let mut ch_text = String::new();
            if cell.flags.contains(Flags::HIDDEN) {
                ch_text.push(' ');
            } else {
                ch_text.push(cell.c);
                if let Some(extra) = cell.zerowidth() {
                    ch_text.extend(extra);
                }
            }
            let underline = cell.flags.intersects(Flags::ALL_UNDERLINES) || in_link;
            let strike = cell.flags.contains(Flags::STRIKEOUT);
            let joins = run.as_ref().is_some_and(|r| {
                !wide && r.row == row && r.col + r.cells == col && same(&r.fg, &fg) && r.bold == bold && r.italic == italic && r.underline == underline && r.strike == strike
                    && match (&r.bg, &bg) { (None, None) => true, (Some(a), Some(b)) => same(a, b), _ => false }
                    && !r.text.chars().any(|c| (c as u32) > 0x2400) // symbols are placed cell by cell
                    && (cell.c as u32) <= 0x2400
            });
            if joins {
                let r = run.as_mut().unwrap();
                r.text.push_str(&ch_text);
                r.cells += 1;
            } else {
                if let Some(r) = run.take() {
                    flush(&r);
                }
                run = Some(Run { row, col, cells: if wide { 2 } else { 1 }, text: ch_text, fg, bg, bold, italic, underline, strike });
            }
        }
        if let Some(r) = run.take() {
            flush(&r);
        }

        // the cursor: a block when focused, an outline when not; hidden when the program hides it or scrolled away
        let crow = cursor.point.line.0 + offset;
        if mode.contains(TermMode::SHOW_CURSOR) && cursor.shape != CursorShape::Hidden && crow >= 0 && (crow as usize) < term.screen_lines() {
            let x = ox + cursor.point.column.0 as f32 * cw;
            let y = oy + crow as f32 * ch;
            let c = p.cursor;
            unsafe {
                if !self.focused.get() {
                    Rdraw_rect_outline(painter, x, y, cw, ch, 0.0, 1.0, c.0, c.1, c.2, 1.0);
                } else {
                    match cursor.shape {
                        CursorShape::Beam => Rdraw_rect(painter, x, y, 2.0, ch, 0.0, c.0, c.1, c.2, 1.0),
                        CursorShape::Underline => Rdraw_rect(painter, x, y + ch - 2.0, cw, 2.0, 0.0, c.0, c.1, c.2, 1.0),
                        CursorShape::HollowBlock => Rdraw_rect_outline(painter, x, y, cw, ch, 0.0, 1.0, c.0, c.1, c.2, 1.0),
                        _ => {
                            Rdraw_rect(painter, x, y, cw, ch, 0.0, c.0, c.1, c.2, 1.0);
                            let under = term.grid()[cursor.point].c;
                            if under != ' ' {
                                let b = p.background;
                                Rdraw_text(painter, font, size, x, y, cstr(&under.to_string()).as_ptr(), b.0, b.1, b.2, 1.0);
                            }
                        }
                    }
                }
            }
        }
        drop(term);

        // the search bar, in the top right corner
        if let Some(sr) = self.search.borrow().as_ref() {
            let label = format!("\u{f002}  {}▏", sr.query);
            let hint = if sr.failed { "no match" } else if sr.current.is_some() { "Enter older · Shift+Enter newer · Esc" } else { "type to search · Esc closes" };
            let ui_font = R_INVALID_ID;
            let (mut lw, mut lh) = (0.0f32, 0.0f32);
            let (mut hw, mut hh) = (0.0f32, 0.0f32);
            unsafe {
                Rfont_measure_text(font, 13.0, cstr(&label).as_ptr(), &mut lw, &mut lh);
                Rfont_measure_text(ui_font, 11.0, cstr(hint).as_ptr(), &mut hw, &mut hh);
            }
            let bw = (lw.max(160.0) + hw + 36.0).min(width - 16.0);
            let (bx, by) = (width - bw - 10.0, 8.0);
            let edge = if sr.failed { (0.97, 0.44, 0.44) } else { (0.38, 0.65, 1.0) };
            unsafe {
                Rdraw_rect(painter, bx, by, bw, 30.0, 8.0, 0.06, 0.09, 0.16, 0.96);
                Rdraw_rect_outline(painter, bx, by, bw, 30.0, 8.0, 1.0, edge.0, edge.1, edge.2, 0.9);
                Rdraw_text(painter, font, 13.0, bx + 10.0, by + 7.0, cstr(&label).as_ptr(), 0.92, 0.94, 0.98, 1.0);
                Rdraw_text(painter, ui_font, 11.0, bx + bw - hw - 10.0, by + 9.0, cstr(hint).as_ptr(), 0.6, 0.66, 0.76, 1.0);
            }
        }
    }

    /// The matches of the search query on the screen (for the highlight).
    fn visible_matches(&self, s: &Session) -> Vec<std::ops::RangeInclusive<Point>> {
        let q = match self.search.borrow().as_ref() {
            Some(sr) if !sr.query.is_empty() => sr.query.clone(),
            _ => return Vec::new(),
        };
        let Ok(mut regex) = alacritty_terminal::term::search::RegexSearch::new(&regex_escape(&q)) else { return Vec::new() };
        let term = s.term.lock();
        let offset = term.grid().display_offset() as i32;
        let rows = term.screen_lines() as i32;
        let cols = term.columns();
        let start = Point::new(Line(-offset), Column(0));
        let end = Point::new(Line(rows - 1 - offset), Column(cols.saturating_sub(1)));
        alacritty_terminal::term::search::RegexIter::new(start, end, alacritty_terminal::index::Direction::Right, &term, &mut regex).take(200).collect()
    }

    /// The next match of the search, older (`back`) or newer than the one shown; scrolls to it.
    fn find(&self, s: &Session, back: bool) {
        let Some(mut sr) = self.search.borrow_mut().take() else { return };
        if sr.query.is_empty() {
            sr.current = None;
            sr.failed = false;
            *self.search.borrow_mut() = Some(sr);
            return;
        }
        let Ok(mut regex) = alacritty_terminal::term::search::RegexSearch::new(&regex_escape(&sr.query)) else {
            *self.search.borrow_mut() = Some(sr);
            return;
        };
        let mut term = s.term.lock();
        use alacritty_terminal::index::Direction;
        let origin = match (&sr.current, back) {
            (Some(m), true) => {
                let p = *m.start();
                if p.column.0 > 0 { Point::new(p.line, Column(p.column.0 - 1)) } else { Point::new(p.line - 1, Column(term.columns() - 1)) }
            }
            (Some(m), false) => {
                let p = *m.end();
                if p.column.0 + 1 < term.columns() { Point::new(p.line, Column(p.column.0 + 1)) } else { Point::new(p.line + 1, Column(0)) }
            }
            // a new query: from the bottom of the screen, towards the older lines
            (None, _) => Point::new(Line(term.screen_lines() as i32 - 1), Column(term.columns() - 1)),
        };
        let found = term.search_next(&mut regex, origin, if back || sr.current.is_none() { Direction::Left } else { Direction::Right }, Side::Left, None);
        match found {
            Some(m) => {
                term.scroll_to_point(*m.start());
                sr.current = Some(m);
                sr.failed = false;
            }
            None => sr.failed = true,
        }
        drop(term);
        *self.search.borrow_mut() = Some(sr);
        self.repaint();
    }

    /// The text of a line of the screen (by its line in the grid) and its cells.
    fn line_text(term: &alacritty_terminal::Term<super::session::Listener>, line: Line) -> String {
        let row = &term.grid()[line];
        (0..term.columns()).map(|c| row[Column(c)].c).collect()
    }

    /// A URL or a path of a file ("src/main.rs:42", "/etc/hosts") under a cell, with its range.
    fn link_at(&self, s: &Session, point: Point) -> Option<Link> {
        let term = s.term.lock();
        let text = Self::line_text(&term, point.line);
        drop(term);
        let col = point.column.0;
        // (the text is one char per cell: byte offsets of ASCII text are columns; others are skipped)
        static URL: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r#"(?:https?|file)://[^\s<>"'`)\]]+"#).unwrap());
        static PATH: std::sync::LazyLock<regex::Regex> =
            std::sync::LazyLock::new(|| regex::Regex::new(r"(?:~/|\.{1,2}/|/)?[A-Za-z0-9_@.\-]+(?:/[A-Za-z0-9_@.\-]+)*\.[A-Za-z0-9]{1,10}(?::(\d+))?(?::\d+)?").unwrap());
        let at = |byte: usize| text[..byte].chars().count();
        for m in URL.find_iter(&text) {
            let (a, b) = (at(m.start()), at(m.end()));
            if (a..b).contains(&col) {
                let url = m.as_str().trim_end_matches(['.', ',', ';', ':']);
                return Some(Link { start: Point::new(point.line, Column(a)), end: Point::new(point.line, Column(a + url.chars().count() - 1)), target: LinkTarget::Url(url.to_string()) });
            }
        }
        let base = s.pid().and_then(|pid| crate::os::fs::read_link(format!("/proc/{pid}/cwd")).ok());
        for c in PATH.captures_iter(&text) {
            let m = c.get(0)?;
            let (a, b) = (at(m.start()), at(m.end()));
            if !(a..b).contains(&col) {
                continue;
            }
            let raw = m.as_str();
            let file = raw.split(':').next().unwrap_or(raw);
            let line = c.get(1).and_then(|l| l.as_str().parse().ok()).unwrap_or(1);
            let path = if let Some(rest) = file.strip_prefix("~/") {
                crate::store::home().join(rest)
            } else if file.starts_with('/') {
                std::path::PathBuf::from(file)
            } else {
                base.clone()?.join(file)
            };
            if path.nx_is_file() {
                return Some(Link { start: Point::new(point.line, Column(a)), end: Point::new(point.line, Column(b - 1)), target: LinkTarget::File(path.to_string_lossy().into_owned(), line) });
            }
        }
        None
    }

    fn open_link(&self, link: &Link) {
        match &link.target {
            LinkTarget::Url(u) => {
                if let Err(e) = crate::desktop::open_external(u) {
                    crate::views::toast_error(&e);
                }
            }
            LinkTarget::File(path, line) => crate::views::workspace::open_path(path, *line),
        }
    }

    fn set_zoom(&self, z: f32) {
        self.zoom.set(z.clamp(0.5, 3.0));
        crate::views::toast(&format!("Terminal text {}%", (self.zoom.get() * 100.0).round()));
        self.repaint();
    }

    /// The cell under a point of the widget.
    fn point_at(&self, x: f32, y: f32) -> (Point, Side) {
        let (cw, ch) = self.cell.get();
        let (ox, oy) = self.origin.get();
        let Some(s) = self.session() else { return (Point::new(Line(0), Column(0)), Side::Left) };
        let term = s.term.lock();
        let offset = term.grid().display_offset() as i32;
        let cols = term.columns();
        let rows = term.screen_lines() as i32;
        let fx = ((x - ox) / cw).max(0.0);
        let col = (fx as usize).min(cols.saturating_sub(1));
        let row = (((y - oy) / ch).floor() as i32).clamp(0, rows - 1);
        let side = if fx.fract() < 0.5 { Side::Left } else { Side::Right };
        (Point::new(Line(row - offset), Column(col)), side)
    }

    fn mouse_report(&self, s: &Session, button: u8, x: f32, y: f32, pressed: bool, motion: bool) {
        let (cw, ch) = self.cell.get();
        let (ox, oy) = self.origin.get();
        let col = (((x - ox) / cw).max(0.0) as u32) + 1;
        let row = (((y - oy) / ch).max(0.0) as u32) + 1;
        let code = button as u32 + if motion { 32 } else { 0 };
        s.write(format!("\x1b[<{};{};{}{}", code, col, row, if pressed { 'M' } else { 'm' }).as_bytes());
    }

    fn event(&self, e: &REvent) -> bool {
        let Some(s) = self.session() else {
            if e.type_ == R_EVENT_MOUSE_DOWN {
                self.focus();
            }
            return false;
        };
        let mode = *s.term.lock().mode();
        let shift = e.modifiers & R_MOD_SHIFT as u32 != 0;
        let ctrl = e.modifiers & R_MOD_CTRL as u32 != 0;
        let alt = e.modifiers & R_MOD_ALT as u32 != 0;
        let reporting = mode.intersects(TermMode::MOUSE_MODE) && mode.contains(TermMode::SGR_MOUSE) && !shift;
        match e.type_ {
            R_EVENT_FOCUS_GAINED | R_EVENT_FOCUS_LOST => {
                let gained = e.type_ == R_EVENT_FOCUS_GAINED;
                self.focused.set(gained);
                if mode.contains(TermMode::FOCUS_IN_OUT) && s.is_live() {
                    s.write(if gained { b"\x1b[I" } else { b"\x1b[O" });
                }
                self.repaint();
                false
            }
            R_EVENT_MOUSE_DOWN => {
                self.focus();
                if reporting {
                    let b = match e.button { R_MOUSE_LEFT => 0, R_MOUSE_MIDDLE => 1, R_MOUSE_RIGHT => 2, _ => return true };
                    self.mouse_report(&s, b, e.local_x, e.local_y, true, false);
                    return true;
                }
                if e.button == R_MOUSE_MIDDLE {
                    self.paste(&crate::ui::clipboard_get());
                    return true;
                }
                if e.button != R_MOUSE_LEFT {
                    return false;
                }
                let (point, side) = self.point_at(e.local_x, e.local_y);
                // Ctrl+click on a link or a file path opens it
                if ctrl {
                    if let Some(link) = self.link_at(&s, point) {
                        self.open_link(&link);
                        return true;
                    }
                }
                let kind = match e.clicks { 2 => SelectionType::Semantic, n if n >= 3 => SelectionType::Lines, _ => SelectionType::Simple };
                let mut term = s.term.lock();
                term.selection = Some(Selection::new(kind, point, side));
                drop(term);
                self.selecting.set(true);
                self.repaint();
                true
            }
            R_EVENT_MOUSE_MOVE => {
                if self.selecting.get() {
                    let (point, side) = self.point_at(e.local_x, e.local_y);
                    if let Some(sel) = s.term.lock().selection.as_mut() {
                        sel.update(point, side);
                    }
                    self.repaint();
                    return true;
                }
                if reporting && (mode.contains(TermMode::MOUSE_MOTION) || (mode.contains(TermMode::MOUSE_DRAG) && unsafe { Rwindow_is_mouse_button_down(e.window, R_MOUSE_LEFT) } != 0)) {
                    self.mouse_report(&s, 0, e.local_x, e.local_y, true, true);
                }
                // a link or a file path under the pointer: underlined (Ctrl+click opens it)
                let (point, _) = self.point_at(e.local_x, e.local_y);
                let link = self.link_at(&s, point);
                if *self.link.borrow() != link {
                    let tip = link.as_ref().map(|l| match &l.target {
                        LinkTarget::Url(u) => format!("Ctrl+click: open {u}"),
                        LinkTarget::File(f, line) => format!("Ctrl+click: open {f}:{line}"),
                    });
                    unsafe { Rwidget_set_tooltip(self.widget, cstr(tip.as_deref().unwrap_or("")).as_ptr()) };
                    *self.link.borrow_mut() = link;
                    self.repaint();
                }
                false
            }
            R_EVENT_MOUSE_UP => {
                if reporting {
                    let b = match e.button { R_MOUSE_LEFT => 0, R_MOUSE_MIDDLE => 1, R_MOUSE_RIGHT => 2, _ => return true };
                    self.mouse_report(&s, b, e.local_x, e.local_y, false, false);
                    return true;
                }
                if self.selecting.replace(false) {
                    // a click without a drag selects nothing
                    let empty = s.term.lock().selection.as_ref().is_some_and(|sel| sel.is_empty());
                    if empty {
                        s.term.lock().selection = None;
                    } else {
                        self.copy(); // selected text is copied, as in the Electron app
                    }
                    self.repaint();
                    return true;
                }
                false
            }
            R_EVENT_MOUSE_WHEEL => {
                if ctrl {
                    if e.wheel_y != 0.0 {
                        self.set_zoom(self.zoom.get() * if e.wheel_y > 0.0 { 1.1 } else { 1.0 / 1.1 });
                    }
                    return true;
                }
                // touchpads send small steps: they add up until a whole line
                let acc = self.scroll_acc.get() + e.wheel_y * 3.0;
                let lines = acc.trunc() as i32;
                self.scroll_acc.set(acc - lines as f32);
                if lines == 0 {
                    return true;
                }
                if reporting {
                    let b = if lines > 0 { 64 } else { 65 };
                    for _ in 0..lines.unsigned_abs().min(10) {
                        self.mouse_report(&s, b, e.local_x, e.local_y, true, false);
                    }
                } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
                    let key: &[u8] = match (lines > 0, mode.contains(TermMode::APP_CURSOR)) {
                        (true, true) => b"\x1bOA",
                        (true, false) => b"\x1b[A",
                        (false, true) => b"\x1bOB",
                        (false, false) => b"\x1b[B",
                    };
                    for _ in 0..lines.unsigned_abs() {
                        s.write(key);
                    }
                } else {
                    s.term.lock().scroll_display(Scroll::Delta(lines));
                    self.repaint();
                }
                true
            }
            R_EVENT_KEY_DOWN => {
                // Ctrl+Shift+F: search the scrollback
                if ctrl && shift && e.key == R_KEY_F {
                    let open = self.search.borrow().is_some();
                    *self.search.borrow_mut() = if open { None } else { Some(Search { query: String::new(), current: None, failed: false }) };
                    self.repaint();
                    return true;
                }
                if self.search.borrow().is_some() {
                    match e.key {
                        R_KEY_ESCAPE => {
                            *self.search.borrow_mut() = None;
                            s.term.lock().scroll_display(Scroll::Bottom);
                            self.repaint();
                        }
                        R_KEY_ENTER | R_KEY_KP_ENTER => self.find(&s, !shift),
                        R_KEY_BACKSPACE => {
                            if let Some(sr) = self.search.borrow_mut().as_mut() {
                                sr.query.pop();
                                sr.current = None;
                            }
                            self.find(&s, true);
                        }
                        _ => {}
                    }
                    // (letters arrive as text events, into the query)
                    return true;
                }
                // Ctrl+= / Ctrl+- / Ctrl+0: the text size of this terminal
                if ctrl && !shift && !alt {
                    match e.key {
                        R_KEY_EQUAL | R_KEY_KP_ADD => {
                            self.set_zoom(self.zoom.get() * 1.1);
                            return true;
                        }
                        R_KEY_MINUS | R_KEY_KP_SUBTRACT => {
                            self.set_zoom(self.zoom.get() / 1.1);
                            return true;
                        }
                        R_KEY_0 | R_KEY_KP_0 => {
                            self.set_zoom(1.0);
                            return true;
                        }
                        _ => {}
                    }
                }
                // copy and paste: Ctrl+Shift+C / V (Ctrl+C stays the interrupt)
                if ctrl && shift && e.key == R_KEY_C {
                    self.copy();
                    return true;
                }
                if (ctrl && shift && e.key == R_KEY_V) || (shift && e.key == R_KEY_INSERT) {
                    self.paste(&crate::ui::clipboard_get());
                    return true;
                }
                if shift && (e.key == R_KEY_PAGE_UP || e.key == R_KEY_PAGE_DOWN) && !mode.contains(TermMode::ALT_SCREEN) {
                    let rows = s.term.lock().screen_lines() as i32;
                    s.term.lock().scroll_display(Scroll::Delta(if e.key == R_KEY_PAGE_UP { rows - 1 } else { -(rows - 1) }));
                    self.repaint();
                    return true;
                }
                let app = mode.contains(TermMode::APP_CURSOR);
                // xterm modifier parameter: 1 + shift + 2*alt + 4*ctrl
                let m = 1 + shift as u8 + 2 * alt as u8 + 4 * ctrl as u8;
                let csi = |final_: char| -> Vec<u8> {
                    if m > 1 {
                        format!("\x1b[1;{m}{final_}").into_bytes()
                    } else if app {
                        format!("\x1bO{final_}").into_bytes()
                    } else {
                        format!("\x1b[{final_}").into_bytes()
                    }
                };
                let tilde = |n: u8| -> Vec<u8> { if m > 1 { format!("\x1b[{n};{m}~").into_bytes() } else { format!("\x1b[{n}~").into_bytes() } };
                let bytes: Option<Vec<u8>> = match e.key {
                    R_KEY_ENTER | R_KEY_KP_ENTER => Some(if alt { b"\x1b\r".to_vec() } else if shift { b"\x1b\r".to_vec() } else { b"\r".to_vec() }),
                    R_KEY_BACKSPACE => Some(if ctrl { b"\x08".to_vec() } else if alt { b"\x1b\x7f".to_vec() } else { b"\x7f".to_vec() }),
                    R_KEY_TAB => Some(if shift { b"\x1b[Z".to_vec() } else { b"\t".to_vec() }),
                    R_KEY_ESCAPE => Some(b"\x1b".to_vec()),
                    R_KEY_UP => Some(csi('A')),
                    R_KEY_DOWN => Some(csi('B')),
                    R_KEY_RIGHT => Some(csi('C')),
                    R_KEY_LEFT => Some(csi('D')),
                    R_KEY_HOME => Some(csi('H')),
                    R_KEY_END => Some(csi('F')),
                    R_KEY_INSERT => Some(tilde(2)),
                    R_KEY_DELETE => Some(tilde(3)),
                    R_KEY_PAGE_UP => Some(tilde(5)),
                    R_KEY_PAGE_DOWN => Some(tilde(6)),
                    R_KEY_F1 => Some(if m > 1 { format!("\x1b[1;{m}P").into_bytes() } else { b"\x1bOP".to_vec() }),
                    R_KEY_F2 => Some(if m > 1 { format!("\x1b[1;{m}Q").into_bytes() } else { b"\x1bOQ".to_vec() }),
                    R_KEY_F3 => Some(if m > 1 { format!("\x1b[1;{m}R").into_bytes() } else { b"\x1bOR".to_vec() }),
                    R_KEY_F4 => Some(if m > 1 { format!("\x1b[1;{m}S").into_bytes() } else { b"\x1bOS".to_vec() }),
                    R_KEY_F5 => Some(tilde(15)),
                    R_KEY_F6 => Some(tilde(17)),
                    R_KEY_F7 => Some(tilde(18)),
                    R_KEY_F8 => Some(tilde(19)),
                    R_KEY_F9 => Some(tilde(20)),
                    R_KEY_F10 => Some(tilde(21)),
                    R_KEY_F11 => Some(tilde(23)),
                    R_KEY_F12 => Some(tilde(24)),
                    k if ctrl && (R_KEY_A..=R_KEY_Z).contains(&k) => {
                        let c = (k - R_KEY_A) as u8 + 1;
                        Some(if alt { vec![0x1b, c] } else { vec![c] })
                    }
                    k if ctrl && k == R_KEY_SPACE => Some(vec![0]),
                    k if ctrl && k == R_KEY_LEFT_BRACKET => Some(vec![0x1b]),
                    k if ctrl && k == R_KEY_BACKSLASH => Some(vec![0x1c]),
                    k if ctrl && k == R_KEY_RIGHT_BRACKET => Some(vec![0x1d]),
                    k if ctrl && k == R_KEY_SLASH => Some(vec![0x1f]),
                    _ => None,
                };
                if let Some(b) = bytes {
                    s.term.lock().scroll_display(Scroll::Bottom);
                    s.term.lock().selection = None;
                    s.write(&b);
                    return true;
                }
                false
            }
            R_EVENT_TEXT => {
                if ctrl && !alt {
                    return true; // sent by KEY_DOWN
                }
                let Some(c) = char::from_u32(e.codepoint) else { return true };
                if c.is_control() {
                    return true;
                }
                if self.search.borrow().is_some() {
                    if let Some(sr) = self.search.borrow_mut().as_mut() {
                        sr.query.push(c);
                        sr.current = None;
                    }
                    self.find(&s, true);
                    return true;
                }
                let mut buf = [0u8; 4];
                let text = c.encode_utf8(&mut buf);
                super::trace::key();
                s.term.lock().scroll_display(Scroll::Bottom);
                if alt && !ctrl {
                    s.write(format!("\x1b{text}").as_bytes());
                } else {
                    s.write(text.as_bytes());
                }
                true
            }
            _ => false,
        }
    }
}

unsafe extern "C" fn paint_cb(_w: Rid, painter: *mut RPainter, width: f32, height: f32, data: *mut c_void) {
    let view = &*(data as *const TermView);
    let t = super::trace::start();
    view.paint(painter, width, height);
    super::trace::painted(t);
}

unsafe extern "C" fn event_cb(_w: Rid, event: *const REvent, data: *mut c_void) -> i32 {
    let view = &*(data as *const TermView);
    view.event(&*event) as i32
}

unsafe extern "C" fn destroy_cb(_w: Rid, data: *mut c_void) {
    drop(Rc::from_raw(data as *const TermView));
}

#[cfg(test)]
mod search_tests {
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Direction, Line, Point, Side};
    use alacritty_terminal::term::search::RegexSearch;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    struct Size(usize, usize);
    impl Dimensions for Size {
        fn total_lines(&self) -> usize {
            self.1
        }
        fn screen_lines(&self) -> usize {
            self.1
        }
        fn columns(&self) -> usize {
            self.0
        }
    }

    #[test]
    fn finds_text_in_the_scrollback() {
        let mut term = Term::new(Config::default(), &Size(40, 10), VoidListener);
        let mut p: Processor<StdSyncHandler> = Processor::new();
        p.advance(&mut term, b"see https://example.com/docs here\r\n");
        for i in 0..30 {
            p.advance(&mut term, format!("{i}\r\n").as_bytes());
        }
        let mut regex = RegexSearch::new("example").unwrap();
        let origin = Point::new(Line(term.screen_lines() as i32 - 1), Column(term.columns() - 1));
        let m = term.search_next(&mut regex, origin, Direction::Left, Side::Left, None);
        assert!(m.is_some(), "the match is in the history");
        assert!(m.unwrap().start().line.0 < 0);
    }
}
