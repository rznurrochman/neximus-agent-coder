//! The panes of the debugger, drawn as rows (src/gitkit/rows.rs): the source with its breakpoint gutter and the
//! line where the program stopped, the variables tree, the watches, the call stack, the breakpoints (and the
//! exception filters of the adapter) and the console with its evaluation box.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::session::{self, Run};
use super::{st, views, w};
use crate::rt;
use crate::ui;
use crate::views::gitmenu::gitkit::rows::{at, frac, ld, Btn, Cell, Click, Col, Line, END};
use raven::*;
use std::path::Path;

/// The file shown in the source pane.
#[derive(Default)]
pub struct Src {
    pub path: String,
    pub lines: Vec<String>,
    /// the line (1-based) where the program is stopped, in this file
    pub current: Option<u32>,
    /// the line the user clicked
    pub sel: Option<u32>,
    pub error: String,
}

/// A row of the breakpoints list.
#[derive(Clone, Debug)]
pub enum BpRow {
    Filter(usize),
    Bp(usize),
    Header,
}

const MAX_CONSOLE: usize = 5000;
const MAX_FILE: u64 = 8 * 1024 * 1024;

fn gutter_w(n: usize) -> f32 {
    16.0 + (n.max(1).to_string().len().max(3) as f32) * 7.5 + 8.0
}

fn current_col() -> Col {
    ld(0xFDE68A, 0x3A3315)
}

// ---------- source ----------

/// Opens a file in the source pane (read in a thread); `current` marks the line where the program stopped.
pub fn open_source(path: &str, current: Option<u32>) {
    let same = st(|s| s.src.path == path && s.src.error.is_empty());
    if same {
        st(|s| {
            s.src.current = current;
            if current.is_some() {
                s.src.sel = current;
            }
        });
        render_src();
        if let Some(l) = current {
            scroll_to_line(l);
        }
        return;
    }
    let p = path.to_string();
    std::thread::spawn(move || {
        let r = match crate::os::fs::metadata(&p) {
            Ok(m) if m.len() > MAX_FILE => Err(format!("{p} is too large to show ({} MB)", m.len() / 1_048_576)),
            Ok(_) => crate::os::fs::read(&p).map(|b| String::from_utf8_lossy(&b).replace('\t', "    ").lines().map(String::from).collect::<Vec<_>>()).map_err(|e| format!("{p}: {e}")),
            Err(e) => Err(format!("{p}: {e}")),
        };
        rt::post(move || {
            st(|s| {
                s.src.path = p.clone();
                s.src.current = current;
                s.src.sel = current;
                match r {
                    Ok(l) => {
                        s.src.lines = l;
                        s.src.error.clear();
                    }
                    Err(e) => {
                        s.src.lines.clear();
                        s.src.error = e;
                    }
                }
            });
            let project = st(|s| s.project.clone());
            let shown = Path::new(&p).strip_prefix(&project).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| super::short(&p));
            ui::set_text(w("debug.file"), &shown);
            if let Some(v) = views() {
                v.src.set_scroll_pos(0.0);
            }
            render_src();
            if let Some(l) = current {
                scroll_to_line(l);
            }
            // suggestions that depend on the open file (Python: current file...)
            if !session::has_session() {
                super::load_configs();
            }
        });
    });
}

fn scroll_to_line(line: u32) {
    if let Some(v) = views() {
        let i = line.saturating_sub(1) as usize;
        // a few lines of context above
        v.src.scroll_to(i.saturating_sub(4));
        v.src.scroll_to((i + 6).min(st(|s| s.src.lines.len()).saturating_sub(1)));
        v.src.scroll_to(i);
    }
}

