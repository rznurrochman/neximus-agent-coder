//! The Notes menu: every note (global ones and those of each agent), ported from legacy/public/js/notes.js
//! (NotesPanel) and legacy/server/notes.ts. A list with search, owner, tags and pins on the left; on the right the
//! open note: a Markdown editor with a live preview (Edit / Split / Preview) that saves by itself, pin, lock (the
//! text encrypted), tags, Send / Paste into an agent's running CLI, todos from "- [ ]" lines, attachments, history
//! (note_versions) and, for a note of an agent, a file in the agent's folder. The same panel can be built for one
//! agent (`show_for_agent`) under another name prefix.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
#[path = "../notes/mod.rs"]
pub mod model;

use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::bulk::{self, Action, List};
use crate::views::sort as lsort;
use crate::views::workspace::lively::{self, Row};
use crate::views::{toast, toast_error};
use model::logic::{self, *};
use model::{s, tags_of, Fail, Input};
use raven::*;
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::os::raw::{c_char, c_int};

const SAVE_DELAY: f64 = 0.7;
const MENU: &str = "nt";
const AGENT: &str = "nta";

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Edit,
    Split,
    Preview,
}

#[derive(Clone)]
struct Cur {
    id: String,
    /// The note as stored (its body "" when locked).
    note: Value,
    /// A locked note whose text is not shown.
    sealed: bool,
    /// (full path, exists, changed outside Neximus) of its file.
    file: Option<(String, bool, bool)>,
    versions: usize,
}

struct Panel {
    root: Rid,
    agent_scope: bool,
    agent: Option<String>,
    owner: String,
    tag: String,
    q: String,
    hits: Option<HashMap<String, String>>,
    cur: Option<Cur>,
    dirty: bool,
    mode: Mode,
    save_gen: u64,
    preview_gen: u64,
    /// A save refused because the note changed elsewhere: what it wanted to save.
    conflict: Option<Input>,
    send_to: String,
    send_ids: Vec<String>,
    owner_ids: Vec<String>,
    owner_labels: Vec<String>,
    shown_ids: Vec<String>,
    list_key: String,
    tick_key: String,
    /// the store's change stamp and the agents at the last look: nothing is read while both stay the same
    tick_stamp: Option<((u64, i64), String)>,
    agents_key: String,
    delete_armed: i64,
    remembered: HashMap<String, String>,
    vertical: Option<bool>,
}

#[derive(Default)]
struct DlgState {
    /// The panel the dialog belongs to, and its note.
    panel: String,
    note: String,
    content: Rid,
    versions: Vec<i64>,
    picked: Option<i64>,
    att: Value,
    armed: bool,
}

thread_local! {
    static PANELS: RefCell<HashMap<String, Panel>> = RefCell::new(HashMap::new());
    /// Set while the code changes a widget, so its callback does not take it for the user.
    static QUIET: Cell<bool> = const { Cell::new(false) };
    static DLG: RefCell<DlgState> = RefCell::new(DlgState::default());
    static INIT: Cell<bool> = const { Cell::new(false) };
}

fn pn<R>(p: &str, f: impl FnOnce(&mut Panel) -> R) -> Option<R> {
    PANELS.with(|m| m.borrow_mut().get_mut(p).map(f))
}

fn w(p: &str, name: &str) -> Rid {
    let root = pn(p, |x| x.root).unwrap_or(R_INVALID_ID);
    if root == R_INVALID_ID {
        return R_INVALID_ID;
    }
    find(root, &format!("{p}.{name}"))
}

fn quiet(f: impl FnOnce()) {
    QUIET.with(|q| q.set(true));
    f();
    QUIET.with(|q| q.set(false));
}

fn is_quiet() -> bool {
    QUIET.with(|q| q.get())
}

fn enable(widget: Rid, on: bool) {
    unsafe { Rwidget_set_enabled(widget, on as i32) };
}

fn focused(widget: Rid) -> bool {
    unsafe { Rwidget_is_focused(widget) != 0 }
}

fn now_ms() -> i64 {
    model::now_ms()
}

/// HH:MM (or the date and time) in local time.
fn local_time(ms: i64, with_date: bool) -> String {
    let t = (ms / 1000) as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe { libc::localtime_r(&t, &mut tm) };
    if with_date {
        format!("{:04}-{:02}-{:02} {:02}:{:02}", tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    } else {
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    }
}

/// (id, name, running) of every agent.
fn agents_list() -> Vec<(String, String, bool)> {
    app::with(|a| a.agents.iter().map(|x| (x.id(), x.name(), a.manager.is_live(&x.id()))).collect())
}

// ---------- callbacks as closures ----------

fn leak<T>(v: T) -> *mut c_void {
    Box::into_raw(Box::new(v)) as *mut c_void
}

type IdxFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const IdxFn))(index)
}
fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), leak::<IdxFn>(Box::new(f))) };
}

type LinkFn = Box<dyn Fn(String)>;
unsafe extern "C" fn link_cb(_l: Rid, url: *const c_char, d: *mut c_void) {
    (*(d as *const LinkFn))(text(url))
}
fn on_link(label: Rid, f: impl Fn(String) + 'static) {
    unsafe { Rlabel_set_link_callback(label, Some(link_cb), leak::<LinkFn>(Box::new(f))) };
}

// ---------- the dialogs (run here, so their widgets can be filled before they show) ----------

thread_local! {
    static OWN_DIALOG: Cell<Rid> = const { Cell::new(R_INVALID_ID) };
}

/// Shows `content` as a modal dialog; its buttons fire `nt.dlg:N` and the dialog returns N (Escape: 0).
fn run_own(content: Rid) -> i32 {
    OWN_DIALOG.with(|d| d.set(content));
    let r = unsafe { Rdialog_run(app::window(), content) };
    OWN_DIALOG.with(|d| d.set(R_INVALID_ID));
    r
}

fn dialog_width(max: i32) -> i32 {
    let (mut wd, mut h) = (0, 0);
    unsafe { Rwindow_get_size(app::window(), &mut wd, &mut h) };
    if wd <= 0 {
        max
    } else {
        max.min(wd - 32).max(300)
    }
}

// ---------- building ----------

fn build(host: Rid, p: &str, agent_scope: bool) {
    let file = crate::ui_dir().join("notes.xml");
    let xml = crate::os::fs::read_to_string(&file).unwrap_or_default().replace("$P", p);
    let root = ui::add_xml(host, &xml);
    PANELS.with(|m| {
        m.borrow_mut().insert(
            p.to_string(),
            Panel {
                root,
                agent_scope,
                agent: None,
                owner: String::new(),
                tag: String::new(),
                q: String::new(),
                hits: None,
                cur: None,
                dirty: false,
                mode: if agent_scope { Mode::Edit } else { Mode::Split },
                save_gen: 0,
                preview_gen: 0,
                conflict: None,
                send_to: String::new(),
                send_ids: Vec::new(),
                owner_ids: Vec::new(),
                owner_labels: Vec::new(),
                shown_ids: Vec::new(),
                list_key: String::new(),
                tick_key: String::new(),
                tick_stamp: None,
                agents_key: String::new(),
                delete_armed: 0,
                remembered: HashMap::new(),
                vertical: None,
            },
        )
    });
    init_actions();
    register_bulk(p);
    bulk::keys(&bkey(p), w(p, "side"));
    let pp = p.to_string();
    lsort::add_to_with(w(p, "sortbar"), sort_key(p), &SORT_MODES, &[(lsort::Mode::LastUsed, "Last edited")], move || render_list(&pp, true));
    ui::visible(w(p, "owner"), !agent_scope);
    let pp = p.to_string();
    ui::on_text_changed(w(p, "q"), move |t| search(&pp, t.trim()));
    let pp = p.to_string();
    ui::on_text_committed(w(p, "q"), move |_| {
        if let Some(first) = pn(&pp, |x| x.shown_ids.first().cloned()).flatten() {
            open(&pp, &first, false, false);
        }
    });
    let pp = p.to_string();
    on_combo(w(p, "owner"), move |i| {
        if is_quiet() {
            return;
        }
        pn(&pp, |x| x.owner = x.owner_ids.get(i.max(0) as usize).cloned().unwrap_or_default());
        render_list(&pp, true);
    });
    let pp = p.to_string();
    on_combo(w(p, "sendto"), move |i| {
        if is_quiet() {
            return;
        }
        pn(&pp, |x| x.send_to = x.send_ids.get(i.max(0) as usize).cloned().unwrap_or_default());
        render_bar(&pp);
    });
    let pp = p.to_string();
    ui::on_text_changed(w(p, "title"), move |_| {
        if !is_quiet() {
            changed(&pp)
        }
    });
    let pp = p.to_string();
    ui::on_text_committed(w(p, "title"), move |_| unsafe { Rwidget_focus(w(&pp, "editor")) });
    let pp = p.to_string();
    ui::on_text_committed(w(p, "tags-input"), move |t| {
        flush(&pp);
        put(&pp, Input { tags: Some(json!(t)), ..Default::default() }, false, false);
    });
    let pp = p.to_string();
    ui::on_editor_changed(w(p, "editor"), move || {
        if !is_quiet() {
            changed(&pp)
        }
    });
    let pp = p.to_string();
    on_link(w(p, "preview"), move |url| preview_link(&pp, &url));
    // files from the desktop or an agent's file tree dropped on the open note: attached to it
    let pp = p.to_string();
    lively::on_drop(w(p, "note"), move |e| {
        if !lively::may_carry_files(e) || cur(&pp).is_none_or(|c| c.sealed) {
            return false;
        }
        if e.phase == R_DROP_DROPPED {
            let paths = lively::files_of(e);
            let p2 = pp.clone();
            // not inside the drop: the dialog of a big copy, a redraw of the list
            rt::later(0.0, move || attach_paths(&p2, paths));
        }
        true
    });
    apply_mode(p);
    // placeholders while the notes are read and the list is drawn (the next frame)
    let list = w(p, "list");
    ui::add_xml(list, &crate::views::motion::skeleton_xml(4));
}

