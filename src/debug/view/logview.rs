//! The combined log viewer: sources (files, journal, Docker, agents, commands) merged by time in one bounded
//! buffer, a colour per source, filters by level and by text or regular expression, follow / pause, clear, save,
//! and the selected lines sent to an agent.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::super::debugcore::logs::{self, Buffer, Filter, Level, Raw};
use super::super::debugcore::prompt;
use super::super::debugcore::sources::{self, Kind, Running};
use super::{st, views, w};
use crate::rt;
use crate::ui::{self, esc};
use crate::views::gitmenu::gitkit::rows::{at, ld, Cell, Click, Col, Line, END};
use raven::*;
use serde_json::Value;
use std::collections::BTreeSet;
use std::sync::Arc;

pub const CAP: usize = 20_000;

/// (light, dark) colours of the sources, in turn.
const COLORS: [(u32, u32); 8] = [(0x2563EB, 0x60A5FA), (0x059669, 0x34D399), (0xB45309, 0xFBBF24), (0xC026D3, 0xE879F9), (0x0891B2, 0x22D3EE), (0xDC2626, 0xF87171), (0x4F46E5, 0xA5B4FC), (0x65A30D, 0xA3E635)];

pub struct Source {
    pub id: u32,
    pub kind: Kind,
    pub color: usize,
    pub run: Option<Running>,
    pub hidden: bool,
}

pub struct LogSt {
    pub buf: Buffer,
    pub filter: Filter,
    pub sources: Vec<Source>,
    pub next_id: u32,
    pub dirty: bool,
    pub paused: bool,
    pub follow: bool,
    /// shown rows: seq of the entry
    pub shown: Vec<u64>,
    pub selected: BTreeSet<u64>,
    pub anchor: Option<u64>,
    pub started: bool,
    pub new_while_paused: usize,
}

impl Default for LogSt {
    fn default() -> LogSt {
        LogSt { buf: Buffer::new(CAP), filter: Filter::default(), sources: vec![], next_id: 1, dirty: false, paused: false, follow: true, shown: vec![], selected: BTreeSet::new(), anchor: None, started: false, new_while_paused: 0 }
    }
}

fn src_col(i: usize) -> Col {
    let (l, d) = COLORS[i % COLORS.len()];
    ld(l, d)
}

fn level_col(l: Level) -> Col {
    match l {
        Level::Error => Col::Bad,
        Level::Warn => Col::Warn,
        Level::Info => Col::Accent,
        Level::Debug => Col::Muted,
        Level::Other => Col::Muted,
    }
}

// ---------- sources ----------

fn save_sources() {
    let list: Vec<Value> = st(|s| s.logs.sources.iter().map(|x| x.kind.to_json()).collect());
    super::set_setting("debugLogSources", &Value::Array(list));
}

/// Starts following a source.
pub fn add_source(kind: Kind) {
    if st(|s| s.logs.sources.iter().any(|x| x.kind == kind)) {
        return super::toast("That source is already shown");
    }
    let id = st(|s| {
        let id = s.logs.next_id;
        s.logs.next_id += 1;
        id
    });
    let sink: sources::Sink = Arc::new(move |batch: Vec<Raw>| {
        rt::post(move || {
            let now = logs::now_ms();
            st(|s| {
                if !s.logs.sources.iter().any(|x| x.id == id) {
                    return;
                }
                for r in batch {
                    s.logs.buf.push(id, r, now);
                    if s.logs.paused {
                        s.logs.new_while_paused += 1;
                    }
                }
                s.logs.dirty = true;
            });
        })
    });
    let run = sources::start(&kind, sink);
    let color = st(|s| (0..COLORS.len()).find(|c| !s.logs.sources.iter().any(|x| x.color == *c)).unwrap_or(id as usize % COLORS.len()));
    st(|s| s.logs.sources.push(Source { id, kind, color, run: Some(run), hidden: false }));
    save_sources();
    render_sources();
    mark_dirty();
}