pub fn render_src() {
    let Some(v) = views() else { return };
    let (lines, path, current, sel, err) = st(|s| (s.src.lines.clone(), s.src.path.clone(), s.src.current, s.src.sel, s.src.error.clone()));
    let bps = st(|s| s.proj.in_file(&path).into_iter().cloned().collect::<Vec<_>>());
    let verified = st(|s| s.sess.as_ref().map(|x| x.verified.clone()));
    let gw = gutter_w(lines.len());
    let mut rows = Vec::with_capacity(lines.len());
    for (i, text) in lines.iter().enumerate() {
        let n = i as u32 + 1;
        let bp = bps.iter().find(|b| b.line == n);
        let (mark, mcol) = match bp {
            Some(b) if !b.enabled => ("●", Col::Muted),
            Some(b) => {
                let ok = verified.as_ref().and_then(|m| m.get(&(path.clone(), n))).map(|v| v.0);
                let conditional = !b.condition.is_empty() || !b.hit.is_empty();
                let log = !b.log.is_empty();
                match ok {
                    Some(false) => ("◌", Col::Bad),
                    _ if log => ("◆", Col::Bad),
                    _ if conditional => ("◉", Col::Bad),
                    _ => ("●", Col::Bad),
                }
            }
            None => ("", Col::Muted),
        };
        let is_cur = current == Some(n);
        let mut cells = vec![
            Cell::new(at(0.0), at(gw), "", Col::Muted).id(0),
            Cell::new(at(3.0), at(16.0), if is_cur && mark.is_empty() { "➜" } else { mark }, if is_cur && mark.is_empty() { Col::Warn } else { mcol }).id(0),
            Cell::new(at(14.0), at(gw - 4.0), n.to_string(), if is_cur { Col::Text } else { Col::Muted }).mono().right().id(0),
        ];
        cells.push(Cell::new(at(gw + 6.0), END, text.clone(), Col::Text).mono().scrolls().id(1));
        let bg = if is_cur { Some(current_col()) } else if sel == Some(n) { Some(Col::Selection) } else { None };
        rows.push(Line { bg, bar: if is_cur { Some(Col::Warn) } else { None }, cells, ..Default::default() });
    }
    v.src.update_lines(rows);
    v.src.set_empty(if !err.is_empty() {
        &err
    } else if path.is_empty() {
        "Open a file: go to file above, click a frame of the stack, or a breakpoint"
    } else {
        "(empty file)"
    });
}

/// Sets or clears a breakpoint on a line of the open file.
pub fn toggle_bp(line: u32) {
    let path = st(|s| s.src.path.clone());
    if path.is_empty() || st(|s| s.project.is_empty()) {
        return;
    }
    st(|s| {
        s.proj.toggle(&path, line);
    });
    after_bp_change(&path);
}

fn after_bp_change(path: &str) {
    super::save_project();
    if st(|s| s.sess.is_some()) {
        session::send_file_bps(path);
    }
    render_src();
    render_bps();
}

fn edit_bp(path: &str, line: u32, field: &'static str) {
    if st(|s| s.proj.find(path, line).is_none()) {
        st(|s| {
            s.proj.toggle(path, line);
        });
    }
    let cur = st(|s| s.proj.find(path, line).map(|i| {
        let b = &s.proj.breakpoints[i];
        match field {
            "condition" => b.condition.clone(),
            "hit" => b.hit.clone(),
            _ => b.log.clone(),
        }
    }));
    let (title, detail) = match field {
        "condition" => ("Breakpoint condition", "Stop only when this expression is true (in the language of the program), e.g. i == 2. Empty: always."),
        "hit" => ("Hit count", "Stop when the line was reached this many times (e.g. 5, or >= 5 with some debuggers). Empty: every time."),
        _ => ("Log message", "Print this message instead of stopping (a logpoint); {expression} parts are evaluated. Empty: stop as usual."),
    };
    let Some(value) = crate::views::prompt(title, detail, &cur.unwrap_or_default()) else { return };
    st(|s| {
        if let Some(i) = s.proj.find(path, line) {
            let b = &mut s.proj.breakpoints[i];
            match field {
                "condition" => b.condition = value.trim().to_string(),
                "hit" => b.hit = value.trim().to_string(),
                _ => b.log = value.trim().to_string(),
            }
        }
    });
    after_bp_change(path);
}

fn bp_menu(path: &str, line: u32, x: f32, y: f32) {
    let has = st(|s| s.proj.find(path, line).map(|i| s.proj.breakpoints[i].enabled));
    let a = |what: &str| format!("debug.bpm:{what}|{line}|{path}");
    let mut items: Vec<(&str, String)> = Vec::new();
    match has {
        None => items.push(("Add breakpoint", a("toggle"))),
        Some(on) => {
            items.push(("Remove breakpoint", a("toggle")));
            items.push((if on { "Disable breakpoint" } else { "Enable breakpoint" }, a("enable")));
        }
    }
    items.push(("-", String::new()));
    items.push(("Condition…", a("condition")));
    items.push(("Hit count…", a("hit")));
    items.push(("Log message (logpoint)…", a("log")));
    ui::context_menu(crate::app::window(), x, y, &items);
}