fn init_actions() {
    if INIT.with(|i| i.replace(true)) {
        return;
    }
    let split = |arg: &str| -> (String, String) {
        let (p, rest) = arg.split_once('|').unwrap_or((arg, ""));
        (p.to_string(), rest.to_string())
    };
    rt::on_arg("nt.new", |p, _| create(p));
    rt::on_arg("nt.mode", move |arg, _| {
        let (p, m) = split(arg);
        let mode = match m.as_str() {
            "edit" => Mode::Edit,
            "preview" => Mode::Preview,
            _ => Mode::Split,
        };
        pn(&p, |x| x.mode = mode);
        apply_mode(&p);
        render_preview(&p);
    });
    rt::on_arg("nt.tag", move |arg, _| {
        let (p, t) = split(arg);
        pn(&p, |x| x.tag = if x.tag == t { String::new() } else { t });
        render_list(&p, true);
    });
    rt::on_arg("nt.att", move |arg, _| {
        let (p, id) = split(arg);
        view_attachment(&p, &id);
    });
    rt::on_arg("nt.pin", |p, _| {
        let Some(pinned) = cur(p).map(|c| c.note["pinned"].as_bool() == Some(true)) else { return };
        flush(p);
        put(p, Input { pinned: Some(!pinned), ..Default::default() }, false, false);
    });
    rt::on_arg("nt.lock", |p, _| {
        let Some(c) = cur(p) else { return };
        if c.sealed {
            return toast("Show the note first, then unlock it.");
        }
        flush(p);
        let locked = c.note["locked"].as_bool() == Some(true);
        let body = ui::editor_text(w(p, "editor"));
        put(p, Input { locked: Some(!locked), body: Some(body), ..Default::default() }, false, false);
        let now = cur(p).map(|c| c.note["locked"].as_bool() == Some(true)).unwrap_or(false);
        if now != locked {
            toast(if now { "Locked: the text is kept encrypted. Attachments are not encrypted." } else { "Unlocked" });
        }
    });
    rt::on_arg("nt.send", |p, _| send(p, true));
    rt::on_arg("nt.paste", |p, _| send(p, false));
    rt::on_arg("nt.todos", |p, _| todos(p));
    rt::on_arg("nt.attach", |p, _| pick_attachments(p));
    rt::on_arg("nt.history", |p, _| {
        flush(p);
        open_versions(p);
    });
    rt::on_arg("nt.sync", |p, _| {
        flush(p);
        open_sync(p);
    });
    rt::on_arg("nt.delete", |p, _| delete(p));
    for act in ["open", "rename", "pin", "dup", "copy", "attach", "delete"] {
        rt::on_arg(&format!("nt.m-{act}"), move |arg, _| menu_action(arg, act));
    }
    rt::on_arg("nt.unlock", |p, _| {
        if let Some(id) = cur(p).map(|c| c.id) {
            open(p, &id, true, false);
        }
    });
    rt::on_arg("nt.theirs", |p, _| {
        pn(p, |x| {
            x.conflict = None;
            x.dirty = false;
        });
        if let Some(id) = cur(p).map(|c| c.id) {
            pn(p, |x| x.cur = None);
            open(p, &id, true, false);
        }
    });
    rt::on_arg("nt.mine", |p, _| {
        let Some(mut input) = pn(p, |x| x.conflict.take()).flatten() else { return };
        input.title = Some(ui::input_text(w(p, "title")));
        input.body = Some(ui::editor_text(w(p, "editor")));
        render_banner(p);
        put(p, input, true, true);
    });
    rt::on_arg("nt.pull", |p, _| sync_op(p, "pull"));
    rt::on_arg("nt.push", |p, _| sync_op(p, "push"));
    rt::on_arg("nt.push-force", |p, _| sync_op(p, "push-force"));
    rt::on_arg("nt.dlg", |arg, _| {
        let d = OWN_DIALOG.with(|d| d.get());
        if d != R_INVALID_ID {
            unsafe { Rdialog_close(d, arg.parse().unwrap_or(0)) };
        }
    });
    rt::on("nt.vsave", version_save_now);
    rt::on_arg("nt.sync-pick", |f, _| {
        let content = DLG.with(|d| d.borrow().content);
        if content != R_INVALID_ID {
            ui::set_input_text(find(content, "nts.file"), f);
        }
    });
    rt::on("nt.att-open", || {
        let (note, att) = DLG.with(|d| (d.borrow().note.clone(), d.borrow().att.clone()));
        if let Some(f) = model::attachment_file(&note, &s(&att, "id")) {
            open_attachment_external(&f, &s(&att, "name"));
        }
    });
    rt::on("nt.att-save", || {
        let (note, att) = DLG.with(|d| (d.borrow().note.clone(), d.borrow().att.clone()));
        save_attachment_copy(&note, &att);
    });
    rt::on("nt.att-delete", || {
        let (was, content) = DLG.with(|d| {
            let mut d = d.borrow_mut();
            (std::mem::replace(&mut d.armed, true), d.content)
        });
        if was {
            let d = OWN_DIALOG.with(|d| d.get());
            if d != R_INVALID_ID {
                unsafe { Rdialog_close(d, 3) };
            }
        } else {
            ui::set_text(find(content, "ntd.delete"), "Sure? Delete");
        }
    });
    rt::every(1.0, || {
        tick();
        true
    });
}

/// The Notes menu shows: built the first time; the last open note (or the first) opens.
pub fn show(host: Rid) {
    if pn(MENU, |_| ()).is_none() {
        build(host, MENU, false);
        rt::later(0.0, || shown(MENU));
        return;
    }
    shown(MENU);
}

/// "+ New note" in the top bar.
pub fn action() {
    if pn(MENU, |_| ()).is_some() {
        create(MENU);
    }
}

/// The notes of one agent, in a container of the agent window (the same panel as the menu, under the names "nta.*").
#[allow(dead_code)]
pub fn show_for_agent(container: Rid, agent_id: &str) {
    let first = pn(AGENT, |_| ()).is_none();
    if first {
        build(container, AGENT, true);
    }
    if set_agent(AGENT, Some(agent_id.to_string())) || first {
        // another agent: placeholders in its list for a frame, then its notes
        let list = w(AGENT, "list");
        ui::clear(list);
        ui::add_xml(list, &crate::views::motion::skeleton_xml(3));
        let id = agent_id.to_string();
        rt::later(0.0, move || {
            if pn(AGENT, |x| x.agent.as_deref() == Some(id.as_str())).unwrap_or(false) {
                render_list(AGENT, true);
                shown(AGENT);
            }
        });
        return;
    }
    shown(AGENT);
}

/// The agent whose notes the panel shows; true when it changed (the list is drawn again later).
fn set_agent(p: &str, agent: Option<String>) -> bool {
    if pn(p, |x| x.agent == agent).unwrap_or(true) {
        update(p);
        return false;
    }
    flush(p);
    pn(p, |x| {
        x.agent = agent.clone();
        x.cur = None;
        x.tag.clear();
        x.dirty = false;
    });
    true
}

fn shown(p: &str) {
    if cur(p).is_some() {
        return update(p);
    }
    let mine = mine(p);
    let key = pn(p, |x| x.agent.clone().unwrap_or_default()).unwrap_or_default();
    let remembered = pn(p, |x| x.remembered.get(&key).cloned()).flatten();
    let pick = remembered.filter(|r| mine.iter().any(|n| s(n, "id") == *r)).or_else(|| mine.first().map(|n| s(n, "id")));
    match pick {
        Some(id) => open(p, &id, false, false),
        None => render_list(p, true),
    }
}

fn cur(p: &str) -> Option<Cur> {
    pn(p, |x| x.cur.clone()).flatten()
}

// ---------- the list ----------

/// The notes this panel lists (before the tag and the search).
fn mine(p: &str) -> Vec<Value> {
    let (agent_scope, agent, owner) = pn(p, |x| (x.agent_scope, x.agent.clone(), x.owner.clone())).unwrap_or_default();
    let all = app::with(|a| model::all(&a.store));
    all.into_iter()
        .filter(|n| {
            let a = s(n, "agentId");
            if agent_scope {
                agent.as_deref() == Some(a.as_str())
            } else if owner == "global" {
                a.is_empty()
            } else if !owner.is_empty() {
                a == owner
            } else {
                true
            }
        })
        .collect()
}

fn search(p: &str, q: &str) {
    let hits = if q.is_empty() { None } else { Some(app::with(|a| model::search(&a.store, q)).into_iter().collect::<HashMap<_, _>>()) };
    pn(p, |x| {
        x.q = q.to_string();
        x.hits = hits;
    });
    render_list(p, true);
}

fn render_owners(p: &str, all: &[Value], agents: &[(String, String, bool)]) {
    let owner = pn(p, |x| x.owner.clone()).unwrap_or_default();
    let owner = if !owner.is_empty() && owner != "global" && !agents.iter().any(|a| a.0 == owner) { String::new() } else { owner };
    let count = |id: &str| all.iter().filter(|n| s(n, "agentId") == id).count();
    let mut ids = vec![String::new(), "global".to_string()];
    let mut labels = vec![format!("All notes ({})", all.len()), format!("Global notes ({})", count(""))];
    for (id, name, _) in agents {
        ids.push(id.clone());
        labels.push(format!("{name} ({})", count(id)));
    }
    let same = pn(p, |x| x.owner_labels == labels).unwrap_or(true);
    let combo = w(p, "owner");
    let sel = ids.iter().position(|i| *i == owner).unwrap_or(0) as i32;
    quiet(|| unsafe {
        if !same {
            Rcombo_box_clear_items(combo);
            for l in &labels {
                Rcombo_box_add_item(combo, cstr(l).as_ptr());
            }
        }
        if Rcombo_box_get_selected(combo) != sel {
            Rcombo_box_set_selected(combo, sel);
        }
    });
    pn(p, |x| {
        x.owner = owner;
        x.owner_ids = ids;
        x.owner_labels = labels;
    });
}