fn remove_source(id: u32) {
    let src = st(|s| {
        let i = s.logs.sources.iter().position(|x| x.id == id)?;
        let x = s.logs.sources.remove(i);
        s.logs.buf.remove_source(id);
        s.logs.filter.hidden.retain(|h| *h != id);
        Some(x)
    });
    if let Some(mut x) = src {
        if let Some(r) = x.run.take() {
            r.stop();
        }
    }
    save_sources();
    render_sources();
    mark_dirty();
}

fn render_sources() {
    let host = w("debug.log.sources");
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    let list: Vec<(u32, String, String, usize, bool)> = st(|s| s.logs.sources.iter().map(|x| (x.id, x.kind.label(), x.kind.detail(), x.color, x.hidden)).collect());
    for (id, label, detail, color, hidden) in &list {
        let (l, d) = COLORS[color % COLORS.len()];
        let hexc = if ui::app_is_dark() { d } else { l };
        ui::add_xml(
            host,
            &format!(
                r##"<Border Class="chip" Padding="8,2"><HBox Spacing="4"><Label Text="●" Color="#{hexc:06X}" Slot.VAlign="Center"/><Button Text="{}" Style="Flat" Tooltip="{} — click to {} it" OnClicked="debug.log.vis:{id}"/><Button Text="&#xf00d;" Style="Flat" Tooltip="Stop following and remove" OnClicked="debug.log.rm:{id}"/></HBox></Border>"##,
                esc(&if *hidden { format!("{label} (hidden)") } else { label.clone() }),
                esc(detail),
                if *hidden { "show" } else { "hide" }
            ),
        );
    }
}

/// The "+ Source" menu.
pub fn add_menu(sender: Rid) {
    let mut items: Vec<(&str, String)> = vec![
        ("File… (tail -F)", "debug.log.new:file".into()),
        ("Journal of this user…", "debug.log.new:juser".into()),
        ("Journal of the system…", "debug.log.new:jsys".into()),
        ("Docker container…", "debug.log.new:docker".into()),
        ("Agent output…", "debug.log.new:agent".into()),
        ("Command…", "debug.log.new:cmd".into()),
    ];
    if sender == R_INVALID_ID {
        items.truncate(6);
    }
    super::menu_under(sender, &items);
}

fn new_source(what: &str) {
    match what {
        "file" => {
            let start = st(|s| s.project.clone());
            if let Some(p) = super::open_file_dialog("Log file to follow", &start) {
                add_source(Kind::File(p));
            }
        }
        "juser" | "jsys" => {
            let system = what == "jsys";
            std::thread::spawn(move || {
                let units = sources::units(system);
                rt::post(move || {
                    let mut items = vec!["(all units)".to_string()];
                    items.extend(units);
                    if let Some(i) = super::dialogs::pick(if system { "System journal" } else { "Journal of this user" }, "Follow everything, or one unit", &items) {
                        let unit = if i == 0 { String::new() } else { items[i].clone() };
                        add_source(Kind::Journal { system, unit });
                    }
                });
            });
        }
        "docker" => {
            std::thread::spawn(|| {
                let r = sources::docker_containers();
                rt::post(move || match r {
                    Ok(list) if list.is_empty() => super::toast("No container is running"),
                    Ok(list) => {
                        let shown: Vec<String> = list.iter().map(|l| l.replace('\t', "  ·  ")).collect();
                        if let Some(i) = super::dialogs::pick("Docker container", "Its logs are read with docker logs -f (nothing is changed)", &shown) {
                            let name = list[i].split('\t').next().unwrap_or("").to_string();
                            add_source(Kind::Docker(name));
                        }
                    }
                    Err(e) => {
                        let missing = e.contains("not installed");
                        super::show_hint("debug.log.hint", if missing { "docker" } else { "" }, &format!("Docker: {e}"));
                    }
                });
            });
        }
        "agent" => {
            let agents: Vec<(String, String, bool)> = crate::app::with(|a| a.agents.iter().map(|g| (g.id(), g.name(), a.manager.is_live(&g.id()))).collect());
            if agents.is_empty() {
                return super::toast("No agent yet: add one in Workspace");
            }
            let shown: Vec<String> = agents.iter().map(|(_, n, live)| format!("{n}{}", if *live { "  · running" } else { "" })).collect();
            if let Some(i) = super::dialogs::pick("Agent output", "The output of its CLI (its session recording), followed as it runs", &shown) {
                add_source(Kind::Agent { id: agents[i].0.clone(), name: agents[i].1.clone() });
            }
        }
        "cmd" => {
            if let Some(c) = crate::views::prompt("Command", "A command whose output is followed (e.g. kubectl logs -f deploy/web), run with sh in the project folder", "") {
                let c = c.trim().to_string();
                if !c.is_empty() {
                    let project = st(|s| s.project.clone());
                    let line = if project.is_empty() { c } else { format!("cd '{}' && {c}", project.replace('\'', "'\\''")) };
                    add_source(Kind::Command(line));
                }
            }
        }
        _ => {}
    }
}