// ---------- variables ----------

fn flatten(nodes: &[session::VNode], depth: usize, path: &mut Vec<usize>, out: &mut Vec<(usize, Vec<usize>, session::VNode)>) {
    for (i, n) in nodes.iter().enumerate() {
        path.push(i);
        out.push((depth, path.clone(), n.clone()));
        if n.expanded {
            if let Some(c) = &n.children {
                flatten(c, depth + 1, path, out);
            }
        }
        path.pop();
    }
}

pub fn render_vars() {
    let Some(v) = views() else { return };
    let vars = st(|s| s.sess.as_ref().filter(|x| x.state == Run::Stopped).map(|x| x.vars.clone()).unwrap_or_default());
    let mut flat = Vec::new();
    flatten(&vars, 0, &mut Vec::new(), &mut flat);
    let mut rows = Vec::new();
    let mut paths = Vec::new();
    for (depth, path, n) in flat {
        let x = 6.0 + depth as f32 * 14.0;
        let toggle = if n.var_ref > 0 { if n.expanded { "▾" } else { "▸" } } else { "" };
        let mut cells = vec![Cell::new(at(x), at(x + 14.0), toggle, Col::Muted).id(0)];
        if n.scope {
            cells.push(Cell::new(at(x + 16.0), END, n.name.clone(), Col::Dim).bold().id(0));
            rows.push(Line { rule: !rows.is_empty(), cells, ..Default::default() });
        } else {
            let name = if n.ty.is_empty() { n.name.clone() } else { format!("{}: {}", n.name, n.ty) };
            cells.push(Cell::new(at(x + 16.0), frac(0.45, 0.0), name, Col::Text).id(0));
            let value = if n.value.is_empty() && n.var_ref > 0 { "{…}".to_string() } else { n.value.replace('\n', " ⏎ ") };
            cells.push(Cell::new(frac(0.45, 6.0), END, value, ld(0x0F766E, 0x7DD3FC)).mono().id(2));
            rows.push(Line { cells, ..Default::default() });
        }
        paths.push(path);
    }
    st(|s| s.var_rows = paths);
    let empty = match session::state() {
        Some(Run::Stopped) => "No variables in this frame",
        Some(_) => "Variables show when the program is paused",
        None => "Start a session to see variables",
    };
    v.vars.set_empty(empty);
    v.vars.update_lines(rows);
}

// ---------- watch ----------

pub fn render_watch() {
    let Some(v) = views() else { return };
    let (watches, vals) = st(|s| (s.proj.watches.clone(), s.watch_vals.clone()));
    let rows: Vec<Line> = watches
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let (val, err) = vals.get(i).cloned().unwrap_or_default();
            Line {
                cells: vec![
                    Cell::new(at(8.0), frac(0.42, 0.0), e.clone(), Col::Text).mono().id(0),
                    Cell::new(frac(0.42, 6.0), END, if val.is_empty() && !err { "—".to_string() } else { val.replace('\n', " ⏎ ") }, if err { Col::Bad } else { ld(0x0F766E, 0x7DD3FC) }).mono(),
                ],
                buttons: vec![Btn { label: "✕".into(), id: 0, danger: true }],
                ..Default::default()
            }
        })
        .collect();
    v.watch.set_empty("Add an expression above: it is evaluated each time the program pauses");
    v.watch.update_lines(rows);
}

/// Evaluates every watch in the selected frame.
pub fn eval_watches() {
    let watches = st(|s| s.proj.watches.clone());
    st(|s| s.watch_vals = vec![(String::new(), false); watches.len()]);
    render_watch();
    if session::frame_id().is_none() {
        return;
    }
    for (i, e) in watches.into_iter().enumerate() {
        let expr = e.clone();
        session::evaluate(&e, "watch", move |val, err| {
            st(|s| {
                if s.proj.watches.get(i) == Some(&expr) {
                    if let Some(x) = s.watch_vals.get_mut(i) {
                        *x = (val, err);
                    }
                }
            });
            render_watch();
        });
    }
}

fn add_watch() {
    let input = w("debug.watch.in");
    let e = ui::input_text(input).trim().to_string();
    if e.is_empty() {
        return;
    }
    ui::set_input_text(input, "");
    st(|s| {
        if !s.proj.watches.contains(&e) {
            s.proj.watches.push(e);
        }
    });
    super::save_project();
    eval_watches();
}

