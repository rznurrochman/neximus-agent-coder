//! One repository in the Git menu, GitKraken-like (legacy/public/js/gitk/view.js): branches, remotes, pull
//! requests, tags and stashes on the left, the commit graph in the middle, and on the right either the working-tree
//! changes (stage files, hunks or lines, commit, amend) or the selected commit. Diffs, file history, blame, the
//! conflict editor and pull requests open over the graph (overlay.rs); the dialogs are in dialogs.rs. The same view
//! is the Git tab of an agent's window.
//!
//! Several views can be open at once (tabs of the menu, the agent window): each has a number, its actions carry it
//! (`gitk.tb:3|fetch`) and its widgets are looked up inside its own root.
use super::graph;
use super::rows::{self, at, from_right, ld, rgba, Cell, Click, Col, DropAt, Line, RowView, AFTER, END};
use super::*;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::{toast, toast_error};
use raven::*;
use serde_json::{json, Value};
use std::any::Any;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

pub const POLL_SECS: u32 = 8;
const PREFS_KEY: &str = "nativeGitMenu";

// ---------- what is remembered (legacy kept it in the browser's localStorage) ----------

#[derive(Clone, Debug, Default)]
pub struct Prefs {
    pub side_closed: bool,
    pub split: bool,
    pub collapsed: HashSet<String>,
    pub pull: HashMap<String, String>,
    pub tabs: Vec<String>,
    pub active: Option<String>,
}

thread_local! {
    static PREFS: RefCell<Option<Prefs>> = const { RefCell::new(None) };
    static VIEWS: RefCell<HashMap<u32, Rc<RefCell<View>>>> = RefCell::new(HashMap::new());
    static NEXT: std::cell::Cell<u32> = const { std::cell::Cell::new(1) };
    static CALLBACKS: RefCell<HashMap<u64, Box<dyn FnOnce(Box<dyn Any + Send>)>>> = RefCell::new(HashMap::new());
    static TICKET: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
    static WIRED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub fn prefs() -> Prefs {
    PREFS.with(|p| {
        if p.borrow().is_none() {
            let v = crate::app::with(|a| a.store.setting(PREFS_KEY)).unwrap_or(Value::Null);
            let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect::<Vec<_>>()).unwrap_or_default();
            let pull = v["pull"].as_object().map(|o| o.iter().filter_map(|(k, x)| x.as_str().map(|s| (k.clone(), s.to_string()))).collect()).unwrap_or_default();
            *p.borrow_mut() = Some(Prefs {
                side_closed: v["sideClosed"].as_bool().unwrap_or(false),
                split: v["diffMode"].as_str() == Some("split"),
                collapsed: list("collapsed").into_iter().collect(),
                pull,
                tabs: list("tabs"),
                active: v["active"].as_str().map(String::from),
            });
        }
        p.borrow().clone().unwrap_or_default()
    })
}

pub fn set_prefs(f: impl FnOnce(&mut Prefs)) {
    let mut p = prefs();
    f(&mut p);
    let v = json!({
        "sideClosed": p.side_closed,
        "diffMode": if p.split { "split" } else { "unified" },
        "collapsed": p.collapsed.iter().collect::<Vec<_>>(),
        "pull": p.pull,
        "tabs": p.tabs,
        "active": p.active,
    });
    crate::app::with(|a| a.store.set_setting(PREFS_KEY, &v));
    PREFS.with(|x| *x.borrow_mut() = Some(p));
}

// ---------- work off the UI thread ----------

/// Runs `work` in a thread, then `done` with its result on the UI thread.
pub fn bg<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    let ticket = TICKET.with(|t| {
        let n = t.get();
        t.set(n + 1);
        n
    });
    CALLBACKS.with(|c| c.borrow_mut().insert(ticket, Box::new(move |any: Box<dyn Any + Send>| done(*any.downcast::<T>().expect("bg type")))));
    std::thread::spawn(move || {
        let r = work();
        let boxed: Box<dyn Any + Send> = Box::new(r);
        rt::post(move || {
            if let Some(f) = CALLBACKS.with(|c| c.borrow_mut().remove(&ticket)) {
                f(boxed);
            }
        });
    });
}

// ---------- the state of one view ----------

#[derive(Clone, Debug, PartialEq)]
pub enum SideItem {
    Section(String),
    Local(String),
    Remote(String),
    RemoteName(String),
    Tag(String),
    Stash(String),
    Pr(u64),
}

#[derive(Clone, Debug, Default)]
pub struct FileRef {
    pub path: String,
    pub from: String,
    pub sha: String,
    pub staged: bool,
    pub conflict: bool,
}

#[derive(Clone, Debug)]
pub enum Pulls {
    Loading,
    Error(String),
    List { remote: String, slug: (String, String), pulls: Vec<github::Pull> },
}