/// The first time the Logs tab shows: the sources of the last time come back.
pub fn first_show() {
    if st(|s| std::mem::replace(&mut s.logs.started, true)) {
        return;
    }
    for v in super::setting("debugLogSources").as_array().cloned().unwrap_or_default() {
        if let Some(k) = Kind::from_json(&v) {
            add_source(k);
        }
    }
}

// ---------- the view ----------

fn mark_dirty() {
    st(|s| s.logs.dirty = true);
}

pub fn tick() {
    let (dirty, paused) = st(|s| (s.logs.dirty, s.logs.paused));
    if paused {
        update_status();
        return;
    }
    if dirty {
        st(|s| s.logs.dirty = false);
        render();
    }
}

fn render() {
    let Some(v) = views() else { return };
    let width = v.log.width();
    let compact = width > 0.0 && width < 560.0;
    let (rows, shown) = st(|s| {
        let l = &s.logs;
        let colors: std::collections::HashMap<u32, (usize, String)> = l.sources.iter().map(|x| (x.id, (x.color, x.kind.label()))).collect();
        let mut rows = Vec::new();
        let mut shown = Vec::new();
        for e in l.buf.entries.iter().filter(|e| l.filter.matches(e)) {
            let (ci, label) = colors.get(&e.src).cloned().unwrap_or((0, String::new()));
            let sel = l.selected.contains(&e.seq);
            let text_col = if e.level == Level::Error { Col::Bad } else { Col::Text };
            let cells = if compact {
                // a phone: the source is the colour of the bar, the level its first letter
                vec![
                    Cell::new(at(8.0), at(66.0), logs::clock(e.ts)[..8].to_string(), Col::Muted).mono(),
                    Cell::new(at(68.0), at(80.0), e.level.label().chars().next().map(String::from).unwrap_or_default(), level_col(e.level)).mono(),
                    Cell::new(at(82.0), END, e.text.clone(), text_col).mono().scrolls(),
                ]
            } else {
                vec![
                    Cell::new(at(8.0), at(96.0), logs::clock(e.ts), Col::Muted).mono(),
                    Cell::new(at(98.0), at(206.0), label, src_col(ci)).id(1),
                    Cell::new(at(208.0), at(256.0), e.level.label(), level_col(e.level)).mono(),
                    Cell::new(at(258.0), END, e.text.clone(), text_col).mono().scrolls(),
                ]
            };
            rows.push(Line { bg: sel.then_some(Col::Selection), bar: Some(src_col(ci)), cells, ..Default::default() });
            shown.push(e.seq);
        }
        (rows, shown)
    });
    let n = rows.len();
    let follow = st(|s| s.logs.follow);
    st(|s| s.logs.shown = shown);
    v.log.set_empty(if st(|s| s.logs.sources.is_empty()) { "Add a source with + Source: a file, the journal, a container, an agent's output or a command" } else { "No line matches the filters" });
    v.log.update_lines(rows);
    if follow && n > 0 {
        v.log.scroll_to(n - 1);
    }
    update_status();
}

fn update_status() {
    let (total, shown, srcs, dropped, paused, newp, sel) = st(|s| (s.logs.buf.entries.len(), s.logs.shown.len(), s.logs.sources.len(), s.logs.buf.dropped, s.logs.paused, s.logs.new_while_paused, s.logs.selected.len()));
    let mut t = format!("{shown} of {total} lines · {srcs} source{} · keeps the last {CAP}", if srcs == 1 { "" } else { "s" });
    if dropped > 0 {
        t.push_str(&format!(" ({dropped} older dropped)"));
    }
    if sel > 0 {
        t.push_str(&format!(" · {sel} selected (Ctrl+C copies)"));
    }
    if paused {
        t.push_str(&format!(" · paused, {newp} new"));
    }
    ui::set_text(w("debug.log.status"), &t);
}