// ---------- stack ----------

pub fn render_stack() {
    let Some(v) = views() else { return };
    let (frames, cur) = st(|s| s.sess.as_ref().filter(|x| x.state == Run::Stopped).map(|x| (x.frames.clone(), x.frame)).unwrap_or_default());
    let project = st(|s| s.project.clone());
    let rows: Vec<Line> = frames
        .iter()
        .enumerate()
        .map(|(i, f)| {
            let place = if f.path.is_empty() {
                "(no source)".to_string()
            } else {
                let p = Path::new(&f.path).strip_prefix(&project).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| Path::new(&f.path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
                format!("{p}:{}", f.line)
            };
            Line {
                bg: (i == cur).then_some(Col::Selection),
                bar: (i == cur).then_some(Col::Accent),
                faded: f.path.is_empty() || f.hint == "subtle",
                cells: vec![Cell::new(at(10.0), frac(0.55, 0.0), f.name.clone(), Col::Text).mono().id(0), Cell::new(frac(0.55, 6.0), END, place, Col::Dim).id(0)],
                ..Default::default()
            }
        })
        .collect();
    v.stack.set_empty("The call stack shows when the program is paused");
    v.stack.update_lines(rows);
}

// ---------- breakpoints ----------

pub fn render_bps() {
    let Some(v) = views() else { return };
    let (bps, project) = st(|s| (s.proj.breakpoints.clone(), s.project.clone()));
    let (filters, verified) = st(|s| s.sess.as_ref().map(|x| (x.exc_filters.clone(), x.verified.clone())).unwrap_or_default());
    let mut rows = Vec::new();
    let mut map = Vec::new();
    if !filters.is_empty() {
        rows.push(Line { cells: vec![Cell::new(at(10.0), END, "Break on exceptions", Col::Dim).bold()], ..Default::default() });
        map.push(BpRow::Header);
        for (i, f) in filters.iter().enumerate() {
            rows.push(Line { cells: vec![Cell::new(at(10.0), at(28.0), if f.2 { "☑" } else { "☐" }, if f.2 { Col::Accent } else { Col::Muted }).id(0), Cell::new(at(30.0), END, f.1.clone(), Col::Text).id(0)], ..Default::default() });
            map.push(BpRow::Filter(i));
        }
        rows.push(Line { rule: true, cells: vec![Cell::new(at(10.0), END, "Breakpoints", Col::Dim).bold()], ..Default::default() });
        map.push(BpRow::Header);
    }
    for (i, b) in bps.iter().enumerate() {
        let rel = Path::new(&b.path).strip_prefix(&project).map(|r| r.to_string_lossy().into_owned()).unwrap_or_else(|_| b.path.clone());
        let mut extra = Vec::new();
        if !b.condition.is_empty() {
            extra.push(format!("if {}", b.condition));
        }
        if !b.hit.is_empty() {
            extra.push(format!("hits {}", b.hit));
        }
        if !b.log.is_empty() {
            extra.push(format!("log \"{}\"", b.log));
        }
        if let Some((false, msg)) = verified.get(&(b.path.clone(), b.line)).cloned() {
            extra.push(if msg.is_empty() { "not bound yet".into() } else { msg });
        }
        rows.push(Line {
            faded: !b.enabled,
            cells: vec![
                Cell::new(at(8.0), at(24.0), if b.enabled { "●" } else { "○" }, if b.enabled { Col::Bad } else { Col::Muted }).id(0),
                Cell::new(at(26.0), frac(0.6, 0.0), format!("{rel}:{}", b.line), Col::Text).id(1),
                Cell::new(frac(0.6, 4.0), END, extra.join(" · "), Col::Dim).id(1),
            ],
            buttons: vec![Btn { label: "\u{f040}".into(), id: 1, danger: false }, Btn { label: "✕".into(), id: 2, danger: true }],
            ..Default::default()
        });
        map.push(BpRow::Bp(i));
    }
    st(|s| s.bp_rows = map);
    v.bps.set_empty("No breakpoint: click a line number in the source");
    v.bps.update_lines(rows);
}

// ---------- console ----------

fn console_col(kind: u8) -> Col {
    match kind {
        0 | 5 => Col::Text,
        1 | 7 => Col::Bad,
        3 => Col::Warn,
        4 => Col::Accent,
        6 => Col::Muted,
        _ => Col::Dim,
    }
}

pub fn console_add(kind: u8, text: &str) {
    // gdb marks its errors with an emoji the fonts may lack
    let text = text.replace("\u{274c}\u{fe0f}", "✘").replace('\u{fe0f}', "");
    st(|s| {
        s.console.push((kind, text));
        if s.console.len() > MAX_CONSOLE {
            let n = s.console.len() - MAX_CONSOLE;
            s.console.drain(..n);
        }
    });
    render_console();
}

pub fn render_console() {
    let Some(v) = views() else { return };
    let lines = st(|s| s.console.clone());
    // follow the end unless the user scrolled up
    let at_end = {
        let rows = lines.len().saturating_sub(1) as f32;
        v.console.scroll_pos() + 400.0 >= rows * 19.0 - 400.0 || v.console.scroll_pos() <= 0.0
    };
    let rows: Vec<Line> = lines.iter().map(|(k, t)| Line { cells: vec![Cell::new(at(8.0), END, t.clone(), console_col(*k)).mono().scrolls()], ..Default::default() }).collect();
    let n = rows.len();
    v.console.set_empty("Program output and evaluations show here");
    v.console.update_lines(rows);
    if at_end && n > 0 {
        v.console.scroll_to(n - 1);
    }
}

fn repl() {
    let input = w("debug.repl");
    let e = ui::input_text(input).trim().to_string();
    if e.is_empty() {
        return;
    }
    ui::set_input_text(input, "");
    if st(|s| s.sess.is_none()) {
        return super::toast("Start a session to evaluate expressions");
    }
    console_add(4, &format!("› {e}"));
    session::evaluate(&e, "repl", |val, err| {
        for l in val.split('\n') {
            console_add(if err { 7 } else { 5 }, l);
        }
    });
}

pub fn render_all() {
    render_src();
    render_vars();
    render_watch();
    render_stack();
    render_bps();
}

// ---------- events ----------

fn goto_file(q: &str) {
    let project = st(|s| s.project.clone());
    let q = q.trim();
    if q.is_empty() || project.is_empty() {
        return;
    }
    let direct = if Path::new(q).is_absolute() { Path::new(q).to_path_buf() } else { Path::new(&project).join(q) };
    if direct.nx_is_file() {
        return open_source(&direct.to_string_lossy(), None);
    }
    let ql = q.to_lowercase();
    std::thread::spawn(move || {
        let hit = crate::views::find_file(&project, &ql);
        rt::post(move || match hit {
            Some(rel) => open_source(&Path::new(&project).join(rel).to_string_lossy(), None),
            None => super::toast("No file matches"),
        });
    });
}

/// Edits a watch expression in place (Enter keeps it, Esc cancels).
fn edit_watch(row: usize, at: Option<(f32, f32)>) {
    let Some(cur) = st(|s| s.proj.watches.get(row).cloned()) else { return };
    let save = move |e: String| {
        st(|s| {
            if let Some(x) = s.proj.watches.get_mut(row) {
                *x = e.trim().to_string();
            }
        });
        super::save_project();
        eval_watches();
    };
    match at {
        Some((x, y)) => crate::views::tools::tools_core::lively::rename_tree_at(x, y, &cur, save),
        None => crate::views::tools::tools_core::lively::rename_at_pointer(&cur, save),
    }
}

/// Removes a watch; Undo puts it back at its place.
fn remove_watch(row: usize) {
    let Some(expr) = st(|s| {
        if row >= s.proj.watches.len() {
            return None;
        }
        if row < s.watch_vals.len() {
            s.watch_vals.remove(row);
        }
        Some(s.proj.watches.remove(row))
    }) else {
        return;
    };
    super::save_project();
    render_watch();
    let e2 = expr.clone();
    crate::views::motion::toast_undo(&format!("Watch {expr} removed"), move || {
        st(|s| {
            let at = row.min(s.proj.watches.len());
            s.proj.watches.insert(at, e2);
        });
        super::save_project();
        eval_watches();
        render_watch();
    });
}

pub fn bind() {
    rt::on("debug.watch.add", add_watch);
    rt::on("debug.console.clear", || {
        st(|s| s.console.clear());
        render_console();
    });
    rt::on("debug.console.copy", || {
        let t = st(|s| s.console.iter().map(|c| c.1.clone()).collect::<Vec<_>>().join("\n"));
        ui::clipboard_set(&t);
        super::toast("Console copied");
    });
    rt::on_arg("debug.bp.all", |what, _| {
        let what = what.to_string();
        if what == "remove" {
            if st(|s| s.proj.breakpoints.is_empty()) {
                return;
            }
            let n = st(|s| s.proj.breakpoints.len());
            super::defer(move || {
                // (they belong to this project's settings: Undo puts them back)
                let (files, before) = st(|s| {
                    let f: Vec<String> = s.proj.by_file().into_keys().collect();
                    (f, std::mem::take(&mut s.proj.breakpoints))
                });
                let resend = |files: &[String]| {
                    super::save_project();
                    if st(|s| s.sess.is_some()) {
                        for f in files {
                            session::send_file_bps(f);
                        }
                    }
                    render_src();
                    render_bps();
                };
                resend(&files);
                crate::views::motion::toast_undo(&format!("{n} breakpoint{} removed", if n == 1 { "" } else { "s" }), move || {
                    st(|s| {
                        let added = std::mem::take(&mut s.proj.breakpoints);
                        s.proj.breakpoints = before;
                        s.proj.breakpoints.extend(added);
                    });
                    resend(&files);
                    crate::views::motion::toast_ok("Breakpoints restored");
                });
            });
            return;
        }
        let on = what == "on";
        let files: Vec<String> = st(|s| {
            for b in s.proj.breakpoints.iter_mut() {
                b.enabled = on;
            }
            s.proj.by_file().into_keys().collect()
        });
        super::save_project();
        if st(|s| s.sess.is_some()) {
            for f in files {
                session::send_file_bps(&f);
            }
        }
        render_src();
        render_bps();
    });
    rt::on_arg("debug.bpm", |arg, _| {
        let mut parts = arg.splitn(3, '|');
        let (what, line, path) = (parts.next().unwrap_or("").to_string(), parts.next().and_then(|l| l.parse::<u32>().ok()).unwrap_or(0), parts.next().unwrap_or("").to_string());
        super::defer(move || match what.as_str() {
            "toggle" => {
                st(|s| {
                    s.proj.toggle(&path, line);
                });
                after_bp_change(&path);
            }
            "enable" => {
                st(|s| {
                    if let Some(i) = s.proj.find(&path, line) {
                        s.proj.breakpoints[i].enabled = !s.proj.breakpoints[i].enabled;
                    }
                });
                after_bp_change(&path);
            }
            "condition" => edit_bp(&path, line, "condition"),
            "hit" => edit_bp(&path, line, "hit"),
            "log" => edit_bp(&path, line, "log"),
            _ => {}
        });
    });
}

pub fn make_views() {
    let Some(v) = views() else { return };
    // a source file dropped from the desktop opens here
    v.src.on_drop(|d| {
        if !d.drag_type.is_empty() {
            return false;
        }
        if d.dropped {
            if let Some(p) = d.paths.iter().find(|p| std::path::Path::new(p).nx_is_file()).cloned() {
                rt::later(0.0, move || open_source(&p, None));
            }
        }
        true
    });
    // the source: the gutter sets breakpoints; F-keys drive the session
    v.src.on_click(|c: Click| {
        let line = c.row as u32 + 1;
        let path = st(|s| s.src.path.clone());
        if c.mouse == R_MOUSE_RIGHT {
            if !path.is_empty() {
                bp_menu(&path, line, c.wx, c.wy);
            }
            return;
        }
        if c.cell == 0 {
            toggle_bp(line);
        } else {
            st(|s| s.src.sel = Some(line));
            render_src();
        }
    });
    v.src.on_key(|key, mods| {
        let shift = mods & R_MOD_SHIFT as u32 != 0;
        match key {
            R_KEY_F5 => session::continue_or_start(),
            R_KEY_F6 => session::pause(),
            R_KEY_F9 => {
                if let Some(l) = st(|s| s.src.sel) {
                    toggle_bp(l);
                }
            }
            R_KEY_F10 => session::step("next"),
            R_KEY_F11 if shift => session::step("stepOut"),
            R_KEY_F11 => session::step("stepIn"),
            _ => return false,
        }
        true
    });
    v.vars.on_click(|c: Click| {
        let path = st(|s| s.var_rows.get(c.row).cloned());
        let Some(path) = path else { return };
        if c.clicks >= 2 && c.cell == 2 {
            let n = st(|s| s.sess.as_mut().and_then(|x| session::node_at(&mut x.vars, &path).cloned()));
            let Some(n) = n else { return };
            if n.scope {
                return;
            }
            super::defer(move || {
                let detail = if n.ty.is_empty() { format!("New value of {}", n.name) } else { format!("New value of {} ({})", n.name, n.ty) };
                if let Some(val) = crate::views::prompt("Set value", &detail, &n.value) {
                    session::set_value(path, val);
                }
            });
            return;
        }
        if c.mouse == R_MOUSE_RIGHT {
            let n = st(|s| s.sess.as_mut().and_then(|x| session::node_at(&mut x.vars, &path).cloned()));
            if let Some(n) = n {
                ui::clipboard_set(&n.value);
                super::toast(&format!("Copied the value of {}", n.name));
            }
            return;
        }
        if c.cell == 0 || c.clicks >= 2 {
            session::toggle_node(path);
        }
    });
    v.watch.on_click(|c: Click| {
        if c.btn == 0 {
            return remove_watch(c.row);
        }
        if c.mouse == R_MOUSE_RIGHT && c.row < st(|s| s.proj.watches.len()) {
            let r = c.row;
            let items: Vec<(&str, String)> = vec![("Edit (double-click)", format!("debug.watch.row:edit|{r}")), ("Copy the value", format!("debug.watch.row:copy|{r}")), ("-", String::new()), ("Remove", format!("debug.watch.row:remove|{r}"))];
            ui::context_menu(crate::app::window(), c.wx, c.wy, &items);
            return;
        }
        if c.clicks >= 2 && c.cell == 0 {
            edit_watch(c.row, Some((c.wx, c.wy)));
        }
    });
    rt::on_arg("debug.watch.row", |arg, _| {
        let (op, row) = arg.split_once('|').unwrap_or((arg, "0"));
        let row: usize = row.parse().unwrap_or(0);
        match op {
            "edit" => edit_watch(row, None),
            "remove" => remove_watch(row),
            "copy" => {
                if let Some(v) = st(|s| s.watch_vals.get(row).map(|v| v.0.clone())) {
                    ui::clipboard_set(&v);
                    super::toast("Copied");
                }
            }
            _ => {}
        }
    });
    v.stack.on_click(|c: Click| {
        if c.mouse == R_MOUSE_LEFT {
            session::select_frame(c.row);
        }
    });
    v.bps.on_click(|c: Click| {
        let row = st(|s| s.bp_rows.get(c.row).cloned());
        match row {
            Some(BpRow::Filter(i)) => session::toggle_exc_filter(i),
            Some(BpRow::Bp(i)) => {
                let Some(b) = st(|s| s.proj.breakpoints.get(i).cloned()) else { return };
                if c.btn == 2 {
                    st(|s| {
                        s.proj.toggle(&b.path, b.line);
                    });
                    after_bp_change(&b.path);
                } else if c.btn == 1 || c.mouse == R_MOUSE_RIGHT {
                    bp_menu(&b.path, b.line, c.wx, c.wy);
                } else if c.cell == 0 {
                    st(|s| {
                        if let Some(x) = s.proj.breakpoints.get_mut(i) {
                            x.enabled = !x.enabled;
                        }
                    });
                    after_bp_change(&b.path);
                } else {
                    st(|s| s.src.sel = Some(b.line));
                    open_source(&b.path, st(|s| s.src.current).filter(|_| st(|s| s.src.path == b.path)));
                    let line = b.line;
                    rt::later(0.15, move || scroll_to_line(line));
                }
            }
            _ => {}
        }
    });
    v.console.on_click(|c: Click| {
        if c.mouse == R_MOUSE_RIGHT || c.clicks >= 2 {
            if let Some(t) = st(|s| s.console.get(c.row).map(|x| x.1.clone())) {
                ui::clipboard_set(&t);
                super::toast("Line copied");
            }
        }
    });
    ui::on_text_committed(w("debug.repl"), |_| repl());
    ui::on_text_committed(w("debug.watch.in"), |_| add_watch());
    ui::on_text_committed(w("debug.goto"), |q| goto_file(&q));
    super::on_combo(w("debug.threads"), |i| {
        if super::is_filling() {
            return;
        }
        let t = st(|s| s.sess.as_ref().and_then(|x| x.threads.get(i.max(0) as usize).map(|t| t.0)));
        if let Some(t) = t {
            session::load_stack(t);
        }
    });
    render_all();
    render_console();
}
