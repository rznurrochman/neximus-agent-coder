//! Bulk selection and bulk actions, one component for every menu with long lists (docs/bulk-actions/BRIEF.md).
//!
//! A menu registers each list once with a key (`"docker.c"`) and its actions, then on every drawing of the list:
//! - `update(key, all, visible)`: every row the list has now (id, label), and the ids the filter / search shows;
//!   ids that disappeared leave the selection, hidden rows stay selected but are never acted on;
//! - `draw_bar(key, host)`: the "Select all" checkbox and, while something is selected, the action bar
//!   ("3 selected · Start (1) · Stop (2) · Delete (3) · ✕");
//! - `check_xml(key, id)` in each row, and `card_class(key, id)` for its Border ("card selected" while selected);
//! - `card_click(key, id)` given to the row's `CardHooks::click` (a click on a selected list toggles the row: a big
//!   target on a phone), `keys(key, widget)` once on the list's section (Ctrl+A, Esc, Delete).
//!
//! An action says which ids it applies to (`applies`: `Err(reason)` skips the id and the dialog says why, an empty
//! reason leaves it out silently), what to warn about per id and for the whole run, its options (checkboxes), and
//! how to run one id (`each`, or `run` to prepare the worker on the UI thread). `open(key, action, ids, word)` opens
//! the confirmation for any set of ids (a menu's "Delete unused" / "Delete all"; `word` must then be typed).
//! The run is one id after the other in a thread, with "4 / 12" progress and Cancel between ids; the summary lists
//! every id as done or failed with the reason, with "Retry failed". The list's `done` is called once at the end.
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The ticked options of a run (option key -> ticked).
pub type Opts = BTreeMap<String, bool>;

/// Reads an option (false when the action has no such option).
pub fn on(opts: &Opts, key: &str) -> bool {
    opts.get(key).copied().unwrap_or(false)
}

/// Runs one id on the worker thread: Ok(detail shown in the summary, may be empty) or Err(why it failed).
pub type Worker = Box<dyn FnMut(&str, &Opts) -> Result<String, String> + Send>;

/// Runs once after the last id, in the run's thread, with the outcomes so far (`run_batch`): a list whose ids only
/// stage a change (cron's crontab, the proxy's config) writes it here, once, and turns outcomes into failures when
/// that write failed.
pub type Commit = Box<dyn FnOnce(&mut Summary) + Send>;

type Applies = Rc<dyn Fn(&str, &Opts) -> Result<(), String>>;
type Warn = Rc<dyn Fn(&str, &Opts) -> Option<String>>;
type Notes = Rc<dyn Fn(&[String], &Opts) -> Vec<String>>;
type Detail = Rc<dyn Fn(&str, &Opts) -> Option<String>>;
type Start = Rc<dyn Fn(&Opts) -> Result<(Worker, Option<Commit>), String>>;
type Before = Rc<dyn Fn(&[String]) -> bool>;

/// Runs every id of a run at once in the run's thread (one transaction: the firewall's rules are applied together),
/// giving the result of each id (detail or why it failed).
pub type BatchWorker = Box<dyn FnOnce(&[String], &Opts) -> Vec<(String, Result<String, String>)> + Send>;
type BatchStart = Rc<dyn Fn(&Opts) -> Result<BatchWorker, String>>;
type Typed = Rc<dyn Fn(usize) -> String>;


/// A checkbox of the confirmation dialog.
#[derive(Clone)]
pub struct Opt {
    pub key: String,
    pub label: String,
    pub tip: String,
    pub default: bool,
}

/// One bulk action of a list.
#[derive(Clone)]
pub struct Action {
    pub name: String,
    pub label: String,
    /// the progress title ("Deleting")
    pub verb: String,
    pub danger: bool,
    /// shown in the action bar (false: only opened by `open`)
    pub in_bar: bool,
    /// the Delete key opens it for the selection
    pub delete_key: bool,
    pub options: Vec<Opt>,
    /// "This cannot be undone." and the like, under the title
    pub subtitle: String,
    /// a text to type before it runs, whoever opens it (the bar, the Delete key, `open` without a word)
    pub word: Option<String>,
    applies: Applies,
    warn: Warn,
    detail: Detail,
    notes: Notes,
    start: Start,
    before: Option<Before>,
    batch: Option<BatchStart>,
    /// the text to type before it runs, made from how many ids it acts on ("delete 3 secrets")
    typed: Option<Typed>,
}

impl Action {
    pub fn new(name: &str, label: &str) -> Action {
        Action {
            name: name.into(),
            label: label.into(),
            verb: format!("{label}…"),
            danger: false,
            in_bar: true,
            delete_key: false,
            options: Vec::new(),
            subtitle: String::new(),
            word: None,
            applies: Rc::new(|_, _| Ok(())),
            warn: Rc::new(|_, _| None),
            detail: Rc::new(|_, _| None),
            notes: Rc::new(|_, _| Vec::new()),
            start: Rc::new(|_| Err("This action does nothing.".into())),
            before: None,
            batch: None,
            typed: None,
        }
    }
    /// A red button, and the Delete key opens it.
    pub fn danger(mut self) -> Action {
        self.danger = true;
        self.delete_key = true;
        self
    }
    pub fn verb(mut self, v: &str) -> Action {
        self.verb = v.into();
        self
    }
    pub fn subtitle(mut self, s: &str) -> Action {
        self.subtitle = s.into();
        self
    }
    /// The text to type before it runs, also when the bar or the Delete key opens it (SQL: the database name).
    #[allow(dead_code)]
    pub fn word(mut self, w: &str) -> Action {
        self.word = Some(w.into());
        self
    }
    /// Not in the action bar: opened by the menu with `open` (e.g. "System prune").
    pub fn hidden(mut self) -> Action {
        self.in_bar = false;
        self.delete_key = false;
        self
    }
    pub fn option(mut self, key: &str, label: &str, default: bool, tip: &str) -> Action {
        self.options.push(Opt { key: key.into(), label: label.into(), tip: tip.into(), default });
        self
    }
    /// Which ids it applies to; `Err(reason)` skips one (an empty reason leaves it out without a word). The options
    /// are given: ticking "Force" may make a running container deletable. Called on the UI thread.
    pub fn applies(mut self, f: impl Fn(&str, &Opts) -> Result<(), String> + 'static) -> Action {
        self.applies = Rc::new(f);
        self
    }
    /// A warning shown next to one id ("used by 2 containers").
    pub fn warn(mut self, f: impl Fn(&str, &Opts) -> Option<String> + 'static) -> Action {
        self.warn = Rc::new(f);
        self
    }
    /// A plain note next to one id in the confirmation (its size, what it frees).
    pub fn detail(mut self, f: impl Fn(&str, &Opts) -> Option<String> + 'static) -> Action {
        self.detail = Rc::new(f);
        self
    }
    /// Warnings about the whole run (the ids it will act on), shown above the list.
    pub fn notes(mut self, f: impl Fn(&[String], &Opts) -> Vec<String> + 'static) -> Action {
        self.notes = Rc::new(f);
        self
    }
    /// Always asks for a typed confirmation, made from the number of ids it acts on when the dialog opens (the
    /// `word` of `open` wins when given): e.g. `|n| format!("delete {n} secrets")`.
    pub fn typed(mut self, f: impl Fn(usize) -> String + 'static) -> Action {
        self.typed = Some(Rc::new(f));
        self
    }
    /// Prepares the run on the UI thread (e.g. takes the connection) and returns the worker that runs each id in
    /// the run's thread. An Err is shown and nothing runs.
    pub fn run(mut self, f: impl Fn(&Opts) -> Result<Worker, String> + 'static) -> Action {
        self.start = Rc::new(move |o| f(o).map(|w| (w, None)));
        self
    }
    /// `run` for a list that writes once at the end: the worker stages each id (checks it, returns its detail), the
    /// commit then does the one write for all of them and may fail ids (see `Commit`). Cancel stops the staging;
    /// what was staged is still committed.
    pub fn run_batch(mut self, f: impl Fn(&Opts) -> Result<(Worker, Commit), String> + 'static) -> Action {
        self.start = Rc::new(move |o| f(o).map(|(w, c)| (w, Some(c))));
        self
    }
    /// Asked on the UI thread before the confirmation opens, with the ids it opens for (e.g. "Scale to how many
    /// replicas?" kept by the menu for `applies` / `detail` / the worker); false opens nothing.
    pub fn before(mut self, f: impl Fn(&[String]) -> bool + 'static) -> Action {
        self.before = Some(Rc::new(f));
        self
    }
    /// Every id at once instead of one after the other: `f` prepares on the UI thread (as `run`), the worker then
    /// gets all ids in the run's thread and answers for each. No Cancel: it is one change.
    pub fn batch(mut self, f: impl Fn(&Opts) -> Result<BatchWorker, String> + 'static) -> Action {
        self.batch = Some(Rc::new(f));
        self
    }
    #[allow(dead_code)] // for the menus that need nothing from the UI thread
    /// The same for work that needs nothing from the UI thread: `f` runs each id in the run's thread.
    pub fn each(mut self, f: impl Fn(&str, &Opts) -> Result<String, String> + Send + Sync + 'static) -> Action {
        let f = Arc::new(f);
        self.start = Rc::new(move |_| {
            let f = f.clone();
            Ok((Box::new(move |id: &str, o: &Opts| f(id, o)) as Worker, None))
        });
        self
    }
}