fn card_xml(p: &str, n: &Value, selected: bool, agent_scope: bool, agents: &[(String, String, bool)], hit: Option<&String>, now: i64) -> String {
    let check = bulk::check_xml(&bkey(p), &s(n, "id"));
    let locked = n["locked"].as_bool() == Some(true);
    let body = if locked { String::new() } else { s(n, "body") };
    let snippet = hit.filter(|x| !x.is_empty()).cloned().unwrap_or_else(|| excerpt(&body));
    let (open_n, done_n) = checklist_counts(&body);
    let mut meta = String::new();
    if !agent_scope {
        let owner = s(n, "agentId");
        let name = if owner.is_empty() { "Global".to_string() } else { agents.iter().find(|a| a.0 == owner).map(|a| a.1.clone()).unwrap_or_else(|| "Agent".into()) };
        meta.push_str(&format!(r#"<Label Class="tag" Text="{}"{}/>"#, esc(&name), if owner.is_empty() { r#" Tooltip="Not tied to an agent""# } else { "" }));
    }
    for t in tags_of(n).iter().take(3) {
        meta.push_str(&format!(r##"<Label Class="mono" Text="#{}"/>"##, esc(t)));
    }
    if open_n + done_n > 0 {
        meta.push_str(&format!(r#"<Label Class="muted" Text="☑ {done_n}/{}" Tooltip="Checklist"/>"#, open_n + done_n));
    }
    let atts = n["attachments"].as_array().map(|a| a.len()).unwrap_or(0);
    if atts > 0 {
        meta.push_str(&format!(r#"<Label Class="muted" Text="&#xf0c6; {atts}" Tooltip="Attachments"/>"#));
    }
    let file = s(&n["sync"], "file");
    if !file.is_empty() {
        let bad = n["sync"]["conflict"].as_bool() == Some(true) || !s(&n["sync"], "error").is_empty();
        meta.push_str(&format!(r#"<Label Class="{}" Text="&#xf15b;" Tooltip="Written to {}"/>"#, if bad { "bad" } else { "muted" }, esc(&file)));
    }
    meta.push_str(&format!(r#"<Label Class="muted" Text="{}"/>"#, esc(&logic::ago(now, &s(n, "updatedAt")))));
    let text_row = if !snippet.is_empty() {
        // two lines or so: a Label does not cut its own height, so the text is cut here
        let short: String = if snippet.chars().count() > 96 { format!("{}…", snippet.chars().take(95).collect::<String>().trim_end()) } else { snippet.clone() };
        format!(r#"<Label Class="dim" Text="{}" Wrap="true"/>"#, esc(&short))
    } else if locked {
        r#"<Label Class="muted" Text="Locked"/>"#.to_string()
    } else {
        String::new()
    };
    let id = esc(&s(n, "id"));
    format!(
        r#"<Border Class="card{sel}" Padding="9,7" HitTestable="true" Cursor="Hand"><VBox Spacing="3">
  <HBox Spacing="5">{check}{pin}{lock}<Label Name="{p}.ct.{id}" Text="{title}" Slot.Fill="1" Clip="true" Slot.VAlign="Center"/></HBox>
  {text_row}
  <WrapBox Spacing="6">{meta}</WrapBox>
</VBox></Border>"#,
        sel = if selected { " selected" } else { "" },
        pin = if n["pinned"].as_bool() == Some(true) { r#"<Label Text="&#xf08d;" Class="dim" Tooltip="Pinned"/>"# } else { "" },
        lock = if locked { r#"<Label Text="&#xf023;" Class="good" Tooltip="Locked"/>"# } else { "" },
        title = esc(&s(n, "title")),
    )
}

fn render_list(p: &str, force: bool) {
    let Some((agent_scope, agent, tag, q, hits, cur_id)) = pn(p, |x| (x.agent_scope, x.agent.clone(), x.tag.clone(), x.q.clone(), x.hits.clone(), x.cur.as_ref().map(|c| c.id.clone()))) else { return };
    let agents = agents_list();
    if !agent_scope {
        let all = app::with(|a| model::all(&a.store));
        render_owners(p, &all, &agents);
    }
    let mine = mine(p);
    let now = now_ms();
    let sig: String = mine
        .iter()
        .map(|n| format!("{}{}{}{}{}{}{}", s(n, "id"), s(n, "updatedAt"), n["pinned"], n["locked"], n["tags"], n["attachments"].as_array().map(|a| a.len()).unwrap_or(0), n["sync"]))
        .collect();
    let mut hit_keys: Vec<&String> = hits.iter().flat_map(|h| h.keys()).collect();
    hit_keys.sort();
    let order = lsort::mode(sort_key(p), &SORT_MODES);
    let key = format!("{sig}|{tag}|{q}|{hit_keys:?}|{cur_id:?}|{agent:?}|{:?}|{}|{order:?}", agents.iter().map(|a| (&a.0, &a.1)).collect::<Vec<_>>(), now / 60000);
    if !force && (pn(p, |x| x.list_key == key).unwrap_or(false) || lively::editing()) {
        return;
    }
    pn(p, |x| x.list_key = key);

    // the tags of the listed notes, the most used first
    let mut counts: Vec<(String, usize)> = Vec::new();
    for n in &mine {
        for t in tags_of(n) {
            match counts.iter_mut().find(|c| c.0 == t) {
                Some(c) => c.1 += 1,
                None => counts.push((t, 1)),
            }
        }
    }
    let tag = if !tag.is_empty() && !counts.iter().any(|c| c.0 == tag) { String::new() } else { tag };
    pn(p, |x| x.tag = tag.clone());
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let chips = w(p, "tags");
    ui::clear(chips);
    for (t, n) in counts.iter().take(30) {
        ui::add_xml(chips, &format!(r##"<Button Text="#{} {n}" Style="{}" OnClicked="nt.tag:{p}|{}"/>"##, esc(t), if *t == tag { "Primary" } else { "Flat" }, esc(t)));
    }
    ui::visible(chips, !counts.is_empty());

    let mut shown: Vec<&Value> = mine.iter().filter(|n| tag.is_empty() || tags_of(n).contains(&tag)).filter(|n| hits.as_ref().is_none_or(|h| h.contains_key(&s(n, "id")))).collect();
    sort_notes(&mut shown, order);
    // the bulk selection: every note of the panel, the shown ones in their order (outside any borrow of PANELS)
    let bk = bkey(p);
    bulk::update(&bk, mine.iter().map(|n| (s(n, "id"), s(n, "title"))).collect(), shown.iter().map(|n| s(n, "id")).collect());
    bulk::draw_bar(&bk, w(p, "bulk"));
    // while notes are selected the cards show the selection, else the open note
    let picking = !bulk::selected(&bk).is_empty();
    let list = w(p, "list");
    ui::clear(list);
    if shown.is_empty() {
        let who = if agent_scope { agent.as_ref().and_then(|a| agents.iter().find(|x| x.0 == *a)).map(|a| a.1.clone()).unwrap_or_default() } else { String::new() };
        let text = if !q.is_empty() || !tag.is_empty() {
            "No note matches.".to_string()
        } else if agent_scope && agent.is_none() {
            "Select an agent.".to_string()
        } else {
            format!("**No notes{} yet.**  \nClick **+ New** to write one.", if who.is_empty() { String::new() } else { format!(" for {who}") })
        };
        ui::add_xml(list, &format!(r#"<Label Class="muted" Markdown="true" Wrap="true" TextAlign="Center" Text="{}" Slot.Padding="10,18"/>"#, esc(&text)));
    }
    for n in &shown {
        let id = s(n, "id");
        let marked = if picking { bulk::is_selected(&bk, &id) } else { cur_id.as_deref() == Some(id.as_str()) };
        let xml = card_xml(p, n, marked, agent_scope, &agents, hits.as_ref().and_then(|h| h.get(&id)), now);
        let card = ui::add_xml(list, &xml);
        let (p1, p2, p3, p4) = (p.to_string(), p.to_string(), p.to_string(), p.to_string());
        let (i1, i2, i3, i4) = (id.clone(), id.clone(), id.clone(), id.clone());
        Row::new(card, "nx-note", &id, &s(n, "title"))
            .press(bulk::card_click(&bk, &id))
            // the list is drawn again when a note opens: not inside the event of one of its cards
            .click(move || {
                let (p, id) = (p1.clone(), i1.clone());
                rt::later(0.0, move || {
                    if cur(&p).map(|c| c.id).as_deref() != Some(id.as_str()) {
                        open(&p, &id, false, false);
                    }
                });
            })
            .double(move |_, _| {
                let (p, id) = (p2.clone(), i2.clone());
                rt::later(0.0, move || rename_note(&p, &id));
                true
            })
            .menu(move |x, y| note_menu(&p3, &i3, x, y))
            .files(move |paths, _, _| {
                if cur(&p4).map(|c| c.id).as_deref() != Some(i4.as_str()) {
                    open(&p4, &i4, false, false);
                }
                attach_paths(&p4, paths);
            })
            .build();
    }
    pn(p, |x| x.shown_ids = shown.iter().map(|n| s(n, "id")).collect());
    if cur_id.is_none() {
        show_note(p, false);
    }
}

// ---------- bulk actions (src/views/bulk.rs) ----------

/// The bulk key of a panel's list: "notes.nt" (the menu), "notes.nta" (an agent's window).
fn bkey(p: &str) -> String {
    format!("notes.{p}")
}

fn stored_note(id: &str) -> Option<Value> {
    app::with(|a| model::get(&a.store, id)).ok()
}

/// Pins or unpins one note (on the UI thread: the store lives there).
fn set_pinned(id: &str, on: bool) -> Result<String, String> {
    let id = id.to_string();
    bulk::on_ui(move || app::with(|a| model::apply(&a.store, &id, &Input { pinned: Some(on), ..Default::default() }, false)).map(|_| String::new()).map_err(|e| e.text()))?
}

/// The panels after a run: what they show is read again, and one whose open note went opens the first one left.
fn after_bulk() {
    let ps: Vec<String> = PANELS.with(|m| m.borrow().keys().cloned().collect());
    for q in &ps {
        let gone = cur(q).is_some_and(|c| stored_note(&c.id).is_none());
        update(q);
        if gone {
            match mine(q).first().map(|n| s(n, "id")) {
                Some(next) => open(q, &next, false, false),
                None => show_note(q, false),
            }
        }
    }
    refresh_lists();
}

/// The bulk actions of a panel's list: Delete (no Undo: confirmed), Pin, Unpin.
fn register_bulk(p: &str) {
    let flush_all = || {
        let ps: Vec<String> = PANELS.with(|m| m.borrow().keys().cloned().collect());
        for q in &ps {
            flush(q);
        }
    };
    let exists = |id: &str| if stored_note(id).is_some() { Ok(()) } else { Err("gone".to_string()) };
    let delete = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Deleted notes cannot be brought back: their earlier versions and attachments go with them.")
        .applies(move |id, _| exists(id))
        .warn(|id, _| {
            let n = stored_note(id)?;
            let mut w = Vec::new();
            let file = s(&n["sync"], "file");
            if !file.is_empty() {
                w.push(format!("kept as the file {file}: the file stays"));
            }
            let open: Vec<String> = PANELS.with(|m| m.borrow().iter().filter(|(_, x)| x.cur.as_ref().is_some_and(|c| c.id == id)).map(|(k, _)| k.clone()).collect());
            if !open.is_empty() {
                w.push("open in the editor".into());
            }
            (!w.is_empty()).then(|| w.join("; "))
        })
        .detail(|id, _| {
            let n = stored_note(id)?;
            let atts = n["attachments"].as_array().map(|a| a.len()).unwrap_or(0);
            let mut d = Vec::new();
            if n["locked"].as_bool() == Some(true) {
                d.push("locked".to_string());
            }
            if atts > 0 {
                d.push(format!("{atts} attachment{}", if atts == 1 { "" } else { "s" }));
            }
            (!d.is_empty()).then(|| d.join(", "))
        })
        .run(move |_| {
            // what is typed in an open note is saved first (a later save would bring a deleted note back)
            flush_all();
            Ok(Box::new(|id: &str, _o: &bulk::Opts| {
                let id = id.to_string();
                bulk::on_ui(move || app::with(|a| model::remove(&a.store, &id)).map(|_| String::new()))?
            }) as bulk::Worker)
        });
    let pinned = |id: &str| stored_note(id).map(|n| n["pinned"].as_bool() == Some(true));
    let pin = Action::new("pin", "Pin")
        .verb("Pinning")
        .applies(move |id, _| match pinned(id) {
            None => Err("gone".into()),
            Some(true) => Err("already pinned".into()),
            Some(false) => Ok(()),
        })
        .run(move |_| {
            flush_all();
            Ok(Box::new(|id: &str, _o: &bulk::Opts| set_pinned(id, true)) as bulk::Worker)
        });
    let unpin = Action::new("unpin", "Unpin")
        .verb("Unpinning")
        .applies(move |id, _| match pinned(id) {
            None => Err("gone".into()),
            Some(false) => Err("not pinned".into()),
            Some(true) => Ok(()),
        })
        .run(move |_| {
            flush_all();
            Ok(Box::new(|id: &str, _o: &bulk::Opts| set_pinned(id, false)) as bulk::Worker)
        });
    let pp = p.to_string();
    bulk::register(&bkey(p), List::new("note", "notes").action(pin).action(unpin).action(delete).redraw(move || render_list(&pp, true)).done(|_| after_bulk()));
}

/// The sort dropdown of a panel's list (src/views/sort.rs): the Notes menu and the agent window keep their own.
fn sort_key(p: &str) -> &'static str {
    if p == MENU {
        "notes.list"
    } else {
        "notes.agent"
    }
}

const SORT_MODES: [lsort::Mode; 5] = [lsort::Mode::NameAsc, lsort::Mode::NameDesc, lsort::Mode::LastUsed, lsort::Mode::Newest, lsort::Mode::Oldest];

/// Sorts the notes shown as the dropdown says; pinned notes stay on top.
fn sort_notes(shown: &mut Vec<&Value>, order: lsort::Mode) {
    let keys = lsort::Keys::new(|n: &&Value| s(n, "title"))
        .used(|n: &&Value| lsort::time_field(n, &["updatedAt", "createdAt"]))
        .created(|n: &&Value| lsort::time_field(n, &["createdAt"]));
    lsort::apply(shown, order, &keys);
    // (a stable sort: the order chosen stays within the pinned and the others)
    shown.sort_by_key(|n| n["pinned"].as_bool() != Some(true));
}

/// Every panel's list again (after a change made here).
fn refresh_lists() {
    let ps: Vec<String> = PANELS.with(|m| m.borrow().keys().cloned().collect());
    for p in ps {
        render_list(&p, false);
    }
}

/// Once a second: notes changed elsewhere (the agent window), agents started or stopped, the width of the panel.
fn tick() {
    let ps: Vec<String> = PANELS.with(|m| m.borrow().keys().cloned().collect());
    let view = app::with(|a| a.view.clone());
    for p in ps {
        if p == MENU && view != "notes" {
            continue;
        }
        layout(&p);
        // nothing was written anywhere and no agent started or stopped: nothing to read (reading meant every note,
        // with its whole text, out of the database and through the JSON parser, every second for each panel)
        let stamp = (app::with(|a| a.store.change_stamp()), format!("{:?}", agents_list()));
        if pn(&p, |x| x.tick_stamp.as_ref() == Some(&stamp)).unwrap_or(false) {
            continue;
        }
        pn(&p, |x| x.tick_stamp = Some(stamp));
        let notes = app::with(|a| a.store.items("notes"));
        let key: String = notes.iter().map(|n| format!("{}{}{}{}", s(n, "id"), s(n, "updatedAt"), n["sync"]["conflict"], n["attachments"].as_array().map(|a| a.len()).unwrap_or(0))).collect();
        let agents = format!("{:?}", agents_list());
        let changed = pn(&p, |x| {
            let c = x.tick_key != key || x.agents_key != agents;
            x.tick_key = key;
            c
        })
        .unwrap_or(false);
        if changed {
            update(&p);
        }
    }
}

/// A narrow window puts the list above the note.
fn layout(p: &str) {
    let root = pn(p, |x| x.root).unwrap_or(R_INVALID_ID);
    let (mut x, mut y, mut wd, mut h) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(root, &mut x, &mut y, &mut wd, &mut h) };
    if wd <= 0.0 {
        return;
    }
    let vertical = wd < 720.0;
    if pn(p, |x| x.vertical.replace(vertical) != Some(vertical)).unwrap_or(false) {
        ui::set_attr(w(p, "split"), "Orientation", if vertical { "Vertical" } else { "Horizontal" });
    }
}

/// The notes changed (here or elsewhere): legacy NotesPanel.update().
fn update(p: &str) {
    if let Some(c) = cur(p) {
        let stored = app::with(|a| model::get(&a.store, &c.id)).ok();
        let dirty = pn(p, |x| x.dirty).unwrap_or(false);
        match stored {
            None => {
                pn(p, |x| {
                    x.cur = None;
                    x.dirty = false;
                });
                show_note(p, false);
            }
            Some(n) => {
                if s(&n, "updatedAt") != s(&c.note, "updatedAt") && !dirty && !c.sealed {
                    open(p, &c.id, false, true);
                } else if !dirty && (n["sync"]["conflict"] != c.note["sync"]["conflict"] || n["attachments"].as_array().map(|a| a.len()) != c.note["attachments"].as_array().map(|a| a.len())) {
                    refresh_cur(p);
                }
            }
        }
    }
    let agents = format!("{:?}", agents_list());
    let agents_changed = pn(p, |x| std::mem::replace(&mut x.agents_key, agents.clone()) != agents).unwrap_or(false);
    if agents_changed && !focused(w(p, "tags-input")) {
        render_bar(p);
    }
    render_list(p, false);
}

/// Re-reads the open note's attachments, file state and versions, keeping the text being edited.
fn refresh_cur(p: &str) {
    let Some(c) = cur(p) else { return };
    if c.sealed {
        return;
    }
    let Ok(fresh) = app::with(|a| model::get(&a.store, &c.id)) else { return };
    let file = app::with(|a| model::file_state(&a.store, &fresh));
    let versions = model::versions::count(&c.id);
    pn(p, |x| {
        if let Some(cc) = x.cur.as_mut() {
            cc.note["attachments"] = fresh["attachments"].clone();
            cc.note["sync"] = fresh["sync"].clone();
            cc.file = file;
            cc.versions = versions;
        }
    });
    render_bar(p);
    render_banner(p);
    render_atts(p);
}

// ---------- opening and creating ----------

fn create(p: &str) {
    flush(p);
    let (agent_scope, agent, owner, tag) = pn(p, |x| (x.agent_scope, x.agent.clone(), x.owner.clone(), x.tag.clone())).unwrap_or_default();
    let agent_id = if agent_scope {
        match agent {
            Some(a) => a,
            None => return toast("Select an agent first."),
        }
    } else if !owner.is_empty() && owner != "global" {
        owner
    } else {
        String::new()
    };
    let tags = if tag.is_empty() { json!([]) } else { json!([tag]) };
    match app::with(|a| model::create(&a.store, &agent_id, "Untitled", "", &tags, false)) {
        Ok(note) => {
            open(p, &s(&note, "id"), false, false);
            refresh_lists();
            let title = w(p, "title");
            unsafe {
                Rwidget_focus(title);
                Rtext_input_select_all(title);
            }
        }
        Err(e) => toast_error(&e),
    }
}

/// unlock: show a locked note's text; quiet_open: a live update (keeps the cursor, no error toast).
fn open(p: &str, id: &str, unlock: bool, quiet_open: bool) {
    let prev = cur(p);
    let same = prev.as_ref().map(|c| c.id.as_str()) == Some(id);
    if !same {
        flush(p);
    }
    let note = match app::with(|a| model::get(&a.store, id)) {
        Ok(n) => n,
        Err(e) => {
            if !quiet_open {
                toast_error(&e);
            }
            return;
        }
    };
    if same && pn(p, |x| x.dirty).unwrap_or(false) {
        return; // typed meanwhile: what is typed wins, and saves
    }
    let unlock = unlock || (same && prev.as_ref().is_some_and(|c| !c.sealed));
    let sealed = note["locked"].as_bool() == Some(true) && !unlock;
    let body = if sealed {
        String::new()
    } else {
        match model::plain(&note) {
            Ok(b) => b,
            Err(e) => {
                if !quiet_open {
                    toast_error(&e);
                }
                return;
            }
        }
    };
    let file = app::with(|a| model::file_state(&a.store, &note));
    let versions = model::versions::count(id);
    pn(p, |x| {
        x.cur = Some(Cur { id: id.to_string(), note, sealed, file, versions });
        x.dirty = false;
        x.save_gen += 1;
        x.delete_armed = 0;
        if !same {
            x.conflict = None;
        }
        let key = x.agent.clone().unwrap_or_default();
        x.remembered.insert(key, id.to_string());
    });
    show_note_with(p, same && quiet_open, &body);
    render_list(p, true);
}

fn show_note(p: &str, keep_cursor: bool) {
    let body = if cur(p).is_some_and(|c| !c.sealed) { ui::editor_text(w(p, "editor")) } else { String::new() };
    show_note_with(p, keep_cursor, &body);
}

/// Draws the open note (or the empty state); `body` goes into the editor.
fn show_note_with(p: &str, keep_cursor: bool, body: &str) {
    let c = cur(p);
    ui::visible(w(p, "note"), c.is_some());
    ui::visible(w(p, "empty"), c.is_none());
    let Some(c) = c else {
        let (agent_scope, agent) = pn(p, |x| (x.agent_scope, x.agent.clone())).unwrap_or_default();
        let name = agent.and_then(|a| app::with(|x| x.agent(&a)).map(|g| g.name()));
        ui::set_text(
            w(p, "empty-title"),
            &match (agent_scope, name) {
                (true, Some(n)) => format!("Notes of {n}"),
                _ => "Notes".into(),
            },
        );
        ui::set_text(
            w(p, "empty-text"),
            &format!(
                "Markdown notes{}: pin, tag and search them, attach files, send them to a CLI as a prompt, turn their checklists into todos{}.",
                if agent_scope { " for this agent" } else { ", global or for an agent" },
                if agent_scope { ", or keep one as a file in the agent folder (e.g. CLAUDE.md)" } else { "" }
            ),
        );
        return;
    };
    let title_input = w(p, "title");
    if !focused(title_input) {
        let t = s(&c.note, "title");
        let shown = if t == "Untitled" && body.is_empty() { String::new() } else { t };
        quiet(|| ui::set_input_text(title_input, &shown));
    }
    unsafe { Rtext_input_set_read_only(title_input, c.sealed as i32) };
    ui::visible(w(p, "sealed"), c.sealed);
    ui::visible(w(p, "body"), !c.sealed);
    apply_mode(p);
    render_bar(p);
    render_banner(p);
    render_atts(p);
    state(p, &if c.sealed { String::new() } else { format!("Saved · {}", logic::ago(now_ms(), &s(&c.note, "updatedAt"))) }, "muted");
    if c.sealed {
        return;
    }
    let editor = w(p, "editor");
    if ui::editor_text(editor) != body {
        let (mut line, mut col) = (0, 0);
        unsafe { Rtext_editor_get_cursor(editor, &mut line, &mut col) };
        quiet(|| unsafe { Rtext_editor_set_text(editor, cstr(body).as_ptr()) });
        let (line, col) = if keep_cursor { (line, col) } else { (0, 0) };
        unsafe { Rtext_editor_set_cursor(editor, line, col) };
    }
    render_preview(p);
}

fn state(p: &str, text: &str, class: &str) {
    let l = w(p, "state");
    ui::set_text(l, text);
    ui::set_attr(l, "Class", class);
}

fn apply_mode(p: &str) {
    let mode = pn(p, |x| x.mode).unwrap_or(Mode::Split);
    ui::visible(w(p, "editor"), mode != Mode::Preview);
    ui::visible(w(p, "sep"), mode == Mode::Split);
    ui::visible(w(p, "preview-box"), mode != Mode::Edit);
    for (name, m) in [("m-edit", Mode::Edit), ("m-split", Mode::Split), ("m-preview", Mode::Preview)] {
        ui::set_attr(w(p, name), "Style", if m == mode { "Primary" } else { "Flat" });
    }
}

// ---------- saving ----------

fn changed(p: &str) {
    let Some(c) = cur(p) else { return };
    if c.sealed {
        return;
    }
    let (sg, pg) = pn(p, |x| {
        x.dirty = true;
        x.save_gen += 1;
        x.preview_gen += 1;
        (x.save_gen, x.preview_gen)
    })
    .unwrap_or_default();
    state(p, "Unsaved…", "dim");
    let pp = p.to_string();
    rt::later(SAVE_DELAY, move || {
        if pn(&pp, |x| x.save_gen) == Some(sg) {
            flush(&pp);
        }
    });
    let pp = p.to_string();
    rt::later(0.12, move || {
        if pn(&pp, |x| x.preview_gen) == Some(pg) {
            render_preview(&pp);
        }
    });
}

/// Saves what is typed, if anything.
fn flush(p: &str) {
    let go = pn(p, |x| {
        let go = x.dirty && x.cur.as_ref().is_some_and(|c| !c.sealed);
        if go {
            x.dirty = false;
            x.save_gen += 1;
        }
        go
    })
    .unwrap_or(false);
    if go {
        let body = ui::editor_text(w(p, "editor"));
        let title = ui::input_text(w(p, "title"));
        put(p, Input { title: Some(title), body: Some(body), ..Default::default() }, true, false);
    }
}

/// One change of the open note, on top of the note as the editor last saw it (force: over a change made elsewhere).
fn put(p: &str, mut input: Input, text: bool, force: bool) {
    let Some(c) = cur(p) else { return };
    if !force {
        input.base = Some(s(&c.note, "updatedAt"));
    }
    if text {
        state(p, "Saving…", "dim");
    }
    let id = c.id.clone();
    let result = app::with(|a| model::apply(&a.store, &id, &input, force));
    match result {
        Ok(note) => {
            let file = app::with(|a| model::file_state(&a.store, &note));
            let versions = model::versions::count(&id);
            let title = s(&note, "title");
            let at = logic::parse_iso(&s(&note, "updatedAt")).unwrap_or_else(now_ms);
            let dirty = pn(p, |x| {
                if let Some(cc) = x.cur.as_mut().filter(|cc| cc.id == id) {
                    cc.note = note;
                    cc.sealed = false;
                    cc.file = file;
                    cc.versions = versions;
                }
                x.dirty
            })
            .unwrap_or(false);
            render_bar(p);
            let ti = w(p, "title");
            if !focused(ti) && title != "Untitled" {
                quiet(|| ui::set_input_text(ti, &title));
            }
            render_banner(p);
            if !dirty {
                state(p, &format!("Saved · {}", local_time(at, false)), "good");
            }
        }
        Err(Fail::Conflict) => {
            pn(p, |x| x.conflict = Some(input));
            render_banner(p);
            state(p, "Not saved", "bad");
        }
        Err(Fail::Msg(e)) => {
            toast_error(&e);
            state(p, "Not saved", "bad");
            if text {
                pn(p, |x| x.dirty = true);
            }
        }
    }
    refresh_lists();
}

// ---------- the toolbar, the banner, the preview, the attachments ----------

fn render_bar(p: &str) {
    let Some(c) = cur(p) else { return };
    let n = &c.note;
    let sealed = c.sealed;
    let agent_note = !s(n, "agentId").is_empty();
    let agents = agents_list();
    let send_to = pn(p, |x| x.send_to.clone()).unwrap_or_default();
    let target = if agent_note {
        agents.iter().find(|a| a.0 == s(n, "agentId"))
    } else {
        agents.iter().find(|a| a.0 == send_to).or_else(|| agents.iter().find(|a| a.2)).or(agents.first())
    };
    let running = target.is_some_and(|t| t.2);
    let pinned = n["pinned"].as_bool() == Some(true);
    let locked = n["locked"].as_bool() == Some(true);
    for name in ["m-edit", "m-split", "m-preview", "tags-input", "sendto", "todos", "attach", "history", "sync"] {
        enable(w(p, name), !sealed);
    }
    let pin = w(p, "pin");
    ui::set_attr(pin, "Style", if pinned { "Primary" } else { "Default" });
    ui::set_attr(pin, "Tooltip", if pinned { "Unpin" } else { "Pin to the top" });
    let lock = w(p, "lock");
    ui::set_attr(lock, "Style", if locked { "Primary" } else { "Default" });
    ui::set_attr(lock, "Tooltip", if locked { "Unlock: keep the text unencrypted again" } else { "Lock: keep the text encrypted, out of lists and search" });
    let tags = w(p, "tags-input");
    if !focused(tags) {
        quiet(|| ui::set_input_text(tags, &tags_of(n).join(", ")));
    }
    let combo = w(p, "sendto");
    ui::visible(combo, !agent_note);
    if !agent_note {
        let ids: Vec<String> = agents.iter().map(|a| a.0.clone()).collect();
        let sel = target.and_then(|t| ids.iter().position(|i| *i == t.0)).unwrap_or(0);
        quiet(|| unsafe {
            Rcombo_box_clear_items(combo);
            if agents.is_empty() {
                Rcombo_box_add_item(combo, cstr("No agents").as_ptr());
            }
            for (_, name, live) in &agents {
                Rcombo_box_add_item(combo, cstr(&format!("{name}{}", if *live { "" } else { " (off)" })).as_ptr());
            }
            Rcombo_box_set_selected(combo, sel as i32);
        });
        pn(p, |x| x.send_ids = ids);
    }
    let send = w(p, "send");
    enable(send, running && !sealed);
    enable(w(p, "paste"), running && !sealed);
    ui::set_attr(
        send,
        "Tooltip",
        &match target {
            Some(t) if running => format!("Type {} (or the selected text) into {}'s CLI and press Enter", if agent_note { "the note" } else { "it" }, t.1),
            _ => "Switch the agent ON to send to it".into(),
        },
    );
    ui::set_text(w(p, "history"), &if c.versions > 0 { format!("History {}", c.versions) } else { "History".into() });
    let sync = w(p, "sync");
    ui::visible(sync, agent_note);
    let file = s(&n["sync"], "file");
    let warn = n["sync"]["conflict"].as_bool() == Some(true) || !s(&n["sync"], "error").is_empty();
    ui::set_text(sync, &format!("{} {}", if warn { "\u{f071}" } else { "\u{f15b}" }, if file.is_empty() { "File" } else { &file }));
    ui::set_attr(sync, "Style", if !file.is_empty() && !warn { "Primary" } else { "Default" });
    ui::set_attr(sync, "Tooltip", &if file.is_empty() { "Keep this note as a file in the agent folder (e.g. NOTES.md or CLAUDE.md)".to_string() } else { format!("Written to {file} in the agent folder") });
    if pn(p, |x| x.delete_armed == 0).unwrap_or(true) {
        ui::set_text(w(p, "delete"), "Delete");
    }
}

fn render_banner(p: &str) {
    let c = cur(p);
    let conflict = pn(p, |x| x.conflict.is_some()).unwrap_or(false);
    let mut text = String::new();
    let mut buttons: &[&str] = &[];
    let mut file_conflict = false;
    if let Some(c) = &c {
        let file = s(&c.note["sync"], "file");
        file_conflict = c.note["sync"]["conflict"].as_bool() == Some(true);
        if conflict {
            text = "**This note was changed somewhere else** (another window, or the file). What you typed is not saved yet.".into();
            buttons = &["b-theirs", "b-mine"];
        } else if file_conflict {
            text = format!("**{file} has other text** than this note. Nothing is written until you choose.");
            buttons = &["b-pull", "b-force"];
        } else if c.file.as_ref().is_some_and(|f| f.2) {
            text = format!("**{file} was changed outside Neximus.** Your next edit would ask before writing over it.");
            buttons = &["b-pull", "b-force"];
        } else if !s(&c.note["sync"], "error").is_empty() {
            text = s(&c.note["sync"], "error");
            buttons = &["b-retry"];
        }
    }
    for b in ["b-theirs", "b-mine", "b-pull", "b-force", "b-retry"] {
        ui::visible(w(p, b), buttons.contains(&b));
    }
    ui::set_text(w(p, "b-pull"), if file_conflict { "Use the file" } else { "Load the file" });
    ui::set_attr(w(p, "b-force"), "Style", if file_conflict { "Primary" } else { "Default" });
    ui::set_attr(w(p, "b-pull"), "Style", if file_conflict { "Default" } else { "Primary" });
    ui::set_text(w(p, "banner-text"), &text);
    ui::visible(w(p, "banner"), !text.is_empty());
}

fn render_preview(p: &str) {
    let Some(c) = cur(p) else { return };
    let mode = pn(p, |x| x.mode).unwrap_or(Mode::Split);
    if c.sealed || mode == Mode::Edit {
        return;
    }
    let body = ui::editor_text(w(p, "editor"));
    let atts = c.note["attachments"].as_array().cloned().unwrap_or_default();
    let id = c.id.clone();
    let att_file = move |aid: &str| -> Option<String> {
        let a = atts.iter().find(|a| a["id"].as_str() == Some(aid))?;
        if view_kind(&s(a, "type")) != "image" {
            return None;
        }
        let f = model::attachment_file(&id, aid)?;
        f.nx_exists().then(|| f.to_string_lossy().into_owned())
    };
    let md = preview_source(&body, &att_file);
    let md = if md.trim().is_empty() { "*Nothing to preview yet.*".to_string() } else { md };
    ui::set_text(w(p, "preview"), &md);
}

fn preview_link(p: &str, url: &str) {
    if let Some(line) = url.strip_prefix("nt-task:") {
        let Ok(line) = line.parse::<usize>() else { return };
        let editor = w(p, "editor");
        let body = ui::editor_text(editor);
        let Some(done) = task_state(&body, line) else { return };
        let after = toggle_task(&body, line, !done);
        if after != body {
            let (mut l, mut col) = (0, 0);
            unsafe {
                Rtext_editor_get_cursor(editor, &mut l, &mut col);
            }
            quiet(|| unsafe { Rtext_editor_set_text(editor, cstr(&after).as_ptr()) });
            unsafe { Rtext_editor_set_cursor(editor, l, col) };
            changed(p);
            render_preview(p);
        }
    } else if let Some(id) = url.strip_prefix("nt-att:") {
        let (p, id) = (p.to_string(), id.to_string());
        rt::later(0.0, move || view_attachment(&p, &id));
    } else if let Err(e) = crate::desktop::open_external(url) {
        toast_error(&e);
    }
}

fn kind_icon(kind: &str) -> &'static str {
    match kind {
        "image" => "\u{f03e}",
        "video" => "\u{f03d}",
        "audio" => "\u{f001}",
        "pdf" => "\u{f1c1}",
        "text" => "\u{f15c}",
        _ => "\u{f15b}",
    }
}

fn render_atts(p: &str) {
    let c = cur(p);
    let list = c.as_ref().filter(|c| !c.sealed).and_then(|c| c.note["attachments"].as_array().cloned()).unwrap_or_default();
    let box_ = w(p, "atts");
    ui::clear(box_);
    ui::visible(box_, !list.is_empty());
    let Some(c) = c else { return };
    for a in &list {
        let id = s(a, "id");
        let kind = view_kind(&s(a, "type"));
        let size = format_bytes(a["size"].as_u64().unwrap_or(0));
        let file = model::attachment_file(&c.id, &id).filter(|f| f.nx_exists());
        let thumb = match (&file, kind) {
            (Some(f), "image") => format!(r#"<Image Source="{}" Width="96" Height="60" Stretch="Cover" CornerRadius="6" Slot.HAlign="Center"/>"#, esc(&f.to_string_lossy())),
            _ => String::new(),
        };
        ui::add_xml(
            box_,
            &format!(
                r#"<VBox Spacing="3">{thumb}<Button Text="{} {}" Style="Flat" Tooltip="{} · {}" OnClicked="nt.att:{p}|{}"/></VBox>"#,
                kind_icon(kind),
                esc(&s(a, "name").chars().take(28).collect::<String>()),
                esc(&s(a, "name")),
                esc(&size),
                esc(&id)
            ),
        );
    }
}

// ---------- the actions of the toolbar ----------

fn target_agent(p: &str) -> String {
    let Some(c) = cur(p) else { return String::new() };
    let own = s(&c.note, "agentId");
    if !own.is_empty() {
        return own;
    }
    let i = unsafe { Rcombo_box_get_selected(w(p, "sendto")) };
    pn(p, |x| x.send_ids.get(i.max(0) as usize).cloned()).flatten().unwrap_or_default()
}

fn send(p: &str, submit: bool) {
    flush(p);
    let Some(c) = cur(p) else { return };
    let agent_id = target_agent(p);
    if agent_id.is_empty() {
        return toast_error("Pick the agent to send this note to.");
    }
    let Some(agent) = app::with(|a| a.agent(&agent_id)) else { return toast_error("Agent not found.") };
    let Some(session) = app::with(|a| a.manager.session(&agent_id)).filter(|s| s.is_live()) else {
        return toast_error(&format!("{} is not running. Switch it ON first.", agent.name()));
    };
    let selection = unsafe { text(Rtext_editor_get_selected_text(w(p, "editor"))) };
    let note = app::with(|a| model::get(&a.store, &c.id)).unwrap_or(c.note.clone());
    let prompt = match model::prompt_text(&note, &selection) {
        Ok(t) => t,
        Err(e) => return toast_error(&e),
    };
    session.write(paste_bytes(&prompt).as_bytes());
    if submit {
        let s2 = session.clone();
        rt::later(0.15, move || s2.write(b"\r"));
    }
    toast(&format!("{} {} to {}", if submit { "Sent" } else { "Pasted" }, if selection.trim().is_empty() { "the note" } else { "the selection" }, agent.name()));
}

fn todos(p: &str) {
    flush(p);
    let Some(c) = cur(p) else { return };
    let agent_id = target_agent(p);
    match app::with(|a| model::to_todos(&a.store, &c.id, &agent_id)) {
        Ok((name, created, skipped)) => {
            if created > 0 {
                toast(&format!("{created} todo{} added for {name}{}", if created == 1 { "" } else { "s" }, if skipped > 0 { format!(" ({skipped} already there)") } else { String::new() }));
            } else {
                toast(&format!("{name} already has these todos"));
            }
        }
        Err(e) => toast_error(&e),
    }
}

/// Deletes the open note (or `id`): it can be brought back with Undo for a few seconds; its versions and attachment
/// files are removed after that.
fn delete(p: &str) {
    let Some(c) = cur(p) else { return };
    delete_note(p, &c.id);
}

fn delete_note(p: &str, id: &str) {
    let Some(stored) = app::with(|a| a.store.items("notes")).into_iter().find(|n| n["id"].as_str() == Some(id)) else { return };
    let is_cur = cur(p).is_some_and(|c| c.id == id);
    if is_cur {
        pn(p, |x| {
            x.delete_armed = 0;
            x.dirty = false;
            x.save_gen += 1;
            x.cur = None;
        });
    }
    app::with(|a| a.store.delete("notes", id));
    // another panel showing it lets it go too
    let ps: Vec<String> = PANELS.with(|m| m.borrow().keys().cloned().collect());
    for q in &ps {
        if q != p && cur(q).is_some_and(|c| c.id == id) {
            pn(q, |x| {
                x.cur = None;
                x.dirty = false;
            });
            show_note(q, false);
        }
    }
    if is_cur {
        match mine(p).first().map(|n| s(n, "id")) {
            Some(next) => open(p, &next, false, false),
            None => show_note(p, false),
        }
    }
    refresh_lists();
    let title = s(&stored, "title");
    let (pp, idc) = (p.to_string(), id.to_string());
    let idp = id.to_string();
    lively::undoable(
        &format!("Note \"{}\" deleted", title.chars().take(40).collect::<String>()),
        move || {
            app::with(|a| a.store.put("notes", &idc, &stored));
            refresh_lists();
            if pn(&pp, |_| ()).is_some() {
                open(&pp, &idc, false, false);
            }
            crate::views::motion::toast_ok("Restored");
        },
        move || {
            // (unless it came back meanwhile, e.g. from another window)
            if app::with(|a| model::get(&a.store, &idp)).is_err() {
                model::purge(&idp);
            }
        },
    );
}

/// Renames a note of the list in place (its title becomes a text box).
fn rename_note(p: &str, id: &str) {
    let Ok(note) = app::with(|a| model::get(&a.store, id)) else { return };
    let label = w(p, &format!("ct.{id}"));
    let (pp, idc) = (p.to_string(), id.to_string());
    lively::rename_in_place(label, &s(&note, "title"), r#"Slot.Fill="1""#, move |title| set_title(&pp, &idc, &title));
}

fn set_title(p: &str, id: &str, title: &str) {
    if cur(p).is_some_and(|c| c.id == id) {
        flush(p);
        quiet(|| ui::set_input_text(w(p, "title"), title));
        put(p, Input { title: Some(title.to_string()), ..Default::default() }, false, false);
    } else {
        match app::with(|a| model::apply(&a.store, id, &Input { title: Some(title.to_string()), ..Default::default() }, false)) {
            Ok(_) => refresh_lists(),
            Err(e) => return toast_error(&e.text()),
        }
    }
    crate::views::motion::toast_ok("Note renamed");
}

/// The right-click menu of a note of the list.
fn note_menu(p: &str, id: &str, x: f32, y: f32) {
    let Ok(n) = app::with(|a| model::get(&a.store, id)) else { return };
    let pinned = n["pinned"].as_bool() == Some(true);
    let a = format!("{p}|{}", esc(id));
    let items: Vec<(&str, String)> = vec![
        ("Open", format!("nt.m-open:{a}")),
        ("Rename", format!("nt.m-rename:{a}")),
        (if pinned { "Unpin" } else { "Pin to the top" }, format!("nt.m-pin:{a}")),
        ("Duplicate", format!("nt.m-dup:{a}")),
        ("Copy the text", format!("nt.m-copy:{a}")),
        ("Attach files…", format!("nt.m-attach:{a}")),
        ("-", String::new()),
        ("Delete", format!("nt.m-delete:{a}")),
    ];
    ui::context_menu(app::window(), x, y, &items);
}

fn menu_action(arg: &str, act: &str) {
    let (p, id) = arg.split_once('|').unwrap_or((arg, ""));
    let (p, id) = (p.to_string(), id.to_string());
    if pn(&p, |_| ()).is_none() || id.is_empty() {
        return;
    }
    let open_it = |p: &str, id: &str| {
        if cur(p).map(|c| c.id).as_deref() != Some(id) {
            open(p, id, false, false);
        }
    };
    match act {
        "open" => open_it(&p, &id),
        "rename" => rename_note(&p, &id),
        "pin" => {
            let Ok(n) = app::with(|a| model::get(&a.store, &id)) else { return };
            let pinned = n["pinned"].as_bool() == Some(true);
            if cur(&p).is_some_and(|c| c.id == id) {
                flush(&p);
                put(&p, Input { pinned: Some(!pinned), ..Default::default() }, false, false);
            } else if let Err(e) = app::with(|a| model::apply(&a.store, &id, &Input { pinned: Some(!pinned), ..Default::default() }, false)) {
                toast_error(&e.text());
            }
            refresh_lists();
        }
        "dup" => {
            flush(&p);
            let Ok(n) = app::with(|a| model::get(&a.store, &id)) else { return };
            let body = match model::plain(&n) {
                Ok(b) => b,
                Err(e) => return toast_error(&e),
            };
            let locked = n["locked"].as_bool() == Some(true);
            match app::with(|a| model::create(&a.store, &s(&n, "agentId"), &format!("{} (copy)", s(&n, "title")), &body, &json!(tags_of(&n)), locked)) {
                Ok(copy) => {
                    refresh_lists();
                    open(&p, &s(&copy, "id"), false, false);
                    crate::views::motion::toast_ok("Duplicated (attachments stay with the first note)");
                }
                Err(e) => toast_error(&e),
            }
        }
        "copy" => {
            flush(&p);
            let Ok(n) = app::with(|a| model::get(&a.store, &id)) else { return };
            match model::plain(&n) {
                Ok(b) => {
                    ui::clipboard_set(&b);
                    crate::views::motion::toast_ok("Copied");
                }
                Err(e) => toast_error(&e),
            }
        }
        "attach" => {
            open_it(&p, &id);
            pick_attachments(&p);
        }
        "delete" => {
            flush(&p);
            delete_note(&p, &id);
        }
        _ => {}
    }
}

/// A new note of an agent (or a global one) holding `paths` as attachments, each linked in its text.
pub fn new_note_with_files(agent_id: &str, paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    let names: Vec<String> = paths.iter().take(3).map(|p| logic::safe_name(p)).collect();
    let title = format!("Files: {}{}", names.join(", "), if paths.len() > 3 { format!(" +{}", paths.len() - 3) } else { String::new() });
    let note = match app::with(|a| model::create(&a.store, agent_id, &title, "", &json!(["files"]), false)) {
        Ok(n) => n,
        Err(e) => return toast_error(&e),
    };
    let id = s(&note, "id");
    let agent = agent_id.to_string();
    refresh_lists();
    toast("Attaching…");
    std::thread::spawn(move || {
        let copied: Vec<(String, Result<Value, String>)> = paths.iter().map(|p| (p.clone(), model::copy_attachment(&id, p))).collect();
        rt::post(move || {
            let mut body = String::new();
            let mut n = 0;
            for (path, r) in copied {
                match r.and_then(|att| app::with(|a| model::add_attachment(&a.store, &id, &att)).map(|_| att)) {
                    Ok(att) => {
                        body.push_str(&link_of(&att));
                        body.push('\n');
                        n += 1;
                    }
                    Err(e) => toast_error(&format!("{}: {e}", logic::safe_name(&path))),
                }
            }
            if let Err(e) = app::with(|a| model::apply(&a.store, &id, &Input { body: Some(body), ..Default::default() }, true)) {
                toast_error(&e.text());
            }
            refresh_lists();
            // the agent's window shows it when it shows that agent's notes
            if pn(AGENT, |x| x.agent.as_deref() == Some(agent.as_str())).unwrap_or(false) {
                open(AGENT, &id, false, false);
            }
            crate::views::motion::toast_ok(&format!("Attached {n} file{} to the note \"{title}\"", if n == 1 { "" } else { "s" }));
        });
    });
}

fn sync_op(p: &str, op: &str) {
    flush(p);
    let Some(c) = cur(p) else { return };
    let r = app::with(|a| match op {
        "pull" => model::pull(&a.store, &c.id).map_err(|e| e.text()),
        _ => model::push(&a.store, &c.id, op == "push-force"),
    });
    match r {
        Ok(view) => {
            let file = s(&view["sync"], "file");
            pn(p, |x| x.cur = None);
            open(p, &c.id, true, false);
            toast(&if op == "pull" { format!("Loaded {file}") } else { format!("Wrote {file}") });
            refresh_lists();
        }
        Err(e) => toast_error(&e),
    }
}

// ---------- attachments ----------

fn pick_attachments(p: &str) {
    let Some(c) = cur(p) else { return };
    if c.sealed {
        return;
    }
    let paths = unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let title = cstr("Attach files");
        desc.parent = app::window();
        desc.title = title.as_ptr();
        desc.flags = R_FILE_DIALOG_MULTIPLE as u32;
        let first = text(crate::os::dialog::Rfile_dialog_open(&desc));
        let n = crate::os::dialog::Rfile_dialog_get_result_count();
        let mut v: Vec<String> = (0..n).map(|i| text(crate::os::dialog::Rfile_dialog_get_result(i))).filter(|s| !s.is_empty()).collect();
        if v.is_empty() && !first.is_empty() {
            v.push(first);
        }
        v
    };
    attach_paths(p, paths);
}

/// Copies files into the note (one after the other, off the UI thread) and puts a link to each in the text.
fn attach_paths(p: &str, paths: Vec<String>) {
    let Some(c) = cur(p) else { return };
    if c.sealed || paths.is_empty() {
        return;
    }
    let note_id = c.id.clone();
    let p = p.to_string();
    state(&p, &format!("Attaching {}…", logic::safe_name(&paths[0])), "dim");
    std::thread::spawn(move || {
        let total = paths.len();
        for (i, path) in paths.into_iter().enumerate() {
            let result = model::copy_attachment(&note_id, &path);
            let (p, note_id) = (p.clone(), note_id.clone());
            let last = i + 1 == total;
            rt::post(move || {
                match result.and_then(|att| app::with(|a| model::add_attachment(&a.store, &note_id, &att)).map(|_| att)) {
                    Ok(att) => {
                        let stored = app::with(|a| model::get(&a.store, &note_id)).ok();
                        let here = pn(&p, |x| {
                            let Some(cc) = x.cur.as_mut().filter(|cc| cc.id == note_id) else { return false };
                            if let Some(st) = &stored {
                                cc.note["attachments"] = st["attachments"].clone();
                            }
                            true
                        })
                        .unwrap_or(false);
                        if here {
                            render_atts(&p);
                            insert_link(&p, &att, true);
                        }
                        refresh_lists();
                    }
                    Err(e) => toast_error(&format!("{}: {e}", logic::safe_name(&path))),
                }
                if last && !pn(&p, |x| x.dirty).unwrap_or(false) {
                    state(&p, "Saved", "good");
                }
            });
        }
    });
}

/// A link to an attachment: on a line of its own where the cursor is (at the end of the note when the editor is not
/// being typed in), or at the cursor (Insert link).
/// The Markdown link of an attachment (an image is shown).
fn link_of(att: &Value) -> String {
    let kind = view_kind(&s(att, "type"));
    format!("{}[{}](att:{})", if kind == "image" { "!" } else { "" }, s(att, "name").replace(['[', ']'], ""), s(att, "id"))
}

fn insert_link(p: &str, att: &Value, own_line: bool) {
    let editor = w(p, "editor");
    let link = link_of(att);
    unsafe {
        if own_line && Rwidget_is_focused(editor) == 0 {
            let n = Rtext_editor_get_line_count(editor).max(1);
            let last = text(Rtext_editor_get_line(editor, n - 1));
            Rtext_editor_set_cursor(editor, n - 1, last.chars().count() as i32);
        }
        let (mut line, mut col) = (0, 0);
        Rtext_editor_get_cursor(editor, &mut line, &mut col);
        let cur_line = text(Rtext_editor_get_line(editor, line));
        let insert = if own_line { format!("{}{link}\n", if !cur_line.trim().is_empty() && col > 0 { "\n" } else { "" }) } else { link };
        Rtext_editor_insert_text(editor, cstr(&insert).as_ptr());
    }
    changed(p);
}

/// Opens an attachment with the program of the desktop: a copy under its own name, so the right program is picked.
fn open_attachment_external(file: &std::path::Path, name: &str) {
    let dir = std::env::temp_dir().join(format!("neximus-att-{}", std::process::id()));
    let _ = crate::os::fs::create_dir_all(&dir);
    let copy = dir.join(logic::safe_name(name));
    let target = if crate::os::fs::copy(file, &copy).is_ok() { copy } else { file.to_path_buf() };
    if let Err(e) = crate::desktop::open_external(&target.to_string_lossy()) {
        toast_error(&e);
    }
}

fn save_attachment_copy(note: &str, att: &Value) {
    let Some(file) = model::attachment_file(note, &s(att, "id")) else { return };
    let path = unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let title = cstr("Save a copy");
        let name = cstr(&s(att, "name"));
        desc.parent = app::window();
        desc.title = title.as_ptr();
        desc.file_name = name.as_ptr();
        text(crate::os::dialog::Rfile_dialog_save(&desc))
    };
    if path.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        let r = crate::os::fs::copy(&file, &path);
        rt::post(move || match r {
            Ok(_) => toast(&format!("Saved {path}")),
            Err(e) => toast_error(&e.to_string()),
        });
    });
}

fn view_attachment(p: &str, id: &str) {
    let Some(c) = cur(p) else { return };
    let Some(a) = c.note["attachments"].as_array().and_then(|l| l.iter().find(|a| a["id"].as_str() == Some(id))).cloned() else { return };
    let Some(file) = model::attachment_file(&c.id, id) else { return };
    let kind = view_kind(&s(&a, "type"));
    let exists = file.nx_exists();
    let body = if !exists {
        r#"<Label Class="bad" Text="The attachment file is missing."/>"#.to_string()
    } else {
        match kind {
            "image" => format!(r#"<Image Source="{}" Stretch="Fit" Height="380"/>"#, esc(&file.to_string_lossy())),
            "text" => r#"<TextEditor Name="ntd.text" ReadOnly="true" LineNumbers="true" Wrap="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Height="380"/>"#.to_string(),
            _ => r#"<VBox Spacing="8" Slot.Padding="0,30"><Label Text="&#xf15b;" TextSize="34" Class="muted" Slot.HAlign="Center"/><Label Class="dim" Wrap="true" TextAlign="Center" Text="This kind of file is shown by a program of the desktop." Slot.HAlign="Center"/><Button Text="Open with default app" Style="Primary" OnClicked="nt.att-open" Slot.HAlign="Center"/></VBox>"#.to_string(),
        }
    };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{wd}">
  <VBox Spacing="10">
    <WrapBox Spacing="8">
      <Label Text="{name}" TextSize="15"/>
      <Label Class="muted" Text="{size} · {media}" Slot.VAlign="Center"/>
    </WrapBox>
    {body}
    <WrapBox Spacing="6">
      <Button Name="ntd.insert" Text="Insert link" OnClicked="nt.dlg:1"/>
      <Button Text="Open with default app" OnClicked="nt.att-open"/>
      <Button Text="Save a copy…" OnClicked="nt.att-save"/>
      <Button Name="ntd.delete" Text="Delete" Class="danger" OnClicked="nt.att-delete"/>
      <Button Text="Close" Style="Primary" OnClicked="nt.dlg:0"/>
    </WrapBox>
  </VBox>
</Border>"#,
        wd = dialog_width(820),
        name = esc(&s(&a, "name")),
        size = esc(&format_bytes(a["size"].as_u64().unwrap_or(0))),
        media = esc(&s(&a, "type")),
    );
    let content = widget_from_xml(&xml);
    enable(find(content, "ntd.insert"), !c.sealed);
    if kind == "text" && exists {
        let mut t = crate::os::fs::read(&file).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_else(|e| e.to_string());
        if t.chars().count() > 2_000_000 {
            t = t.chars().take(2_000_000).collect::<String>() + "\n\n… (cut off: save a copy to see all)";
        }
        unsafe { Rtext_editor_set_text(find(content, "ntd.text"), cstr(&t).as_ptr()) };
    }
    DLG.with(|d| {
        let mut d = d.borrow_mut();
        d.panel = p.to_string();
        d.note = c.id.clone();
        d.att = a.clone();
        d.armed = false;
        d.content = content;
    });
    let result = run_own(content);
    DLG.with(|d| d.borrow_mut().content = R_INVALID_ID);
    match result {
        1 => insert_link(p, &a, false),
        3 => match app::with(|x| model::remove_attachment(&x.store, &c.id, id)) {
            Ok(()) => {
                pn(p, |x| {
                    if let Some(l) = x.cur.as_mut().filter(|cc| cc.id == c.id).and_then(|cc| cc.note["attachments"].as_array_mut()) {
                        l.retain(|x| x["id"].as_str() != Some(id));
                    }
                });
                render_atts(p);
                render_preview(p);
                refresh_lists();
                toast(&format!("{} deleted. Links to it in the text no longer work.", s(&a, "name")));
            }
            Err(e) => toast_error(&e),
        },
        _ => {}
    }
}

// ---------- versions ----------

fn reason_text(r: &str) -> &str {
    match r {
        "edit" => "before editing",
        "manual" => "saved by hand",
        "restore" => "before a restore",
        "pull" => "before reading the file",
        "lock" => "before locking",
        other => other,
    }
}

fn fill_versions(content: Rid) {
    let note = DLG.with(|d| d.borrow().note.clone());
    let versions = model::versions::list(&note, logic::VERSIONS_KEEP);
    let list = find(content, "ntv.list");
    unsafe { Rlist_view_clear_items(list) };
    if versions.is_empty() {
        unsafe { Rlist_view_add_item(list, cstr("No earlier versions yet.").as_ptr()) };
    }
    for v in &versions {
        let locked = !s(&v.data, "bodyEnc").is_empty();
        let size = if locked { String::new() } else { format!(" · {} chars", s(&v.data, "body").chars().count()) };
        let line = format!("{} · {}{}{} — {}", local_time(v.at, true), reason_text(&s(&v.data, "reason")), size, if locked { " · locked" } else { "" }, s(&v.data, "title"));
        unsafe { Rlist_view_add_item(list, cstr(&line).as_ptr()) };
    }
    DLG.with(|d| {
        let mut d = d.borrow_mut();
        d.versions = versions.iter().map(|v| v.id).collect();
        d.picked = None;
    });
    ui::set_text(find(content, "ntv.view"), "*Pick a version to see it.*");
    enable(find(content, "ntv.restore"), false);
}

fn version_save_now() {
    let (p, note, content) = DLG.with(|d| (d.borrow().panel.clone(), d.borrow().note.clone(), d.borrow().content));
    flush(&p);
    match app::with(|a| model::save_version(&a.store, &note)) {
        Ok(()) => {
            toast("Version saved");
            if content != R_INVALID_ID {
                fill_versions(content);
            }
            refresh_cur(&p);
        }
        Err(e) => toast_error(&e),
    }
}

fn open_versions(p: &str) {
    let Some(c) = cur(p) else { return };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{}" Height="540">
  <VBox Spacing="10">
    <Label Text="History" TextSize="16"/>
    <Label Class="dim" Wrap="true" Text="A version is kept when you start editing after a pause, before a restore or a file is read, and whenever you click Save a version now. The newest 50 are kept."/>
    <Splitter MinPaneSize="140" Slot.Fill="1">
      <ListView Name="ntv.list" Slot.Fill="0.42"/>
      <ScrollBox Slot.Fill="0.58"><Label Name="ntv.view" Markdown="true" Wrap="true" Text="" Slot.Padding="10,6"/></ScrollBox>
    </Splitter>
    <WrapBox Spacing="8">
      <Button Text="Save a version now" OnClicked="nt.vsave"/>
      <Button Text="Close" OnClicked="nt.dlg:0"/>
      <Button Name="ntv.restore" Text="Restore this version" Style="Primary" OnClicked="nt.dlg:1"/>
    </WrapBox>
  </VBox>
</Border>"#,
        dialog_width(820)
    );
    let content = widget_from_xml(&xml);
    DLG.with(|d| {
        let mut d = d.borrow_mut();
        d.panel = p.to_string();
        d.note = c.id.clone();
        d.content = content;
        d.picked = None;
    });
    fill_versions(content);
    let note_id = c.id.clone();
    crate::views::on_list_select(find(content, "ntv.list"), move |i| {
        let Some(vid) = DLG.with(|d| d.borrow().versions.get(i.max(0) as usize).copied()) else { return };
        let content = DLG.with(|d| d.borrow().content);
        match model::version_text(&note_id, vid) {
            Ok((v, body)) => {
                ui::set_text(find(content, "ntv.view"), &format!("# {}\n\n{}", s(&v.data, "title"), body));
                enable(find(content, "ntv.restore"), true);
                DLG.with(|d| d.borrow_mut().picked = Some(vid));
            }
            Err(e) => toast_error(&e),
        }
    });
    let result = run_own(content);
    let picked = DLG.with(|d| {
        let mut d = d.borrow_mut();
        d.content = R_INVALID_ID;
        d.picked.take()
    });
    if result != 1 {
        return;
    }
    let Some(vid) = picked else { return };
    flush(p);
    match app::with(|a| model::restore_version(&a.store, &c.id, vid)) {
        Ok(_) => {
            pn(p, |x| x.cur = None);
            open(p, &c.id, true, false);
            refresh_lists();
            toast("Restored. What the note held before is kept in its history.");
        }
        Err(e) => toast_error(&e.text()),
    }
}

// ---------- a file in the agent folder ----------

fn open_sync(p: &str) {
    let Some(c) = cur(p) else { return };
    let n = &c.note;
    let folder = app::with(|a| a.agent(&s(n, "agentId"))).map(|a| a.folder()).unwrap_or_else(|| "the agent folder".into());
    let file = s(&n["sync"], "file");
    let locked = n["locked"].as_bool() == Some(true);
    let now_line = if file.is_empty() {
        String::new()
    } else {
        let path = c.file.as_ref().map(|f| f.0.clone()).unwrap_or(file.clone());
        let at = s(&n["sync"], "at");
        format!(
            r#"<Label Class="muted" Wrap="true" Text="Now: {}{}{}"/>"#,
            esc(&path),
            if at.is_empty() { String::new() } else { format!(" · last written {}", esc(&logic::ago(now_ms(), &at))) },
            if c.file.as_ref().is_some_and(|f| !f.1) { " · the file does not exist (yet)" } else { "" }
        )
    };
    let quick: String = ["NOTES.md", "CLAUDE.md", "AGENTS.md", "GEMINI.md", "docs/notes.md"].iter().map(|f| format!(r#"<Button Text="{f}" Style="Flat" OnClicked="nt.sync-pick:{f}"/>"#)).collect();
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{wd}">
  <VBox Spacing="10">
    <Label Text="Keep as a file" TextSize="16"/>
    <Label Class="dim" Wrap="true" Text="Every change of this note is written to a file in {folder}, so the agent can read it. Use CLAUDE.md (Claude Code), AGENTS.md (Codex) or GEMINI.md (Gemini CLI) to give it to the agent as instructions. A file with other text is never overwritten without asking."/>
    <Label Text="File in the agent folder"/>
    <TextInput Name="nts.file" Text="{value}" Placeholder="NOTES.md"/>
    <WrapBox Spacing="4">{quick}</WrapBox>
    {now_line}
    {locked_line}
    <WrapBox Spacing="8">
      {off}
      <Button Text="Cancel" OnClicked="nt.dlg:0"/>
      <Button Name="nts.ok" Text="{ok}" Style="Primary" OnClicked="nt.dlg:1"/>
    </WrapBox>
  </VBox>
</Border>"#,
        wd = dialog_width(560),
        folder = esc(&folder),
        value = esc(if file.is_empty() { "NOTES.md" } else { &file }),
        locked_line = if locked { r#"<Label Class="bad" Text="A locked note is not written to a file. Unlock it first."/>"# } else { "" },
        off = if file.is_empty() { "" } else { r#"<Button Text="Stop writing the file" Class="danger" OnClicked="nt.dlg:2"/>"# },
        ok = if file.is_empty() { "Write the file" } else { "Save" },
    );
    let content = widget_from_xml(&xml);
    enable(find(content, "nts.ok"), !locked);
    DLG.with(|d| {
        let mut d = d.borrow_mut();
        d.panel = p.to_string();
        d.note = c.id.clone();
        d.content = content;
    });
    let input = find(content, "nts.file");
    ui::on_text_committed(input, |_| {
        let d = OWN_DIALOG.with(|d| d.get());
        if d != R_INVALID_ID {
            unsafe { Rdialog_close(d, 1) };
        }
    });
    let result = run_own(content);
    let value = ui::input_text(input);
    DLG.with(|d| d.borrow_mut().content = R_INVALID_ID);
    if result != 1 && result != 2 || (result == 1 && locked) {
        return;
    }
    let off = result == 2;
    match app::with(|a| model::set_sync(&a.store, &c.id, if off { "" } else { &value })) {
        Ok(view) => {
            let file = app::with(|a| model::file_state(&a.store, &view));
            pn(p, |x| {
                if let Some(cc) = x.cur.as_mut().filter(|cc| cc.id == c.id) {
                    cc.note["sync"] = view["sync"].clone();
                    cc.note["updatedAt"] = view["updatedAt"].clone();
                    cc.file = file;
                }
            });
            render_bar(p);
            render_banner(p);
            refresh_lists();
            let sync = &view["sync"];
            if off {
                toast("The note is no longer written to a file (the file stays).");
            } else if sync["conflict"].as_bool() == Some(true) {
                toast(&format!("{} already has other text: choose which to keep.", s(sync, "file")));
            } else if !s(sync, "error").is_empty() {
                toast_error(&s(sync, "error"));
            } else {
                toast(&format!("Written to {}", s(sync, "file")));
            }
        }
        Err(e) => toast_error(&e),
    }
}