fn read_filter() {
    let q = ui::input_text(w("debug.log.q"));
    let re = super::checked(w("debug.log.re"));
    let mut levels = [true; 5];
    for (i, l) in levels.iter_mut().enumerate().take(4) {
        *l = super::checked(w(&format!("debug.log.l{i}")));
    }
    let err = st(|s| {
        s.logs.filter.levels = levels;
        s.logs.filter.set_text(&q, re)
    });
    match err {
        Ok(()) => super::hide_hint("debug.log.hint"),
        Err(e) => super::show_hint("debug.log.hint", "", &format!("Regular expression: {e}")),
    }
    mark_dirty();
}

/// The selected lines (or, without a selection, the last 50 shown) as text.
fn selected_text() -> (Vec<String>, bool) {
    st(|s| {
        let l = &s.logs;
        let names: std::collections::HashMap<u32, String> = l.sources.iter().map(|x| (x.id, x.kind.label())).collect();
        let fmt = |e: &logs::Entry| format!("{} [{}] {}{}", logs::clock(e.ts), names.get(&e.src).cloned().unwrap_or_default(), if e.level == Level::Other { String::new() } else { format!("{} ", e.level.label()) }, e.text);
        if !l.selected.is_empty() {
            (l.buf.entries.iter().filter(|e| l.selected.contains(&e.seq)).map(fmt).collect(), true)
        } else {
            let shown: BTreeSet<u64> = l.shown.iter().rev().take(50).copied().collect();
            (l.buf.entries.iter().filter(|e| shown.contains(&e.seq)).map(fmt).collect(), false)
        }
    })
}

pub fn bind() {
    rt::on_arg("debug.log.add", |_, sender| add_menu(sender));
    rt::on_arg("debug.log.new", |what, _| {
        let what = what.to_string();
        super::defer(move || new_source(&what));
    });
    rt::on_arg("debug.log.rm", |id, _| {
        if let Ok(id) = id.parse() {
            remove_source(id);
        }
    });
    rt::on_arg("debug.log.vis", |id, _| {
        let Ok(id) = id.parse::<u32>() else { return };
        st(|s| {
            if let Some(x) = s.logs.sources.iter_mut().find(|x| x.id == id) {
                x.hidden = !x.hidden;
            }
            s.logs.filter.hidden = s.logs.sources.iter().filter(|x| x.hidden).map(|x| x.id).collect();
        });
        render_sources();
        mark_dirty();
    });
    rt::on("debug.log.clear", || {
        st(|s| {
            s.logs.buf.clear();
            s.logs.selected.clear();
            s.logs.anchor = None;
        });
        mark_dirty();
    });
    rt::on("debug.log.pause", || {
        let paused = st(|s| {
            s.logs.paused = !s.logs.paused;
            s.logs.new_while_paused = 0;
            s.logs.dirty = true;
            s.logs.paused
        });
        ui::set_text(w("debug.log.pause"), if paused { "\u{f04b}  Resume" } else { "\u{f04c}  Pause" });
        update_status();
    });
    rt::on("debug.log.save", || {
        let lines: Vec<String> = st(|s| {
            let l = &s.logs;
            let names: std::collections::HashMap<u32, String> = l.sources.iter().map(|x| (x.id, x.kind.label())).collect();
            l.buf.entries.iter().filter(|e| l.filter.matches(e)).map(|e| format!("{} [{}] {:<5} {}", logs::clock(e.ts), names.get(&e.src).cloned().unwrap_or_default(), e.level.label(), e.text)).collect()
        });
        if lines.is_empty() {
            return super::toast("No line to save");
        }
        super::defer(move || {
            if let Some(p) = super::save_file_dialog("Save the log lines", "neximus-logs.txt") {
                match crate::os::fs::write(&p, lines.join("\n") + "\n") {
                    Ok(_) => super::toast(&format!("Saved {} lines to {p}", lines.len())),
                    Err(e) => super::toast_error(&format!("{p}: {e}")),
                }
            }
        });
    });
    rt::on("debug.log.ask", || {
        let (lines, selected) = selected_text();
        if lines.is_empty() {
            return super::toast("No line to send: add a source, then select lines (click, Shift+click)");
        }
        if !selected {
            super::toast("No selection: the last 50 lines shown are sent");
        }
        let project = st(|s| s.project.clone());
        let p = prompt::log_lines(&project, &lines, "");
        super::defer(move || super::dialogs::ask_agent(&p));
    });
}