// ---------- the selection (no UI: unit-tested) ----------

/// The ids selected in one list.
#[derive(Default, Debug, Clone)]
pub struct Selection {
    ids: HashSet<String>,
}

impl Selection {
    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }
    pub fn set(&mut self, id: &str, on: bool) {
        if on {
            self.ids.insert(id.to_string());
        } else {
            self.ids.remove(id);
        }
    }
    pub fn toggle(&mut self, id: &str) {
        let on = !self.contains(id);
        self.set(id, on);
    }
    pub fn clear(&mut self) {
        self.ids.clear();
    }
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
    pub fn len(&self) -> usize {
        self.ids.len()
    }
    /// Selects every visible row ("Select all" never reaches rows the filter hides).
    pub fn select_all(&mut self, visible: &[String]) {
        self.ids.extend(visible.iter().cloned());
    }
    /// Keeps only ids that still exist (after a refresh).
    pub fn retain(&mut self, existing: &HashSet<String>) {
        self.ids.retain(|i| existing.contains(i));
    }
    /// The selected rows the list shows now, in its order: what an action acts on.
    pub fn visible(&self, visible: &[String]) -> Vec<String> {
        visible.iter().filter(|i| self.ids.contains(*i)).cloned().collect()
    }
    /// Every visible row is selected (and there is one).
    pub fn all_of(&self, visible: &[String]) -> bool {
        !visible.is_empty() && visible.iter().all(|i| self.ids.contains(i))
    }
}

/// What the confirmation shows: the ids acted on (with a warning each) and the ids skipped (with the reason).
#[derive(Default, Debug, Clone, PartialEq)]
pub struct Plan {
    pub items: Vec<(String, Option<String>)>,
    pub skipped: Vec<(String, String)>,
}

impl Plan {
    pub fn ids(&self) -> Vec<String> {
        self.items.iter().map(|i| i.0.clone()).collect()
    }
}

pub fn plan(action: &Action, ids: &[String], opts: &Opts) -> Plan {
    let mut p = Plan::default();
    for id in ids {
        match (action.applies)(id, opts) {
            Ok(()) => p.items.push((id.clone(), (action.warn)(id, opts))),
            Err(r) if r.is_empty() => {}
            Err(r) => p.skipped.push((id.clone(), r)),
        }
    }
    p
}

/// The result of one id.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub id: String,
    pub ok: bool,
    /// the detail when it worked, the reason when it failed
    pub text: String,
}

/// The end of a run.
#[derive(Debug, Clone, Default)]
pub struct Summary {
    pub action: String,
    pub outcomes: Vec<Outcome>,
    /// ids not reached because the run was cancelled
    pub not_run: Vec<String>,
    pub cancelled: bool,
}

impl Summary {
    pub fn ok(&self) -> usize {
        self.outcomes.iter().filter(|o| o.ok).count()
    }
    pub fn failed(&self) -> Vec<String> {
        self.outcomes.iter().filter(|o| !o.ok).map(|o| o.id.clone()).collect()
    }
}

/// Runs `ids` one after the other (the run's thread): `progress(done, total, next id)` before each, `cancel`
/// checked between ids. A worker that panics fails its id instead of ending the run.
pub fn run_all(worker: &mut Worker, ids: &[String], opts: &Opts, cancel: &AtomicBool, progress: &mut dyn FnMut(usize, usize, &str)) -> Summary {
    let mut s = Summary::default();
    for (n, id) in ids.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            s.cancelled = true;
            s.not_run = ids[n..].to_vec();
            break;
        }
        progress(n, ids.len(), id);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker(id, opts))).unwrap_or_else(|_| Err("It stopped with an internal error.".into()));
        s.outcomes.push(match r {
            Ok(text) => Outcome { id: id.clone(), ok: true, text },
            Err(text) => Outcome { id: id.clone(), ok: false, text },
        });
    }
    progress(s.outcomes.len(), ids.len(), "");
    s
}

/// Runs a batch worker for `ids`: one outcome per id in their order (an id it gave no answer for failed); a worker
/// that panics fails every id.
pub fn run_batch(worker: BatchWorker, ids: &[String], opts: &Opts) -> Summary {
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker(ids, opts))).unwrap_or_else(|_| ids.iter().map(|i| (i.clone(), Err("It stopped with an internal error.".to_string()))).collect());
    let by: HashMap<String, Result<String, String>> = res.into_iter().collect();
    let outcomes = ids
        .iter()
        .map(|id| match by.get(id) {
            Some(Ok(t)) => Outcome { id: id.clone(), ok: true, text: t.clone() },
            Some(Err(t)) => Outcome { id: id.clone(), ok: false, text: t.clone() },
            None => Outcome { id: id.clone(), ok: false, text: "No answer for it.".into() },
        })
        .collect();
    Summary { action: String::new(), outcomes, not_run: Vec::new(), cancelled: false }
}

/// From a worker (the run's thread): runs `f` on the UI thread and waits for its result, for work that only the UI
/// thread may do (the app's store, sessions, widgets). The UI keeps drawing meanwhile (the dialog is not modal).
pub fn on_ui<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    rt::post(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(120)).map_err(|_| "The window did not answer.".to_string())
}

/// Runs a batch's commit; a commit that panics fails every id that had worked (nothing is known to be written).
pub fn commit_all(c: Commit, s: &mut Summary) {
    let mut copy = s.clone();
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| c(&mut copy))).is_ok() {
        *s = copy;
    } else {
        for o in s.outcomes.iter_mut().filter(|o| o.ok) {
            o.ok = false;
            o.text = "It stopped with an internal error.".into();
        }
    }
}

// ---------- the registered lists ----------

