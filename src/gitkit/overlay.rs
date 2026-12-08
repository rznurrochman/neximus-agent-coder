//! What opens over the graph of a repository view (legacy gitk/view.js "overlays"): a file's diff (unified or split,
//! staging hunks and single lines), its history, blame, the conflict editor and a GitHub pull request.
use super::diff::{self, Parsed, Part, Selection};
use super::rows::{at, frac, ld, rgba, Btn, Cell, Click, Col, Line, RowView, END};
use super::view::{self, act, act_s, bg_v, defer, done, quiet, with, w, ActOpts, Cmd, FileRef, Work};
use super::*;
use crate::rt;
use crate::ui::{self, esc};
use crate::views::{toast, toast_error};
use raven::*;
use std::rc::Rc;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RowRef {
    Note,
    Hunk(usize),
    Line(usize, usize),
    Pair,
}

pub struct DiffO {
    pub file: FileRef,
    pub full: bool,
    pub data: Option<DiffResult>,
    pub parsed: Parsed,
    pub selected: Selection,
    pub last: Option<(usize, usize)>,
    pub map: Vec<RowRef>,
    pub rows: Option<Rc<RowView>>,
}

pub struct HistO {
    pub path: String,
    pub commits: Vec<HistoryEntry>,
    pub pick: Option<String>,
    pub rows: Option<Rc<RowView>>,
}

pub struct BlameO {
    pub path: String,
    pub rev: String,
    pub map: Vec<(String, bool)>,
}

pub struct ConfO {
    pub path: String,
    pub data: Conflict,
    pub parts: Vec<Part>,
    pub choices: Vec<(bool, bool)>,
    pub manual: bool,
    pub setting: bool,
    pub ours: Option<Rc<RowView>>,
    pub theirs: Option<Rc<RowView>>,
    pub ours_map: Vec<Option<usize>>,
    pub theirs_map: Vec<Option<usize>>,
    pub output: Rid,
}

pub enum Overlay {
    None,
    Diff(Box<DiffO>),
    History(Box<HistO>),
    Blame(Box<BlameO>),
    Conflict(Box<ConfO>),
    Pr(u64),
    /// branches, remote branches, tags and stashes with checkboxes and bulk actions (gitkit/manage.rs)
    Manage(Box<super::manage::ManageO>),
}

pub fn is_wip_diff(o: &Overlay) -> bool {
    matches!(o, Overlay::Diff(d) if d.file.sha.is_empty())
}

/// Shows the overlay with a title; returns (buttons box, body box), both empty.
fn begin(id: u32, title: &str, sub: &str) -> (Rid, Rid) {
    ui::visible(w(id, "gv.overlay"), true);
    ui::set_text(w(id, "gv.o-title"), title);
    ui::set_text(w(id, "gv.o-sub"), sub);
    let btns = w(id, "gv.o-btns");
    let body = w(id, "gv.o-body");
    ui::clear(btns);
    ui::clear(body);
    ui::visible(w(id, "gv.selbar"), false);
    if with(id, |v| v.mobile.is_some()).unwrap_or(false) {
        view::set_mobile(id, "graph");
    }
    (btns, body)
}