/// A command picked in a context menu or the detail panel.
#[derive(Clone, Debug)]
pub enum Cmd {
    Checkout { name: String, remote: Option<String>, detach: bool },
    NewBranch(String),
    NewTag(String),
    CherryPick(String),
    Revert(String),
    Reset(String, &'static str),
    RebaseI(String),
    Copy(String, &'static str),
    Merge(String),
    MergeInto { src: String, target: String, checkout: bool },
    RebaseOnto { target: String, onto: String },
    DropMenu { src: String, target: String },
    Push { branch: String, force: bool },
    Pull(Option<String>),
    PullMode(String),
    Fetch(Option<String>),
    PushAllTags,
    Upstream(String),
    NewPr(String),
    Rename(String),
    DeleteBranch(String),
    DeleteRemoteBranch(String),
    PushTag(String),
    DeleteTag(String),
    DeleteRemoteTag(String),
    Stash(&'static str, String),
    Diff(FileRef),
    History(String),
    Blame(String, String),
    Resolve(String),
    ResolveSide(String, &'static str),
    Stage(String),
    Unstage(String),
    Discard(String),
    RemoveRemote(String),
    Select(String),
}

pub struct View {
    pub root: Rid,
    pub target: Target,
    pub key: String,
    pub name: String,
    pub state: Option<State>,
    pub commits: Vec<LogCommit>,
    pub more: bool,
    pub selected: Option<String>,
    pub detail: Option<CommitDetail>,
    pub overlay: super::overlay::Overlay,
    pub busy: i32,
    pub visible: bool,
    pub sig: String,
    pub files_sig: String,
    pub search: String,
    pub side_open: bool,
    pub mobile: Option<&'static str>,
    pub pulls: Option<Pulls>,
    pub amend: bool,
    pub summary: String,
    pub body: String,
    pub side_items: HashMap<Rid, SideItem>,
    pub graph: Rc<RowView>,
    pub rows: Vec<String>,
    pub pills: Vec<(String, String)>,
    pub files: Vec<FileRef>,
    pub menu: Vec<Cmd>,
    pub loading: bool,
    pub again: Option<bool>,
    pub width: f32,
    pub tick: u32,
    pub filter: String,
    pub setting_body: bool,
    /// which branches are merged, for the bulk deletes (loaded when they need it: gitkit/manage.rs)
    pub merge: Option<super::bulk::MergeInfo>,
}

pub fn get(id: u32) -> Option<Rc<RefCell<View>>> {
    VIEWS.with(|v| v.borrow().get(&id).cloned())
}

/// Runs `f` with the view; None when it is gone or already in use (a callback fired by our own change).
pub fn with<R>(id: u32, f: impl FnOnce(&mut View) -> R) -> Option<R> {
    let v = get(id)?;
    let mut guard = v.try_borrow_mut().ok()?;
    if unsafe { Rwidget_is_valid(guard.root) } == 0 {
        // its widgets are gone (the tab was closed, the app is shutting down)
        drop(guard);
        VIEWS.with(|x| x.borrow_mut().remove(&id));
        return None;
    }
    Some(f(&mut guard))
}

/// Whether the view still has its widgets.
pub fn live(id: u32) -> bool {
    match get(id) {
        Some(v) => v.try_borrow().map(|x| unsafe { Rwidget_is_valid(x.root) } != 0).unwrap_or(true),
        None => false,
    }
}

/// `bg` for a view: `done` only runs while the view is still there.
pub fn bg_v<T: Send + 'static>(id: u32, work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    bg(work, move |r| {
        if live(id) {
            done(r)
        }
    });
}

pub fn w(id: u32, name: &str) -> Rid {
    with(id, |v| find(v.root, name)).unwrap_or(R_INVALID_ID)
}

pub fn target(id: u32) -> Option<Target> {
    with(id, |v| v.target.clone())
}

// ---------- making one ----------

/// Builds a view of `target` into `parent`; returns its number.
pub fn create(parent: Rid, target: Target, key: &str, name: &str, _embedded: bool) -> u32 {
    wire();
    let id = NEXT.with(|n| {
        let x = n.get();
        n.set(x + 1);
        x
    });
    let xml = crate::os::fs::read_to_string(crate::ui_dir().join("git-view.xml")).unwrap_or_default().replace("{V}", &id.to_string());
    let root = widget_from_xml(&xml);
    unsafe { Rwidget_add_child(parent, root) };
    let graph = RowView::new(find(root, "gv.graph"), graph::ROW_H);
    let p = prefs();
    let view = View {
        root,
        target,
        key: key.to_string(),
        name: name.to_string(),
        state: None,
        commits: Vec::new(),
        more: false,
        selected: None,
        detail: None,
        overlay: super::overlay::Overlay::None,
        busy: 0,
        visible: false,
        sig: String::new(),
        files_sig: String::new(),
        search: String::new(),
        side_open: !p.side_closed,
        mobile: None,
        pulls: None,
        amend: false,
        summary: String::new(),
        body: String::new(),
        side_items: HashMap::new(),
        graph: graph.clone(),
        rows: Vec::new(),
        pills: Vec::new(),
        files: Vec::new(),
        menu: Vec::new(),
        loading: false,
        again: None,
        width: 0.0,
        tick: 0,
        filter: String::new(),
        setting_body: false,
        merge: None,
    };
    VIEWS.with(|v| v.borrow_mut().insert(id, Rc::new(RefCell::new(view))));
    super::manage::register(id);
    ui::set_text(find(root, "gv.repo"), name);
    graph.set_empty("Loading…");
    graph.on_click(move |c| graph_click(id, c));
    graph.on_drag(move |row, cell| pill_drag(id, row, cell));
    graph.on_drop(move |d| graph_drop(id, d));
    graph.on_resize(move |_| layout_class(id));
    graph.on_key(move |key, _| {
        if key == R_KEY_ESCAPE {
            super::overlay::close(id);
            return true;
        }
        false
    });
    let tree = find(root, "gv.tree");
    ui::on_tree_select(tree, move |item| side_select(id, item));
    ui::on_tree_activate(tree, move |item| side_activate(id, item));
    ui::on_tree_context(tree, move |item, x, y| side_context(id, item, x, y));
    unsafe { Rtree_view_set_drag_type(tree, cstr("gittree").as_ptr()) };
    side_drop(id, tree);
    ui::on_text_changed(find(root, "gv.search"), move |t| {
        with(id, |v| v.search = t.trim().to_lowercase());
        render_graph(id);
    });
    ui::on_text_committed(find(root, "gv.search"), move |_| next_match(id, 1));
    ui::on_text_changed(find(root, "gv.filter"), move |t| {
        with(id, |v| v.filter = t.trim().to_lowercase());
        render_side(id);
    });
    let summary = find(root, "gv.summary");
    ui::on_text_changed(summary, move |t| {
        with(id, |v| v.summary = t.clone());
        let left = 72 - t.chars().count() as i32;
        let c = w(id, "gv.count");
        ui::set_text(c, &if t.is_empty() { String::new() } else { left.to_string() });
        ui::set_attr(c, "Class", if left < 0 { "bad" } else { "muted" });
    });
    let ctrl_enter = move |e: &REvent| {
        if e.type_ == R_EVENT_KEY_DOWN && e.key == R_KEY_ENTER && e.modifiers & (R_MOD_CTRL as u32) != 0 {
            rt::later(0.0, move || commit_now(id));
            return true;
        }
        false
    };
    rows::on_event(summary, ctrl_enter);
    let body = find(root, "gv.body");
    ui::on_editor_changed(body, move || {
        let text = ui::editor_text(w(id, "gv.body"));
        with(id, |v| {
            if !v.setting_body {
                v.body = text;
            }
        });
    });
    rows::on_event(body, ctrl_enter);
    ui::on_check(find(root, "gv.amend"), move |on| amend_toggled(id, on));
    apply_side(id);
    // every second: the layout for the width; every few seconds: what changed on disk
    rt::every(1.0, move || {
        if get(id).is_none() {
            return false;
        }
        layout_class(id);
        let poll = with(id, |v| {
            v.tick += 1;
            v.visible && v.busy == 0 && v.tick % POLL_SECS == 0 && is_shown(v.root)
        })
        .unwrap_or(false);
        if poll {
            refresh(id, false, true);
        }
        true
    });
    id
}

/// Whether a widget is on screen: it and its parents are visible, and it is in the open tab of each TabView.
pub fn is_shown(widget: Rid) -> bool {
    let mut w = widget;
    unsafe {
        while w != R_INVALID_ID && Rwidget_is_valid(w) != 0 {
            if Rwidget_get_visibility(w) != R_VISIBLE {
                return false;
            }
            let parent = Rwidget_get_parent(w);
            if parent == R_INVALID_ID {
                break;
            }
            match Rwidget_get_type(parent) {
                R_WIDGET_TAB_VIEW => {
                    let active = Rtab_view_get_active(parent);
                    if active < 0 || Rtab_view_get_tab(parent, active) != w {
                        return false;
                    }
                }
                R_WIDGET_SWITCHER => {
                    let i = Rswitcher_get_index(parent);
                    if Rwidget_get_child(parent, i) != w {
                        return false;
                    }
                }
                _ => {}
            }
            w = parent;
        }
    }
    true
}

pub fn show(id: u32) {
    let first = with(id, |v| {
        v.visible = true;
        v.commits.is_empty()
    });
    if let Some(first) = first {
        refresh(id, first, false);
    }
}

pub fn hide(id: u32) {
    with(id, |v| v.visible = false);
}

pub fn destroy(id: u32) {
    let root = with(id, |v| v.root);
    VIEWS.with(|v| v.borrow_mut().remove(&id));
    if let Some(r) = root {
        if unsafe { Rwidget_is_valid(r) } != 0 {
            unsafe { Rwidget_destroy(r) };
        }
    }
}

pub fn root(id: u32) -> Rid {
    with(id, |v| v.root).unwrap_or(R_INVALID_ID)
}

pub fn set_name(id: u32, name: &str) {
    with(id, |v| v.name = name.to_string());
    ui::set_text(w(id, "gv.repo"), name);
}

#[allow(dead_code)] // called through gitmenu::show_for_folder, once the agent window uses it
/// Points the view at another folder (the agent window shows one agent at a time).
pub fn retarget(id: u32, target: Target, key: &str, name: &str) {
    let same = with(id, |v| v.target.folder == target.folder && v.target.run_as == target.run_as).unwrap_or(true);
    set_name(id, name);
    if same {
        return refresh(id, false, false);
    }
    with(id, |v| {
        v.target = target;
        v.key = key.to_string();
        v.state = None;
        v.commits.clear();
        v.more = false;
        v.selected = None;
        v.detail = None;
        v.sig.clear();
        v.files_sig.clear();
        v.pulls = None;
        v.amend = false;
        v.summary.clear();
        v.body.clear();
    });
    super::overlay::close(id);
    ui::set_input_text(w(id, "gv.summary"), "");
    set_body_text(id, "");
    if let Some(g) = with(id, |v| v.graph.clone()) {
        g.set_lines(Vec::new());
        g.set_empty("Loading…");
    }
    refresh(id, true, false);
}

// ---------- loading ----------

pub fn spin(id: u32, delta: i32) {
    if !live(id) {
        return;
    }
    let busy = with(id, |v| {
        v.busy = (v.busy + delta).max(0);
        v.busy
    })
    .unwrap_or(0);
    ui::set_text(w(id, "gv.spin"), if busy > 0 { "\u{f110} working…" } else { "" });
}

/// Reads the state again (and the log when asked or when a ref moved). `quiet`: no spinner, no error toast.
pub fn refresh(id: u32, log: bool, quiet: bool) {
    let Some((t, n, sig, loading)) = with(id, |v| (v.target.clone(), v.commits.len(), v.sig.clone(), v.loading)) else { return };
    if loading {
        with(id, |v| v.again = Some(v.again.unwrap_or(false) || log));
        return;
    }
    with(id, |v| v.loading = true);
    if !quiet {
        spin(id, 1);
    }
    bg_v(
        id,
        move || -> R<(State, Option<(Vec<LogCommit>, bool)>)> {
            let st = state(&t)?;
            let changed = st.signature() != sig;
            let commits = if st.status.repo && (log || changed) { Some(super::log(&t, 0, n.max(LOG_PAGE))?) } else { None };
            Ok((st, commits))
        },
        move |r| {
            if !quiet {
                spin(id, -1);
            }
            let again = with(id, |v| {
                v.loading = false;
                v.again.take()
            })
            .flatten();
            match r {
                Ok((st, commits)) => apply_state(id, st, commits, quiet),
                Err(Fail::Sudo(m)) => {
                    if !quiet && crate::sudo::ask(&m) {
                        refresh(id, log, quiet);
                    }
                }
                Err(Fail::Msg(m)) => {
                    if !quiet {
                        toast_error(&m);
                    }
                }
            }
            if let Some(log) = again {
                refresh(id, log, true);
            }
        },
    );
}

fn files_signature(st: &State) -> String {
    format!("{:?}|{:?}", st.status.files, st.operation)
}

fn apply_state(id: u32, st: State, commits: Option<(Vec<LogCommit>, bool)>, quiet: bool) {
    let Some((changed, files_changed)) = with(id, |v| {
        let sig = st.signature();
        let fsig = files_signature(&st);
        let changed = sig != v.sig;
        let files_changed = fsig != v.files_sig;
        v.sig = sig;
        v.files_sig = fsig;
        if let Some((c, more)) = commits {
            v.commits = c;
            v.more = more;
        }
        v.state = Some(st);
        (changed, files_changed)
    }) else {
        return;
    };
    let repo = with(id, |v| v.state.as_ref().is_some_and(|s| s.status.repo)).unwrap_or(false);
    if !repo {
        return render_empty(id);
    }
    ui::visible(w(id, "gv.empty"), false);
    ui::visible(w(id, "gv.split"), true);
    if !quiet || changed || files_changed {
        render(id);
    }
    if changed {
        super::manage::state_changed(id);
    }
    let wip_diff = with(id, |v| v.selected.as_deref() == Some("WIP") && super::overlay::is_wip_diff(&v.overlay)).unwrap_or(false);
    if files_changed && wip_diff {
        super::overlay::reload_diff(id);
    }
    maybe_load_pulls(id);
}

pub fn load_more(id: u32) {
    let Some((t, n)) = with(id, |v| (v.target.clone(), v.commits.len())) else { return };
    spin(id, 1);
    bg_v(
        id,
        move || super::log(&t, n, LOG_PAGE),
        move |r| {
            spin(id, -1);
            match r {
                Ok((c, more)) => {
                    with(id, |v| {
                        v.commits.extend(c);
                        v.more = more;
                    });
                    render_graph(id);
                }
                Err(e) => toast_error(&e.to_string()),
            }
        },
    );
}

/// The work of an action, run again after the sudo password was typed.
pub type Work = Arc<dyn Fn(&Target) -> R<Done> + Send + Sync>;

#[derive(Default, Clone)]
pub struct ActOpts {
    pub done: String,
    pub quiet: bool,
}

thread_local! {
    /// the button of the bar that started the next action (it turns into a spinner until the action ends)
    static BUSY_NEXT: RefCell<Option<(&'static str, &'static str)>> = const { RefCell::new(None) };
}

/// Runs `cmd` with `button` (a name in the bar) busy while it works.
pub fn run_busy(id: u32, cmd: Cmd, button: &'static str, working: &'static str) {
    BUSY_NEXT.with(|b| *b.borrow_mut() = Some((button, working)));
    run(id, cmd);
    // (a confirmation that was refused leaves it unused)
    BUSY_NEXT.with(|b| b.borrow_mut().take());
}

/// Runs an action off the UI thread; its output goes to a toast, then everything is read again. `then` runs after
/// a success (with the result), on the UI thread.
pub fn act(id: u32, opts: ActOpts, work: Work, then: Option<Box<dyn FnOnce(&Done)>>) {
    let Some(t) = target(id) else { return };
    spin(id, 1);
    let busy = BUSY_NEXT.with(|b| b.borrow_mut().take()).map(|(name, text)| crate::views::motion::busy(w(id, name), text));
    let w2 = work.clone();
    bg_v(
        id,
        move || w2(&t),
        move |r| {
            spin(id, -1);
            if let Some(b) = busy {
                b.done(matches!(&r, Ok(d) if !d.conflicts));
            }
            match r {
                Ok(done) => {
                    if done.conflicts {
                        toast_error("Stopped for conflicts: resolve them on the right, then Continue.");
                        select(id, Some("WIP".into()));
                    } else if !opts.quiet {
                        let text = if opts.done.is_empty() {
                            let lines: Vec<&str> = done.output.trim().lines().collect();
                            lines[lines.len().saturating_sub(2)..].join(" ")
                        } else {
                            opts.done.clone()
                        };
                        if !text.is_empty() {
                            let t: String = text.chars().take(220).collect();
                            toast(&if text.chars().count() > 220 { format!("{t}…") } else { t });
                        }
                    }
                    refresh(id, true, true);
                    if let Some(f) = then {
                        f(&done);
                    }
                }
                Err(Fail::Sudo(m)) => {
                    if crate::sudo::ask(&m) {
                        act(id, opts, work, then);
                    }
                }
                Err(Fail::Msg(m)) => toast_error(&m),
            }
        },
    );
}

/// `act` for the commands that return plain output.
pub fn act_s(id: u32, opts: ActOpts, f: impl Fn(&Target) -> R<String> + Send + Sync + 'static) {
    act(id, opts, Arc::new(move |t| f(t).map(Done::from)), None);
}

pub fn act_d(id: u32, opts: ActOpts, f: impl Fn(&Target) -> R<Done> + Send + Sync + 'static) {
    act(id, opts, Arc::new(f), None);
}

pub fn quiet() -> ActOpts {
    ActOpts { quiet: true, ..Default::default() }
}

pub fn done(text: &str) -> ActOpts {
    ActOpts { done: text.to_string(), quiet: false }
}

// ---------- rendering ----------

fn render_empty(id: u32) {
    ui::visible(w(id, "gv.split"), false);
    ui::visible(w(id, "gv.empty"), true);
    ui::visible(w(id, "gv.opbar"), false);
    ui::set_text(w(id, "gv.on"), "");
    ui::set_text(w(id, "gv.ahead"), "");
    ui::set_text(w(id, "gv.behind"), "");
}

pub fn render(id: u32) {
    if !with(id, |v| v.state.as_ref().is_some_and(|s| s.status.repo)).unwrap_or(false) {
        return;
    }
    render_bar(id);
    render_side(id);
    render_graph(id);
    render_detail(id);
}

pub fn pull_mode(id: u32) -> String {
    let key = with(id, |v| v.key.clone()).unwrap_or_default();
    prefs().pull.get(&key).cloned().unwrap_or_else(|| "ff".into())
}

fn render_bar(id: u32) {
    let Some(st) = with(id, |v| v.state.clone()).flatten() else { return };
    let s = &st.status;
    match &s.branch {
        Some(b) => ui::set_text(w(id, "gv.on"), &format!("\u{f126} {b}")),
        None => ui::set_text(w(id, "gv.on"), &format!("detached at {}", s.head.clone().unwrap_or_default())),
    }
    ui::set_text(w(id, "gv.ahead"), &if s.ahead > 0 { format!("↑{}", s.ahead) } else { String::new() });
    let behind = w(id, "gv.behind");
    ui::set_text(behind, &if s.behind > 0 { format!("↓{}", s.behind) } else { String::new() });
    let (r, g, b, a) = ld(0x015a8f, 0x7cc4ff).rgba();
    unsafe { Rlabel_set_color(behind, r, g, b, a) };
    unsafe { Rwidget_set_enabled(w(id, "gv.pop"), (!st.stashes.is_empty()) as i32) };
    let mode = pull_mode(id);
    ui::set_attr(w(id, "gv.pull"), "Tooltip", &format!("Pull ({})", match mode.as_str() { "merge" => "merge", "rebase" => "rebase", _ => "fast-forward only" }));
    let conflicts = s.files.iter().filter(|f| f.conflict).count();
    let bar = w(id, "gv.opbar");
    if st.operation.is_some() || conflicts > 0 {
        let op = st.operation.clone().unwrap_or_default();
        let label = match op.as_str() { "merge" => "Merge", "rebase" => "Rebase", "cherry-pick" => "Cherry-pick", "revert" => "Revert", _ => "Conflicts" };
        ui::visible(bar, true);
        ui::set_text(w(id, "gv.op-title"), &if op.is_empty() { "Unresolved conflicts".into() } else { format!("{label} in progress") });
        ui::set_text(w(id, "gv.op-text"), &if conflicts > 0 { format!("{conflicts} conflicted file{}: resolve them in the Changes panel.", if conflicts == 1 { "" } else { "s" }) } else { "No conflicts left.".into() });
        ui::visible(w(id, "gv.op-continue"), !op.is_empty());
        unsafe { Rwidget_set_enabled(w(id, "gv.op-continue"), (conflicts == 0) as i32) };
        ui::visible(w(id, "gv.op-skip"), !op.is_empty() && op != "merge");
        ui::visible(w(id, "gv.op-abort"), !op.is_empty());
    } else {
        ui::visible(bar, false);
    }
}

// ---------- left: branches, remotes, pull requests, tags, stashes ----------

fn section_title(title: &str, count: Option<usize>) -> String {
    match count {
        Some(n) => format!("{title}  {n}"),
        None => title.to_string(),
    }
}

pub fn render_side(id: u32) {
    let Some((st, filter, pulls, old)) = with(id, |v| (v.state.clone(), v.filter.clone(), v.pulls.clone(), v.side_items.clone())) else { return };
    let Some(st) = st else { return };
    let tree = w(id, "gv.tree");
    // the sections keep their open / closed state
    let mut collapsed = prefs().collapsed;
    for (item, si) in &old {
        if let SideItem::Section(key) = si {
            if unsafe { Rwidget_is_valid(*item) } != 0 {
                if unsafe { Rtree_item_is_expanded(*item) } != 0 {
                    collapsed.remove(key);
                } else {
                    collapsed.insert(key.clone());
                }
            }
        }
    }
    if collapsed != prefs().collapsed {
        set_prefs(|p| p.collapsed = collapsed.clone());
    }
    let mut items: HashMap<Rid, SideItem> = HashMap::new();
    let matches = |name: &str| filter.is_empty() || name.to_lowercase().contains(&filter);
    unsafe { Rtree_view_clear_items(tree) };
    let add = |parent: Rid, text: &str| unsafe { Rtree_view_add_item(tree, parent, cstr(text).as_ptr()) };
    let color = |item: Rid, c: Col| {
        let (r, g, b, a) = c.rgba();
        unsafe { Rtree_item_set_text_color(item, r, g, b, a) };
    };
    let section = |items: &mut HashMap<Rid, SideItem>, key: &str, title: String| {
        let it = add(R_INVALID_ID, &title);
        items.insert(it, SideItem::Section(key.to_string()));
        it
    };
    let local = section(&mut items, "local", section_title("Local", Some(st.branches.len())));
    let mut any = false;
    for b in st.branches.iter().filter(|b| matches(&b.name)) {
        any = true;
        let mut text = format!("{} {}", if b.current { "\u{f00c}" } else { "\u{f126}" }, b.name);
        if b.ahead > 0 {
            text += &format!("  ↑{}", b.ahead);
        }
        if b.behind > 0 {
            text += &format!("  ↓{}", b.behind);
        }
        if b.gone {
            text += "  gone";
        }
        let it = add(local, &text);
        if b.current {
            color(it, Col::Accent);
        }
        items.insert(it, SideItem::Local(b.name.clone()));
    }
    if !any {
        let it = add(local, "No branches yet.");
        color(it, Col::Muted);
    }
    let remote = section(&mut items, "remote", section_title("Remote", Some(st.remote_branches.len())));
    if st.remotes.is_empty() {
        let it = add(remote, "No remotes.");
        color(it, Col::Muted);
    }
    for r in &st.remotes {
        let it = add(remote, &format!("{} {}", if r.github.is_some() { "\u{f09b}" } else { "\u{f0c2}" }, r.name));
        items.insert(it, SideItem::RemoteName(r.name.clone()));
        for b in st.remote_branches.iter().filter(|b| b.remote == r.name && matches(&b.name)) {
            let c = add(it, &format!("\u{f126} {}", b.branch));
            items.insert(c, SideItem::Remote(b.name.clone()));
        }
        unsafe { Rtree_item_set_expanded(it, 1) };
    }
    let gh = st.has_github();
    let connected = github::token().is_some();
    if gh {
        let count = match &pulls {
            Some(Pulls::List { pulls, .. }) => Some(pulls.len()),
            _ => None,
        };
        let prs = section(&mut items, "prs", section_title("Pull requests", count));
        let note = |text: &str| {
            let it = add(prs, text);
            color(it, Col::Muted);
        };
        if !connected {
            note("Connect GitHub to see and open pull requests.");
        } else {
            match &pulls {
                None | Some(Pulls::Loading) => note("Loading…"),
                Some(Pulls::Error(e)) => {
                    let it = add(prs, e);
                    color(it, Col::Bad);
                }
                Some(Pulls::List { pulls, .. }) if pulls.is_empty() => note("No open pull requests."),
                Some(Pulls::List { pulls, .. }) => {
                    for p in pulls {
                        let it = add(prs, &format!("\u{f407} #{} {}{}", p.number, p.title, if p.draft { "  draft" } else { "" }));
                        items.insert(it, SideItem::Pr(p.number));
                    }
                }
            }
        }
    }
    ui::visible(w(id, "gv.new-pr"), gh && connected);
    ui::visible(w(id, "gv.reload-prs"), gh && connected);
    let tags = section(&mut items, "tags", section_title("Tags", Some(st.tags.len())));
    let mut any = false;
    for t in st.tags.iter().filter(|t| matches(&t.name)) {
        any = true;
        let it = add(tags, &format!("\u{f02b} {}", t.name));
        items.insert(it, SideItem::Tag(t.name.clone()));
    }
    if !any {
        let it = add(tags, "No tags.");
        color(it, Col::Muted);
    }
    let stashes = section(&mut items, "stashes", section_title("Stashes", Some(st.stashes.len())));
    if st.stashes.is_empty() {
        let it = add(stashes, "No stashes.");
        color(it, Col::Muted);
    }
    for x in &st.stashes {
        let msg = strip_stash_prefix(&x.message);
        let it = add(stashes, &format!("\u{f187} {msg}  · {}", ago(x.date)));
        items.insert(it, SideItem::Stash(x.r#ref.clone()));
    }
    for (it, si) in &items {
        if let SideItem::Section(key) = si {
            unsafe { Rtree_item_set_expanded(*it, (!collapsed.contains(key)) as i32) };
        }
    }
    with(id, |v| v.side_items = items);
    super::manage::side_changed(id);
    let status = github::load();
    ui::set_text(w(id, "gv.gh"), &if status.connected { format!("\u{f09b} {} · GitHub connected", status.login) } else { "\u{f09b} Connect GitHub".into() });
}

pub fn strip_stash_prefix(m: &str) -> String {
    for p in ["On ", "WIP on "] {
        if let Some(rest) = m.strip_prefix(p) {
            if let Some((_, msg)) = rest.split_once(": ") {
                return msg.to_string();
            }
        }
    }
    m.to_string()
}

fn sha_of_item(id: u32, si: &SideItem) -> Option<String> {
    with(id, |v| {
        let st = v.state.as_ref()?;
        match si {
            SideItem::Local(n) => st.branches.iter().find(|b| &b.name == n).map(|b| b.sha.clone()),
            SideItem::Remote(n) => st.remote_branches.iter().find(|b| &b.name == n).map(|b| b.sha.clone()),
            SideItem::Tag(n) => st.tags.iter().find(|b| &b.name == n).map(|b| b.sha.clone()),
            SideItem::Stash(n) => st.stashes.iter().find(|b| &b.r#ref == n).map(|b| b.sha.clone()),
            _ => None,
        }
    })
    .flatten()
}

fn side_select(id: u32, item: Rid) {
    let Some(si) = with(id, |v| v.side_items.get(&item).cloned()).flatten() else { return };
    if let SideItem::Pr(n) = si {
        return defer(move || super::overlay::open_pull(id, n));
    }
    if let Some(sha) = sha_of_item(id, &si) {
        defer(move || {
            let found = with(id, |v| v.rows.iter().any(|r| *r == sha)).unwrap_or(false);
            if !found {
                toast("That commit is not in the loaded part of the graph: load more commits.");
            }
            select(id, Some(sha));
            let narrow = with(id, |v| v.width < 900.0 && v.mobile.is_none()).unwrap_or(false);
            if narrow {
                with(id, |v| v.side_open = false);
                apply_side(id);
            }
        });
    }
}

fn side_activate(id: u32, item: Rid) {
    let Some(si) = with(id, |v| v.side_items.get(&item).cloned()).flatten() else { return };
    let current = with(id, |v| v.state.as_ref().and_then(|s| s.status.branch.clone())).flatten();
    match si {
        SideItem::Local(name) if Some(&name) != current.as_ref() => defer(move || run(id, Cmd::Checkout { name, remote: None, detach: false })),
        SideItem::Remote(name) => defer(move || run(id, Cmd::Checkout { name: name.clone(), remote: Some(name), detach: false })),
        _ => {}
    }
}

fn side_context(id: u32, it: Rid, x: f32, y: f32) {
    let Some(si) = with(id, |v| v.side_items.get(&it).cloned()).flatten() else { return };
    defer(move || match si {
        SideItem::Local(n) => branch_menu(id, x, y, &n),
        SideItem::Remote(n) => remote_branch_menu(id, x, y, &n),
        SideItem::Tag(n) => tag_menu(id, x, y, &n),
        SideItem::Stash(n) => stash_menu(id, x, y, &n),
        SideItem::RemoteName(n) => menu(id, x, y, vec![item(format!("Fetch {n}"), true, Cmd::Fetch(Some(n.clone()))), item(format!("Remove remote {n}"), true, Cmd::RemoveRemote(n))]),
        SideItem::Section(key) => {
            let items: Vec<(&str, &str)> = match key.as_str() {
                "local" => vec![("New branch…", "branch"), ("Select several…", "manage-b"), ("Delete merged branches…", "manage-merged")],
                "remote" => vec![("Add a remote…", "add-remote"), ("Select several…", "manage-r")],
                "tags" => vec![("New tag at HEAD…", "tag"), ("Select several…", "manage-t")],
                "stashes" => vec![("Select several…", "manage-s")],
                "prs" => vec![("New pull request…", "new-pr"), ("Reload", "reload-prs")],
                _ => vec![],
            };
            let list: Vec<(&str, String)> = items.iter().map(|(l, a)| (*l, format!("gitk.tb:{id}|{a}"))).collect();
            if !list.is_empty() {
                ui::context_menu(crate::app::window(), x, y, &list);
            }
        }
        SideItem::Pr(n) => super::overlay::open_pull(id, n),
    });
}

type DropFnBox = Box<dyn Fn(&RDropEvent) -> bool>;

unsafe extern "C" fn tree_drop_cb(_t: Rid, e: *const RDropEvent, d: *mut std::ffi::c_void) -> i32 {
    (*(d as *const DropFnBox))(&*e) as i32
}

unsafe extern "C" fn tree_drop_free(_t: Rid, d: *mut std::ffi::c_void) {
    drop(Box::from_raw(d as *mut DropFnBox));
}

/// Drops on the branch list: a branch (from the list or a pill of the graph) onto a local branch.
fn side_drop(id: u32, tree: Rid) {
    let f: DropFnBox = Box::new(move |e: &RDropEvent| {
        let tree = w(id, "gv.tree");
        if e.phase == R_DROP_LEAVE {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            return false;
        }
        let text_of = |p: *const std::os::raw::c_char| if p.is_null() { String::new() } else { unsafe { text(p) } };
        let kind = text_of(e.drag_type);
        let data = text_of(e.text);
        let Some(src) = drag_source(id, &kind, &data) else { return false };
        let item = unsafe { Rtree_view_get_item_at(tree, e.local_x, e.local_y) };
        let target = with(id, |v| v.side_items.get(&item).cloned()).flatten();
        let Some(SideItem::Local(target)) = target else {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            return false;
        };
        if target == src {
            return false;
        }
        if e.phase == R_DROP_DROPPED {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            let (x, y) = (e.x, e.y);
            defer(move || drop_menu(id, x, y, &src, &target));
        } else {
            unsafe { Rtree_view_set_drop_highlight(tree, item, 0) };
        }
        true
    });
    let data = Box::into_raw(Box::new(f)) as *mut std::ffi::c_void;
    unsafe {
        Rwidget_set_drop_callback(tree, Some(tree_drop_cb), data);
        Rwidget_set_destroy_callback(tree, Some(tree_drop_free), data);
    }
}

/// The branch a drag carries: a pill of the graph ("kind\tname") or rows of the list (their handles).
fn drag_source(id: u32, kind: &str, data: &str) -> Option<String> {
    match kind {
        "gitref" => data.split_once('\t').filter(|(k, _)| *k == "local" || *k == "remote").map(|(_, n)| n.to_string()),
        "gittree" => {
            let first: Rid = data.split_whitespace().next()?.parse().ok()?;
            match with(id, |v| v.side_items.get(&first).cloned()).flatten()? {
                SideItem::Local(n) | SideItem::Remote(n) => Some(n),
                _ => None,
            }
        }
        _ => None,
    }
}

// ---------- the graph ----------

/// Which refs point at each commit: (kind, name, current, has a remote twin).
fn refs_by_commit(st: &State) -> HashMap<String, Vec<(&'static str, String, bool, bool)>> {
    let mut map: HashMap<String, Vec<(&'static str, String, bool, bool)>> = HashMap::new();
    let mut twins = HashSet::new();
    for b in &st.branches {
        let t: Vec<&RemoteBranch> = st.remote_branches.iter().filter(|r| r.branch == b.name && r.sha == b.sha).collect();
        for r in &t {
            twins.insert(r.name.clone());
        }
        map.entry(b.sha.clone()).or_default().push(("local", b.name.clone(), b.current, !t.is_empty()));
    }
    for r in &st.remote_branches {
        if !twins.contains(&r.name) {
            map.entry(r.sha.clone()).or_default().push(("remote", r.name.clone(), false, false));
        }
    }
    for t in &st.tags {
        map.entry(t.sha.clone()).or_default().push(("tag", t.name.clone(), false, false));
    }
    if st.status.branch.is_none() {
        if let Some(h) = &st.head_sha {
            map.entry(h.clone()).or_default().push(("head", "HEAD".into(), false, false));
        }
    }
    map
}

fn mix(a: (f32, f32, f32, f32), b: (f32, f32, f32, f32), t: f32) -> Col {
    Col::Rgba(a.0 * t + b.0 * (1.0 - t), a.1 * t + b.1 * (1.0 - t), a.2 * t + b.2 * (1.0 - t), 1.0)
}

struct GraphPaint {
    lay: graph::Layout,
    dots: Vec<graph::Dot>,
    max_lanes: usize,
}

fn search_hit(c: &LogCommit, q: &str) -> bool {
    c.subject.to_lowercase().contains(q) || c.author.to_lowercase().contains(q) || c.email.to_lowercase().contains(q) || c.sha.starts_with(q)
}

pub fn render_graph(id: u32) {
    let Some((st, commits, more, selected, search, g, width)) = with(id, |v| (v.state.clone(), v.commits.clone(), v.more, v.selected.clone(), v.search.clone(), v.graph.clone(), v.width)) else { return };
    let Some(st) = st else { return };
    let dirty = !st.status.files.is_empty();
    let mut list: Vec<(String, Vec<String>)> = commits.iter().map(|c| (c.sha.clone(), c.parents.clone())).collect();
    if dirty {
        list.insert(0, ("WIP".into(), st.head_sha.clone().into_iter().collect()));
    }
    let lay = graph::layout(&list);
    let gwidth = if g.width() > 0.0 { g.width() } else { width * 0.5 };
    let max_lanes = if width > 0.0 && width < 640.0 { 6 } else { 14 };
    let gw = graph::graph_width(lay.width.min(max_lanes)).max(64.0);
    let (author_w, date_w, sha_w) = if gwidth >= 760.0 || gwidth == 0.0 {
        (160.0, 92.0, 64.0)
    } else if gwidth >= 560.0 {
        (0.0, 92.0, 64.0)
    } else if gwidth >= 420.0 {
        (0.0, 0.0, 64.0)
    } else {
        (0.0, 0.0, 0.0)
    };
    let refs = refs_by_commit(&st);
    let mut rows = Vec::with_capacity(list.len());
    let mut lines = Vec::with_capacity(list.len() + 1);
    let mut pills: Vec<(String, String)> = Vec::new();
    let mut dots = Vec::new();
    let dot_fill = ld(0xdde5f3, 0x0b1426).rgba();
    let text = if crate::ui::app_is_dark() { (1.0, 1.0, 1.0, 1.0) } else { rows::hex(0x262626, 1.0) };
    let msg_end = from_right(author_w + date_w + sha_w + 8.0);
    for (i, (sha, _)) in list.iter().enumerate() {
        let lane = lay.rows[i].lane;
        let (lr, lg, lb) = graph::lane_color(lane);
        let lc = (lr, lg, lb, 1.0);
        rows.push(sha.clone());
        let sel = selected.as_deref() == Some(sha.as_str());
        let mut line = Line { bg: sel.then_some(Col::Rgba(lr, lg, lb, 0.16)), bar: sel.then_some(Col::Rgba(lr, lg, lb, 1.0)), ..Default::default() };
        if sha == "WIP" {
            dots.push(graph::Dot::Wip);
            let n = st.status.files.len();
            line.cells.push(Cell::new(at(gw + 4.0), msg_end, "// WIP", Col::Warn).mono().bold());
            line.cells.push(Cell::new(AFTER, msg_end, format!("{n} file{} changed{}", if n == 1 { "" } else { "s" }, st.status.branch.as_ref().map(|b| format!(" on {b}")).unwrap_or_default()), Col::Muted));
            lines.push(line);
            continue;
        }
        let c = &commits[if dirty { i - 1 } else { i }];
        let merge = c.parents.len() > 1;
        dots.push(if merge { graph::Dot::Merge } else { graph::Dot::Commit { head: Some(sha) == st.head_sha.as_ref(), initials: graph::initials(&c.author) } });
        let mut first = true;
        let mut place = || {
            if first {
                first = false;
                at(gw + 4.0)
            } else {
                rows::X { frac: -1.0, px: -2.0 }
            }
        };
        for (kind, name, current, twin) in refs.get(sha).cloned().unwrap_or_default() {
            let pid = pills.len() as i32;
            pills.push((kind.to_string(), name.clone()));
            let cell = match kind {
                "tag" => Cell::new(place(), msg_end, format!("\u{f02b} {name}"), ld(0x333542, 0xe5e7f5)).pill(ld(0xcfd3e3, 0x2a2f45), Some(rgba(0x4b5375, 1.0))).id(pid),
                "head" => Cell::new(place(), msg_end, "HEAD", Col::Warn).pill(Col::Rgba(0.0, 0.0, 0.0, 0.0), Some(Col::Warn)).id(pid),
                "remote" => Cell::new(place(), msg_end, format!("\u{f0c2} {name}"), mix(lc, text, 0.7)).pill(Col::Rgba(0.0, 0.0, 0.0, 0.0), Some(Col::Rgba(lr, lg, lb, 0.75))).id(pid).drag(),
                _ => {
                    let label = format!("{}{name}{}", if current { "\u{f00c} " } else { "" }, if twin { " \u{f0c2}" } else { " \u{f108}" });
                    if current {
                        Cell::new(place(), msg_end, label, rgba(0x04101f, 1.0)).pill(Col::Rgba(lr, lg, lb, 1.0), None).id(pid).drag()
                    } else {
                        Cell::new(place(), msg_end, label, Col::Rgba(text.0, text.1, text.2, 1.0)).pill(mix(lc, dot_fill, 0.32), Some(Col::Rgba(lr, lg, lb, 0.75))).id(pid).drag()
                    }
                }
            };
            line.cells.push(cell);
        }
        if let Some(stash) = st.stashes.iter().find(|x| x.sha == *sha) {
            line.cells.push(Cell::new(place(), msg_end, format!("\u{f187} {}", stash.r#ref), ld(0x4b3c78, 0xddd6fe)).pill(rgba(0xa78bfa, 0.16), Some(rgba(0xa78bfa, 0.6))));
        }
        let mut subject = Cell::new(place(), msg_end, c.subject.clone(), Col::Text);
        if Some(sha) == st.head_sha.as_ref() {
            subject = subject.bold();
        }
        line.cells.push(subject);
        if author_w > 0.0 {
            line.cells.push(Cell::new(from_right(author_w + date_w + sha_w), from_right(date_w + sha_w + 6.0), c.author.clone(), Col::Dim));
        }
        if date_w > 0.0 {
            line.cells.push(Cell::new(from_right(date_w + sha_w), from_right(sha_w + 4.0), ago(c.date), Col::Muted));
        }
        if sha_w > 0.0 {
            line.cells.push(Cell::new(from_right(sha_w), from_right(10.0), short(sha), Col::Muted).mono().right());
        }
        if !search.is_empty() {
            line.faded = !search_hit(c, &search);
        }
        lines.push(line);
    }
    let n_rows = lines.len();
    if more {
        let mut l = Line::default();
        l.buttons.push(rows::Btn { label: format!("Load {LOG_PAGE} more commits"), id: 1, danger: false });
        lines.push(l);
    }
    let mut header = Line::default();
    header.cells.push(Cell::new(at(8.0), at(gw), "Graph", Col::Muted));
    header.cells.push(Cell::new(at(gw + 4.0), from_right(author_w + date_w + sha_w), "Commit message", Col::Muted));
    if author_w > 0.0 {
        header.cells.push(Cell::new(from_right(author_w + date_w + sha_w), from_right(date_w + sha_w), "Author", Col::Muted));
    }
    if date_w > 0.0 {
        header.cells.push(Cell::new(from_right(date_w + sha_w), from_right(sha_w), "Date", Col::Muted));
    }
    if sha_w > 0.0 {
        header.cells.push(Cell::new(from_right(sha_w), END, "SHA", Col::Muted));
    }
    g.set_header(Some(header));
    g.set_empty("No commits yet. Stage your files and make the first commit.");
    let paint = Rc::new(GraphPaint { lay, dots, max_lanes });
    g.set_extra(Some(Box::new(move |p, first, last, y0, rh| draw_lanes(&paint, p, first, last.min(n_rows), y0, rh))));
    let hits = if search.is_empty() { 0 } else { commits.iter().filter(|c| search_hit(c, &search)).count() };
    with(id, |v| {
        v.rows = rows;
        v.pills = pills;
    });
    g.update_lines(lines);
    ui::set_attr(w(id, "gv.search"), "Tooltip", &if search.is_empty() { String::new() } else { format!("{hits} matching commit{} (Enter: next)", if hits == 1 { "" } else { "s" }) });
}

fn draw_lanes(g: &GraphPaint, p: *mut RPainter, first: usize, last: usize, y0: f32, rh: f32) {
    let fill = ld(0xffffff, 0x0b1426).rgba();
    let wip_fill = ld(0xdde5f3, 0x0b1426).rgba();
    for r in first..last.min(g.lay.rows.len()) {
        let y = y0 + (r - first) as f32 * rh;
        for s in graph::segments(&g.lay, r, g.max_lanes) {
            let (cr, cg, cb) = graph::lane_color(s.color);
            let (x1, y1) = (graph::lane_x(s.from.0), y + s.from.1 * rh);
            let (x2, y2) = (graph::lane_x(s.to.0), y + s.to.1 * rh);
            unsafe {
                if (x1 - x2).abs() < 0.1 {
                    Rdraw_line(p, x1, y1, x2, y2, 2.0, cr, cg, cb, 1.0);
                } else {
                    let m = (y1 + y2) / 2.0;
                    Rdraw_curve(p, x1, y1, x1, m, x2, m, x2, y2, 2.0, cr, cg, cb, 1.0);
                }
            }
        }
        let row = &g.lay.rows[r];
        let lane = row.lane.min(g.max_lanes - 1);
        let (cr, cg, cb) = graph::lane_color(row.lane);
        let (x, cy) = (graph::lane_x(lane), y + rh / 2.0);
        unsafe {
            match &g.dots[r] {
                graph::Dot::Wip => {
                    Rdraw_circle(p, x, cy, 7.1, cr, cg, cb, 1.0);
                    Rdraw_circle(p, x, cy, 4.9, wip_fill.0, wip_fill.1, wip_fill.2, 1.0);
                    // the dashed ring of the legacy page
                    for k in 0..6 {
                        let a = k as f32 * std::f32::consts::PI / 3.0;
                        Rdraw_circle(p, x + a.cos() * 6.0, cy + a.sin() * 6.0, 1.0, wip_fill.0, wip_fill.1, wip_fill.2, 1.0);
                    }
                }
                graph::Dot::Merge => Rdraw_circle(p, x, cy, 4.5, cr, cg, cb, 1.0),
                graph::Dot::Commit { head, initials } => {
                    let r0 = if *head { 7.0 } else { 6.0 };
                    Rdraw_circle(p, x, cy, r0 + 1.1, cr, cg, cb, 1.0);
                    Rdraw_circle(p, x, cy, r0 - 1.1, fill.0, fill.1, fill.2, 1.0);
                    if !initials.is_empty() {
                        let (mut tw, mut th) = (0.0f32, 0.0f32);
                        let font = Rtheme_get_font();
                        Rfont_measure_text(font, 7.0, cstr(initials).as_ptr(), &mut tw, &mut th);
                        Rdraw_text(p, font, 7.0, x - tw / 2.0, cy - th / 2.0, cstr(initials).as_ptr(), cr, cg, cb, 1.0);
                    }
                }
            }
        }
    }
}

fn graph_click(id: u32, c: Click) {
    let Some((sha, pill)) = with(id, |v| (v.rows.get(c.row).cloned(), (c.cell >= 0).then(|| v.pills.get(c.cell as usize).cloned()).flatten())) else { return };
    let Some(sha) = sha else {
        // the "load more" row
        if c.mouse == R_MOUSE_LEFT {
            defer(move || load_more(id));
        }
        return;
    };
    defer(move || {
        if c.mouse == R_MOUSE_RIGHT {
            if let Some((kind, name)) = pill {
                return match kind.as_str() {
                    "local" => branch_menu(id, c.wx, c.wy, &name),
                    "remote" => remote_branch_menu(id, c.wx, c.wy, &name),
                    "tag" => tag_menu(id, c.wx, c.wy, &name),
                    _ => commit_menu(id, c.wx, c.wy, &sha),
                };
            }
            if sha == "WIP" {
                return;
            }
            let stash = with(id, |v| v.state.as_ref().and_then(|s| s.stashes.iter().find(|x| x.sha == sha).map(|x| x.r#ref.clone()))).flatten();
            return match stash {
                Some(r) => stash_menu(id, c.wx, c.wy, &r),
                None => commit_menu(id, c.wx, c.wy, &sha),
            };
        }
        if c.clicks >= 2 {
            if let Some((kind, name)) = pill {
                let current = current_branch(id);
                match kind.as_str() {
                    "local" if Some(&name) != current.as_ref() => return run(id, Cmd::Checkout { name, remote: None, detach: false }),
                    "remote" => return run(id, Cmd::Checkout { name: name.clone(), remote: Some(name), detach: false }),
                    _ => {}
                }
            }
        }
        select(id, Some(sha));
    });
}

fn pill_drag(id: u32, _row: usize, cell: i32) -> Option<(String, String)> {
    let (kind, name) = with(id, |v| v.pills.get(cell as usize).cloned()).flatten()?;
    (kind == "local" || kind == "remote").then(|| (format!("{kind}\t{name}"), name))
}

fn graph_drop(id: u32, d: &DropAt) -> bool {
    let Some(src) = drag_source(id, &d.drag_type, &d.data) else { return false };
    if d.cell < 0 {
        return false;
    }
    let Some((kind, target)) = with(id, |v| v.pills.get(d.cell as usize).cloned()).flatten() else { return false };
    if kind != "local" || target == src {
        return false;
    }
    if d.dropped {
        let (x, y) = (d.wx, d.wy);
        defer(move || drop_menu(id, x, y, &src, &target));
    }
    true
}

fn next_match(id: u32, dir: i32) {
    let Some((hits, sel)) = with(id, |v| {
        let q = v.search.clone();
        let hits: Vec<String> = if q.is_empty() { Vec::new() } else { v.commits.iter().filter(|c| search_hit(c, &q)).map(|c| c.sha.clone()).collect() };
        (hits, v.selected.clone())
    }) else {
        return;
    };
    if hits.is_empty() {
        return;
    }
    let i = sel.and_then(|s| hits.iter().position(|h| *h == s)).map(|i| i as i32).unwrap_or(-1);
    let n = hits.len() as i32;
    let next = ((i + dir) % n + n) % n;
    select(id, Some(hits[next as usize].clone()));
}

/// Scrolls the graph to a commit; false when it is not loaded.
pub fn scroll_to(id: u32, sha: &str) -> bool {
    let Some((i, g)) = with(id, |v| (v.rows.iter().position(|r| r == sha), v.graph.clone())) else { return false };
    match i {
        Some(i) => {
            g.scroll_to(i);
            true
        }
        None => false,
    }
}

// ---------- right: the changes (WIP) or a commit ----------

pub fn select(id: u32, sha: Option<String>) {
    with(id, |v| {
        v.selected = sha.clone();
        v.detail = None;
    });
    render_graph(id);
    if let Some(s) = &sha {
        scroll_to(id, s);
    }
    render_detail(id);
    if let Some(s) = sha.filter(|s| s != "WIP") {
        load_detail(id, s);
    }
    if with(id, |v| v.mobile.is_some()).unwrap_or(false) {
        set_mobile(id, "detail");
    }
}

fn load_detail(id: u32, sha: String) {
    let Some(t) = target(id) else { return };
    let s2 = sha.clone();
    bg_v(
        id,
        move || commit_detail(&t, &s2),
        move |r| match r {
            Ok(d) => {
                if with(id, |v| v.selected.as_deref() == Some(sha.as_str())).unwrap_or(false) {
                    with(id, |v| v.detail = Some(d));
                    render_detail(id);
                }
            }
            Err(e) => toast_error(&e.to_string()),
        },
    );
}

/// (background, text) of a file letter (legacy .gk-letter).
pub fn letter_color(letter: char) -> (u32, u32) {
    match letter {
        'A' | '?' => (0x34d399, 0x04101f),
        'D' => (0xff5470, 0x04101f),
        'R' | 'C' => (0x7cc4ff, 0x04101f),
        'U' => (0xff2d55, 0xffffff),
        _ => (0xfbbf24, 0x04101f),
    }
}

pub fn split_path(p: &str) -> (String, String) {
    match p.rfind('/') {
        Some(i) => (p[..=i].to_string(), p[i + 1..].to_string()),
        None => (String::new(), p.to_string()),
    }
}

fn letter_name(l: char) -> &'static str {
    match l {
        'M' => "Modified",
        'A' => "Added",
        'D' => "Deleted",
        'R' => "Renamed",
        'C' => "Copied",
        'U' => "Conflict",
        'T' => "Type changed",
        '?' => "New",
        _ => "Changed",
    }
}

/// One file of a list: letter, path, +/- counts and its buttons.
fn file_row(id: u32, idx: usize, letter: char, path: &str, from: &str, counts: Option<(Option<u32>, Option<u32>)>, buttons: &[(&str, &str, bool)]) -> String {
    let (bg, fg) = letter_color(letter);
    let (dir, base) = split_path(path);
    let shown = if letter == '?' { 'A' } else { letter };
    let tip = format!("{}: {}", letter_name(letter), if from.is_empty() { path.to_string() } else { format!("{from} → {path}") });
    let mut xml = format!(
        r##"<Border Class="card" Padding="5" Tooltip="{tip}"><HBox Spacing="6"><Border Padding="4,0" CornerRadius="3" Background="#{bg:06x}" Slot.VAlign="Center"><Label Text="{shown}" TextSize="11" Color="#{fg:06x}"/></Border><Label Class="muted" Text="{dir}" Slot.VAlign="Center"/><Label Text="{base}" Slot.VAlign="Center" Slot.Fill="1"/>"##,
        tip = esc(&tip),
        dir = esc(&dir),
        base = esc(&base),
    );
    if let Some((Some(a), Some(d))) = counts {
        xml += &format!(r#"<Label Class="good" Text="+{a}" Slot.VAlign="Center"/><Label Class="bad" Text="−{d}" Slot.VAlign="Center"/>"#);
    }
    for (label, kind, danger) in buttons {
        xml += &format!(r#"<Button Text="{}" Style="Flat"{} OnClicked="gitk.f:{id}|{kind}|{idx}"/>"#, esc(label), if *danger { r#" Class="danger""# } else { "" });
    }
    xml += "</HBox></Border>";
    xml
}

/// Adds a file row: a click opens its diff, a right-click its menu.
fn add_file_row(id: u32, parent: Rid, idx: usize, xml: &str) {
    let row = ui::add_xml(parent, xml);
    rows::on_event(row, move |e| {
        if e.type_ == R_EVENT_MOUSE_DOWN && e.button == R_MOUSE_RIGHT {
            let (x, y) = (e.x, e.y);
            defer(move || file_menu(id, x, y, idx));
            return true;
        }
        if e.type_ == R_EVENT_MOUSE_UP && e.button == R_MOUSE_LEFT {
            defer(move || open_file(id, idx));
            return true;
        }
        false
    });
}

fn open_file(id: u32, idx: usize) {
    if let Some(f) = with(id, |v| v.files.get(idx).cloned()).flatten() {
        run(id, Cmd::Diff(f));
    }
}

pub fn render_detail(id: u32) {
    let Some((st, selected, detail)) = with(id, |v| (v.state.clone(), v.selected.clone(), v.detail.clone())) else { return };
    let Some(st) = st else { return };
    if !st.status.repo {
        return;
    }
    let mut selected = selected;
    if selected.as_deref() == Some("WIP") && st.status.files.is_empty() && st.operation.is_none() {
        selected = None;
        with(id, |v| v.selected = None);
    }
    let empty = w(id, "gv.d-empty");
    let commit = w(id, "gv.commit");
    let wip = w(id, "gv.wip");
    match selected.as_deref() {
        None => {
            if !st.status.files.is_empty() {
                return select(id, Some("WIP".into()));
            }
            ui::visible(commit, false);
            ui::visible(wip, false);
            ui::visible(empty, true);
            ui::set_text(empty, "Select a commit to see what it changed.\n\nWorking tree is clean.");
        }
        Some("WIP") => {
            ui::visible(commit, false);
            ui::visible(empty, false);
            ui::visible(wip, true);
            render_wip(id, &st);
        }
        Some(sha) => {
            ui::visible(wip, false);
            match detail.filter(|d| d.sha == sha) {
                None => {
                    ui::visible(commit, false);
                    ui::visible(empty, true);
                    ui::set_text(empty, "Loading…");
                }
                Some(d) => {
                    ui::visible(empty, false);
                    ui::visible(commit, true);
                    render_commit(id, &st, &d);
                }
            }
        }
    }
}

pub fn avatar_xml(name: &str, email: &str, size: f32) -> String {
    let (r, g, b) = graph::hash_color(if email.is_empty() { name } else { email });
    let hexc = ((r * 255.0) as u32) << 16 | ((g * 255.0) as u32) << 8 | (b * 255.0) as u32;
    format!(
        r##"<Border Width="{s}" Height="{s}" CornerRadius="{rad}" Background="#{hexc:06x}" Tooltip="{tip}" Slot.VAlign="Center"><Label Text="{ini}" TextSize="{ts}" Color="#04101f" Slot.HAlign="Center" Slot.VAlign="Center"/></Border>"##,
        s = size,
        rad = size / 2.0,
        ts = (size * 0.4).round(),
        ini = esc(&graph::initials(name)),
        tip = esc(&if email.is_empty() { name.to_string() } else { format!("{name} <{email}>") }),
    )
}

fn render_commit(id: u32, st: &State, d: &CommitDetail) {
    let box_ = w(id, "gv.commit");
    ui::clear(box_);
    let stash = st.stashes.iter().find(|x| x.sha == d.sha);
    let (subject, body) = d.message.split_once('\n').map(|(s, b)| (s.to_string(), b.trim().to_string())).unwrap_or((d.message.clone(), String::new()));
    let adds: u32 = d.files.iter().filter_map(|f| f.add).sum();
    let dels: u32 = d.files.iter().filter_map(|f| f.del).sum();
    let chip = match stash {
        Some(s) => s.r#ref.clone(),
        None => format!("commit: {}", short(&d.sha)),
    };
    let mut top = format!(r#"<WrapBox Spacing="4"><Button Text="{}" Tooltip="Copy the full SHA" OnClicked="gitk.d:{id}|copy-sha"/><Spacer Width="8"/>"#, esc(&chip));
    if stash.is_some() {
        top += &format!(r#"<Button Text="Apply" OnClicked="gitk.d:{id}|stash-apply"/><Button Text="Pop" OnClicked="gitk.d:{id}|stash-pop"/><Button Text="Delete" Class="danger" OnClicked="gitk.d:{id}|stash-drop"/>"#);
    } else {
        top += &format!(r#"<Button Text="⋯" Tooltip="More actions" OnClicked="gitk.d:{id}|menu"/>"#);
    }
    top += "</WrapBox>";
    ui::add_xml(box_, &top);
    ui::add_xml(box_, &format!(r#"<Label Text="{}" TextSize="15" Wrap="true" Selectable="true"/>"#, esc(&subject)));
    if !body.is_empty() {
        ui::add_xml(box_, &format!(r#"<Label Class="mono" Text="{}" Wrap="true" Selectable="true"/>"#, esc(&body)));
    }
    let mut who = format!(r#"<HBox Spacing="8">{}<VBox Spacing="0" Slot.Fill="1"><Label Text="{}"/><Label Class="muted" Text="authored {}" Wrap="true"/>"#, avatar_xml(&d.author, &d.email, 32.0), esc(&d.author), esc(&full_date(d.date)));
    if !d.committer.is_empty() && (d.committer != d.author || (d.committer_date - d.date).abs() > 60) {
        who += &format!(r#"<Label Class="muted" Text="committed by {} · {}" Wrap="true"/>"#, esc(&d.committer), esc(&full_date(d.committer_date)));
    }
    who += "</VBox></HBox>";
    ui::add_xml(box_, &who);
    let mut parents = String::from(r#"<WrapBox Spacing="4">"#);
    if d.parents.is_empty() {
        parents += r#"<Label Class="muted" Text="root commit"/>"#;
    } else {
        parents += &format!(r#"<Label Class="muted" Text="parent{}:" Slot.VAlign="Center"/>"#, if d.parents.len() > 1 { "s" } else { "" });
        for p in &d.parents {
            parents += &format!(r#"<Button Text="{}" Style="Flat" OnClicked="gitk.goto:{id}|{}"/>"#, short(p), esc(p));
        }
    }
    parents += "</WrapBox>";
    ui::add_xml(box_, &parents);
    ui::add_xml(box_, &format!(r#"<HBox Spacing="8"><Label Text="{} file{}"/><Label Class="good" Text="+{adds}"/><Label Class="bad" Text="−{dels}"/></HBox>"#, d.files.len(), if d.files.len() == 1 { "" } else { "s" }));
    let mut refs = Vec::new();
    let list = ui::add_xml(box_, r#"<VBox Spacing="3"/>"#);
    for f in &d.files {
        let idx = refs.len();
        refs.push(FileRef { path: f.path.clone(), from: f.from.clone().unwrap_or_default(), sha: d.sha.clone(), staged: false, conflict: false });
        add_file_row(id, list, idx, &file_row(id, idx, f.status, &f.path, f.from.as_deref().unwrap_or(""), Some((f.add, f.del)), &[]));
    }
    with(id, |v| v.files = refs);
}

fn render_wip(id: u32, st: &State) {
    let files = &st.status.files;
    let conflicts: Vec<&GitFile> = files.iter().filter(|f| f.conflict).collect();
    let unstaged: Vec<&GitFile> = files.iter().filter(|f| f.is_unstaged()).collect();
    let staged: Vec<&GitFile> = files.iter().filter(|f| f.is_staged()).collect();
    let n = files.len();
    ui::set_text(
        w(id, "gv.wip-head"),
        &format!("{n} file change{}{}{}", if n == 1 { "" } else { "s" }, st.status.branch.as_ref().map(|b| format!(" on {b}")).unwrap_or_default(), if st.status.more > 0 { format!(" (+{} not listed)", st.status.more) } else { String::new() }),
    );
    let lists = w(id, "gv.wip-lists");
    ui::clear(lists);
    let mut refs: Vec<FileRef> = Vec::new();
    let mut section = |title: &str, list: &[&GitFile], staged_side: bool, buttons: String, empty: &str, conflict: bool| {
        ui::add_xml(lists, &format!(r#"<WrapBox Spacing="6"><Label Text="{}" Class="{}" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Slot.VAlign="Center"/><Spacer Width="8"/>{buttons}</WrapBox>"#, esc(title), if conflict { "bad" } else { "" }, list.len()));
        let box_ = ui::add_xml(lists, r#"<VBox Spacing="3"/>"#);
        if list.is_empty() {
            ui::add_xml(box_, &format!(r#"<Label Class="muted" Text="{}" Wrap="true"/>"#, esc(empty)));
        }
        for f in list {
            let idx = refs.len();
            refs.push(FileRef { path: f.path.clone(), from: f.from.clone().unwrap_or_default(), sha: String::new(), staged: staged_side, conflict: f.conflict });
            let btns: Vec<(&str, &str, bool)> = if f.conflict {
                vec![("Resolve", "resolve", false)]
            } else if staged_side {
                vec![("Unstage", "unstage", false)]
            } else {
                vec![("Discard", "discard", true), ("Stage", "stage", false)]
            };
            add_file_row(id, box_, idx, &file_row(id, idx, f.letter(), &f.path, f.from.as_deref().unwrap_or(""), None, &btns));
        }
    };
    if !conflicts.is_empty() {
        section("Conflicted files", &conflicts, false, String::new(), "", true);
    }
    let ub = if unstaged.is_empty() { String::new() } else { format!(r#"<Button Text="Discard all" Style="Flat" Class="danger" Tooltip="Throw away every change" OnClicked="gitk.tb:{id}|discard-all"/><Button Text="Stage all" Style="Flat" OnClicked="gitk.tb:{id}|stage-all"/>"#) };
    section("Unstaged files", &unstaged, false, ub, "Nothing to stage.", false);
    let sb = if staged.is_empty() { String::new() } else { format!(r#"<Button Text="Unstage all" Style="Flat" OnClicked="gitk.tb:{id}|unstage-all"/>"#) };
    section("Staged files", &staged, true, sb, "Stage files (or single hunks and lines in their diff) to commit them.", false);
    with(id, |v| v.files = refs);
    // the commit box keeps what was typed
    let (amend, summary, body) = with(id, |v| (v.amend, v.summary.clone(), v.body.clone())).unwrap_or_default();
    let merging = st.operation.as_deref() == Some("merge");
    let label = if amend {
        "Amend previous commit".to_string()
    } else if !staged.is_empty() {
        format!("Commit changes to {} file{}", staged.len(), if staged.len() == 1 { "" } else { "s" })
    } else if !unstaged.is_empty() {
        "Stage all & commit".into()
    } else if merging {
        "Commit merge".into()
    } else {
        "Nothing to commit".into()
    };
    let btn = w(id, "gv.commit-btn");
    ui::set_text(btn, &label);
    unsafe { Rwidget_set_enabled(btn, (amend || !staged.is_empty() || !unstaged.is_empty() || merging) as i32) };
    let amend_box = w(id, "gv.amend");
    unsafe {
        Rcheckbox_set_checked(amend_box, amend as i32);
        Rwidget_set_enabled(amend_box, st.head_sha.is_some() as i32);
    }
    let si = w(id, "gv.summary");
    if ui::input_text(si) != summary {
        ui::set_input_text(si, &summary);
    }
    if ui::editor_text(w(id, "gv.body")) != body {
        set_body_text(id, &body);
    }
    ui::visible(w(id, "gv.ident"), !st.status.identity);
}

fn set_body_text(id: u32, text: &str) {
    with(id, |v| v.setting_body = true);
    unsafe { Rtext_editor_set_text(w(id, "gv.body"), cstr(text).as_ptr()) };
    with(id, |v| v.setting_body = false);
}

fn amend_toggled(id: u32, on: bool) {
    let Some((was, summary)) = with(id, |v| (v.amend, v.summary.clone())) else { return };
    if was == on {
        return;
    }
    with(id, |v| v.amend = on);
    if on && summary.is_empty() {
        let Some(t) = target(id) else { return };
        bg_v(
            id,
            move || head_message(&t).unwrap_or_default(),
            move |message| {
                let (sum, rest) = message.split_once('\n').map(|(a, b)| (a.to_string(), b.trim().to_string())).unwrap_or((message.clone(), String::new()));
                with(id, |v| {
                    v.summary = sum.clone();
                    v.body = rest.clone();
                });
                ui::set_input_text(w(id, "gv.summary"), &sum);
                set_body_text(id, &rest);
                render_detail(id);
            },
        );
        return;
    }
    defer(move || render_detail(id));
}

pub fn commit_now(id: u32) {
    let Some((st, summary, body, amend)) = with(id, |v| (v.state.clone(), v.summary.trim().to_string(), v.body.trim().to_string(), v.amend)) else { return };
    let Some(st) = st else { return };
    if summary.is_empty() {
        toast_error("Write a summary for the commit.");
        unsafe { Rwidget_focus(w(id, "gv.summary")) };
        return;
    }
    let message = if body.is_empty() { summary } else { format!("{summary}\n\n{body}") };
    let staged = st.status.files.iter().any(|f| f.is_staged());
    let stage_first = !staged && !amend && st.operation.as_deref() != Some("merge");
    let work: Work = Arc::new(move |t| {
        if stage_first {
            stage_all(t)?;
        }
        commit_staged(t, &message, amend).map(Done::from)
    });
    act(
        id,
        ActOpts::default(),
        work,
        Some(Box::new(move |_| {
            with(id, |v| {
                v.summary.clear();
                v.body.clear();
                v.amend = false;
            });
            ui::set_input_text(w(id, "gv.summary"), "");
            set_body_text(id, "");
            ui::set_text(w(id, "gv.count"), "");
            render_detail(id);
        })),
    );
}

// ---------- the layout for the width (legacy gk-w-m / -s / -xs) ----------

fn apply_side(id: u32) {
    let Some((open, mobile)) = with(id, |v| (v.side_open, v.mobile)) else { return };
    match mobile {
        Some(tab) => {
            ui::visible(w(id, "gv.side"), tab == "side");
            ui::visible(w(id, "gv.center"), tab == "graph");
            ui::visible(w(id, "gv.detail"), tab == "detail");
            for (name, t) in [("gv.mt-side", "side"), ("gv.mt-graph", "graph"), ("gv.mt-detail", "detail")] {
                ui::set_attr(w(id, name), "Style", if t == tab { "Primary" } else { "Flat" });
            }
        }
        None => {
            ui::visible(w(id, "gv.side"), open);
            ui::visible(w(id, "gv.center"), true);
            ui::visible(w(id, "gv.detail"), true);
        }
    }
    ui::visible(w(id, "gv.mtabs"), mobile.is_some());
}

pub fn set_mobile(id: u32, tab: &'static str) {
    let changed = with(id, |v| {
        if v.mobile.is_some() && v.mobile != Some(tab) {
            v.mobile = Some(tab);
            true
        } else {
            false
        }
    })
    .unwrap_or(false);
    if changed {
        apply_side(id);
    }
}

fn layout_class(id: u32) {
    let root = root(id);
    if root == R_INVALID_ID {
        return;
    }
    let (mut x, mut y, mut wd, mut ht) = (0.0, 0.0, 0.0, 0.0);
    unsafe { Rwidget_get_rect(root, &mut x, &mut y, &mut wd, &mut ht) };
    if wd <= 0.0 {
        return;
    }
    let Some(old) = with(id, |v| v.width) else { return };
    if (old - wd).abs() < 1.0 {
        return;
    }
    let xs = wd < 640.0;
    let small = wd < 900.0;
    with(id, |v| {
        // the branches panel is closed until asked for on a narrow window
        if small && (old >= 900.0 || old == 0.0) {
            v.side_open = false;
        }
        if !small && old < 900.0 && old > 0.0 {
            v.side_open = !prefs().side_closed;
        }
        v.width = wd;
        v.mobile = if xs { Some(v.mobile.unwrap_or("graph")) } else { None };
    });
    apply_side(id);
    render_graph(id);
}

// ---------- commands ----------

pub fn defer(f: impl FnOnce() + 'static) {
    rt::later(0.0, f);
}

fn current_branch(id: u32) -> Option<String> {
    with(id, |v| v.state.as_ref().and_then(|s| s.status.branch.clone())).flatten()
}

pub fn default_remote(id: u32) -> Option<String> {
    with(id, |v| v.state.as_ref().and_then(|s| s.default_remote())).flatten()
}

pub fn confirm(title: &str, text: &str) -> bool {
    ui::confirm(crate::app::window(), title, text)
}

pub fn run(id: u32, cmd: Cmd) {
    use super::dialogs;
    match cmd {
        Cmd::Checkout { name, remote, detach } => act_s(id, quiet(), move |t| checkout(t, &name, remote.as_deref(), detach)),
        Cmd::NewBranch(start) => dialogs::branch(id, &start),
        Cmd::NewTag(at) => dialogs::tag(id, &at),
        Cmd::CherryPick(sha) => act_d(id, ActOpts::default(), move |t| cherry_pick(t, &sha)),
        Cmd::Revert(sha) => act_d(id, ActOpts::default(), move |t| revert(t, &sha)),
        Cmd::Reset(sha, mode) => {
            let branch = current_branch(id).unwrap_or_else(|| "HEAD".into());
            let what = match mode {
                "soft" => "keeps every change, staged",
                "mixed" => "keeps every change, unstaged",
                _ => "THROWS AWAY all changes and the commits after it",
            };
            let warn = if mode == "hard" { "\n\nUncommitted work is lost and cannot be recovered here." } else { "" };
            if confirm(&format!("Reset {branch} to {} ({mode})?", short(&sha)), &format!("Moves {branch} to {}; a {mode} reset {what}.{warn}", short(&sha))) {
                act_s(id, ActOpts::default(), move |t| reset(t, &sha, mode));
            }
        }
        Cmd::RebaseI(sha) => dialogs::interactive_rebase(id, &sha),
        Cmd::Copy(text, what) => {
            ui::clipboard_set(&text);
            toast(what);
        }
        Cmd::Merge(name) => act_d(id, ActOpts::default(), move |t| merge(t, &name, false, false)),
        Cmd::MergeInto { src, target, checkout } => act_d(id, ActOpts::default(), move |t| {
            if checkout {
                super::checkout(t, &target, None, false)?;
            }
            merge(t, &src, false, false)
        }),
        Cmd::RebaseOnto { target, onto } => {
            let checkout_first = current_branch(id).as_deref() != Some(target.as_str());
            if confirm(&format!("Rebase {target} onto {onto}?"), &format!("Replays the commits of {target} on top of {onto}. Their SHAs change; if {target} was pushed, it needs a force push afterwards.")) {
                act_d(id, ActOpts::default(), move |t| {
                    if checkout_first {
                        super::checkout(t, &target, None, false)?;
                    }
                    rebase(t, &onto)
                });
            }
        }
        Cmd::DropMenu { src, target } => {
            let (x, y) = mouse();
            drop_menu(id, x, y, &src, &target);
        }
        Cmd::Push { branch, force } => {
            if force {
                let b = if branch.is_empty() { current_branch(id).unwrap_or_default() } else { branch.clone() };
                if !confirm("Force push?", &format!("Overwrites {b} on the remote with your version (with lease: only if nobody pushed in the meantime). Commits that are only on the remote are lost.")) {
                    return;
                }
            }
            act_s(id, ActOpts::default(), move |t| push(t, Some(branch.as_str()).filter(|b| !b.is_empty()), None, force));
        }
        Cmd::Pull(mode) => {
            let mode = mode.unwrap_or_else(|| pull_mode(id));
            act_s(id, ActOpts::default(), move |t| pull(t, &mode));
        }
        Cmd::PullMode(mode) => {
            let key = with(id, |v| v.key.clone()).unwrap_or_default();
            set_prefs(|p| {
                p.pull.insert(key, mode.clone());
            });
            render_bar(id);
            run(id, Cmd::Pull(Some(mode)));
        }
        Cmd::Fetch(remote) => act_s(id, ActOpts::default(), move |t| fetch(t, remote.as_deref())),
        Cmd::PushAllTags => {
            let Some(remote) = default_remote(id) else { return };
            let tags: Vec<String> = with(id, |v| v.state.as_ref().map(|s| s.tags.iter().map(|t| t.name.clone()).collect())).flatten().unwrap_or_default();
            act_s(id, done("Tags pushed"), move |t| {
                for tag in &tags {
                    push_tag(t, tag, &remote)?;
                }
                Ok(String::new())
            });
        }
        Cmd::Upstream(name) => dialogs::upstream(id, &name),
        Cmd::NewPr(head) => dialogs::new_pull(id, &head),
        Cmd::Rename(name) => dialogs::rename(id, &name),
        // a row's own delete: the bulk dialog for one (gitkit/manage.rs), with its warnings and options
        Cmd::DeleteBranch(name) => super::manage::delete(id, 'b', name, &[]),
        Cmd::DeleteRemoteBranch(name) => super::manage::delete(id, 'r', name, &[]),
        Cmd::PushTag(name) => {
            let Some(remote) = default_remote(id) else { return };
            act_s(id, ActOpts::default(), move |t| push_tag(t, &name, &remote));
        }
        Cmd::DeleteTag(name) => super::manage::delete(id, 't', name, &[("local", true), ("remote", false)]),
        Cmd::DeleteRemoteTag(name) => super::manage::delete(id, 't', name, &[("local", false), ("remote", true)]),
        Cmd::Stash("drop", r) => {
            let sha = with(id, |v| v.state.as_ref().and_then(|s| s.stashes.iter().find(|x| x.r#ref == r).map(|x| x.sha.clone()))).flatten();
            if let Some(sha) = sha {
                super::manage::delete(id, 's', sha, &[]);
            }
        }
        Cmd::Stash(action, r) => {
            if action != "apply" {
                with(id, |v| v.selected = None);
            }
            act_d(id, ActOpts::default(), move |t| stash(t, action, &r));
        }
        Cmd::Diff(f) => super::overlay::open_diff(id, f),
        Cmd::History(path) => super::overlay::open_history(id, &path),
        Cmd::Blame(path, rev) => super::overlay::open_blame(id, &path, &rev),
        Cmd::Resolve(path) => super::overlay::open_conflict(id, &path),
        Cmd::ResolveSide(path, side) => act_s(id, done("Resolved"), move |t| resolve(t, &path, None, Some(side))),
        Cmd::Stage(path) => file_action(id, "stage", path),
        Cmd::Unstage(path) => file_action(id, "unstage", path),
        Cmd::Discard(path) => file_action(id, "discard", path),
        Cmd::RemoveRemote(name) => {
            if confirm(&format!("Remove remote {name}?"), "Only the link here is removed (and its remote-tracking branches). Nothing changes on the server.") {
                with(id, |v| v.pulls = None);
                act_s(id, ActOpts::default(), move |t| remove_remote(t, &name));
            }
        }
        Cmd::Select(sha) => {
            super::overlay::close(id);
            if !scroll_to(id, &sha) {
                toast("That commit is further down: load more commits to see it in the graph.");
            }
            select(id, Some(sha));
        }
    }
}

pub fn file_action(id: u32, kind: &'static str, path: String) {
    if kind == "discard" && !confirm("Discard changes?", &format!("Throw away the changes in {path}? A new file is deleted. This cannot be undone.")) {
        return;
    }
    let p = path.clone();
    let work: Work = Arc::new(move |t| {
        let list = vec![p.clone()];
        match kind {
            "stage" => stage(t, &list),
            "unstage" => unstage(t, &list),
            _ => discard(t, &list),
        }
        .map(Done::from)
    });
    act(id, quiet(), work, Some(Box::new(move |_| super::overlay::follow_file(id, kind, path))));
}

pub fn mouse() -> (f32, f32) {
    let (mut x, mut y) = (0.0, 0.0);
    unsafe { Rwindow_get_mouse_position(crate::app::window(), &mut x, &mut y) };
    (x, y)
}

/// A context menu of commands: (label, command); None greys the item out, "-" is a separator.
pub fn menu(id: u32, x: f32, y: f32, items: Vec<(String, Option<Cmd>)>) {
    let mut cmds = Vec::new();
    let mut list: Vec<(String, String)> = Vec::new();
    for (label, cmd) in items {
        if label == "-" {
            list.push(("-".into(), String::new()));
            continue;
        }
        match cmd {
            Some(c) => {
                list.push((label, format!("gitk.m:{id}|{}", cmds.len())));
                cmds.push(c);
            }
            None => list.push((label, String::new())),
        }
    }
    with(id, |v| v.menu = cmds);
    let refs: Vec<(&str, String)> = list.iter().map(|(l, a)| (l.as_str(), a.clone())).collect();
    ui::context_menu(crate::app::window(), x, y, &refs);
}

fn sep() -> (String, Option<Cmd>) {
    ("-".into(), None)
}

fn item(label: impl Into<String>, enabled: bool, cmd: Cmd) -> (String, Option<Cmd>) {
    (label.into(), enabled.then_some(cmd))
}

pub fn commit_menu(id: u32, x: f32, y: f32, sha: &str) {
    let Some((st, commit)) = with(id, |v| (v.state.clone(), v.commits.iter().find(|c| c.sha == sha).cloned())) else { return };
    let Some(st) = st else { return };
    let branch = st.status.branch.clone();
    let on = branch.clone().unwrap_or_else(|| "HEAD".into());
    let is_head = Some(sha) == st.head_sha.as_deref();
    let merge = commit.as_ref().is_some_and(|c| c.parents.len() > 1);
    let s = sha.to_string();
    let mut items = vec![
        item("Check out this commit (detached)", true, Cmd::Checkout { name: s.clone(), remote: None, detach: true }),
        item("Create branch here…", true, Cmd::NewBranch(s.clone())),
        item("Create tag here…", true, Cmd::NewTag(s.clone())),
        sep(),
        item(format!("Cherry-pick onto {on}"), !is_head, Cmd::CherryPick(s.clone())),
        item(format!("Revert this commit{}", if merge { " (against its first parent)" } else { "" }), true, Cmd::Revert(s.clone())),
        sep(),
        item(format!("Reset {on} to here: soft"), !is_head, Cmd::Reset(s.clone(), "soft")),
        item(format!("Reset {on} to here: mixed"), !is_head, Cmd::Reset(s.clone(), "mixed")),
        item(format!("Reset {on} to here: hard"), true, Cmd::Reset(s.clone(), "hard")),
        sep(),
        item("Interactive rebase from here…", branch.is_some(), Cmd::RebaseI(s.clone())),
        sep(),
        item("Copy SHA", true, Cmd::Copy(s.clone(), "SHA copied")),
    ];
    match commit {
        Some(c) => items.push(item("Copy message", true, Cmd::Copy(c.subject, "Message copied"))),
        None => items.push(("Copy message".into(), None)),
    }
    menu(id, x, y, items);
}

pub fn branch_menu(id: u32, x: f32, y: f32, name: &str) {
    let Some(st) = with(id, |v| v.state.clone()).flatten() else { return };
    let b = st.branches.iter().find(|b| b.name == name).cloned();
    let current = st.status.branch.clone();
    let is_current = current.as_deref() == Some(name);
    let on = current.clone().unwrap_or_else(|| "HEAD".into());
    let remote = st.default_remote();
    let gh = st.has_github() && github::token().is_some();
    let n = name.to_string();
    let upstream = b.as_ref().and_then(|b| b.upstream.clone());
    let push_label = match &upstream {
        Some(u) => format!("Push to {u}"),
        None => format!("Push (publish on {})", remote.clone().unwrap_or_else(|| "a remote".into())),
    };
    let mut items = vec![
        item(format!("Check out {name}"), !is_current, Cmd::Checkout { name: n.clone(), remote: None, detach: false }),
        item(format!("Merge {name} into {on}"), !is_current && current.is_some(), Cmd::Merge(n.clone())),
        item(format!("Rebase {on} onto {name}"), !is_current && current.is_some(), Cmd::DropMenu { src: n.clone(), target: on.clone() }),
        sep(),
        item(push_label, remote.is_some(), Cmd::Push { branch: n.clone(), force: false }),
        item("Force push…", upstream.is_some(), Cmd::Push { branch: n.clone(), force: true }),
        item("Pull", is_current && upstream.is_some(), Cmd::Pull(None)),
        item("Set upstream…", !st.remote_branches.is_empty(), Cmd::Upstream(n.clone())),
    ];
    if gh {
        items.push(item("Open a pull request…", true, Cmd::NewPr(n.clone())));
    }
    items.extend([
        sep(),
        item("New branch from here…", true, Cmd::NewBranch(b.as_ref().map(|b| b.sha.clone()).unwrap_or_else(|| n.clone()))),
        item("Rename…", true, Cmd::Rename(n.clone())),
        item(format!("Delete {name}"), !is_current, Cmd::DeleteBranch(n.clone())),
        sep(),
        item("Copy branch name", true, Cmd::Copy(n, "Copied")),
    ]);
    menu(id, x, y, items);
}

pub fn remote_branch_menu(id: u32, x: f32, y: f32, name: &str) {
    let current = current_branch(id);
    let on = current.clone().unwrap_or_else(|| "HEAD".into());
    let n = name.to_string();
    menu(
        id,
        x,
        y,
        vec![
            item(format!("Check out (local branch that follows {name})"), true, Cmd::Checkout { name: n.clone(), remote: Some(n.clone()), detach: false }),
            item(format!("Merge {name} into {on}"), current.is_some(), Cmd::Merge(n.clone())),
            item(format!("Rebase {on} onto {name}"), current.is_some(), Cmd::DropMenu { src: n.clone(), target: on.clone() }),
            sep(),
            item(format!("Delete {name} on the remote"), true, Cmd::DeleteRemoteBranch(n.clone())),
            item("Copy name", true, Cmd::Copy(n, "Copied")),
        ],
    );
}

pub fn tag_menu(id: u32, x: f32, y: f32, name: &str) {
    let remote = default_remote(id);
    let r = remote.clone().unwrap_or_else(|| "remote".into());
    let n = name.to_string();
    menu(
        id,
        x,
        y,
        vec![
            item(format!("Check out {name} (detached)"), true, Cmd::Checkout { name: n.clone(), remote: None, detach: true }),
            item(format!("Push {name} to {r}"), remote.is_some(), Cmd::PushTag(n.clone())),
            sep(),
            item(format!("Delete {name}"), true, Cmd::DeleteTag(n.clone())),
            item(format!("Delete {name} on {r}"), remote.is_some(), Cmd::DeleteRemoteTag(n.clone())),
            item("Copy tag name", true, Cmd::Copy(n, "Copied")),
        ],
    );
}

pub fn stash_menu(id: u32, x: f32, y: f32, r: &str) {
    let r = r.to_string();
    menu(id, x, y, vec![item("Apply", true, Cmd::Stash("apply", r.clone())), item("Pop (apply and delete)", true, Cmd::Stash("pop", r.clone())), sep(), item("Delete", true, Cmd::Stash("drop", r))]);
}

fn file_menu(id: u32, x: f32, y: f32, idx: usize) {
    let Some(f) = with(id, |v| v.files.get(idx).cloned()).flatten() else { return };
    let wip = f.sha.is_empty();
    let path = f.path.clone();
    let mut items = vec![
        item("Show the diff", true, Cmd::Diff(f.clone())),
        item("File history", true, Cmd::History(path.clone())),
        item(if wip { "Blame".to_string() } else { format!("Blame at {}", short(&f.sha)) }, true, Cmd::Blame(path.clone(), f.sha.clone())),
    ];
    if wip && f.conflict {
        items.extend([sep(), item("Resolve…", true, Cmd::Resolve(path.clone())), item("Take ours (current branch)", true, Cmd::ResolveSide(path.clone(), "ours")), item("Take theirs (incoming)", true, Cmd::ResolveSide(path.clone(), "theirs"))]);
    } else if wip {
        items.push(sep());
        if f.staged {
            items.push(item("Unstage", true, Cmd::Unstage(path.clone())));
        } else {
            items.push(item("Stage", true, Cmd::Stage(path.clone())));
            items.push(item("Discard changes", true, Cmd::Discard(path.clone())));
        }
    }
    items.extend([sep(), item("Copy path", true, Cmd::Copy(path, "Copied"))]);
    menu(id, x, y, items);
}

/// A branch dropped on another one: merge or rebase.
pub fn drop_menu(id: u32, x: f32, y: f32, src: &str, target: &str) {
    if src == target || target.is_empty() {
        return;
    }
    let is_current = current_branch(id).as_deref() == Some(target);
    let mut items = vec![
        item(format!("Merge {src} into {target}"), true, Cmd::MergeInto { src: src.to_string(), target: target.to_string(), checkout: !is_current }),
        item(format!("Rebase {target} onto {src}"), true, Cmd::RebaseOnto { target: target.to_string(), onto: src.to_string() }),
    ];
    if !is_current {
        items.push(sep());
        items.push((format!("({target} is checked out first)"), None));
    }
    menu(id, x, y, items);
}

fn run_menu(id: u32, i: usize) {
    if let Some(cmd) = with(id, |v| v.menu.get(i).cloned()).flatten() {
        run(id, cmd);
    }
}

fn toolbar(id: u32, what: &str) {
    match what {
        "side" => {
            if let Some(tab) = with(id, |v| v.mobile).flatten() {
                with(id, |v| v.mobile = Some(if tab == "side" { "graph" } else { "side" }));
                return apply_side(id);
            }
            let (open, wide) = with(id, |v| {
                v.side_open = !v.side_open;
                (v.side_open, v.width >= 900.0)
            })
            .unwrap_or((true, true));
            if wide {
                set_prefs(|p| p.side_closed = !open);
            }
            apply_side(id);
        }
        "refresh" => {
            with(id, |v| v.pulls = None);
            refresh(id, true, false);
        }
        "fetch" => run_busy(id, Cmd::Fetch(None), "gv.fetch", "Fetching…"),
        "pull" => run_busy(id, Cmd::Pull(None), "gv.pull", "Pulling…"),
        "push" => run_busy(id, Cmd::Push { branch: String::new(), force: false }, "gv.push", "Pushing…"),
        "branch" => super::dialogs::branch(id, ""),
        "tag" => super::dialogs::tag(id, ""),
        "stash" => super::dialogs::stash(id),
        "add-remote" => super::dialogs::remote(id),
        "manage-b" | "manage-r" | "manage-t" | "manage-s" => super::manage::open(id, what.chars().last().unwrap_or('b')),
        "manage-merged" => super::manage::merged(id),
        "new-pr" => super::dialogs::new_pull(id, ""),
        "github" => {
            super::dialogs::github();
            for v in all_ids() {
                with(v, |x| x.pulls = None);
                render_side(v);
                maybe_load_pulls(v);
            }
        }
        "reload-prs" => {
            with(id, |v| v.pulls = None);
            maybe_load_pulls(id);
            render_side(id);
        }
        "pop" => {
            let first = with(id, |v| v.state.as_ref().and_then(|s| s.stashes.first().map(|x| x.r#ref.clone()))).flatten();
            if let Some(r) = first {
                run(id, Cmd::Stash("pop", r));
            }
        }
        "stage-all" => act_s(id, quiet(), stage_all),
        "unstage-all" => act_s(id, quiet(), unstage_all),
        "discard-all" => {
            if confirm("Discard all changes?", "Every change in the working tree is thrown away, and new (untracked) files are deleted. This cannot be undone.") {
                act_s(id, quiet(), discard_all);
            }
        }
        "pull-menu" => {
            let (x, y) = mouse();
            let m = pull_mode(id);
            let tick = |k: &str| if m == k { "✓ " } else { "" };
            menu(
                id,
                x,
                y,
                vec![
                    item("Fetch all remotes", true, Cmd::Fetch(None)),
                    sep(),
                    item(format!("{}Pull (fast-forward only)", tick("ff")), true, Cmd::PullMode("ff".into())),
                    item(format!("{}Pull (merge)", tick("merge")), true, Cmd::PullMode("merge".into())),
                    item(format!("{}Pull (rebase)", tick("rebase")), true, Cmd::PullMode("rebase".into())),
                ],
            );
        }
        "push-menu" => {
            let (x, y) = mouse();
            let remote = default_remote(id);
            let gh = with(id, |v| v.state.as_ref().is_some_and(|s| s.has_github())).unwrap_or(false) && github::token().is_some();
            let mut items = vec![item("Push", true, Cmd::Push { branch: String::new(), force: false }), item("Force push (with lease)…", true, Cmd::Push { branch: String::new(), force: true }), sep(), item("Push all tags", remote.is_some(), Cmd::PushAllTags)];
            if gh {
                items.push(item("Push and open a pull request…", true, Cmd::NewPr(String::new())));
            }
            menu(id, x, y, items);
        }
        _ => {}
    }
}

pub fn all_ids() -> Vec<u32> {
    VIEWS.with(|v| v.borrow().keys().copied().collect())
}

pub fn maybe_load_pulls(id: u32) {
    let Some((pulls, remote)) = with(id, |v| (v.pulls.is_some(), v.state.as_ref().map(|s| s.has_github()).unwrap_or(false))) else { return };
    if pulls || !remote || github::token().is_none() {
        return;
    }
    let Some((name, owner, repo)) = github_remote(id) else { return };
    with(id, |v| v.pulls = Some(Pulls::Loading));
    let (o, r) = (owner.clone(), repo.clone());
    bg_v(
        id,
        move || github::pulls(&o, &r),
        move |res| {
            with(id, |v| {
                v.pulls = Some(match res {
                    Ok(pulls) => Pulls::List { remote: name.clone(), slug: (owner.clone(), repo.clone()), pulls },
                    Err(e) => Pulls::Error(e),
                })
            });
            render_side(id);
        },
    );
}

/// The GitHub remote of the view, for pull requests: (remote name, owner, repo).
pub fn github_remote(id: u32) -> Option<(String, String, String)> {
    with(id, |v| {
        if let Some(Pulls::List { remote, slug, .. }) = &v.pulls {
            return Some((remote.clone(), slug.0.clone(), slug.1.clone()));
        }
        let st = v.state.as_ref()?;
        let remotes: Vec<&Remote> = st.remotes.iter().filter(|r| r.github.is_some()).collect();
        let r = remotes.iter().find(|r| r.name == "upstream").or(remotes.iter().find(|r| r.name == "origin")).or(remotes.first())?;
        let (o, n) = r.github.clone()?;
        Some((r.name.clone(), o, n))
    })
    .flatten()
}

pub fn parse_arg(arg: &str) -> Option<(u32, Vec<String>)> {
    let mut parts = arg.split('|');
    let id = parts.next()?.parse().ok()?;
    Some((id, parts.map(String::from).collect()))
}

/// The actions of every view (once).
fn wire() {
    if WIRED.with(|w| w.replace(true)) {
        return;
    }
    rt::on_arg("gitk.tb", |arg, _| {
        if let Some((id, a)) = parse_arg(arg) {
            let what = a.first().cloned().unwrap_or_default();
            defer(move || toolbar(id, &what));
        }
    });
    rt::on_arg("gitk.m", |arg, _| {
        if let Some((id, a)) = parse_arg(arg) {
            if let Some(i) = a.first().and_then(|i| i.parse().ok()) {
                defer(move || run_menu(id, i));
            }
        }
    });
    rt::on_arg("gitk.op", |arg, _| {
        let Some((id, a)) = parse_arg(arg) else { return };
        let action = a.first().cloned().unwrap_or_default();
        defer(move || {
            let Some(op) = with(id, |v| v.state.as_ref().and_then(|s| s.operation.clone())).flatten() else { return };
            if action == "abort" && !confirm(&format!("Abort the {op}?"), "Everything goes back to how it was before it started. Conflict resolutions made so far are lost.") {
                return;
            }
            act_d(id, ActOpts::default(), move |t| operation(t, &op, &action));
        });
    });
    rt::on_arg("gitk.mt", |arg, _| {
        if let Some((id, a)) = parse_arg(arg) {
            let tab: &'static str = match a.first().map(String::as_str) {
                Some("side") => "side",
                Some("detail") => "detail",
                _ => "graph",
            };
            with(id, |v| {
                if v.mobile.is_some() {
                    v.mobile = Some(tab);
                }
            });
            apply_side(id);
        }
    });
    rt::on_arg("gitk.commit", |arg, _| {
        if let Some((id, _)) = parse_arg(arg) {
            defer(move || commit_now(id));
        }
    });
    rt::on_arg("gitk.init", |arg, _| {
        if let Some((id, _)) = parse_arg(arg) {
            act_s(id, done("Repository created"), init);
        }
    });
    rt::on_arg("gitk.f", |arg, _| {
        let Some((id, a)) = parse_arg(arg) else { return };
        let kind = a.first().cloned().unwrap_or_default();
        let idx = a.get(1).and_then(|i| i.parse::<usize>().ok()).unwrap_or(usize::MAX);
        defer(move || {
            let Some(f) = with(id, |v| v.files.get(idx).cloned()).flatten() else { return };
            match kind.as_str() {
                "stage" => run(id, Cmd::Stage(f.path)),
                "unstage" => run(id, Cmd::Unstage(f.path)),
                "discard" => run(id, Cmd::Discard(f.path)),
                "resolve" => run(id, Cmd::Resolve(f.path)),
                _ => run(id, Cmd::Diff(f)),
            }
        });
    });
    rt::on_arg("gitk.d", |arg, _| {
        let Some((id, a)) = parse_arg(arg) else { return };
        let what = a.first().cloned().unwrap_or_default();
        defer(move || {
            let Some((sha, stash)) = with(id, |v| {
                let sha = v.detail.as_ref().map(|d| d.sha.clone()).unwrap_or_default();
                let stash = v.state.as_ref().and_then(|s| s.stashes.iter().find(|x| x.sha == sha).map(|x| x.r#ref.clone()));
                (sha, stash)
            }) else {
                return;
            };
            match what.as_str() {
                "copy-sha" => run(id, Cmd::Copy(sha, "SHA copied")),
                "menu" => {
                    let (x, y) = mouse();
                    commit_menu(id, x, y, &sha);
                }
                "stash-apply" | "stash-pop" | "stash-drop" => {
                    if let Some(r) = stash {
                        let action = match what.as_str() {
                            "stash-apply" => "apply",
                            "stash-pop" => "pop",
                            _ => "drop",
                        };
                        run(id, Cmd::Stash(action, r));
                    }
                }
                _ => {}
            }
        });
    });
    rt::on_arg("gitk.goto", |arg, _| {
        if let Some((id, a)) = parse_arg(arg) {
            if let Some(sha) = a.first().cloned() {
                defer(move || run(id, Cmd::Select(sha)));
            }
        }
    });
    super::overlay::wire();
    super::dialogs::wire();
    super::manage::wire();
}