/// A list: what its items are called, its actions, how to draw it again and what to do after a run.
pub struct List {
    pub one: String,
    pub many: String,
    pub actions: Vec<Action>,
    redraw: Rc<dyn Fn()>,
    done: Rc<dyn Fn(&Summary)>,
}

impl List {
    /// `one` / `many`: the items' name ("container", "containers").
    pub fn new(one: &str, many: &str) -> List {
        List { one: one.into(), many: many.into(), actions: Vec::new(), redraw: Rc::new(|| {}), done: Rc::new(|_| {}) }
    }
    pub fn action(mut self, a: Action) -> List {
        self.actions.push(a);
        self
    }
    /// Draws the list again (its rows and bar): called after the selection changed.
    pub fn redraw(mut self, f: impl Fn() + 'static) -> List {
        self.redraw = Rc::new(f);
        self
    }
    /// Called once when a run ended (a refresh of the list, a toast is shown already).
    pub fn done(mut self, f: impl Fn(&Summary) + 'static) -> List {
        self.done = Rc::new(f);
        self
    }
}

struct State {
    list: Rc<List>,
    sel: Selection,
    visible: Vec<String>,
    labels: HashMap<String, String>,
    running: bool,
}

thread_local! {
    static LISTS: RefCell<HashMap<String, State>> = RefCell::new(HashMap::new());
}

fn with<T>(key: &str, f: impl FnOnce(&mut State) -> T) -> Option<T> {
    LISTS.with(|l| l.try_borrow_mut().ok().and_then(|mut l| l.get_mut(key).map(f)))
}

fn bind_actions() {
    thread_local!(static BOUND: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if BOUND.with(|b| b.replace(true)) {
        return;
    }
    // bulk.t:KEY|ID toggles a row, bulk.all:KEY the visible rows, bulk.clear:KEY, bulk.a:KEY|ACTION opens an action
    rt::on_arg("bulk.t", |arg, sender| {
        if let Some((key, id)) = split(arg) {
            // a scripted action (no checkbox) toggles
            let on = if sender == R_INVALID_ID { !is_selected(&key, &id) } else { unsafe { Rcheckbox_is_checked(sender) != 0 } };
            if with(&key, |s| s.sel.set(&id, on)).is_some() {
                redraw_later(&key);
            }
        }
    });
    rt::on_arg("bulk.all", |key, sender| {
        let on = sender == R_INVALID_ID || unsafe { Rcheckbox_is_checked(sender) } != 0;
        if on {
            select_all(key);
        } else {
            clear(key);
        }
    });
    rt::on_arg("bulk.clear", |key, _| clear(key));
    rt::on_arg("bulk.a", |arg, _| {
        if let Some((key, name)) = split(arg) {
            let ids = selected(&key);
            let key2 = key.clone();
            rt::later(0.0, move || open(&key2, &name, ids, None));
        }
    });
    rt::on_arg("bulk.more", |key, _| more_menu(key));
    rt::on_arg("bulk.dlg", |arg, sender| dialog_action(arg, sender));
}

fn enc(id: &str) -> String {
    id.replace('%', "%25").replace('|', "%7C")
}

fn split(arg: &str) -> Option<(String, String)> {
    let (k, i) = arg.split_once('|')?;
    Some((k.to_string(), i.replace("%7C", "|").replace("%25", "%")))
}

fn redraw_later(key: &str) {
    redraw_focus(key, None);
}

/// Draws the list again on the next tick (after the event of the checkbox, which the drawing replaces). The focus
/// goes back to the widget of the same name (or to `focus`), so Ctrl+A / Esc / Delete keep working on the list.
fn redraw_focus(key: &str, focus: Option<String>) {
    let key = key.to_string();
    rt::later(0.0, move || {
        let win = app::window();
        let had = crate::remote::lively::name_of(unsafe { Rwindow_get_focused_widget(win) });
        let name = focus.or_else(|| had.starts_with("bulk.").then_some(had));
        if let Some(f) = with(&key, |s| s.list.redraw.clone()) {
            f();
        }
        if let Some(n) = name {
            let w = find(win, &n);
            if w != R_INVALID_ID {
                unsafe { Rwidget_focus(w) };
            }
        }
    });
}

/// Registers a list (again: its actions are replaced, its selection kept).
pub fn register(key: &str, list: List) {
    bind_actions();
    let list = Rc::new(list);
    LISTS.with(|l| {
        let mut l = l.borrow_mut();
        match l.get_mut(key) {
            Some(s) => s.list = list,
            None => {
                l.insert(key.to_string(), State { list, sel: Selection::default(), visible: Vec::new(), labels: HashMap::new(), running: false });
            }
        }
    });
}

/// Before drawing the rows: every row the list has (id, label; the selection drops the other ids) and the ids
/// shown now, in their order (what "Select all" takes and actions act on).
pub fn update(key: &str, all: Vec<(String, String)>, visible: Vec<String>) {
    let ids: HashSet<String> = all.iter().map(|a| a.0.clone()).collect();
    with(key, |s| {
        s.sel.retain(&ids);
        s.visible = visible;
        s.labels = all.into_iter().collect();
    });
}

/// The selected rows the list shows now.
pub fn selected(key: &str) -> Vec<String> {
    with(key, |s| s.sel.visible(&s.visible)).unwrap_or_default()
}

pub fn is_selected(key: &str, id: &str) -> bool {
    with(key, |s| s.sel.contains(id)).unwrap_or(false)
}

pub fn select_all(key: &str) {
    if with(key, |s| {
        let v = s.visible.clone();
        s.sel.select_all(&v)
    })
    .is_some()
    {
        redraw_later(key);
    }
}

pub fn clear(key: &str) {
    if with(key, |s| s.sel.clear()).is_some() {
        redraw_later(key);
    }
}

/// Ticks (or unticks) a set of rows at once (a group's own checkbox: a project, a kind); `redraw` draws the list
/// again after it.
pub fn set_many(key: &str, ids: &[String], on: bool, redraw: bool) {
    if with(key, |s| ids.iter().for_each(|id| s.sel.set(id, on))).is_some() && redraw {
        redraw_later(key);
    }
}

/// The label of an id (its row's, else the id).
#[allow(dead_code)]
pub fn label(key: &str, id: &str) -> String {
    with(key, |s| s.labels.get(id).cloned()).flatten().unwrap_or_else(|| id.to_string())
}

/// The Border class of a row.
pub fn card_class(key: &str, id: &str) -> &'static str {
    if is_selected(key, id) {
        "card selected"
    } else {
        "card"
    }
}

/// The checkbox of a row (≥ 32 px to tap on a phone: the row itself toggles too, see `card_click`).
pub fn check_xml(key: &str, id: &str) -> String {
    format!(
        r#"<Checkbox Name="bulk.c:{k}|{n}" Text="" Checked="{c}" Tooltip="Select (Ctrl+A: all shown, Esc: none)" OnClicked="bulk.t:{k}|{n}"/>"#,
        k = esc(key),
        n = esc(&enc(id)),
        c = is_selected(key, id),
    )
}

/// For `CardHooks::click`: while something is selected a click on the row toggles it, Ctrl+click always does.
pub fn card_click(key: &str, id: &str) -> impl Fn(&REvent) -> bool + 'static {
    let (key, id) = (key.to_string(), id.to_string());
    move |e: &REvent| {
        let ctrl = e.modifiers & (R_MOD_CTRL as u32 | R_MOD_SUPER as u32) != 0;
        let any = with(&key, |s| !s.sel.is_empty()).unwrap_or(false);
        if !(ctrl || any) {
            return false;
        }
        with(&key, |s| s.sel.toggle(&id));
        // its checkbox takes the focus: the keys of the list work from here
        redraw_focus(&key, Some(format!("bulk.c:{key}|{}", enc(&id))));
        true
    }
}