fn button(id: u32, parent: Rid, label: &str, cmd: &str, style: &str) {
    let class = if style == "danger" { r#" Class="danger""# } else { "" };
    let style = if style == "danger" || style.is_empty() { "Default" } else { style };
    ui::add_xml(parent, &format!(r#"<Button Text="{}" Style="{style}"{class} OnClicked="gitk.o:{id}|{}"/>"#, esc(label), esc(cmd)));
}

pub fn close(id: u32) {
    let shown = with(id, |v| {
        let open = !matches!(v.overlay, Overlay::None);
        v.overlay = Overlay::None;
        open
    })
    .unwrap_or(false);
    ui::visible(w(id, "gv.overlay"), false);
    ui::clear(w(id, "gv.o-body"));
    ui::clear(w(id, "gv.o-btns"));
    if shown {
        if let Some(g) = with(id, |v| v.graph.clone()) {
            unsafe { Rwidget_focus(g.widget) };
        }
    }
}

fn add_rows(parent: Rid, row_h: f32) -> Rc<RowView> {
    let custom = ui::add_xml(parent, r#"<Custom Clip="true" Slot.Fill="1"/>"#);
    let v = RowView::new(custom, row_h);
    v.on_key(move |_, _| false);
    v
}

// ---------- diffs ----------

pub fn open_diff(id: u32, f: FileRef) {
    if f.conflict {
        return open_conflict(id, &f.path);
    }
    let full = with(id, |v| matches!(&v.overlay, Overlay::Diff(d) if d.full)).unwrap_or(false);
    with(id, |v| v.overlay = Overlay::Diff(Box::new(DiffO { file: f, full, data: None, parsed: Parsed::default(), selected: Selection::new(), last: None, map: Vec::new(), rows: None })));
    reload_diff(id);
}

pub fn reload_diff(id: u32) {
    let Some(q) = with(id, |v| match &v.overlay {
        Overlay::Diff(d) => Some(DiffQuery { path: d.file.path.clone(), from: Some(d.file.from.clone()).filter(|s| !s.is_empty()), sha: Some(d.file.sha.clone()).filter(|s| !s.is_empty()), staged: d.file.staged, full: d.full }),
        _ => None,
    })
    .flatten() else {
        return;
    };
    let Some(t) = view::target(id) else { return };
    let q2 = q.clone();
    bg_v(
        id,
        move || super::diff(&t, &q2),
        move |r| {
            let same = with(id, |v| matches!(&v.overlay, Overlay::Diff(d) if d.file.path == q.path && d.file.staged == q.staged && Some(d.file.sha.clone()).filter(|s| !s.is_empty()) == q.sha)).unwrap_or(false);
            if !same {
                return;
            }
            match r {
                Ok(data) => {
                    let parsed = diff::parse_diff(&data.diff);
                    if parsed.hunks.is_empty() && !data.binary && q.sha.is_none() && !data.untracked {
                        // nothing left on this side (all staged / unstaged)
                        return close(id);
                    }
                    with(id, |v| {
                        if let Overlay::Diff(d) = &mut v.overlay {
                            d.data = Some(data);
                            d.parsed = parsed;
                            d.selected.clear();
                            d.last = None;
                        }
                    });
                    render_diff(id, true);
                }
                Err(e) => toast_error(&e.to_string()),
            }
        },
    );
}

fn add_bg() -> Col {
    rgba(0x34d399, 0.11)
}
fn del_bg() -> Col {
    rgba(0xff5470, 0.11)
}
fn add_fg() -> Col {
    ld(0x085239, 0xb8f5d8)
}
fn del_fg() -> Col {
    ld(0x7f273f, 0xffc2cc)
}

fn num(n: Option<u32>) -> String {
    n.map(|n| n.to_string()).unwrap_or_default()
}

fn hunk_title(h: &diff::Hunk) -> String {
    match h.head.find("@@").and_then(|i| h.head[i + 2..].find("@@").map(|j| i + j + 4)) {
        Some(end) if end <= h.head.len() => h.head[..end].to_string(),
        _ => h.head.clone(),
    }
}

/// The rows of a diff: unified (one column, lines can be picked) or split (old | new).
pub fn diff_lines(d: &Parsed, split: bool, cut: bool, buttons: &dyn Fn(usize) -> Vec<Btn>, selected: &Selection, pickable: bool) -> (Vec<Line>, Vec<RowRef>) {
    let mut lines = Vec::new();
    let mut map = Vec::new();
    let note = |lines: &mut Vec<Line>, map: &mut Vec<RowRef>, text: &str| {
        lines.push(Line { cells: vec![Cell::new(at(12.0), END, text, Col::Muted)], ..Default::default() });
        map.push(RowRef::Note);
    };
    if cut {
        note(&mut lines, &mut map, "The diff is long: only the first part is shown.");
    }
    if d.binary {
        note(&mut lines, &mut map, "Binary file: no text to compare.");
        return (lines, map);
    }
    if d.hunks.is_empty() {
        note(&mut lines, &mut map, "No changes in the content (only the mode, or an empty file).");
        return (lines, map);
    }
    for (hi, h) in d.hunks.iter().enumerate() {
        lines.push(Line {
            bg: Some(Col::Header),
            rule: hi > 0,
            cells: vec![Cell::new(at(8.0), END, hunk_title(h), Col::Accent).mono(), Cell::new(super::rows::AFTER, END, h.context.clone(), Col::Muted).mono()],
            buttons: buttons(hi),
            ..Default::default()
        });
        map.push(RowRef::Hunk(hi));
        if split {
            for (a, b) in diff::split_pairs(h) {
                let la = a.map(|i| &h.lines[i]);
                let lb = b.map(|i| &h.lines[i]);
                let kind = |l: Option<&diff::DiffLine>| match l.map(|l| l.t) {
                    Some('-') => (Some(del_bg()), del_fg()),
                    Some('+') => (Some(add_bg()), add_fg()),
                    Some(_) => (None, Col::Text),
                    None => (Some(Col::Rgba(0.5, 0.5, 0.5, 0.06)), Col::Text),
                };
                let (abg, afg) = kind(la);
                let (bbg, bfg) = kind(lb);
                let mut cells = vec![
                    Cell::new(at(0.0), at(40.0), la.map(|l| num(l.o)).unwrap_or_default(), Col::Muted).mono().right(),
                    Cell::new(at(44.0), frac(0.5, -2.0), la.map(|l| l.s.clone()).unwrap_or_default(), afg).mono(),
                    Cell::new(frac(0.5, 0.0), frac(0.5, 40.0), lb.map(|l| num(l.n)).unwrap_or_default(), Col::Muted).mono().right(),
                    Cell::new(frac(0.5, 44.0), END, lb.map(|l| l.s.clone()).unwrap_or_default(), bfg).mono(),
                ];
                if let Some(c) = abg {
                    cells[1] = cells[1].clone().bg(c);
                    cells[0] = cells[0].clone().bg(c);
                }
                if let Some(c) = bbg {
                    cells[3] = cells[3].clone().bg(c);
                    cells[2] = cells[2].clone().bg(c);
                }
                lines.push(Line { cells, ..Default::default() });
                map.push(RowRef::Pair);
            }
            continue;
        }
        let sel = selected.get(&hi);
        for (li, l) in h.lines.iter().enumerate() {
            if l.t == '\\' {
                lines.push(Line { cells: vec![Cell::new(at(106.0), END, l.s.clone(), Col::Muted).mono()], ..Default::default() });
                map.push(RowRef::Note);
                continue;
            }
            let picked = sel.is_some_and(|s| s.contains(&li));
            let (bg, fg, sign) = match l.t {
                '-' => (Some(del_bg()), del_fg(), "−"),
                '+' => (Some(add_bg()), add_fg(), "+"),
                _ => (None, Col::Text, " "),
            };
            lines.push(Line {
                bg: if picked { Some(Col::Selection) } else { bg },
                bar: (pickable && l.t != ' ' && picked).then_some(Col::Accent),
                cells: vec![
                    Cell::new(at(4.0), at(44.0), num(l.o), Col::Muted).mono().right(),
                    Cell::new(at(48.0), at(88.0), num(l.n), Col::Muted).mono().right(),
                    Cell::new(at(92.0), at(104.0), sign, fg).mono(),
                    Cell::new(at(106.0), END, l.s.clone(), fg).mono().scrolls(),
                ],
                ..Default::default()
            });
            map.push(RowRef::Line(hi, li));
        }
    }
    (lines, map)
}

fn render_diff(id: u32, fresh: bool) {
    let mobile = with(id, |v| v.mobile.is_some()).unwrap_or(false);
    let split = view::prefs().split && !mobile;
    let Some((file, full, data, parsed, selected, old_rows)) = with(id, |v| match &v.overlay {
        Overlay::Diff(d) => Some((d.file.clone(), d.full, d.data.clone(), d.parsed.clone(), d.selected.clone(), d.rows.clone())),
        _ => None,
    })
    .flatten() else {
        return;
    };
    let Some(data) = data else { return };
    let wip = file.sha.is_empty();
    // (a diff cut at the size limit may end in half a hunk: staging that would put a truncated block in the index)
    let can_part = wip && !data.cut && diff::partial(&parsed);
    let buttons = |hi: usize| -> Vec<Btn> {
        if !can_part {
            return Vec::new();
        }
        if file.staged {
            vec![Btn { label: "Unstage hunk".into(), id: (hi * 10 + 1) as i32, danger: false }]
        } else {
            vec![Btn { label: "Discard hunk".into(), id: (hi * 10 + 2) as i32, danger: true }, Btn { label: "Stage hunk".into(), id: (hi * 10 + 3) as i32, danger: false }]
        }
    };
    let (lines, map) = diff_lines(&parsed, split, data.cut, &buttons, &selected, can_part && !split);
    // the same diff drawn again (a line picked): keep the widgets and the scroll position
    if !fresh {
        if let Some(rv) = old_rows {
            rv.update_lines(lines);
            with(id, |v| {
                if let Overlay::Diff(d) = &mut v.overlay {
                    d.map = map;
                }
            });
            return selbar(id);
        }
    }
    let keep = old_rows.as_ref().map(|r| r.scroll_pos()).unwrap_or(0.0);
    let (dir, base) = view::split_path(&file.path);
    let where_ = if !file.sha.is_empty() {
        format!("in {}", short(&file.sha))
    } else if file.staged {
        "staged changes".into()
    } else if data.untracked {
        "new file (not tracked yet)".into()
    } else {
        "unstaged changes".into()
    };
    let sub = if file.from.is_empty() { where_ } else { format!("{where_} · renamed from {}", file.from) };
    let (btns, body) = begin(id, &format!("{dir}{base}"), &sub);
    if !mobile {
        button(id, btns, "Unified", "mode-unified", if split { "Flat" } else { "Primary" });
        button(id, btns, "Split", "mode-split", if split { "Primary" } else { "Flat" });
    }
    button(id, btns, "Full file", "full", if full { "Primary" } else { "" });
    button(id, btns, "History", "history", "");
    button(id, btns, "Blame", "blame", "");
    if wip {
        if file.staged {
            button(id, btns, "Unstage file", "file-unstage", "");
        } else {
            button(id, btns, "Discard file", "file-discard", "danger");
            button(id, btns, "Stage file", "file-stage", "Primary");
        }
    }
    let rv = add_rows(body, 20.0);
    rv.set_lines(lines);
    if keep > 0.0 && old_rows.is_some() {
        rv.set_scroll_pos(keep);
    }
    rv.on_click(move |c| defer(move || diff_click(id, c)));
    rv.on_key(move |k, _| {
        if k == R_KEY_ESCAPE {
            defer(move || close(id));
            return true;
        }
        false
    });
    with(id, |v| {
        if let Overlay::Diff(d) = &mut v.overlay {
            d.map = map;
            d.rows = Some(rv.clone());
        }
    });
    selbar(id);
}

fn selbar(id: u32) {
    let Some((n, staged, can)) = with(id, |v| match &v.overlay {
        Overlay::Diff(d) => Some((d.selected.values().map(|s| s.len()).sum::<usize>(), d.file.staged, d.file.sha.is_empty())),
        _ => None,
    })
    .flatten() else {
        return;
    };
    ui::visible(w(id, "gv.selbar"), n > 0 && can);
    ui::set_text(w(id, "gv.sel-count"), &format!("{n} line{} selected", if n == 1 { "" } else { "s" }));
    ui::visible(w(id, "gv.sel-unstage"), staged);
    ui::visible(w(id, "gv.sel-discard"), !staged);
    ui::visible(w(id, "gv.sel-stage"), !staged);
}

fn diff_click(id: u32, c: Click) {
    if c.mouse != R_MOUSE_LEFT {
        return;
    }
    let Some((r, parsed, can, split)) = with(id, |v| match &v.overlay {
        Overlay::Diff(d) => Some((d.map.get(c.row).copied(), d.parsed.clone(), d.file.sha.is_empty() && diff::partial(&d.parsed), view::prefs().split && v.mobile.is_none())),
        _ => None,
    })
    .flatten() else {
        return;
    };
    match r {
        Some(RowRef::Hunk(hi)) if c.btn >= 0 => {
            let mode = match c.btn as usize % 10 {
                1 => "unstage",
                2 => "discard",
                _ => "stage",
            };
            apply_part(id, mode, diff::hunk_selection(&parsed, hi));
        }
        Some(RowRef::Line(h, l)) if can && !split => {
            let t = parsed.hunks[h].lines[l].t;
            if t != '+' && t != '-' {
                return;
            }
            with(id, |v| {
                if let Overlay::Diff(d) = &mut v.overlay {
                    let last = d.last;
                    let set = d.selected.entry(h).or_default();
                    if c.shift && last.map(|x| x.0) == Some(h) {
                        let (a, b) = (last.unwrap().1.min(l), last.unwrap().1.max(l));
                        for (i, x) in d.parsed.hunks[h].lines.iter().enumerate() {
                            if i >= a && i <= b && (x.t == '+' || x.t == '-') {
                                set.insert(i);
                            }
                        }
                    } else if !set.remove(&l) {
                        set.insert(l);
                    }
                    d.last = Some((h, l));
                }
            });
            render_diff(id, false);
        }
        _ => {}
    }
}

fn apply_part(id: u32, mode: &'static str, selection: Selection) {
    let Some(parsed) = with(id, |v| match &v.overlay {
        Overlay::Diff(d) => Some(d.parsed.clone()),
        _ => None,
    })
    .flatten() else {
        return;
    };
    let patch = diff::build_patch(&parsed, &selection, mode != "stage");
    if patch.is_empty() {
        return;
    }
    if mode == "discard" && !view::confirm("Discard these changes?", "The chosen lines go back to how they are in the index. This cannot be undone.") {
        return;
    }
    let work: Work = Arc::new(move |t| apply_patch(t, &patch, mode).map(Done::from));
    act(id, quiet(), work, Some(Box::new(move |_| reload_diff(id))));
}

/// After a file was staged, unstaged or discarded: follow it to the other side, or close when nothing is left.
pub fn follow_file(id: u32, kind: &str, path: String) {
    let Some(open) = with(id, |v| matches!(&v.overlay, Overlay::Diff(d) if d.file.path == path)) else { return };
    if !open {
        return;
    }
    let f = with(id, |v| v.state.as_ref().and_then(|s| s.status.files.iter().find(|f| f.path == path).cloned())).flatten();
    match f {
        None => close(id),
        Some(f) if kind == "stage" && !f.untracked && f.index != '.' => open_diff(id, FileRef { path, from: f.from.unwrap_or_default(), sha: String::new(), staged: true, conflict: false }),
        Some(f) if kind == "unstage" && (f.untracked || f.worktree != '.') => open_diff(id, FileRef { path, from: f.from.unwrap_or_default(), sha: String::new(), staged: false, conflict: false }),
        _ => reload_diff(id),
    }
}

fn overlay_path(id: u32) -> Option<(String, String)> {
    with(id, |v| match &v.overlay {
        Overlay::Diff(d) => Some((d.file.path.clone(), d.file.sha.clone())),
        Overlay::History(h) => Some((h.path.clone(), String::new())),
        Overlay::Blame(b) => Some((b.path.clone(), b.rev.clone())),
        Overlay::Conflict(c) => Some((c.path.clone(), String::new())),
        _ => None,
    })
    .flatten()
}

// ---------- history ----------

pub fn open_history(id: u32, path: &str) {
    let (_, body) = begin(id, &format!("History of {path}"), "Loading…");
    let _ = body;
    with(id, |v| v.overlay = Overlay::History(Box::new(HistO { path: path.to_string(), commits: Vec::new(), pick: None, rows: None })));
    let Some(t) = view::target(id) else { return };
    let p = path.to_string();
    bg_v(
        id,
        move || history(&t, &p),
        move |r| match r {
            Ok(commits) => {
                if !with(id, |v| matches!(v.overlay, Overlay::History(_))).unwrap_or(false) {
                    return;
                }
                with(id, |v| {
                    if let Overlay::History(h) = &mut v.overlay {
                        h.pick = commits.first().map(|c| c.sha.clone());
                        h.commits = commits;
                    }
                });
                render_history(id);
            }
            Err(e) => {
                toast_error(&e.to_string());
                close(id);
            }
        },
    );
}

fn render_history(id: u32) {
    let Some((path, commits, pick)) = with(id, |v| match &v.overlay {
        Overlay::History(h) => Some((h.path.clone(), h.commits.clone(), h.pick.clone())),
        _ => None,
    })
    .flatten() else {
        return;
    };
    let (btns, body) = begin(id, &format!("History of {path}"), &format!("{} commit{}", commits.len(), if commits.len() == 1 { "" } else { "s" }));
    button(id, btns, "Blame", "blame", "");
    let split = ui::add_xml(body, r#"<Splitter MinPaneSize="120" Slot.Fill="1"><ListView Name="gv.h-list" Slot.Fill="0.4"/><VBox Spacing="4" Slot.Fill="0.6"><WrapBox Spacing="6" Slot.Padding="6,4"><Label Name="gv.h-head" Text="" Slot.VAlign="Center"/><Button Name="gv.h-goto" Text="" Style="Flat" Visibility="Collapsed"/></WrapBox><VBox Name="gv.h-diff" Spacing="0" Slot.Fill="1"/></VBox></Splitter>"#);
    let list = ui::find(split, "gv.h-list");
    if commits.is_empty() {
        unsafe { Rlist_view_add_item(list, cstr("No commits touch this file.").as_ptr()) };
    }
    for c in &commits {
        let line = format!("[{}] {} — {} · {} · {}{}", c.status, c.subject, c.author, ago(c.date), short(&c.sha), if c.path != path { format!(" · as {}", c.path) } else { String::new() });
        unsafe { Rlist_view_add_item(list, cstr(&line).as_ptr()) };
    }
    if let Some(i) = pick.as_ref().and_then(|p| commits.iter().position(|c| &c.sha == p)) {
        unsafe { Rlist_view_set_selected(list, i as i32) };
    }
    let rv = add_rows(ui::find(split, "gv.h-diff"), 20.0);
    with(id, |v| {
        if let Overlay::History(h) = &mut v.overlay {
            h.rows = Some(rv.clone());
        }
    });
    crate::views::on_list_select(list, move |i| {
        let sha = with(id, |v| match &v.overlay {
            Overlay::History(h) => h.commits.get(i as usize).map(|c| c.sha.clone()),
            _ => None,
        })
        .flatten();
        if let Some(sha) = sha {
            with(id, |v| {
                if let Overlay::History(h) = &mut v.overlay {
                    h.pick = Some(sha);
                }
            });
            defer(move || history_diff(id));
        }
    });
    history_diff(id);
}

fn history_diff(id: u32) {
    let Some((c, rv)) = with(id, |v| match &v.overlay {
        Overlay::History(h) => Some((h.commits.iter().find(|c| Some(&c.sha) == h.pick.as_ref()).cloned(), h.rows.clone())),
        _ => None,
    })
    .flatten() else {
        return;
    };
    let (Some(c), Some(rv)) = (c, rv) else { return };
    ui::set_text(w(id, "gv.h-head"), &c.subject);
    let goto = w(id, "gv.h-goto");
    ui::set_text(goto, short(&c.sha));
    ui::set_attr(goto, "Tooltip", "Show this commit in the graph");
    unsafe { Rwidget_set_action(goto, cstr(&format!("gitk.goto:{id}|{}", c.sha)).as_ptr()) };
    ui::visible(goto, true);
    let Some(t) = view::target(id) else { return };
    let q = DiffQuery { path: c.path.clone(), from: c.from.clone(), sha: Some(c.sha.clone()), staged: false, full: false };
    bg_v(
        id,
        move || super::diff(&t, &q),
        move |r| match r {
            Ok(d) => {
                let (lines, _) = diff_lines(&diff::parse_diff(&d.diff), false, d.cut, &|_| Vec::new(), &Selection::new(), false);
                rv.set_lines(lines);
            }
            Err(e) => toast_error(&e.to_string()),
        },
    );
}

// ---------- blame ----------

pub fn open_blame(id: u32, path: &str, rev: &str) {
    let sub = if rev.is_empty() { String::new() } else { format!("at {}", short(rev)) };
    begin(id, &format!("Blame of {path}"), &format!("{sub}{}Loading…", if sub.is_empty() { "" } else { " · " }));
    with(id, |v| v.overlay = Overlay::Blame(Box::new(BlameO { path: path.to_string(), rev: rev.to_string(), map: Vec::new() })));
    let Some(t) = view::target(id) else { return };
    let (p, r) = (path.to_string(), rev.to_string());
    let (path, rev) = (path.to_string(), rev.to_string());
    bg_v(
        id,
        move || blame(&t, &p, Some(&r)),
        move |res| match res {
            Ok(b) => {
                if !with(id, |v| matches!(v.overlay, Overlay::Blame(_))).unwrap_or(false) {
                    return;
                }
                render_blame(id, &path, &rev, &b);
            }
            Err(e) => {
                toast_error(&e.to_string());
                close(id);
            }
        },
    );
}

fn render_blame(id: u32, path: &str, rev: &str, b: &Blame) {
    let sub = format!("{}{} lines", if rev.is_empty() { String::new() } else { format!("at {} · ", short(rev)) }, b.lines.len());
    let (btns, body) = begin(id, &format!("Blame of {path}"), &sub);
    button(id, btns, "History", "history", "");
    let dates: Vec<i64> = b.commits.values().map(|c| c.date).collect();
    let oldest = dates.iter().copied().min().unwrap_or(0);
    let newest = dates.iter().copied().max().unwrap_or(0);
    let old_c = ld(0xb0c0e1, 0x1e3a8a).rgba();
    let new_c = super::rows::hex(0xf59e0b, 1.0);
    let mut prev = String::new();
    let mut lines = Vec::with_capacity(b.lines.len());
    let mut map = Vec::with_capacity(b.lines.len());
    for (sha, n, text) in &b.lines {
        let c = b.commits.get(sha).cloned().unwrap_or_default();
        let first = *sha != prev;
        prev = sha.clone();
        let age = if newest > oldest { (c.date - oldest) as f32 / (newest - oldest) as f32 } else { 1.0 };
        let bar = Col::Rgba(new_c.0 * age + old_c.0 * (1.0 - age), new_c.1 * age + old_c.1 * (1.0 - age), new_c.2 * age + old_c.2 * (1.0 - age), 1.0);
        let mut cells = Vec::new();
        if first {
            cells.push(Cell::new(at(8.0), at(70.0), short(sha), Col::Accent).mono().id(1));
            cells.push(Cell::new(at(72.0), at(200.0), c.author.clone(), Col::Dim).id(1));
            cells.push(Cell::new(at(202.0), at(250.0), ago(c.date), Col::Muted).id(1));
        }
        cells.push(Cell::new(at(254.0), at(296.0), n.to_string(), Col::Muted).mono().right());
        cells.push(Cell::new(at(302.0), END, text.clone(), Col::Text).mono().scrolls());
        lines.push(Line { bar: Some(bar), rule: first, cells, ..Default::default() });
        map.push((sha.clone(), first));
    }
    let rv = add_rows(body, 20.0);
    rv.set_lines(lines);
    rv.on_click(move |c| {
        if c.mouse != R_MOUSE_LEFT || c.cell != 1 {
            return;
        }
        let sha = with(id, |v| match &v.overlay {
            Overlay::Blame(b) => b.map.get(c.row).filter(|x| x.1).map(|x| x.0.clone()),
            _ => None,
        })
        .flatten();
        if let Some(sha) = sha {
            defer(move || view::run(id, Cmd::Select(sha)));
        }
    });
    with(id, |v| {
        if let Overlay::Blame(o) = &mut v.overlay {
            o.map = map;
        }
    });
}

// ---------- conflicts ----------

pub fn open_conflict(id: u32, path: &str) {
    let Some(t) = view::target(id) else { return };
    let p = path.to_string();
    bg_v(
        id,
        move || conflict(&t, &p),
        move |r| match r {
            Ok(data) => {
                let parts = data.working.as_deref().map(diff::parse_conflicts).unwrap_or_default();
                let n = parts.iter().filter(|p| matches!(p, Part::Conflict { .. })).count();
                with(id, |v| {
                    v.overlay = Overlay::Conflict(Box::new(ConfO { path: data.path.clone(), data, parts, choices: vec![(false, false); n], manual: false, setting: false, ours: None, theirs: None, ours_map: Vec::new(), theirs_map: Vec::new(), output: R_INVALID_ID }))
                });
                render_conflict(id, true);
            }
            Err(e) => toast_error(&e.to_string()),
        },
    );
}

fn conflict_side(parts: &[Part], choices: &[(bool, bool)], ours: bool) -> (Vec<Line>, Vec<Option<usize>>) {
    let (color, soft, strong) = if ours { (0x4da3ff, 0.08, 0.22) } else { (0xf472b6, 0.08, 0.22) };
    let mut lines = Vec::new();
    let mut map = Vec::new();
    let mut k = 0;
    for p in parts {
        match p {
            Part::Text(t) => {
                for l in t {
                    lines.push(Line { cells: vec![Cell::new(at(8.0), END, l.clone(), Col::Dim).mono().scrolls()], ..Default::default() });
                    map.push(None);
                }
            }
            Part::Conflict { ours: o, theirs: th, .. } => {
                let i = k;
                k += 1;
                let on = choices.get(i).map(|c| if ours { c.0 } else { c.1 }).unwrap_or(false);
                let bg = rgba(color, if on { strong } else { soft });
                let bar = Some(rgba(color, 1.0));
                let label = format!("{} Conflict {}: use {}", if on { "☑" } else { "☐" }, i + 1, if ours { "ours" } else { "theirs" });
                lines.push(Line { bg: Some(bg), bar, rule: true, cells: vec![Cell::new(at(8.0), END, label, Col::Text).bold()], ..Default::default() });
                map.push(Some(i));
                let body = if ours { o } else { th };
                if body.is_empty() {
                    lines.push(Line { bg: Some(bg), bar, cells: vec![Cell::new(at(8.0), END, "(nothing)", Col::Muted)], ..Default::default() });
                    map.push(Some(i));
                }
                for l in body {
                    lines.push(Line { bg: Some(bg), bar, cells: vec![Cell::new(at(8.0), END, l.clone(), Col::Text).mono().scrolls()], ..Default::default() });
                    map.push(Some(i));
                }
            }
        }
    }
    (lines, map)
}

fn render_conflict(id: u32, fresh: bool) {
    let Some((path, data, parts, choices, manual, ours_v, theirs_v, output)) = with(id, |v| match &v.overlay {
        Overlay::Conflict(c) => Some((c.path.clone(), c.data.clone(), c.parts.clone(), c.choices.clone(), c.manual, c.ours.clone(), c.theirs.clone(), c.output)),
        _ => None,
    })
    .flatten() else {
        return;
    };
    let blocks: Vec<&Part> = parts.iter().filter(|p| matches!(p, Part::Conflict { .. })).collect();
    if blocks.is_empty() {
        let (btns, body) = begin(id, &format!("Resolve {path}"), "no conflict markers in the file");
        let _ = btns;
        ui::add_xml(body, r#"<Label Wrap="true" Text="This file has no conflict markers to merge line by line (it was deleted on one side, or it is binary). Choose which version to keep:" Slot.Padding="12,8"/>"#);
        let row = ui::add_xml(body, r#"<WrapBox Spacing="6" Slot.Padding="12,4"/>"#);
        if data.ours.is_some() {
            button(id, row, "Keep ours (current branch)", "side-ours", "");
        }
        if data.theirs.is_some() {
            button(id, row, "Keep theirs (incoming)", "side-theirs", "");
        }
        button(id, row, "Delete the file", "side-delete", "danger");
        return;
    }
    let (ol, om) = conflict_side(&parts, &choices, true);
    let (tl, tm) = conflict_side(&parts, &choices, false);
    let text = diff::resolve_conflicts(&parts, &choices);
    let complete = choices.iter().all(|c| c.0 || c.1) || manual;
    if !fresh {
        if let (Some(o), Some(t)) = (ours_v, theirs_v) {
            o.update_lines(ol);
            t.update_lines(tl);
            if !manual {
                set_output(id, output, &text);
            }
            unsafe { Rwidget_set_enabled(w(id, "gv.c-save"), complete as i32) };
            with(id, |v| {
                if let Overlay::Conflict(c) = &mut v.overlay {
                    c.ours_map = om;
                    c.theirs_map = tm;
                }
            });
            return;
        }
    }
    let (btns, body) = begin(id, &format!("Resolve {path}"), &format!("{} conflict{}", blocks.len(), if blocks.len() == 1 { "" } else { "s" }));
    button(id, btns, "All ours", "all-ours", "");
    button(id, btns, "All theirs", "all-theirs", "");
    let (ours_label, theirs_label) = match blocks[0] {
        Part::Conflict { ours_label, theirs_label, .. } => (if ours_label.is_empty() { "HEAD".to_string() } else { ours_label.clone() }, if theirs_label.is_empty() { "incoming".to_string() } else { theirs_label.clone() }),
        _ => (String::new(), String::new()),
    };
    let xml = format!(
        r#"<Splitter Orientation="Vertical" MinPaneSize="80" Slot.Fill="1">
  <Splitter MinPaneSize="120" Slot.Fill="0.6">
    <VBox Spacing="2" Slot.Fill="0.5"><HBox Spacing="6" Slot.Padding="8,2"><Label Text="A · ours"/><Label Class="muted" Text="{}"/></HBox><VBox Name="gv.c-ours" Spacing="0" Slot.Fill="1"/></VBox>
    <VBox Spacing="2" Slot.Fill="0.5"><HBox Spacing="6" Slot.Padding="8,2"><Label Text="B · theirs"/><Label Class="muted" Text="{}"/></HBox><VBox Name="gv.c-theirs" Spacing="0" Slot.Fill="1"/></VBox>
  </Splitter>
  <VBox Spacing="4" Slot.Fill="0.4" Slot.Padding="8,4,8,8">
    <WrapBox Spacing="6"><Label Text="Output" Slot.VAlign="Center"/><Label Name="gv.c-hint" Class="muted" Text="{}" Slot.VAlign="Center"/><Spacer Width="8"/><Button Name="gv.c-save" Text="Save &amp; mark resolved" Style="Primary" OnClicked="gitk.o:{id}|save-resolve"/></WrapBox>
    <TextEditor Name="gv.c-output" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Slot.Fill="1"/>
  </VBox>
</Splitter>"#,
        esc(&ours_label),
        esc(&theirs_label),
        if manual { "edited by hand" } else { "tick a side for each conflict, or edit the text" }
    );
    let split = ui::add_xml(body, &xml);
    let ov = add_rows(ui::find(split, "gv.c-ours"), 20.0);
    let tv = add_rows(ui::find(split, "gv.c-theirs"), 20.0);
    ov.set_lines(ol);
    tv.set_lines(tl);
    ov.on_click(move |c| defer(move || conflict_pick(id, c.row, true)));
    tv.on_click(move |c| defer(move || conflict_pick(id, c.row, false)));
    let out = ui::find(split, "gv.c-output");
    with(id, |v| {
        if let Overlay::Conflict(c) = &mut v.overlay {
            c.ours = Some(ov.clone());
            c.theirs = Some(tv.clone());
            c.ours_map = om;
            c.theirs_map = tm;
            c.output = out;
        }
    });
    set_output(id, out, &text);
    unsafe { Rwidget_set_enabled(ui::find(split, "gv.c-save"), complete as i32) };
    ui::on_editor_changed(out, move || {
        let setting = with(id, |v| match &mut v.overlay {
            Overlay::Conflict(c) => {
                if !c.setting {
                    c.manual = true;
                }
                c.setting
            }
            _ => true,
        })
        .unwrap_or(true);
        if !setting {
            ui::set_text(w(id, "gv.c-hint"), "edited by hand");
            unsafe { Rwidget_set_enabled(w(id, "gv.c-save"), 1) };
        }
    });
}

fn set_output(id: u32, out: Rid, text: &str) {
    with(id, |v| {
        if let Overlay::Conflict(c) = &mut v.overlay {
            c.setting = true;
        }
    });
    unsafe { Rtext_editor_set_text(out, cstr(text).as_ptr()) };
    with(id, |v| {
        if let Overlay::Conflict(c) = &mut v.overlay {
            c.setting = false;
        }
    });
}

fn conflict_pick(id: u32, row: usize, ours: bool) {
    with(id, |v| {
        if let Overlay::Conflict(c) = &mut v.overlay {
            let map = if ours { &c.ours_map } else { &c.theirs_map };
            if let Some(Some(i)) = map.get(row).copied() {
                if let Some(ch) = c.choices.get_mut(i) {
                    if ours {
                        ch.0 = !ch.0;
                    } else {
                        ch.1 = !ch.1;
                    }
                }
                c.manual = false;
            }
        }
    });
    ui::set_text(w(id, "gv.c-hint"), "tick a side for each conflict, or edit the text");
    render_conflict(id, false);
}

// ---------- pull requests ----------

pub fn open_pull(id: u32, number: u64) {
    begin(id, &format!("Pull request #{number}"), "Loading…");
    with(id, |v| v.overlay = Overlay::Pr(number));
    let Some((remote, owner, repo)) = view::github_remote(id) else { return toast_error("This repository has no GitHub remote.") };
    bg_v(
        id,
        move || github::pull(&owner, &repo, number),
        move |r| {
            if !with(id, |v| matches!(v.overlay, Overlay::Pr(n) if n == number)).unwrap_or(false) {
                return;
            }
            match r {
                Ok(pr) => render_pull(id, &remote, &pr),
                Err(e) => {
                    toast_error(&e);
                    close(id);
                }
            }
        },
    );
}

fn render_pull(id: u32, remote: &str, pr: &github::PullDetail) {
    let p = &pr.pull;
    let (btns, body) = begin(id, &format!("#{} {}", p.number, p.title), &format!("{} wants to merge {} into {}", p.user, p.head, p.base));
    let same = !p.head_repo.is_empty() && p.head_repo == p.base_repo;
    PULL.with(|x| *x.borrow_mut() = Some((remote.to_string(), p.number, p.head.clone(), same, p.url.clone())));
    button(id, btns, "Check out", "pr-checkout", "Primary");
    button(id, btns, "\u{f09b} Open on GitHub", "pr-open", "");
    let state = if p.draft { "Draft".to_string() } else { p.state.clone() };
    let mut xml = format!(
        r#"<ScrollBox Slot.Fill="1"><VBox Spacing="8" Slot.Padding="12,6,12,12"><WrapBox Spacing="10"><Label Class="{}" Text="{}"/><Label Text="{} commit{}"/><Label Text="{} file{}"/><Label Class="good" Text="+{}"/><Label Class="bad" Text="−{}"/>{}</WrapBox>"#,
        if p.state == "open" { "good" } else { "dim" },
        esc(&state),
        pr.commits,
        if pr.commits == 1 { "" } else { "s" },
        pr.changed_files,
        if pr.changed_files == 1 { "" } else { "s" },
        pr.additions,
        pr.deletions,
        if pr.mergeable_state.is_empty() { String::new() } else { format!(r#"<Label Class="muted" Text="mergeable: {}"/>"#, esc(&pr.mergeable_state)) }
    );
    xml += &format!(r#"<Border Class="card" Padding="10"><Label Markdown="true" Wrap="true" Selectable="true" Text="{}"/></Border>"#, esc(if pr.body.trim().is_empty() { "No description." } else { &pr.body }));
    xml += r#"<Label Text="Checks" TextSize="14"/>"#;
    if pr.checks.is_empty() {
        xml += r#"<Label Class="muted" Text="No checks."/>"#;
    }
    for c in &pr.checks {
        let (class, dot) = if c.status != "completed" {
            ("dim", "◌")
        } else {
            match c.conclusion.as_deref() {
                Some("success") => ("good", "●"),
                Some("skipped") | Some("neutral") => ("muted", "●"),
                _ => ("bad", "●"),
            }
        };
        let name = if c.url.is_empty() { format!(r#"<Label Text="{}" Slot.VAlign="Center"/>"#, esc(&c.name)) } else { format!(r#"<Button Text="{}" Style="Flat" OnClicked="open:{}"/>"#, esc(&c.name), esc(&c.url)) };
        xml += &format!(r#"<HBox Spacing="8"><Label Class="{class}" Text="{dot}" Slot.VAlign="Center"/>{name}<Label Class="muted" Text="{}" Slot.VAlign="Center"/></HBox>"#, esc(c.conclusion.as_deref().unwrap_or(&c.status)));
    }
    xml += r#"<Label Text="Reviews" TextSize="14"/>"#;
    if pr.reviews.is_empty() {
        xml += r#"<Label Class="muted" Text="No reviews yet."/>"#;
    }
    for (user, state) in &pr.reviews {
        let class = match state.as_str() {
            "APPROVED" => "good",
            "CHANGES_REQUESTED" => "bad",
            _ => "dim",
        };
        xml += &format!(r#"<HBox Spacing="6"><Label Text="{}"/><Label Class="{class}" Text="{}"/></HBox>"#, esc(user), esc(&state.to_lowercase().replace('_', " ")));
    }
    xml += "</VBox></ScrollBox>";
    ui::add_xml(body, &xml);
}

thread_local! {
    /// the pull request shown: (remote, number, head branch, same repository, url)
    static PULL: std::cell::RefCell<Option<(String, u64, String, bool, String)>> = const { std::cell::RefCell::new(None) };
}

// ---------- the overlay's buttons ----------

fn overlay_cmd(id: u32, cmd: &str) {
    match cmd {
        "mode-unified" | "mode-split" => {
            view::set_prefs(|p| p.split = cmd == "mode-split");
            render_diff(id, true);
        }
        "full" => {
            with(id, |v| {
                if let Overlay::Diff(d) = &mut v.overlay {
                    d.full = !d.full;
                }
            });
            reload_diff(id);
        }
        "history" => {
            if let Some((p, _)) = overlay_path(id) {
                open_history(id, &p);
            }
        }
        "blame" => {
            if let Some((p, rev)) = overlay_path(id) {
                open_blame(id, &p, &rev);
            }
        }
        "file-stage" | "file-unstage" | "file-discard" => {
            if let Some((p, _)) = overlay_path(id) {
                let kind = match cmd {
                    "file-stage" => "stage",
                    "file-unstage" => "unstage",
                    _ => "discard",
                };
                view::file_action(id, kind, p);
            }
        }
        "all-ours" | "all-theirs" => {
            with(id, |v| {
                if let Overlay::Conflict(c) = &mut v.overlay {
                    let o = cmd == "all-ours";
                    for ch in c.choices.iter_mut() {
                        *ch = (o, !o);
                    }
                    c.manual = false;
                }
            });
            render_conflict(id, false);
        }
        "save-resolve" => {
            let Some((path, out)) = with(id, |v| match &v.overlay {
                Overlay::Conflict(c) => Some((c.path.clone(), c.output)),
                _ => None,
            })
            .flatten() else {
                return;
            };
            let content = ui::editor_text(out);
            if diff::has_markers(&content) && !view::confirm("Conflict markers left", "The output still has conflict markers. Save it like this?") {
                return;
            }
            let p = path.clone();
            act(id, done(&format!("{path} resolved")), Arc::new(move |t| resolve(t, &p, Some(&content), None).map(Done::from)), Some(Box::new(move |_| close(id))));
        }
        "side-ours" | "side-theirs" | "side-delete" => {
            let Some((path, _)) = overlay_path(id) else { return };
            let side: &'static str = match cmd {
                "side-ours" => "ours",
                "side-theirs" => "theirs",
                _ => "delete",
            };
            if side == "delete" && !view::confirm("Delete the file?", &format!("{path} is removed as the resolution.")) {
                return;
            }
            act(id, done("Resolved"), Arc::new(move |t| resolve(t, &path, None, Some(side)).map(Done::from)), Some(Box::new(move |_| close(id))));
        }
        "pr-checkout" => {
            let Some((remote, n, head, same, _)) = PULL.with(|p| p.borrow().clone()) else { return };
            act_s(id, ActOpts::default(), move |t| checkout_pull(t, &remote, n, &head, same));
        }
        "pr-open" => {
            if let Some((_, _, _, _, url)) = PULL.with(|p| p.borrow().clone()) {
                if let Err(e) = crate::desktop::open_external(&url) {
                    toast_error(&e);
                }
            }
        }
        _ => {}
    }
}

fn lines_cmd(id: u32, what: &str) {
    if what == "clear" {
        with(id, |v| {
            if let Overlay::Diff(d) = &mut v.overlay {
                d.selected.clear();
            }
        });
        return render_diff(id, false);
    }
    let Some(sel) = with(id, |v| match &v.overlay {
        Overlay::Diff(d) => Some(d.selected.clone()),
        _ => None,
    })
    .flatten() else {
        return;
    };
    let mode: &'static str = match what {
        "unstage" => "unstage",
        "discard" => "discard",
        _ => "stage",
    };
    apply_part(id, mode, sel);
}

pub fn wire() {
    rt::on_arg("gitk.o", |arg, _| {
        if let Some((id, a)) = view::parse_arg(arg) {
            let cmd = a.first().cloned().unwrap_or_default();
            defer(move || overlay_cmd(id, &cmd));
        }
    });
    rt::on_arg("gitk.lines", |arg, _| {
        if let Some((id, a)) = view::parse_arg(arg) {
            let what = a.first().cloned().unwrap_or_default();
            defer(move || lines_cmd(id, &what));
        }
    });
    rt::on_arg("gitk.close-overlay", |arg, _| {
        if let Some((id, _)) = view::parse_arg(arg) {
            defer(move || close(id));
        }
    });
    let _ = toast;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unified_rows_map_back() {
        let d = diff::parse_diff("diff --git a/f b/f\n--- a/f\n+++ b/f\n@@ -1,2 +1,2 @@ ctx\n a\n-b\n+B\n");
        let (lines, map) = diff_lines(&d, false, false, &|_| Vec::new(), &Selection::new(), true);
        assert_eq!(lines.len(), 4);
        assert_eq!(map, vec![RowRef::Hunk(0), RowRef::Line(0, 0), RowRef::Line(0, 1), RowRef::Line(0, 2)]);
        let (lines, map) = diff_lines(&d, true, true, &|_| Vec::new(), &Selection::new(), false);
        assert_eq!(map[0], RowRef::Note);
        assert_eq!(lines.len(), 1 + 1 + 2);
        assert_eq!(hunk_title(&d.hunks[0]), "@@ -1,2 +1,2 @@");
    }

    #[test]
    fn conflict_panes() {
        let parts = diff::parse_conflicts("x\n<<<<<<< HEAD\na\n=======\nb\n>>>>>>> f\ny");
        let (lines, map) = conflict_side(&parts, &[(true, false)], true);
        assert_eq!(lines.len(), 4);
        assert_eq!(map, vec![None, Some(0), Some(0), None]);
    }
}