pub fn make() {
    let Some(v) = views() else { return };
    // a log file dropped from the desktop is followed as a source
    v.log.on_drop(|d| {
        if !d.drag_type.is_empty() {
            return false;
        }
        if d.dropped {
            let files: Vec<String> = d.paths.iter().filter(|p| std::path::Path::new(p).nx_is_file()).cloned().collect();
            rt::later(0.0, move || {
                for f in files {
                    add_source(Kind::File(f));
                }
            });
        }
        true
    });
    v.log.on_click(|c: Click| {
        let seq = st(|s| s.logs.shown.get(c.row).copied());
        let Some(seq) = seq else { return };
        if c.mouse == R_MOUSE_RIGHT {
            let items: Vec<(&str, String)> = vec![("Ask an agent about the selected lines", "debug.log.ask".into()), ("Copy the selected lines", "debug.log.copy".into())];
            st(|s| {
                if !s.logs.selected.contains(&seq) {
                    s.logs.selected.clear();
                    s.logs.selected.insert(seq);
                    s.logs.anchor = Some(seq);
                }
            });
            mark_dirty();
            ui::context_menu(crate::app::window(), c.wx, c.wy, &items);
            return;
        }
        st(|s| {
            let l = &mut s.logs;
            if c.shift {
                if let Some(a) = l.anchor {
                    let ia = l.shown.iter().position(|x| *x == a).unwrap_or(c.row);
                    let (lo, hi) = (ia.min(c.row), ia.max(c.row));
                    l.selected = l.shown[lo..=hi].iter().copied().collect();
                    return;
                }
            }
            if l.selected.len() == 1 && l.selected.contains(&seq) {
                l.selected.clear();
                l.anchor = None;
            } else {
                l.selected.clear();
                l.selected.insert(seq);
                l.anchor = Some(seq);
            }
            // clicking while following stops following, so the line stays in place
            l.follow = false;
        });
        filling_set_follow(false);
        mark_dirty();
    });
    v.log.on_key(|key, mods| {
        if key == R_KEY_C && mods & R_MOD_CTRL as u32 != 0 {
            copy_selected();
            return true;
        }
        false
    });
    rt::on("debug.log.copy", copy_selected);
    // the columns follow the width (a phone gets a compact row)
    v.log.on_resize(|_| mark_dirty());
    for i in 0..4 {
        ui::on_check(w(&format!("debug.log.l{i}")), |_| read_filter());
    }
    ui::on_check(w("debug.log.re"), |_| read_filter());
    ui::on_text_changed(w("debug.log.q"), |_| read_filter());
    ui::on_check(w("debug.log.follow"), |on| {
        if super::is_filling() {
            return;
        }
        st(|s| s.logs.follow = on);
        mark_dirty();
    });
    render();
}

fn filling_set_follow(on: bool) {
    super::filling(|| unsafe { Rcheckbox_set_checked(w("debug.log.follow"), on as i32) });
}

fn copy_selected() {
    let (lines, selected) = selected_text();
    if !selected {
        return super::toast("Select lines first (click, Shift+click)");
    }
    ui::clipboard_set(&lines.join("\n"));
    super::toast(&format!("Copied {} lines", lines.len()));
}

/// Stops every source (when the app quits).
#[allow(dead_code)]
pub fn stop_all() {
    st(|s| {
        for x in s.logs.sources.iter_mut() {
            if let Some(r) = x.run.take() {
                r.stop();
            }
        }
    });
}