/// Ctrl/Cmd+A selects the rows shown, Esc clears, Delete opens the delete action, while a widget of `widget`
/// (the list's section) has the focus and it is not a text field.
pub fn keys(key: &str, widget: Rid) {
    let key = key.to_string();
    crate::remote::lively::on_event(widget, move |e| key_event(&key, e));
}

/// Ctrl/Cmd+A, Esc and Delete for the list `key` (true: the key was used).
fn key_event(key: &str, e: &REvent) -> bool {
    if e.type_ != R_EVENT_KEY_DOWN {
        return false;
    }
    let t = unsafe { Rwidget_get_type(e.target) };
    if t == R_WIDGET_TEXT_INPUT || t == R_WIDGET_TEXT_EDITOR {
        return false;
    }
    let ctrl = e.modifiers & (R_MOD_CTRL as u32 | R_MOD_SUPER as u32) != 0;
    match e.key {
        R_KEY_A if ctrl => select_all(key),
        R_KEY_ESCAPE if !selected(key).is_empty() => clear(key),
        R_KEY_DELETE => {
            let name = with(key, |s| s.list.actions.iter().find(|a| a.delete_key).map(|a| a.name.clone())).flatten();
            let ids = selected(key);
            match name {
                Some(n) if !ids.is_empty() => {
                    let k = key.to_string();
                    rt::later(0.0, move || open(&k, &n, ids, None));
                }
                _ => return false,
            }
        }
        _ => return false,
    }
    true
}

// ---------- a Raven Table as the list ----------
//
// A Table has one selected row and no checkboxes, so its first column is the check column (`check_cell` in each
// row, `check_rgb` for its colour, `CHECK_COLUMN` as its header and width). `table(key, t)` puts the hook on it:
// a click in the check column, a Ctrl/Cmd+click on a row, or a click on any row while something is selected
// toggles the row instead of selecting it (the table's own selection stays where it was); a click on the check
// column's header selects all shown / none; Space toggles the selected row; Ctrl+A, Esc and Delete as `keys`. The
// rows of the table are the `visible` ids of `update`, in that order. The menu's selection callback starts with
// `if bulk::table_click(key) { return; }` and its activation (double click) with
// `if bulk::table_toggled() { return; }`.

/// The header, width, fill and alignment of the check column (for `table_columns`).
pub const CHECK_COLUMN: (&str, f32, f32, f32) = ("\u{f096}", 34.0, 0.0, 0.5);

thread_local! {
    /// a click that toggles a row of a bulk table: (key, table, the row the table had selected before it)
    static TABLE_CLICK: RefCell<Option<(String, Rid, i32)>> = const { RefCell::new(None) };
    /// the last click toggled a row (so its double click does not open it)
    static TOGGLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// when the last right click on a bulk table came (its menu selects the row with a left click of its own)
    static RIGHT_AT: std::cell::Cell<Option<std::time::Instant>> = const { std::cell::Cell::new(None) };
}

/// The check column's cell of a row: a ticked or an empty box.
pub fn check_cell(key: &str, id: &str) -> String {
    if is_selected(key, id) { "\u{f046}" } else { "\u{f096}" }.to_string()
}

/// The colour of the check column's cell of a row (the accent while selected), for the table's colour callback.
pub fn check_rgb(key: &str, row: usize) -> Option<(f32, f32, f32)> {
    let on = with(key, |s| s.visible.get(row).is_some_and(|id| s.sel.contains(id))).unwrap_or(false);
    Some(if on { crate::views::services::linux::widgets::rgb(if ui::app_is_dark() { "#60a5fa" } else { "#2563eb" }) } else { crate::views::services::linux::widgets::status_rgb("off") })
}

/// Makes `table` a bulk list (see above). Call it after the table's own right-click menu is set up: that menu keeps
/// working.
pub fn table(key: &str, table: Rid) {
    if table == R_INVALID_ID {
        return;
    }
    let key = key.to_string();
    crate::remote::lively::also_on_event(table, move |e| table_event(&key, table, e) || crate::views::rowfx::table_event_of(table, e));
}

fn table_event(key: &str, table: Rid, e: &REvent) -> bool {
    match e.type_ {
        R_EVENT_KEY_DOWN if e.key == R_KEY_SPACE => {
            let row = unsafe { Rtable_get_selected(table) };
            let Some(id) = with(key, |s| if row >= 0 { s.visible.get(row as usize).cloned() } else { None }).flatten() else { return false };
            with(key, |s| s.sel.toggle(&id));
            redraw_later(key);
            true
        }
        R_EVENT_KEY_DOWN => key_event(key, e),
        R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_RIGHT => {
            RIGHT_AT.with(|r| r.set(Some(std::time::Instant::now())));
            false
        }
        R_EVENT_MOUSE_DOWN if e.button == R_MOUSE_LEFT => {
            TOGGLED.with(|t| t.set(false));
            // the left click a right-click menu makes to select its row
            if RIGHT_AT.with(|r| r.get()).is_some_and(|t| t.elapsed().as_secs_f32() < 0.5) {
                return false;
            }
            let row_h = unsafe { Rwidget_get_metric(table, R_METRIC_ROW_HEIGHT) };
            let check = unsafe { Rtable_get_column_width(table, 0) }.max(24.0);
            let in_check = e.local_x >= 1.0 && e.local_x < 1.0 + check;
            if e.local_y < 1.0 + row_h + 4.0 {
                if !in_check {
                    return false;
                }
                // the header of the check column: every row shown, or none
                if with(key, |s| s.sel.all_of(&s.visible)).unwrap_or(false) {
                    clear(key);
                } else {
                    select_all(key);
                }
                return true;
            }
            let ctrl = e.modifiers & (R_MOD_CTRL as u32 | R_MOD_SUPER as u32) != 0;
            let any = with(key, |s| !s.sel.is_empty()).unwrap_or(false);
            if !(ctrl || any || in_check) {
                return false;
            }
            // the table selects the row under the pointer from nothing, so its callback always comes (with the
            // row), and `table_click` toggles that row and puts the old selection back
            let prev = unsafe { Rtable_get_selected(table) };
            TABLE_CLICK.with(|c| *c.borrow_mut() = Some((key.to_string(), table, prev)));
            unsafe { Rtable_set_selected(table, -1) };
            rt::later(0.0, || {
                // no row there (below the last one, on a scroll bar): nothing toggled
                if let Some((_, t, p)) = TABLE_CLICK.with(|c| c.borrow_mut().take()) {
                    if unsafe { Rwidget_is_valid(t) } != 0 {
                        unsafe { Rtable_set_selected(t, p) };
                    }
                }
            });
            false
        }
        _ => false,
    }
}

/// At the start of the table's selection callback: true when the selection came from a click that toggles a row
/// (the row is toggled here, the table's old selection is back), so the callback does nothing else.
pub fn table_click(key: &str) -> bool {
    let Some((k, table, prev)) = TABLE_CLICK.with(|c| c.borrow().clone()) else { return false };
    if k != key {
        return false;
    }
    TABLE_CLICK.with(|c| *c.borrow_mut() = None);
    let row = unsafe { Rtable_get_selected(table) };
    if let Some(id) = with(key, |s| if row >= 0 { s.visible.get(row as usize).cloned() } else { None }).flatten() {
        with(key, |s| s.sel.toggle(&id));
        TOGGLED.with(|t| t.set(true));
    }
    unsafe { Rtable_set_selected(table, prev) };
    redraw_focus(key, None);
    // the table keeps the focus for Ctrl+A / Esc / Space
    unsafe { Rwidget_focus(table) };
    true
}

/// At the start of the table's activation callback (a double click): true when that click toggled a row.
pub fn table_toggled() -> bool {
    TOGGLED.with(|t| t.get())
}

/// The "Select all" checkbox and, while something is selected, the action bar.
pub fn bar_xml(key: &str) -> String {
    let Some((visible, sel, list, running)) = with(key, |s| (s.visible.clone(), s.sel.clone(), s.list.clone(), s.running)) else {
        return String::new();
    };
    let chosen = sel.visible(&visible);
    let all = sel.all_of(&visible);
    let k = esc(key);
    let head = if chosen.is_empty() { format!("Select all ({})", visible.len()) } else { format!("{} selected", chosen.len()) };
    let mut out = format!(r#"<Checkbox Name="bulk.all:{k}" Text="{}" Checked="{all}" Tooltip="Select every {} shown (Ctrl+A)" OnClicked="bulk.all:{k}" MinHeight="32"/>"#, esc(&head), esc(&list.one));
    if visible.is_empty() {
        return format!(r#"<WrapBox Spacing="6" Name="bulk.bar:{k}"><Label Class="muted" Text="Nothing to select"/></WrapBox>"#);
    }
    let hidden = sel.len().saturating_sub(chosen.len());
    if !chosen.is_empty() {
        let narrow = crate::views::responsive::narrow();
        let mut shown = 0;
        for a in list.actions.iter().filter(|a| a.in_bar) {
            let opts = defaults(a);
            let n = plan(a, &chosen, &opts).items.len();
            // a phone keeps the first two actions and the delete in the bar, the others go under "More"
            if narrow && shown >= 2 && !a.danger {
                continue;
            }
            shown += 1;
            out.push_str(&format!(
                r#"<Button Text="{}" OnClicked="bulk.a:{k}|{}"{}{}/>"#,
                esc(&format!("{} ({n})", a.label)),
                esc(&a.name),
                if a.danger { r#" Class="danger""# } else { "" },
                if n == 0 && !a.danger || running { r#" Enabled="false""# } else { "" },
            ));
        }
        if narrow && list.actions.iter().filter(|a| a.in_bar && !a.danger).count() > 2 {
            out.push_str(&format!(r#"<Button Text="More ▾" OnClicked="bulk.more:{k}"/>"#));
        }
        out.push_str(&format!(r#"<Button Text="✕" Style="Flat" Tooltip="Clear the selection (Esc)" OnClicked="bulk.clear:{k}"/>"#));
    }
    if hidden > 0 {
        out.push_str(&format!(r#"<Label Class="muted" Text="{}" Tooltip="Rows the filter hides are never acted on"/>"#, esc(&format!("+{hidden} hidden by the filter"))));
    }
    format!(r#"<WrapBox Spacing="6" Name="bulk.bar:{k}">{out}</WrapBox>"#)
}

/// Draws the bar into `host` (a VBox above the list).
pub fn draw_bar(key: &str, host: Rid) {
    if host == R_INVALID_ID {
        return;
    }
    ui::clear(host);
    ui::add_xml(host, &bar_xml(key));
}

fn more_menu(key: &str) {
    let Some(list) = with(key, |s| s.list.clone()) else { return };
    let chosen = selected(key);
    let items: Vec<(String, String)> = list
        .actions
        .iter()
        .filter(|a| a.in_bar && !a.danger)
        .map(|a| {
            let n = plan(a, &chosen, &defaults(a)).items.len();
            (format!("{} ({n})", a.label), if n == 0 { String::new() } else { format!("bulk.a:{key}|{}", a.name) })
        })
        .collect();
    crate::views::rowfx::menu_at_pointer(&items);
}

fn defaults(a: &Action) -> Opts {
    a.options.iter().map(|o| (o.key.clone(), o.default)).collect()
}

// ---------- the dialog: confirm, progress, summary ----------

struct Dialog {
    key: String,
    action: Action,
    ids: Vec<String>,
    opts: Opts,
    word: Option<String>,
    content: Rid,
    cancel: Arc<AtomicBool>,
    /// 0 confirm, 1 running, 2 summary
    phase: u8,
    summary: Option<Summary>,
    labels: HashMap<String, String>,
}

thread_local! {
    static DIALOG: RefCell<Option<Dialog>> = const { RefCell::new(None) };
}

type Closed = Option<Box<dyn FnOnce(i32)>>;
unsafe extern "C" fn closed_cb(_c: Rid, result: c_int, d: *mut c_void) {
    let mut b = Box::from_raw(d as *mut Closed);
    if let Some(f) = b.take() {
        f(result);
    }
}

/// The widest a dialog may be in this window.
fn dialog_width(want: f32) -> f32 {
    want.min(crate::views::responsive::width() - 24.0).max(280.0)
}

const SHOW_MAX: usize = 150;

/// Opens the confirmation of `action` for `ids` (the selection, or a menu's own set: "Delete unused"). `word`:
/// the text to type before it runs ("docker" for Delete all).
pub fn open(key: &str, action: &str, ids: Vec<String>, word: Option<&str>) {
    open_with(key, action, ids, word, &[]);
}

/// `open` with some options ticked (or not) from the start: a row's own Delete of a running container ticks Force.
pub fn open_with(key: &str, action: &str, ids: Vec<String>, word: Option<&str>, preset: &[(&str, bool)]) {
    let Some((list, labels)) = with(key, |s| (s.list.clone(), s.labels.clone())) else { return };
    let Some(mut a) = list.actions.iter().find(|a| a.name == action).cloned() else { return };
    for (k, v) in preset {
        if let Some(o) = a.options.iter_mut().find(|o| o.key == *k) {
            o.default = *v;
        }
    }
    if DIALOG.with(|d| d.borrow().as_ref().is_some_and(|d| d.phase == 1)) {
        crate::views::toast_error("A bulk action is running: wait for it, or cancel it.");
        return;
    }
    if let Some(b) = a.before.clone() {
        if !b(&ids) {
            return;
        }
    }
    close_dialog();
    let opts = defaults(&a);
    // the text to type: the caller's, else the action's own (SQL: the database name), else one made from the count
    let typed = a.typed.as_ref().map(|f| f(plan(&a, &ids, &opts).items.len()));
    let word: Option<String> = word.map(String::from).or_else(|| a.word.clone()).or(typed);
    let word = word.as_deref();
    let w = dialog_width(600.0);
    let options: String = a
        .options
        .iter()
        .map(|o| format!(r#"<Checkbox Name="bulk.dlg.opt:{}" Text="{}" Checked="{}" Tooltip="{}" OnClicked="bulk.dlg:opt|{}" MinHeight="32"/>"#, esc(&o.key), esc(&o.label), o.default, esc(&o.tip), esc(&enc(&o.key))))
        .collect();
    let word_xml = match word {
        Some(wd) => format!(
            r#"<VBox Spacing="4"><Label Class="dim" Wrap="true" Text="{}"/><TextInput Name="bulk.dlg.word" Placeholder="{}"/></VBox>"#,
            esc(&format!("Type {wd} to confirm.")),
            esc(wd)
        ),
        None => String::new(),
    };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{w}">
<VBox Spacing="8">
  <Label Name="bulk.dlg.title" Text="" TextSize="16" Wrap="true"/>
  <Label Name="bulk.dlg.sub" Class="dim" Wrap="true" Text="{sub}" Visibility="{subv}"/>
  <VBox Name="bulk.dlg.opts" Spacing="2" Visibility="{optv}">{options}</VBox>
  <ScrollBox MaxHeight="320"><VBox Name="bulk.dlg.body" Spacing="4" Slot.Padding="0,0,10,0"/></ScrollBox>
  <VBox Name="bulk.dlg.wordbox">{word_xml}</VBox>
  <VBox Name="bulk.dlg.buttons"/>
</VBox>
</Border>"#,
        sub = esc(&a.subtitle),
        subv = if a.subtitle.is_empty() { "Collapsed" } else { "Visible" },
        optv = if a.options.is_empty() { "Collapsed" } else { "Visible" },
    );
    let content = widget_from_xml(&xml);
    let data: Box<Closed> = Box::new(Some(Box::new(|_| on_closed())));
    unsafe { Rdialog_open(app::window(), content, Some(closed_cb), Box::into_raw(data) as *mut c_void) };
    DIALOG.with(|d| {
        *d.borrow_mut() = Some(Dialog { key: key.into(), action: a, ids, opts, word: word.map(String::from), content, cancel: Arc::new(AtomicBool::new(false)), phase: 0, summary: None, labels });
    });
    let wi = find(content, "bulk.dlg.word");
    if wi != R_INVALID_ID {
        ui::on_text_changed(wi, |_| draw_buttons());
        ui::on_text_committed(wi, |_| dialog_action("ok", R_INVALID_ID));
        unsafe { Rwidget_focus(wi) };
    }
    draw_confirm();
    if std::env::var_os("NEXIMUS_DOCKER_SYNC").is_some() {
        eprintln!("bulk: {key} {action} dialog open");
    }
}

fn close_dialog() {
    if let Some(c) = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.content)) {
        unsafe { Rdialog_close(c, 0) };
    }
}

/// Escape or Close: a run goes on to its end only if the dialog stays; closed, it stops after the current id.
fn on_closed() {
    DIALOG.with(|d| {
        let mut d = d.borrow_mut();
        if let Some(x) = d.as_ref() {
            if x.phase == 1 {
                x.cancel.store(true, Ordering::Relaxed);
                // the thread's end still reports through `finish` (it finds the dialog closed)
                if let Some(x) = d.as_mut() {
                    x.content = R_INVALID_ID;
                }
                return;
            }
        }
        *d = None;
    });
}

fn label_of(d: &Dialog, id: &str) -> String {
    d.labels.get(id).cloned().unwrap_or_else(|| id.to_string())
}

fn noun(list_one: &str, list_many: &str, n: usize) -> String {
    format!("{n} {}", if n == 1 { list_one } else { list_many })
}

fn list_of(key: &str) -> Option<Rc<List>> {
    with(key, |s| s.list.clone())
}

fn draw_confirm() {
    let Some((content, xml, title)) = DIALOG.with(|d| {
        let d = d.borrow();
        let d = d.as_ref()?;
        let list = list_of(&d.key)?;
        let p = plan(&d.action, &d.ids, &d.opts);
        let mut x = String::new();
        let notes = (d.action.notes)(&p.ids(), &d.opts);
        for n in notes {
            x.push_str(&format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(&format!("⚠ {n}"))));
        }
        if p.items.is_empty() {
            x.push_str(&format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&format!("Nothing to do: none of the {} {} applies.", list.many, if p.skipped.is_empty() { "chosen" } else { "chosen here" }))));
        } else {
            x.push_str(&format!(r#"<Label Class="dim" Text="{}"/>"#, esc(&format!("{} ({})", d.action.label, p.items.len()))));
            for (id, warn) in p.items.iter().take(SHOW_MAX) {
                let w = warn.as_ref().map(|w| format!(r#"<Label Class="warn" Wrap="true" Text="{}"/>"#, esc(&format!("⚠ {w}")))).unwrap_or_default();
                let more = (d.action.detail)(id, &d.opts).map(|t| format!(r#"<Label Class="muted" Text="{}"/>"#, esc(&t))).unwrap_or_default();
                // a warning on a line of its own: a wrapping label in a WrapBox is not narrowed (a phone)
                x.push_str(&format!(r#"<VBox Spacing="1"><WrapBox Spacing="6"><Label Text="•"/><Label Text="{}" Tooltip="{}"/>{more}</WrapBox>{w}</VBox>"#, esc(&label_of(d, id)), esc(id)));
            }
            if p.items.len() > SHOW_MAX {
                x.push_str(&format!(r#"<Label Class="muted" Text="and {} more"/>"#, p.items.len() - SHOW_MAX));
            }
        }
        if !p.skipped.is_empty() {
            x.push_str(&format!(r#"<Label Class="dim" Text="{}" Slot.Padding="0,6,0,0"/>"#, esc(&format!("Skipped ({})", p.skipped.len()))));
            for (id, why) in p.skipped.iter().take(SHOW_MAX) {
                x.push_str(&format!(r#"<VBox Spacing="0"><Label Class="dim" Text="{}"/><Label Class="muted" Wrap="true" Text="{}" Slot.Padding="12,0,0,0"/></VBox>"#, esc(&format!("– {}", label_of(d, id))), esc(why)));
            }
        }
        let title = format!("{} {}?", d.action.label, noun(&list.one, &list.many, p.items.len()));
        Some((d.content, x, title))
    }) else {
        return;
    };
    ui::set_text(find(content, "bulk.dlg.title"), &title);
    let body = find(content, "bulk.dlg.body");
    ui::clear(body);
    ui::add_xml(body, &format!(r#"<VBox Spacing="4">{xml}</VBox>"#));
    draw_buttons();
}

/// The buttons of the phase; in the confirmation the run button waits for the typed word.
fn draw_buttons() {
    let Some((content, xml)) = DIALOG.with(|d| {
        let d = d.borrow();
        let d = d.as_ref()?;
        let list = list_of(&d.key)?;
        let xml = match d.phase {
            0 => {
                let n = plan(&d.action, &d.ids, &d.opts).items.len();
                let typed = match &d.word {
                    Some(w) => ui::input_text(find(d.content, "bulk.dlg.word")).trim() == w,
                    None => true,
                };
                format!(
                    r#"<Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="bulk.dlg:cancel"/><Button Name="bulk.dlg.ok" Text="{}" {} OnClicked="bulk.dlg:ok"{}/>"#,
                    esc(&format!("{} {}", d.action.label, noun(&list.one, &list.many, n))),
                    if d.action.danger { r#"Style="Primary" Class="danger""# } else { r#"Style="Primary""# },
                    if n == 0 || !typed { r#" Enabled="false""# } else { "" }
                )
            }
            // a batch is one change: nothing to stop between its ids
            1 if d.action.batch.is_some() => r#"<Spacer Slot.Fill="1"/><Button Name="bulk.dlg.stop" Text="Applying…" Enabled="false"/>"#.to_string(),
            1 => r#"<Spacer Slot.Fill="1"/><Button Name="bulk.dlg.stop" Text="Cancel" Tooltip="Stops after the current one" OnClicked="bulk.dlg:stop"/>"#.to_string(),
            _ => {
                let failed = d.summary.as_ref().map(|s| s.failed().len()).unwrap_or(0);
                format!(
                    r#"<Spacer Slot.Fill="1"/>{}<Button Text="Close" Style="Primary" OnClicked="bulk.dlg:close"/>"#,
                    if failed > 0 { format!(r#"<Button Text="{}" OnClicked="bulk.dlg:retry"/>"#, esc(&format!("Retry failed ({failed})"))) } else { String::new() }
                )
            }
        };
        Some((d.content, xml))
    }) else {
        return;
    };
    let host = find(content, "bulk.dlg.buttons");
    ui::clear(host);
    ui::add_xml(host, &format!(r#"<HBox Spacing="8">{xml}</HBox>"#));
}

fn dialog_action(arg: &str, sender: Rid) {
    let arg = arg.to_string();
    if let Some(opt) = arg.strip_prefix("opt|") {
        let opt = opt.replace("%7C", "|").replace("%25", "%");
        DIALOG.with(|d| {
            if let Some(d) = d.borrow_mut().as_mut() {
                // a scripted action (no checkbox) toggles
                let on = if sender == R_INVALID_ID { !on(&d.opts, &opt) } else { unsafe { Rcheckbox_is_checked(sender) != 0 } };
                if sender == R_INVALID_ID {
                    unsafe { Rcheckbox_set_checked(find(d.content, &format!("bulk.dlg.opt:{opt}")), on as i32) };
                }
                d.opts.insert(opt, on);
            }
        });
        rt::later(0.0, draw_confirm);
        return;
    }
    match arg.as_str() {
        "cancel" | "close" => close_dialog(),
        "stop" => {
            DIALOG.with(|d| {
                if let Some(d) = d.borrow().as_ref() {
                    d.cancel.store(true, Ordering::Relaxed);
                    ui::set_text(find(d.content, "bulk.dlg.stop"), "Stopping…");
                }
            });
        }
        "ok" => {
            let ready = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.phase == 0 && find(d.content, "bulk.dlg.ok") != R_INVALID_ID && unsafe { Rwidget_is_enabled(find(d.content, "bulk.dlg.ok")) } != 0)).unwrap_or(false);
            if ready {
                let ids = DIALOG.with(|d| d.borrow().as_ref().map(|d| plan(&d.action, &d.ids, &d.opts).ids())).unwrap_or_default();
                rt::later(0.0, move || start(ids));
            }
        }
        "retry" => {
            let ids = DIALOG.with(|d| d.borrow().as_ref().and_then(|d| d.summary.as_ref().map(|s| s.failed()))).unwrap_or_default();
            if !ids.is_empty() {
                rt::later(0.0, move || start(ids));
            }
        }
        _ => {}
    }
}

/// Runs `ids` in a thread; the dialog shows the progress, then the summary.
fn start(ids: Vec<String>) {
    let Some((key, action, opts, cancel)) = DIALOG.with(|d| {
        let mut d = d.borrow_mut();
        let d = d.as_mut()?;
        d.cancel = Arc::new(AtomicBool::new(false));
        Some((d.key.clone(), d.action.clone(), d.opts.clone(), d.cancel.clone()))
    }) else {
        return;
    };
    // a batch action (one call for every id) or one worker call per id, then the commit of a staged run
    let batch = match action.batch.as_ref().map(|b| b(&opts)) {
        Some(Ok(b)) => Some(b),
        Some(Err(e)) => {
            crate::views::toast_error(&e);
            return;
        }
        None => None,
    };
    let (mut worker, commit) = match batch {
        Some(_) => (Box::new(|_: &str, _: &Opts| Err(String::new())) as Worker, None),
        None => match (action.start)(&opts) {
            Ok(w) => w,
            Err(e) => {
                crate::views::toast_error(&e);
                return;
            }
        },
    };
    DIALOG.with(|d| {
        if let Some(d) = d.borrow_mut().as_mut() {
            d.phase = 1;
            d.ids = ids.clone();
        }
    });
    with(&key, |s| s.running = true);
    let content = DIALOG.with(|d| d.borrow().as_ref().map(|d| d.content)).unwrap_or(R_INVALID_ID);
    for n in ["bulk.dlg.opts", "bulk.dlg.wordbox", "bulk.dlg.sub"] {
        ui::visible(find(content, n), false);
    }
    progress(0, ids.len(), ids.first().map(|s| s.as_str()).unwrap_or(""));
    draw_buttons();
    std::thread::spawn(move || {
        let mut last = std::time::Instant::now() - std::time::Duration::from_secs(1);
        let mut report = |done: usize, total: usize, next: &str| {
            // at most ~20 updates a second reach the UI
            if done == 0 || done == total || last.elapsed().as_millis() >= 50 {
                last = std::time::Instant::now();
                let next = next.to_string();
                rt::post(move || progress(done, total, &next));
            }
        };
        let mut summary = match batch {
            Some(b) => {
                report(0, ids.len(), ids.first().map(|s| s.as_str()).unwrap_or(""));
                let s = run_batch(b, &ids, &opts);
                report(ids.len(), ids.len(), "");
                s
            }
            None => run_all(&mut worker, &ids, &opts, &cancel, &mut report),
        };
        summary.action = action.name.clone();
        if let Some(c) = commit {
            commit_all(c, &mut summary);
        }
        rt::post(move || finish(summary));
    });
}

fn progress(done: usize, total: usize, next: &str) {
    let Some((content, verb, label)) = DIALOG.with(|d| d.borrow().as_ref().filter(|d| d.phase == 1).map(|d| (d.content, d.action.verb.clone(), label_of(d, next)))) else { return };
    if content == R_INVALID_ID || unsafe { Rwidget_is_valid(content) } == 0 {
        return;
    }
    ui::set_text(find(content, "bulk.dlg.title"), &format!("{verb} {done} / {total}"));
    let body = find(content, "bulk.dlg.body");
    ui::clear(body);
    let frac = if total == 0 { 1.0 } else { done as f32 / total as f32 };
    ui::add_xml(
        body,
        &format!(
            r#"<VBox Spacing="6"><ProgressBar Value="{frac:.3}"/><Label Class="dim" Wrap="true" Text="{}"/></VBox>"#,
            esc(&if next.is_empty() || done >= total { String::from("Finishing…") } else { format!("Now: {label}") })
        ),
    );
}

fn finish(summary: Summary) {
    let Some((key, content, action, labels)) = DIALOG.with(|d| d.borrow().as_ref().map(|d| (d.key.clone(), d.content, d.action.clone(), d.labels.clone()))) else { return };
    with(&key, |s| {
        s.running = false;
        // what worked leaves the selection; failed ones stay selected for another try
        for o in summary.outcomes.iter().filter(|o| o.ok) {
            s.sel.set(&o.id, false);
        }
    });
    let ok = summary.ok();
    let failed = summary.failed().len();
    let text = format!(
        "{}: {ok} done{}{}",
        action.label,
        if failed > 0 { format!(", {failed} failed") } else { String::new() },
        if summary.cancelled { format!(", {} not run (cancelled)", summary.not_run.len()) } else { String::new() }
    );
    if failed > 0 {
        crate::views::toast_error(&text);
    } else {
        crate::views::motion::toast_ok(&text);
    }
    if let Some(f) = list_of(&key).map(|l| l.done.clone()) {
        f(&summary);
    }
    if let Some(f) = list_of(&key).map(|l| l.redraw.clone()) {
        f();
    }
    // the dialog was closed meanwhile: the toast says it all
    if content == R_INVALID_ID || unsafe { Rwidget_is_valid(content) } == 0 {
        DIALOG.with(|d| *d.borrow_mut() = None);
        return;
    }
    let mut x = String::new();
    let sorted: Vec<&Outcome> = summary.outcomes.iter().filter(|o| !o.ok).chain(summary.outcomes.iter().filter(|o| o.ok)).collect();
    for o in sorted.iter().take(SHOW_MAX * 2) {
        let name = labels.get(&o.id).cloned().unwrap_or_else(|| o.id.clone());
        let text = if o.text.is_empty() { String::new() } else { format!(r#"<Label Class="{}" Wrap="true" Text="{}" Slot.Padding="18,0,0,0"/>"#, if o.ok { "muted" } else { "bad" }, esc(&o.text)) };
        x.push_str(&format!(
            r#"<VBox Spacing="0"><WrapBox Spacing="6"><Label Text="{}" {}/><Label Text="{}"/></WrapBox>{text}</VBox>"#,
            if o.ok { "✓" } else { "✕" },
            if o.ok { r#"Class="good""# } else { r#"Class="bad""# },
            esc(&name),
        ));
    }
    for id in summary.not_run.iter().take(SHOW_MAX) {
        x.push_str(&format!(r#"<WrapBox Spacing="6"><Label Class="muted" Text="–"/><Label Class="muted" Text="{}"/><Label Class="muted" Text="(not run)"/></WrapBox>"#, esc(&labels.get(id).cloned().unwrap_or_else(|| id.clone()))));
    }
    ui::set_text(find(content, "bulk.dlg.title"), &text);
    let body = find(content, "bulk.dlg.body");
    ui::clear(body);
    ui::add_xml(body, &format!(r#"<VBox Spacing="4">{x}</VBox>"#));
    DIALOG.with(|d| {
        if let Some(d) = d.borrow_mut().as_mut() {
            d.phase = 2;
            d.summary = Some(summary);
        }
    });
    draw_buttons();
}

/// For scripted checks: the phase of the open dialog (0 confirm, 1 running, 2 summary) and its title.
pub fn dialog_state() -> Option<(u8, String)> {
    DIALOG.with(|d| d.borrow().as_ref().map(|d| (d.phase, ui::text_of(find(d.content, "bulk.dlg.title")))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn select_all_takes_only_visible_rows() {
        let mut s = Selection::default();
        s.select_all(&ids(&["a", "b"]));
        assert!(s.contains("a") && s.contains("b") && !s.contains("c"));
        // a row hidden by the filter stays selected but is not acted on
        s.set("c", true);
        assert_eq!(s.visible(&ids(&["a", "b"])), ids(&["a", "b"]));
        assert!(s.all_of(&ids(&["a", "b"])));
        assert!(!s.all_of(&ids(&["a", "b", "d"])));
        assert!(!s.all_of(&[]));
    }

    #[test]
    fn refresh_drops_vanished_ids() {
        let mut s = Selection::default();
        s.select_all(&ids(&["a", "b", "c"]));
        s.retain(&["a", "c"].iter().map(|x| x.to_string()).collect());
        assert_eq!(s.len(), 2);
        assert!(!s.contains("b"));
        s.toggle("a");
        assert!(!s.contains("a"));
        s.toggle("a");
        assert!(s.contains("a"));
        s.clear();
        assert!(s.is_empty());
    }

    #[test]
    fn plan_skips_with_reasons_and_follows_options() {
        let a = Action::new("delete", "Delete")
            .option("force", "Force", false, "")
            .applies(|id, o| match id {
                "running" if !on(o, "force") => Err("running: tick Force".into()),
                "builtin" => Err("built in".into()),
                "quiet" => Err(String::new()),
                _ => Ok(()),
            })
            .warn(|id, _| (id == "a").then(|| "used by x".to_string()));
        let all = ids(&["a", "running", "builtin", "quiet", "b"]);
        let mut o = Opts::new();
        let p = plan(&a, &all, &o);
        assert_eq!(p.items, vec![("a".to_string(), Some("used by x".to_string())), ("b".to_string(), None)]);
        assert_eq!(p.skipped, vec![("running".to_string(), "running: tick Force".to_string()), ("builtin".to_string(), "built in".to_string())]);
        o.insert("force".into(), true);
        let p = plan(&a, &all, &o);
        assert_eq!(p.ids(), ids(&["a", "running", "b"]));
    }

    #[test]
    fn run_all_reports_each_and_cancels_between_items() {
        let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
        let c2 = calls.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        let cn = cancel.clone();
        let mut w: Worker = Box::new(move |id: &str, _o: &Opts| {
            c2.lock().unwrap().push(id.to_string());
            if id == "c" {
                cn.store(true, Ordering::Relaxed);
            }
            match id {
                "b" => Err("busy".into()),
                "p" => panic!("boom"),
                _ => Ok(format!("{id} ok")),
            }
        });
        let mut seen = Vec::new();
        let s = run_all(&mut w, &ids(&["a", "p", "b", "c", "d", "e"]), &Opts::new(), &cancel, &mut |done, total, _| seen.push((done, total)));
        assert_eq!(*calls.lock().unwrap(), ids(&["a", "p", "b", "c"]));
        assert_eq!(s.ok(), 2);
        assert_eq!(s.failed(), ids(&["p", "b"]));
        assert!(s.cancelled);
        assert_eq!(s.not_run, ids(&["d", "e"]));
        assert_eq!(seen.first(), Some(&(0, 6)));
        assert_eq!(seen.last(), Some(&(4, 6)));
        assert_eq!(s.outcomes[2], Outcome { id: "b".into(), ok: false, text: "busy".into() });
    }

    #[test]
    fn run_batch_answers_for_every_id_in_order() {
        let w: BatchWorker = Box::new(|ids: &[String], _o: &Opts| {
            // answers out of order, one id missing, one failed
            let mut v: Vec<(String, Result<String, String>)> = ids.iter().filter(|i| *i != "c").map(|i| (i.clone(), if i == "b" { Err("busy".to_string()) } else { Ok(String::new()) })).collect();
            v.reverse();
            v
        });
        let s = run_batch(w, &ids(&["a", "b", "c"]), &Opts::new());
        assert_eq!(s.outcomes.iter().map(|o| (o.id.as_str(), o.ok)).collect::<Vec<_>>(), vec![("a", true), ("b", false), ("c", false)]);
        assert_eq!(s.outcomes[1].text, "busy");
        assert_eq!(s.outcomes[2].text, "No answer for it.");
        let p: BatchWorker = Box::new(|_: &[String], _: &Opts| panic!("boom"));
        assert_eq!(run_batch(p, &ids(&["x", "y"]), &Opts::new()).failed(), ids(&["x", "y"]));
    }

    #[test]
    fn a_batch_commits_once_after_the_staged_ids() {
        let staged = Arc::new(std::sync::Mutex::new(Vec::new()));
        let st = staged.clone();
        let mut w: Worker = Box::new(move |id: &str, _o: &Opts| if id == "bad" { Err("not there".into()) } else { st.lock().unwrap().push(id.to_string()); Ok(String::new()) });
        let mut s = run_all(&mut w, &ids(&["a", "bad", "b"]), &Opts::new(), &AtomicBool::new(false), &mut |_, _, _| {});
        let st2 = staged.clone();
        commit_all(
            Box::new(move |s: &mut Summary| {
                // one write for what was staged; "b" fails in it
                assert_eq!(*st2.lock().unwrap(), ids(&["a", "b"]));
                for o in s.outcomes.iter_mut().filter(|o| o.id == "b") {
                    o.ok = false;
                    o.text = "refused".into();
                }
            }),
            &mut s,
        );
        assert_eq!(s.failed(), ids(&["bad", "b"]));
        assert_eq!(s.ok(), 1);
        commit_all(Box::new(|_s: &mut Summary| panic!("boom")), &mut s);
        assert_eq!(s.ok(), 0);
    }

    #[test]
    fn ids_with_separators_survive_the_action_name() {
        for id in ["plain", "a|b", "100%|x", "sha256:abc"] {
            let arg = format!("docker.c|{}", enc(id));
            assert_eq!(split(&arg), Some(("docker.c".to_string(), id.to_string())));
        }
    }
}
