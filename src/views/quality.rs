//! The Quality menu: for one project (an agent's folder or any folder), its dependencies (what is outdated, the
//! advisories, updates run in a terminal), a secret scanner with a git pre-commit hook, its GitHub Actions runs
//! (through gh: jobs, logs, rerun, cancel, workflow_dispatch; `act` locally) and its linters and tests (results per
//! file, the raw output, the last run kept per folder). New in the native app. The logic without widgets is in
//! src/quality/ (qcore), unit-tested with fixture outputs.
use crate::os::posix::libc;
#[allow(unused_imports)]
use crate::os::NxPath;
#[path = "../quality/mod.rs"]
pub mod qcore;

use crate::app;
use crate::rt;
use crate::term::{Launch, Session, TermView};
use crate::ui::{self, esc, find};
use crate::views::gitmenu::gitkit::rows::{at, ld, Btn, Cell, Click, Col, Line, RowView, AFTER, END};
use qcore::ci::{self, Gh, Job, Run, Workflow};
use qcore::deps::{self, Eco, Pkg, Report, Severity};
use qcore::hook;
use qcore::lint::{self, LintRun, Plan, Sev};
use qcore::secrets::{self, Finding};
use qcore::semver::Kind;
use raven::*;
use serde_json::{json, Value};
use std::cell::{Cell as StdCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// The headless secret scan of the pre-commit hook: `neximus --scan-secrets [--staged | --history] [folder]`.
pub fn scan_cli(args: &[String]) -> i32 {
    qcore::secrets::cli(args)
}

/// The local collection of the last lint & test run of each folder (stays on this machine: "local…").
const LINT_COLLECTION: &str = "localQualityLint";
const TABS: [&str; 4] = ["Dependencies", "Secrets", "CI", "Lint & test"];

#[derive(Default)]
struct St {
    folder: String,
    folders: Vec<String>,
    filling: bool,
    // dependencies
    dep: Option<Report>,
    dep_folder: String,
    dep_cancel: Option<Arc<AtomicBool>>,
    dep_rows: Vec<Option<usize>>,
    dep_sel: Option<usize>,
    // secrets
    sec: Vec<Finding>,
    sec_folder: String,
    sec_cancel: Option<Arc<AtomicBool>>,
    sec_rows: Vec<Option<usize>>,
    // ci
    gh: Option<Gh>,
    ci_folder: String,
    workflows: Vec<Workflow>,
    runs: Vec<Run>,
    ci_busy: bool,
    ci_sel: Option<u64>,
    ci_view: Option<(Run, Vec<Job>)>,
    ci_log_for: Option<(u64, bool)>,
    ci_ticks: u64,
    // lint & test
    plans: Vec<Plan>,
    plans_folder: String,
    lint_off: HashSet<String>,
    lint: Option<LintRun>,
    lint_cancel: Option<Arc<AtomicBool>>,
    lint_current: String,
    lint_rows: Vec<Option<(usize, usize)>>,
    raw_keys: Vec<String>,
    // terminal
    term: Option<Rc<TermView>>,
    session: Option<Arc<Session>>,
    term_title: String,
    term_live: bool,
    /// what to load again when the terminal's command ends ("deps", "ci")
    after_term: String,
    term_folder: String,
}

struct Views {
    deps: Rc<RowView>,
    secrets: Rc<RowView>,
    runs: Rc<RowView>,
    jobs: Rc<RowView>,
    lint: Rc<RowView>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: StdCell<Rid> = const { StdCell::new(R_INVALID_ID) };
    static VIEWS: RefCell<Option<Rc<Views>>> = const { RefCell::new(None) };
    static TICKING: StdCell<bool> = const { StdCell::new(false) };
    static GLOBAL: StdCell<bool> = const { StdCell::new(false) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn root() -> Rid {
    ROOT.with(|r| {
        let id = r.get();
        if id != R_INVALID_ID && unsafe { Rwidget_is_valid(id) } == 0 {
            r.set(R_INVALID_ID);
        }
        r.get()
    })
}

fn root_valid() -> bool {
    root() != R_INVALID_ID
}

fn w(name: &str) -> Rid {
    find(root(), name)
}

fn views() -> Option<Rc<Views>> {
    if !root_valid() {
        return None;
    }
    VIEWS.with(|v| v.borrow().clone())
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn folder() -> String {
    st(|s| s.folder.clone())
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn checked(name: &str) -> bool {
    unsafe { Rcheckbox_is_checked(w(name)) != 0 }
}

fn combo_selected(name: &str) -> i32 {
    unsafe { Rcombo_box_get_selected(w(name)) }
}

fn set_editor(editor: Rid, text: &str) {
    unsafe { Rtext_editor_set_text(editor, cstr(text).as_ptr()) };
}

fn enable(name: &str, on: bool) {
    unsafe { Rwidget_set_enabled(w(name), on as i32) };
}

thread_local! {
    /// the buttons turned into a spinner while their work runs
    static SPIN: RefCell<HashMap<&'static str, crate::views::motion::Busy>> = RefCell::new(HashMap::new());
}

/// A button that works (`on`): a spinner and `text` until the work ends (a tick or a cross, then the button again).
fn spin(name: &'static str, on: bool, text: &str, ok: bool) {
    if on {
        if SPIN.with(|m| m.borrow().contains_key(name)) {
            return;
        }
        let b = crate::views::motion::busy(w(name), text);
        SPIN.with(|m| m.borrow_mut().insert(name, b));
    } else if let Some(b) = SPIN.with(|m| m.borrow_mut().remove(name)) {
        b.done(ok);
    } else {
        enable(name, true);
    }
}

type ComboFn = Box<dyn Fn(i32)>;
unsafe extern "C" fn combo_cb(_c: Rid, index: c_int, d: *mut c_void) {
    (*(d as *const ComboFn))(index)
}
fn on_combo(combo: Rid, f: impl Fn(i32) + 'static) {
    let data = Box::into_raw(Box::new(Box::new(f) as ComboFn)) as *mut c_void;
    unsafe { Rcombo_box_set_changed_callback(combo, Some(combo_cb), data) };
}

fn combo_fill(combo: Rid, items: &[String], selected: i32) {
    st(|s| s.filling = true);
    unsafe {
        Rcombo_box_clear_items(combo);
        for i in items {
            Rcombo_box_add_item(combo, cstr(i).as_ptr());
        }
        if !items.is_empty() {
            Rcombo_box_set_selected(combo, selected.clamp(0, items.len() as i32 - 1));
        }
    }
    st(|s| s.filling = false);
}

/// The local time of a moment in ms: "11-16 14:03".
fn when(ms: i64) -> String {
    unsafe {
        let t = (ms / 1000) as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        format!("{:02}-{:02} {:02}:{:02}", tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min)
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn login_shell() -> String {
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() && !(*pw).pw_shell.is_null() {
            let s = std::ffi::CStr::from_ptr((*pw).pw_shell).to_string_lossy().into_owned();
            if !s.is_empty() && Path::new(&s).nx_exists() && !s.ends_with("nologin") {
                return s;
            }
        }
    }
    std::env::var("SHELL").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/bin/bash".into())
}

/// Green for success, in both themes.
fn good() -> Col {
    ld(0x15803D, 0x4ADE80)
}

/// Opens a file of the project at a line in the agent window (the Code menu's way); else tells where it is.
fn open_file(rel: &str, line: usize) {
    if rel.is_empty() {
        return;
    }
    let f = folder();
    if !crate::views::code::codecore::lsp::open_location(&f, rel, line.max(1)) {
        toast(&format!("{rel}:{line}"));
    }
}

/// A card for something missing or failed: the text, how to install it, and Help's entry when it has one.
fn note_xml(text: &str, hint: &str, dep: Option<&str>, error: bool) -> String {
    let in_help = dep.filter(|d| crate::views::help::helpcore::deps::dep(d).is_some());
    let button = in_help.map(|d| format!(r#"<Button Text="How to install" Style="Primary" OnClicked="help.open:dep:{}"/>"#, esc(d))).unwrap_or_default();
    let hint = if hint.is_empty() { String::new() } else { format!(r#"<Label Name="qual.note.hint" Class="mono" Selectable="true" Text="{}" Slot.VAlign="Center"/>"#, esc(hint)) };
    format!(
        r#"<Border Class="card" Padding="10,6"><WrapBox Spacing="8"><Label Class="{}" Text="{}" Slot.VAlign="Center"/><Label Name="qual.note.text" Text="{}" Slot.VAlign="Center"/>{hint}{button}</WrapBox></Border>"#,
        if error { "bad" } else { "dim" },
        if error { "&#xf071;" } else { "&#xf05a;" },
        esc(text)
    )
}

/// Adds a note card to `parent`; its texts wrap within a phone's width.
fn add_note(parent: Rid, text: &str, hint: &str, dep: Option<&str>, error: bool) {
    let card = ui::add_xml(parent, &note_xml(text, hint, dep, error));
    crate::views::responsive::fit_label(find(card, "qual.note.text"), 90.0);
    crate::views::responsive::fit_label(find(card, "qual.note.hint"), 90.0);
}

// ---------- the menu ----------

pub fn show(host: Rid) {
    if host == R_INVALID_ID {
        return;
    }
    if root_valid() && unsafe { Rwidget_get_parent(root()) } == host {
        fill_projects();
        tab_shown(active_tab());
        return;
    }
    let file = crate::ui_dir().join("quality.xml");
    let r = unsafe { Rwidget_create_from_xml_file(cstr(&file.to_string_lossy()).as_ptr()) };
    if r == R_INVALID_ID {
        return;
    }
    unsafe {
        Rwidget_add_child(host, r);
        Rwidget_set_destroy_callback(r, Some(root_destroyed), std::ptr::null_mut());
    }
    ROOT.with(|x| x.set(r));
    // a folder dropped on the menu becomes its project
    crate::views::tools::tools_core::lively::file_target_keep(r, |p| std::path::Path::new(p).nx_is_dir(), |paths, _, _| {
        if let Some(p) = paths.first() {
            use_folder(p);
        }
    });
    build();
}

unsafe extern "C" fn root_destroyed(w: Rid, _data: *mut c_void) {
    ROOT.with(|r| {
        if r.get() == w {
            r.set(R_INVALID_ID);
        }
    });
    VIEWS.with(|v| *v.borrow_mut() = None);
}

/// The "+ …" button of the top bar: Quality has none.
pub fn action() {}

/// For the command palette: the four parts of the menu.
pub fn palette_entries() -> Vec<(String, String)> {
    bind_global();
    vec![
        ("Quality: dependency updates and advisories".to_string(), "qual.goto:0".to_string()),
        ("Quality: scan for secrets".to_string(), "qual.goto:1".to_string()),
        ("Quality: GitHub Actions runs".to_string(), "qual.goto:2".to_string()),
        ("Quality: run lint & test".to_string(), "qual.goto:3".to_string()),
    ]
}

/// The actions that work before the menu is built (the palette's; NEXIMUS_ACTIONS of the screenshots).
fn bind_global() {
    if GLOBAL.with(|g| g.replace(true)) {
        return;
    }
    rt::on_arg("qual.goto", |tab, _| {
        crate::show_view("quality");
        let i: i32 = tab.parse().unwrap_or(0);
        if root_valid() {
            ui::select_tab(w("qual.tabs"), i);
        }
    });
}

fn active_tab() -> i32 {
    unsafe { Rtab_view_get_active(w("qual.tabs")) }
}

fn visible() -> bool {
    app::with(|a| a.view == "quality")
}

fn make_views() {
    let v = Views {
        deps: RowView::new(w("qual.dep.view"), 28.0),
        secrets: RowView::new(w("qual.sec.view"), 28.0),
        runs: RowView::new(w("qual.ci.runs"), 28.0),
        jobs: RowView::new(w("qual.ci.jobs"), 25.0),
        lint: RowView::new(w("qual.lint.view"), 26.0),
    };
    for x in [&v.deps, &v.secrets, &v.runs, &v.jobs, &v.lint] {
        x.on_key(|_, _| false);
    }
    v.deps.set_empty("Nothing checked yet");
    v.secrets.set_empty("No scan yet");
    v.runs.set_empty("No runs");
    v.jobs.set_empty("Select a run");
    v.lint.set_empty("No run yet");
    v.deps.on_click(dep_click);
    v.secrets.on_click(sec_click);
    v.runs.on_click(run_click);
    v.lint.on_click(lint_click);
    v.deps.on_resize(|_| render_deps());
    v.secrets.on_resize(|_| render_secrets());
    v.runs.on_resize(|_| render_runs());
    v.jobs.on_resize(|_| render_jobs());
    v.lint.on_resize(|_| render_lint());
    VIEWS.with(|x| *x.borrow_mut() = Some(Rc::new(v)));
}

fn build() {
    bind_global();
    make_views();
    let term = TermView::new(w("qual.term"));
    let session = st(|s| s.session.clone());
    let shown = session.is_some() && st(|s| s.term_live);
    term.attach(session);
    st(|s| s.term = Some(term));
    ui::visible(w("qual.console"), shown);
    if folder().is_empty() {
        let saved = app::with(|a| a.setting_str("qualityFolder", ""));
        st(|s| s.folder = saved);
    }
    on_combo(w("qual.project"), |i| {
        if st(|s| s.filling) {
            return;
        }
        match st(|s| s.folders.get(i as usize).cloned()) {
            Some(f) => set_folder(&f),
            None => {
                rt::later(0.0, choose_folder);
            }
        }
    });
    ui::on_tab_changed(w("qual.tabs"), tab_shown);
    crate::views::responsive::tab_picker(w("qual.tabpick"), w("qual.tabs"), &TABS, crate::views::responsive::PHONE);
    crate::views::responsive::on_width(|width| {
        if !root_valid() {
            return;
        }
        let narrow = width < crate::views::responsive::PHONE;
        ui::set_attr(w("qual.ci.split"), "Orientation", if narrow { "Vertical" } else { "Horizontal" });
        ui::set_attr(w("qual.console"), "Slot.Fill", if narrow { "0.9" } else { "0.6" });
    });
    ui::on_text_changed(w("qual.dep.q"), |_| render_deps());
    on_combo(w("qual.dep.show"), |_| render_deps());
    ui::on_text_changed(w("qual.sec.q"), |_| render_secrets());
    ui::on_text_changed(w("qual.lint.q"), |_| render_lint());
    on_combo(w("qual.lint.filter"), |_| render_lint());
    on_combo(w("qual.ci.wf"), |_| {
        if !st(|s| s.filling) {
            load_runs();
        }
    });
    ui::on_text_committed(w("qual.ci.branch"), |_| load_runs());
    on_combo(w("qual.lint.raw-tool"), |_| {
        if !st(|s| s.filling) {
            show_raw();
        }
    });
    bind_actions();
    fill_projects();
    folder_changed();
    term_header();
    if !TICKING.with(|t| t.replace(true)) {
        rt::every(0.5, tick);
    }
}

fn bind_actions() {
    rt::on("qual.folder", || {
        let f = folder();
        if !f.is_empty() {
            if let Err(e) = crate::desktop::open_external(&f) {
                ui::alert(app::window(), "Folder", &e);
            }
        }
    });
    rt::on_arg("qual.url", |url, _| {
        if let Err(e) = crate::desktop::open_external(url) {
            ui::alert(app::window(), "Open", &e);
        }
    });
    // the terminal
    rt::on("qual.term.show", || {
        ui::visible(w("qual.console"), true);
        term_header();
    });
    rt::on("qual.term.hide", || ui::visible(w("qual.console"), false));
    rt::on("qual.term.stop", || {
        if let Some(s) = st(|s| s.session.clone()) {
            s.stop();
        }
    });
    rt::on("qual.term.copy", || {
        if let Some(s) = st(|s| s.session.clone()) {
            ui::clipboard_set(&s.text(5000));
            toast("Output copied");
        }
    });
    // dependencies
    rt::on("qual.dep.check", check_deps);
    rt::on("qual.dep.stop", || {
        if let Some(c) = st(|s| s.dep_cancel.clone()) {
            c.store(true, Ordering::Relaxed);
        }
    });
    rt::on("qual.dep.update-all", update_all);
    rt::on("qual.dep.audit-fix", audit_fix);
    // secrets
    rt::on("qual.sec.scan", scan_secrets);
    rt::on("qual.sec.stop", || {
        if let Some(c) = st(|s| s.sec_cancel.clone()) {
            c.store(true, Ordering::Relaxed);
        }
    });
    rt::on("qual.sec.allowlist", || {
        if Path::new(&folder()).join(secrets::IGNORE_FILE).nx_exists() {
            open_file(secrets::IGNORE_FILE, 1);
        } else {
            toast("No allowlist yet: \"Ignore\" on a finding starts .neximus-secrets-ignore");
        }
    });
    rt::on("qual.hook.install", install_hook);
    rt::on("qual.hook.remove", remove_hook);
    // ci
    rt::on("qual.ci.refresh", || ci_refresh(true));
    rt::on("qual.ci.rerun", || ci_action("rerun", false));
    rt::on("qual.ci.rerun-failed", || ci_action("rerun", true));
    rt::on("qual.ci.cancel", || ci_action("cancel", false));
    rt::on("qual.ci.full-log", || {
        if let Some(id) = st(|s| s.ci_sel) {
            load_log(id, true);
        }
    });
    rt::on("qual.ci.web", || {
        if let Some(url) = st(|s| s.ci_view.as_ref().map(|v| v.0.url.clone())).filter(|u| !u.is_empty()) {
            let _ = crate::desktop::open_external(&url);
        }
    });
    rt::on("qual.ci.dispatch", dispatch_dialog);
    rt::on("qual.ci.act", act_dialog);
    rt::on("qual.ci.login", || run_in_term("gh auth login", "gh auth login", "ci"));
    // lint
    rt::on("qual.lint.run", run_lint);
    rt::on("qual.lint.stop", || {
        if let Some(c) = st(|s| s.lint_cancel.clone()) {
            c.store(true, Ordering::Relaxed);
        }
    });
    rt::on("qual.lint.copy", || {
        ui::clipboard_set(&ui::editor_text(w("qual.lint.raw")));
        toast("Output copied");
    });
    rt::on_arg("qual.lint.raw", |key, _| {
        let i = st(|s| s.raw_keys.iter().position(|k| k == key));
        if let Some(i) = i {
            unsafe { Rcombo_box_set_selected(w("qual.lint.raw-tool"), i as i32) };
            ui::select_tab(w("qual.lint.tabs"), 1);
            show_raw();
        }
    });
}

fn tab_shown(i: i32) {
    match i {
        1 => hook_state(),
        2 => {
            if st(|s| s.ci_folder != s.folder || s.gh.is_none()) {
                ci_refresh(false);
            }
        }
        3 => {
            if st(|s| s.plans_folder != s.folder) {
                detect_lint();
            }
        }
        _ => {}
    }
}

fn tick() -> bool {
    if !root_valid() {
        return true;
    }
    // the terminal's command ended
    let ended = st(|s| {
        let live = s.session.as_ref().is_some_and(|x| x.is_live());
        let was = std::mem::replace(&mut s.term_live, live);
        (was && !live).then(|| (std::mem::take(&mut s.after_term), s.term_folder.clone(), s.term_title.clone()))
    });
    if let Some((after, f, title)) = ended {
        term_header();
        let code = st(|s| s.session.as_ref().and_then(|x| *x.exit_code.lock()));
        if code == Some(0) {
            toast(&format!("✓ {title}"));
        } else {
            crate::views::toast_error(&format!("✗ {title} (exit {})", code.map(|c| c.to_string()).unwrap_or("?".into())));
        }
        if f == folder() {
            match after.as_str() {
                "deps" => check_deps(),
                "ci" => ci_refresh(true),
                _ => {}
            }
        }
    }
    // runs in progress are followed while the CI tab is shown
    let ticks = st(|s| {
        s.ci_ticks += 1;
        s.ci_ticks
    });
    if ticks % 12 == 0 && visible() && active_tab() == 2 && !st(|s| s.ci_busy) {
        let active = st(|s| s.runs.iter().any(|r| r.active()) || s.ci_view.as_ref().is_some_and(|v| v.0.active()));
        if active {
            load_runs();
            if let Some(id) = st(|s| s.ci_view.as_ref().filter(|v| v.0.active()).map(|v| v.0.id)) {
                load_run(id, false);
            }
        }
    }
    true
}

// ---------- the project ----------

fn fill_projects() {
    let agents = app::with(|a| a.agents.clone());
    let extra: Vec<String> = app::with(|a| a.store.setting("qualityFolders"))
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default();
    let mut folders: Vec<String> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    for a in &agents {
        let f = qcore::norm(&a.folder());
        if f.is_empty() || folders.contains(&f) {
            continue;
        }
        labels.push(format!("{}  ·  {}", a.name(), f));
        folders.push(f);
    }
    for f in extra.iter().map(|f| qcore::norm(f)) {
        if !f.is_empty() && !folders.contains(&f) {
            labels.push(f.clone());
            folders.push(f);
        }
    }
    let mut current = folder();
    if !current.is_empty() && !folders.contains(&current) {
        labels.push(current.clone());
        folders.push(current.clone());
    }
    if current.is_empty() {
        current = folders.first().cloned().unwrap_or_default();
        st(|s| s.folder = current.clone());
    }
    labels.push("Choose a folder…".into());
    let index = folders.iter().position(|f| *f == current).unwrap_or(0) as i32;
    st(|s| s.folders = folders);
    combo_fill(w("qual.project"), &labels, index);
}

fn choose_folder() {
    let start = {
        let f = folder();
        if f.is_empty() { crate::store::home().to_string_lossy().into_owned() } else { f }
    };
    match crate::views::pick_folder("Choose a project folder", &start) {
        Some(f) => use_folder(&f),
        None => fill_projects(),
    }
}

/// A folder chosen (or dropped on the menu): kept in the project list and opened.
fn use_folder(f: &str) {
    let f = qcore::norm(f);
    app::with(|a| {
        let mut extra: Vec<Value> = a.store.setting("qualityFolders").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        if !extra.iter().any(|x| x.as_str() == Some(&f)) {
            extra.push(json!(f));
            a.store.set_setting("qualityFolders", &Value::Array(extra));
        }
    });
    set_folder(&f);
    crate::views::motion::toast_ok(&format!("Project: {f}"));
}

fn set_folder(f: &str) {
    let f = qcore::norm(f);
    if f == folder() {
        return;
    }
    // what runs for the folder before is stopped
    st(|s| {
        for c in [&s.dep_cancel, &s.sec_cancel, &s.lint_cancel].into_iter().flatten() {
            c.store(true, Ordering::Relaxed);
        }
        s.folder = f.clone();
    });
    app::with(|a| a.store.set_setting("qualityFolder", &json!(f)));
    fill_projects();
    folder_changed();
}

/// Shows what is known of the folder: nothing checked yet, the saved lint run.
fn folder_changed() {
    st(|s| {
        s.dep_sel = None;
        s.ci_sel = None;
        s.ci_view = None;
        s.ci_log_for = None;
    });
    render_deps();
    dep_detail();
    render_secrets();
    hook_state();
    load_saved_lint();
    detect_lint();
    render_runs();
    render_jobs();
    set_editor(w("qual.ci.log"), "");
    ui::set_text(w("qual.ci.title"), "No run selected");
    ui::set_text(w("qual.ci.meta"), "");
    ui::visible(w("qual.ci.actions"), false);
    if active_tab() == 2 {
        ci_refresh(false);
    }
}

// ---------- the terminal ----------

/// Runs a command of the user's login shell in the project folder, in the terminal at the bottom.
fn run_in_term(title: &str, command: &str, after: &str) {
    let f = folder();
    if f.is_empty() || !Path::new(&f).nx_is_dir() {
        return ui::alert(app::window(), title, "Choose an existing project folder first.");
    }
    if st(|s| s.session.as_ref().is_some_and(|x| x.is_live())) {
        if !ui::confirm(app::window(), "Terminal busy", "A command is still running in the terminal of Quality. Stop it and run this one?") {
            return;
        }
        if let Some(s) = st(|s| s.session.clone()) {
            s.stop();
        }
    }
    let banner = format!("\x1b[90m[neximus] {command}  ·  {f}\x1b[0m\r\n");
    // the command alone: the terminal tells how it ended (a printf of `$?` is not fish)
    let script = command.to_string();
    let launch = Launch { program: login_shell(), args: vec!["-l".into(), "-c".into(), script], cwd: f.clone(), env: vec![("PATH".into(), qcore::path_env())], banner };
    match Session::spawn(launch, 120, 30) {
        Ok(session) => {
            st(|s| {
                s.session = Some(session.clone());
                s.term_title = title.to_string();
                s.term_live = true;
                s.after_term = after.to_string();
                s.term_folder = f;
            });
            if let Some(t) = st(|s| s.term.clone()) {
                t.attach(Some(session));
                t.focus();
            }
            ui::visible(w("qual.console"), true);
            term_header();
        }
        Err(e) => ui::alert(app::window(), "Could not run", &e),
    }
}

fn term_header() {
    let (title, live, code) = st(|s| (s.term_title.clone(), s.session.as_ref().is_some_and(|x| x.is_live()), s.session.as_ref().and_then(|x| *x.exit_code.lock())));
    ui::set_text(w("qual.term.title"), if title.is_empty() { "Terminal" } else { &title });
    let state = if title.is_empty() {
        "updates, act and gh auth login run here".to_string()
    } else if live {
        "running…".to_string()
    } else {
        format!("ended, exit {}", code.map(|c| c.to_string()).unwrap_or("?".into()))
    };
    ui::set_text(w("qual.term.state"), &state);
    ui::visible(w("qual.term.stop"), live);
    ui::visible(w("qual.term.empty"), title.is_empty());
}

// ---------- 1. dependencies ----------

fn check_deps() {
    let f = folder();
    if f.is_empty() || !Path::new(&f).nx_is_dir() {
        return toast("Choose an existing project folder first");
    }
    if st(|s| s.dep_cancel.is_some()) {
        return;
    }
    let ecos = deps::detect(Path::new(&f));
    if ecos.is_empty() {
        st(|s| {
            s.dep = Some(Report::default());
            s.dep_folder = f.clone();
        });
        render_deps();
        ui::set_text(w("qual.dep.status"), "No package manager found in this folder (Cargo.toml, package.json, pyproject.toml / requirements.txt, composer.json, go.mod).");
        return;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    st(|s| s.dep_cancel = Some(cancel.clone()));
    dep_busy(true, true);
    if let Some(v) = views() {
        if dep_report().is_none() {
            v.deps.set_empty("Checking…");
        }
    }
    ui::set_text(w("qual.dep.status"), &format!("Checking {}…", ecos.iter().map(|e| e.label()).collect::<Vec<_>>().join(", ")));
    std::thread::spawn(move || {
        let fo = f.clone();
        let report = deps::check(Path::new(&f), &cancel, move |eco| {
            let fo = fo.clone();
            rt::post(move || {
                if folder() == fo && root_valid() {
                    ui::set_text(w("qual.dep.status"), &format!("Checking {}…", eco.label()));
                }
            });
        });
        let stopped = cancel.load(Ordering::Relaxed);
        rt::post(move || {
            st(|s| s.dep_cancel = None);
            if !root_valid() {
                return;
            }
            dep_busy(false, !stopped);
            if folder() != f {
                return;
            }
            if stopped {
                ui::set_text(w("qual.dep.status"), "Stopped.");
                return;
            }
            st(|s| {
                s.dep = Some(report);
                s.dep_folder = f;
                s.dep_sel = None;
            });
            render_deps();
            dep_detail();
        });
    });
}

fn dep_busy(busy: bool, ok: bool) {
    ui::visible(w("qual.dep.stop"), busy);
    spin("qual.dep.check", busy, "Checking…", ok);
}

fn dep_report() -> Option<Report> {
    st(|s| if s.dep_folder == s.folder { s.dep.clone() } else { None })
}

fn sev_col(s: Severity) -> Col {
    match s {
        Severity::Critical | Severity::High => Col::Bad,
        Severity::Moderate => Col::Warn,
        Severity::Low => Col::Dim,
        Severity::Unknown => Col::Accent,
    }
}

fn kind_col(k: Kind) -> Col {
    match k {
        Kind::Major => Col::Bad,
        Kind::Minor => Col::Warn,
        _ => Col::Accent,
    }
}

fn render_deps() {
    let Some(v) = views() else { return };
    ui::clear(w("qual.dep.notes"));
    let Some(r) = dep_report() else {
        v.deps.set_header(None);
        v.deps.set_lines(Vec::new());
        v.deps.set_empty("Nothing checked yet: press Check");
        ui::visible(w("qual.dep.fix"), false);
        if st(|s| s.dep_cancel.is_none()) {
            ui::set_text(w("qual.dep.status"), "Press Check: Neximus asks the package managers of the project (Cargo, npm / pnpm / yarn, pip, Composer, Go).");
        }
        return;
    };
    for n in &r.notes {
        add_note(w("qual.dep.notes"), &format!("{}: {}", n.eco.label(), n.text), if n.error { "" } else { &n.hint }, n.dep, n.error);
    }
    ui::visible(w("qual.dep.fix"), r.ecos.iter().any(|e| deps::audit_fix_cmd(*e).is_some()) && r.pkgs.iter().any(|p| !p.advisories.is_empty()));
    let show = combo_selected("qual.dep.show");
    let q = ui::input_text(w("qual.dep.q")).to_lowercase();
    let mut idx: Vec<usize> = (0..r.pkgs.len())
        .filter(|&i| {
            let p = &r.pkgs[i];
            let keep = match show {
                1 => !p.advisories.is_empty(),
                2 => p.kind == Kind::Major,
                3 => p.compatible_update(),
                4 => p.direct && (p.outdated() || !p.advisories.is_empty()),
                _ => p.outdated() || !p.advisories.is_empty(),
            };
            keep && (q.is_empty() || p.name.to_lowercase().contains(&q))
        })
        .collect();
    // the vulnerable first (worst first), then by ecosystem and name
    let rank = |p: &Pkg| p.worst().map(|s| s as u8).unwrap_or(9);
    idx.sort_by(|&a, &b| {
        let (x, y) = (&r.pkgs[a], &r.pkgs[b]);
        rank(x).cmp(&rank(y)).then(x.eco.cmp(&y.eco)).then(x.name.cmp(&y.name))
    });
    let width = v.deps.width();
    let narrow = width < 620.0;
    let sel = st(|s| s.dep_sel);
    let room = (width - 170.0).max(400.0);
    let (c_cur, c_want, c_late, c_kind, c_adv) = (room * 0.36, room * 0.50, room * 0.64, room * 0.78, room * 0.88);
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    for &i in &idx {
        let p = &r.pkgs[i];
        let mut cells = Vec::new();
        let name = if p.direct { p.name.clone() } else { format!("{}  (indirect)", p.name) };
        if narrow {
            // a phone: the name (red with the number of advisories when there are some), then current → latest
            let (label, col) = match p.worst() {
                Some(sev) => (format!("{name}  \u{f071}{}", p.advisories.len()), sev_col(sev)),
                None => (name, Col::Text),
            };
            cells.push(Cell::new(at(8.0), at(width * 0.36), label, col));
            let to = if p.latest.is_empty() { p.wanted.clone() } else { p.latest.clone() };
            cells.push(Cell::new(at(width * 0.36 + 4.0), END, if to.is_empty() { p.current.clone() } else { format!("{}→{to}", p.current) }, Col::Dim).mono());
        } else {
            cells.push(Cell::new(at(8.0), at(74.0), p.eco.label(), Col::Accent).pill(Col::Control, None));
            cells.push(Cell::new(at(80.0), at(c_cur - 6.0), name, if p.direct { Col::Text } else { Col::Dim }));
            cells.push(Cell::new(at(c_cur), at(c_want - 6.0), if p.current.is_empty() { "—".into() } else { p.current.clone() }, Col::Text).mono());
            let want_col = if p.compatible_update() { good() } else { Col::Muted };
            cells.push(Cell::new(at(c_want), at(c_late - 6.0), if p.wanted.is_empty() { "—".into() } else { p.wanted.clone() }, want_col).mono());
            cells.push(Cell::new(at(c_late), at(c_kind - 6.0), if p.latest.is_empty() { "—".into() } else { p.latest.clone() }, Col::Text).mono());
            if p.kind != Kind::None {
                cells.push(Cell::new(at(c_kind), at(c_adv - 4.0), p.kind.label(), kind_col(p.kind)).pill(Col::Control, None));
            }
        }
        if let Some(sev) = p.worst().filter(|_| !narrow) {
            let n = p.advisories.len();
            cells.push(Cell::new(at(c_adv), END, format!("{n} {}", sev.label()), sev_col(sev)).pill(Col::Control, None));
        }
        let mut buttons = Vec::new();
        let latest_label = if narrow { "Latest" } else { "To latest" };
        if p.compatible_update() || (p.wanted.is_empty() && p.outdated() && p.kind != Kind::Major) {
            buttons.push(Btn { label: "Update".into(), id: 1, danger: false });
        }
        if p.kind == Kind::Major && !p.latest.is_empty() && p.eco != Eco::Go {
            buttons.push(Btn { label: latest_label.into(), id: 2, danger: false });
        }
        let chosen = sel == Some(i);
        lines.push(Line { cells, buttons, bar: chosen.then_some(Col::Accent), bg: chosen.then_some(Col::Selection), ..Default::default() });
        rows.push(Some(i));
    }
    let header = (!narrow).then(|| Line {
        cells: vec![
            Cell::new(at(80.0), at(c_cur), "Package", Col::Dim),
            Cell::new(at(c_cur), at(c_want), "Current", Col::Dim),
            Cell::new(at(c_want), at(c_late), "Wanted", Col::Dim),
            Cell::new(at(c_late), at(c_kind), "Latest", Col::Dim),
            Cell::new(at(c_kind), at(c_adv), "Kind", Col::Dim),
            Cell::new(at(c_adv), END, "Advisories", Col::Dim),
        ],
        ..Default::default()
    });
    v.deps.set_header(header);
    st(|s| s.dep_rows = rows);
    v.deps.set_empty(if r.ecos.is_empty() { "No package manager found in this folder" } else { "Everything is up to date, no advisories" });
    v.deps.update_lines(lines);
    if !r.ecos.is_empty() {
        let outdated = r.pkgs.iter().filter(|p| p.outdated()).count();
        let vuln = r.pkgs.iter().filter(|p| !p.advisories.is_empty()).count();
        let advs: usize = r.pkgs.iter().map(|p| p.advisories.len()).sum();
        let shown = if idx.len() != r.pkgs.len() { format!("  ·  {} shown", idx.len()) } else { String::new() };
        ui::set_text(
            w("qual.dep.status"),
            &format!("{}  ·  {outdated} outdated  ·  {advs} advisor{} in {vuln} package{}{shown}", r.ecos.iter().map(|e| e.label()).collect::<Vec<_>>().join(", "), if advs == 1 { "y" } else { "ies" }, plural(vuln)),
        );
    }
}

fn dep_click(c: Click) {
    let Some(Some(i)) = st(|s| s.dep_rows.get(c.row).copied()) else { return };
    let Some(p) = dep_report().and_then(|r| r.pkgs.get(i).cloned()) else { return };
    match c.btn {
        1 => update_one(&p, false),
        2 => update_one(&p, true),
        _ => {
            st(|s| s.dep_sel = Some(i));
            render_deps();
            dep_detail();
        }
    }
}

fn dep_detail() {
    let box_ = w("qual.dep.detail");
    ui::clear(box_);
    let p = st(|s| s.dep_sel).and_then(|i| dep_report().and_then(|r| r.pkgs.get(i).cloned()));
    let Some(p) = p else {
        ui::add_xml(box_, r#"<Label Class="muted" Text="Select a package to see its versions and advisories." Wrap="true"/>"#);
        return;
    };
    let python = dep_report().and_then(|r| r.python);
    let facts = format!(
        "{} · {} · installed {}{}{}",
        p.eco.label(),
        if p.direct { "direct" } else { "indirect" },
        if p.current.is_empty() { "?" } else { &p.current },
        if p.wanted.is_empty() { String::new() } else { format!(" · wanted {}", p.wanted) },
        if p.latest.is_empty() { String::new() } else { format!(" · latest {}", p.latest) }
    );
    let mut xml = format!(r#"<VBox Spacing="6"><WrapBox Spacing="8"><Label Text="{}" TextSize="15" Slot.VAlign="Center"/><Label Class="dim" Text="{}" Wrap="true" Slot.VAlign="Center"/></WrapBox>"#, esc(&p.name), esc(&facts));
    if p.outdated() {
        let cmd = deps::update_cmd(&p, p.kind == Kind::Major && !p.compatible_update(), python.as_deref());
        xml.push_str(&format!(r#"<WrapBox Spacing="6"><Label Class="dim" Text="Update:" Slot.VAlign="Center"/><Label Class="mono" Selectable="true" Wrap="true" Text="{}" Slot.VAlign="Center"/></WrapBox>"#, esc(&cmd)));
    }
    if p.advisories.is_empty() {
        xml.push_str(r#"<Label Class="dim" Text="No advisories."/>"#);
    }
    for a in &p.advisories {
        let class = match a.severity {
            Severity::Critical | Severity::High => "bad",
            _ => "dim",
        };
        let link = if a.url.is_empty() { String::new() } else { format!(r#"<Button Text="&#xf08e; Advisory" Style="Flat" Tooltip="{}" OnClicked="qual.url:{}"/>"#, esc(&a.url), esc(&a.url)) };
        let fixed = if a.fixed.is_empty() { String::new() } else { format!(r#"<Label Class="dim" Text="Fixed: {}" Wrap="true"/>"#, esc(&a.fixed)) };
        xml.push_str(&format!(
            r#"<Border Class="card" Padding="10,6"><VBox Spacing="4"><WrapBox Spacing="8"><Label Class="{class}" Text="{}" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Selectable="true" Slot.VAlign="Center"/>{link}</WrapBox><Label Text="{}" Wrap="true"/>{fixed}</VBox></Border>"#,
            esc(&a.severity.label().to_uppercase()),
            esc(&a.id),
            esc(if a.title.is_empty() { "(no title)" } else { &a.title })
        ));
    }
    xml.push_str("</VBox>");
    ui::add_xml(box_, &xml);
}

fn update_one(p: &Pkg, to_latest: bool) {
    let python = dep_report().and_then(|r| r.python);
    let cmd = deps::update_cmd(p, to_latest, python.as_deref());
    if to_latest && !ui::confirm(app::window(), "Major update", &format!("{} {} → {} is a major update: it may break the build, and the manifest is changed.\n\n{cmd}", p.name, p.current, p.latest)) {
        return;
    }
    run_in_term(&format!("Update {}", p.name), &cmd, "deps");
}

fn update_all() {
    let Some(r) = dep_report() else { return toast("Press Check first") };
    let cmds: Vec<String> = r.ecos.iter().map(|e| deps::update_all_cmd(*e, &r.pkgs, r.python.as_deref())).filter(|c| !c.is_empty()).collect();
    if cmds.is_empty() {
        return toast("Nothing to update");
    }
    let all = cmds.join(" && ");
    if !ui::confirm(app::window(), "Update all compatible", &format!("Every update the manifests allow (no major version), in the terminal:\n\n{all}")) {
        return;
    }
    run_in_term("Update all compatible", &all, "deps");
}

fn audit_fix() {
    let Some(r) = dep_report() else { return };
    let cmds: Vec<&str> = r.ecos.iter().filter_map(|e| deps::audit_fix_cmd(*e)).collect();
    if cmds.is_empty() {
        return;
    }
    let all = cmds.join(" && ");
    if ui::confirm(app::window(), "Audit fix", &format!("Apply the fixes of the advisories (compatible versions only):\n\n{all}")) {
        run_in_term("Audit fix", &all, "deps");
    }
}

// ---------- 2. secrets ----------

fn scan_secrets() {
    let f = folder();
    if f.is_empty() || !Path::new(&f).nx_is_dir() {
        return toast("Choose an existing project folder first");
    }
    if st(|s| s.sec_cancel.is_some()) {
        return;
    }
    let history = checked("qual.sec.history");
    let ext = checked("qual.sec.ext");
    let cancel = Arc::new(AtomicBool::new(false));
    st(|s| s.sec_cancel = Some(cancel.clone()));
    sec_busy(true, true);
    if let Some(v) = views() {
        v.secrets.set_empty("Scanning…");
    }
    ui::set_text(w("qual.sec.status"), if history { "Scanning the files and the history…" } else { "Scanning the files…" });
    std::thread::spawn(move || {
        let root = PathBuf::from(&f);
        let progress = |text: String| {
            let fo = f.clone();
            rt::post(move || {
                if folder() == fo && root_valid() {
                    ui::set_text(w("qual.sec.status"), &text);
                }
            });
        };
        let mut notes: Vec<String> = Vec::new();
        let mut found = secrets::scan_tree(&root, &cancel, &|n| progress(format!("Scanning the files… {n} read")));
        let is_repo = root.join(".git").nx_exists();
        if history && !cancel.load(Ordering::Relaxed) {
            if is_repo {
                match secrets::scan_history(&root, &cancel, &|n| progress(format!("Scanning the history… {n} commits"))) {
                    Ok(h) => {
                        for x in h {
                            if !found.iter().any(|y| y.fp == x.fp && y.file == x.file) {
                                found.push(x);
                            }
                        }
                    }
                    Err(e) => notes.push(format!("history: {e}")),
                }
            } else {
                notes.push("not a git repository: no history".into());
            }
        }
        if ext && !cancel.load(Ordering::Relaxed) {
            let allow = secrets::Allow::load(&root);
            let mut ran = false;
            for (name, res) in [("gitleaks", secrets::run_gitleaks(&root, history && is_repo)), ("trufflehog", secrets::run_trufflehog(&root, history && is_repo))] {
                match res {
                    None => {}
                    Some(Ok(v)) => {
                        ran = true;
                        secrets::merge_findings(&mut found, v, &allow);
                    }
                    Some(Err(e)) => {
                        ran = true;
                        notes.push(format!("{name}: {e}"));
                    }
                }
            }
            if !ran {
                notes.push("gitleaks and trufflehog are not installed: the built-in scanner ran alone".into());
            }
        }
        found.sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
        let ignored = secrets::Allow::load(&root).len();
        let stopped = cancel.load(Ordering::Relaxed);
        rt::post(move || {
            st(|s| s.sec_cancel = None);
            if !root_valid() {
                return;
            }
            sec_busy(false, !stopped);
            if folder() != f {
                return;
            }
            let n = found.len();
            st(|s| {
                s.sec = found;
                s.sec_folder = f;
            });
            let mut text = if n == 0 { "No secrets found.".to_string() } else { format!("{n} possible secret{} found: rotate what is real, ignore what is not.", plural(n)) };
            if stopped {
                text = format!("Stopped. {text}");
            }
            if ignored > 0 {
                text.push_str(&format!("  ·  {ignored} allowlist entr{}", if ignored == 1 { "y" } else { "ies" }));
            }
            for note in notes {
                text.push_str(&format!("  ·  {note}"));
            }
            ui::set_text(w("qual.sec.status"), &text);
            render_secrets();
        });
    });
}

fn sec_busy(busy: bool, ok: bool) {
    ui::visible(w("qual.sec.stop"), busy);
    spin("qual.sec.scan", busy, "Scanning…", ok);
}

fn render_secrets() {
    let Some(v) = views() else { return };
    let (list, same) = st(|s| (s.sec.clone(), s.sec_folder == s.folder));
    if !same {
        v.secrets.set_lines(Vec::new());
        v.secrets.set_empty(if st(|s| s.sec_cancel.is_some()) { "Scanning…" } else { "No scan yet: press Scan" });
        if st(|s| s.sec_cancel.is_none()) {
            ui::set_text(w("qual.sec.status"), "Press Scan to look for keys, tokens and passwords in the project (what .gitignore hides is left out).");
        }
        return;
    }
    let q = ui::input_text(w("qual.sec.q")).to_lowercase();
    let width = v.secrets.width();
    let narrow = width < 620.0;
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    let mut last = String::new();
    for (i, f) in list.iter().enumerate() {
        if !q.is_empty() && !format!("{} {} {}", f.file, f.title, f.rule).to_lowercase().contains(&q) {
            continue;
        }
        if f.file != last {
            last = f.file.clone();
            let n = list.iter().filter(|x| x.file == f.file).count();
            lines.push(Line {
                bg: Some(Col::Header),
                rule: !lines.is_empty(),
                cells: vec![Cell::new(at(8.0), END, f.file.clone(), Col::Text).bold(), Cell::new(AFTER, END, n.to_string(), Col::Bad).pill(Col::Control, None)],
                ..Default::default()
            });
            rows.push(None);
        }
        let mut cells = vec![Cell::new(at(14.0), at(62.0), if f.line > 0 { f.line.to_string() } else { "—".into() }, Col::Muted).mono()];
        let title = if f.verified { format!("{} · verified", f.title) } else { f.title.clone() };
        if narrow {
            cells.push(Cell::new(at(66.0), END, format!("{title}  {}", f.masked), Col::Warn));
        } else {
            let room = width - 220.0;
            cells.push(Cell::new(at(66.0), at(60.0 + room * 0.36), title, if f.verified { Col::Bad } else { Col::Warn }));
            cells.push(Cell::new(at(66.0 + room * 0.36), at(60.0 + room * 0.78), f.masked.clone(), Col::Text).mono());
            let src = [if f.commit.is_empty() { String::new() } else { format!("commit {}", f.commit) }, if f.source == "neximus" { String::new() } else { f.source.clone() }].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
            cells.push(Cell::new(at(66.0 + room * 0.78), END, src, Col::Muted));
        }
        let buttons = vec![Btn { label: "Open".into(), id: 1, danger: false }, Btn { label: "Ignore".into(), id: 2, danger: false }, Btn { label: "\u{f0c5}".into(), id: 3, danger: false }];
        lines.push(Line { cells, buttons, ..Default::default() });
        rows.push(Some(i));
    }
    st(|s| s.sec_rows = rows);
    v.secrets.set_empty("No secrets found");
    v.secrets.update_lines(lines);
}

fn sec_click(c: Click) {
    let Some(Some(i)) = st(|s| s.sec_rows.get(c.row).copied()) else { return };
    let Some(f) = st(|s| s.sec.get(i).cloned()) else { return };
    match c.btn {
        2 => {
            if !ui::confirm(app::window(), "Not a secret", &format!("Add this finding to {} so that the scanner and the pre-commit hook skip it?\n\n{}:{}  {}  {}", secrets::IGNORE_FILE, f.file, f.line, f.title, f.masked)) {
                return;
            }
            match secrets::add_to_allowlist(Path::new(&folder()), &f) {
                Ok(()) => {
                    st(|s| s.sec.retain(|x| x.fp != f.fp));
                    render_secrets();
                    toast(&format!("Added to {}", secrets::IGNORE_FILE));
                }
                Err(e) => ui::alert(app::window(), "Allowlist", &e.to_string()),
            }
        }
        3 => {
            let commit = if f.commit.is_empty() { String::new() } else { format!("  (commit {})", f.commit) };
            ui::clipboard_set(&format!("{}:{}  {}  {}  fp:{}{commit}", f.file, f.line, f.title, f.masked, f.fp));
            toast("Copied (the value stays masked)");
        }
        _ => {
            if !f.commit.is_empty() && !Path::new(&folder()).join(&f.file).nx_exists() {
                return toast(&format!("{} is only in the history (commit {})", f.file, f.commit));
            }
            open_file(&f.file, f.line);
        }
    }
}

fn hook_state() {
    let f = folder();
    if f.is_empty() || !root_valid() {
        return;
    }
    std::thread::spawn(move || {
        let state = hook::state(Path::new(&f));
        rt::post(move || {
            if folder() != f || !root_valid() {
                return;
            }
            let (text, can_install, can_remove) = match &state {
                hook::State::NoRepo(_) => ("not a git repository", false, false),
                hook::State::None => ("not installed", true, false),
                hook::State::Ours { chained: false } => ("installed: a commit with a secret is stopped", true, true),
                hook::State::Ours { chained: true } => ("installed, then runs the hook that was there before", true, true),
                hook::State::Foreign => ("another tool's hook is there (Install keeps it and runs it after the scan)", true, false),
            };
            ui::set_text(w("qual.hook.state"), text);
            ui::set_text(w("qual.hook.install"), if matches!(state, hook::State::Ours { .. }) { "Reinstall" } else { "Install" });
            enable("qual.hook.install", can_install);
            ui::visible(w("qual.hook.remove"), can_remove);
        });
    });
}

fn install_hook() {
    let f = folder();
    let repo = Path::new(&f);
    let exe = hook::app_path();
    let chain = match hook::state(repo) {
        hook::State::Foreign => {
            let path = hook::hook_path(repo).map(|p| p.display().to_string()).unwrap_or_default();
            if !ui::confirm(app::window(), "A pre-commit hook is already there", &format!("{path} belongs to another tool (husky, pre-commit, a script…).\n\nKeep it as {} and run it after the secret scan?", hook::CHAINED)) {
                return;
            }
            true
        }
        hook::State::NoRepo(e) => return ui::alert(app::window(), "Pre-commit hook", &format!("Not a git repository: {e}")),
        _ => false,
    };
    match hook::install(repo, &exe, chain) {
        Ok(()) => toast("Pre-commit hook installed"),
        Err(e) => ui::alert(app::window(), "Pre-commit hook", &e),
    }
    hook_state();
}

fn remove_hook() {
    let f = folder();
    let chained = matches!(hook::state(Path::new(&f)), hook::State::Ours { chained: true });
    let detail = if chained { "The hook that was there before is put back." } else { "Commits are no longer scanned for secrets." };
    if !ui::confirm(app::window(), "Remove the pre-commit hook", detail) {
        return;
    }
    match hook::remove(Path::new(&f)) {
        Ok(()) => toast("Pre-commit hook removed"),
        Err(e) => ui::alert(app::window(), "Pre-commit hook", &e),
    }
    hook_state();
}

// ---------- 3. CI ----------

fn ci_notes(state: &Gh, error: &str) {
    let notes = w("qual.ci.notes");
    ui::clear(notes);
    match state {
        Gh::Missing => {
            add_note(notes, "The GitHub CLI (gh) is not installed: the runs of GitHub Actions are read with it.", "", Some("gh"), true);
        }
        Gh::LoggedOut(why) => {
            let card = ui::add_xml(
                notes,
                &format!(
                    r#"<Border Class="card" Padding="10,6"><WrapBox Spacing="8"><Label Class="bad" Text="&#xf071;" Slot.VAlign="Center"/><Label Name="qual.note.text" Text="{}" Slot.VAlign="Center"/><Button Text="gh auth login" Style="Primary" Tooltip="Runs gh auth login in the terminal below" OnClicked="qual.ci.login"/></WrapBox></Border>"#,
                    esc(&format!("gh is not logged in to GitHub ({why})."))
                ),
            );
            crate::views::responsive::fit_label(find(card, "qual.note.text"), 90.0);
        }
        Gh::Ready(_) if !error.is_empty() => {
            add_note(notes, error, "", None, true);
        }
        Gh::Ready(_) => {}
    }
    let ready = matches!(state, Gh::Ready(_));
    for n in ["qual.ci.wf", "qual.ci.dispatch", "qual.ci.branch"] {
        enable(n, ready);
    }
}

/// Checks gh (once, or again when `force`) and loads the workflows and the runs.
fn ci_refresh(force: bool) {
    let f = folder();
    if f.is_empty() || st(|s| s.ci_busy) {
        return;
    }
    let known = st(|s| s.gh.clone());
    st(|s| {
        s.ci_busy = true;
        if s.ci_folder != f {
            s.workflows.clear();
            s.runs.clear();
        }
        s.ci_folder = f.clone();
    });
    ui::set_text(w("qual.ci.status"), "Loading…");
    if force {
        spin("qual.ci.refreshb", true, "", true);
    }
    std::thread::spawn(move || {
        let state = match known {
            Some(Gh::Ready(x)) if !force => Gh::Ready(x),
            _ => ci::gh_state(),
        };
        let (wfs, err) = if matches!(state, Gh::Ready(_)) {
            match ci::workflows(&f) {
                Ok(w) => (w, String::new()),
                Err(e) => (Vec::new(), e),
            }
        } else {
            (Vec::new(), String::new())
        };
        rt::post(move || {
            st(|s| s.ci_busy = false);
            if force {
                spin("qual.ci.refreshb", false, "", err.is_empty());
            }
            if folder() != f || !root_valid() {
                return;
            }
            st(|s| {
                s.gh = Some(state.clone());
                s.workflows = wfs.clone();
            });
            ci_notes(&state, &err);
            let current = combo_selected("qual.ci.wf");
            let mut items = vec!["All workflows".to_string()];
            items.extend(wfs.iter().map(|w| if w.state == "active" { w.name.clone() } else { format!("{} ({})", w.name, w.state.replace('_', " ")) }));
            combo_fill(w("qual.ci.wf"), &items, current.max(0));
            ui::set_text(w("qual.ci.status"), "");
            if matches!(state, Gh::Ready(_)) && err.is_empty() {
                load_runs();
            } else {
                render_runs();
            }
        });
    });
}

fn selected_workflow() -> Option<Workflow> {
    let i = combo_selected("qual.ci.wf");
    if i <= 0 {
        return None;
    }
    st(|s| s.workflows.get(i as usize - 1).cloned())
}

fn load_runs() {
    let f = folder();
    if !matches!(st(|s| s.gh.clone()), Some(Gh::Ready(_))) || st(|s| s.ci_busy) {
        return;
    }
    let wf = selected_workflow().map(|w| w.id.to_string());
    let branch = ui::input_text(w("qual.ci.branch")).trim().to_string();
    st(|s| s.ci_busy = true);
    std::thread::spawn(move || {
        let res = ci::runs(&f, wf.as_deref(), &branch, 40);
        rt::post(move || {
            st(|s| s.ci_busy = false);
            if folder() != f || !root_valid() {
                return;
            }
            match res {
                Ok(runs) => {
                    st(|s| s.runs = runs);
                    ui::set_text(w("qual.ci.status"), "");
                }
                Err(e) => ui::set_text(w("qual.ci.status"), &e),
            }
            render_runs();
            // the first run is shown when none is
            if st(|s| s.ci_sel.is_none()) {
                if let Some(id) = st(|s| s.runs.first().map(|r| r.id)) {
                    select_run(id);
                }
            }
        });
    });
}

fn state_icon(state: &str) -> (&'static str, Col) {
    match state {
        "success" => ("\u{f058}", good()),
        "failure" | "timed_out" | "startup_failure" => ("\u{f057}", Col::Bad),
        "cancelled" => ("\u{f05e}", Col::Muted),
        "skipped" | "neutral" => ("\u{f068}", Col::Muted),
        "action_required" => ("\u{f071}", Col::Warn),
        "in_progress" => ("\u{f110}", Col::Warn),
        _ => ("\u{f017}", Col::Accent),
    }
}

fn render_runs() {
    let Some(v) = views() else { return };
    let (runs, sel, gh) = st(|s| (if s.ci_folder == s.folder { s.runs.clone() } else { Vec::new() }, s.ci_sel, s.gh.clone()));
    let width = v.runs.width();
    let now = now_secs();
    let split = (width * 0.56).max(160.0);
    let mut lines = Vec::new();
    for r in &runs {
        let (icon, col) = state_icon(r.state());
        let dur = r.duration(now).map(qcore::duration_text).unwrap_or_default();
        let mut cells = vec![Cell::new(at(8.0), at(26.0), icon, col), Cell::new(at(30.0), at(if width > 420.0 { split } else { width - 66.0 }), format!("#{} {}", r.number, r.title), Col::Text)];
        if width > 420.0 {
            cells.push(Cell::new(at(split + 6.0), at(width - 64.0), format!("{} · {} · {}", r.workflow, r.branch, r.event), Col::Dim));
        }
        cells.push(Cell::new(at(width - 62.0), END, dur, Col::Muted).right());
        let chosen = sel == Some(r.id);
        lines.push(Line { cells, bar: chosen.then_some(Col::Accent), bg: chosen.then_some(Col::Selection), ..Default::default() });
    }
    v.runs.set_empty(match gh {
        Some(Gh::Ready(_)) => "No runs (is this a GitHub repository with Actions?)",
        Some(_) => "gh is needed to read the runs",
        None => "Loading…",
    });
    v.runs.update_lines(lines);
}

fn run_click(c: Click) {
    let Some(id) = st(|s| s.runs.get(c.row).map(|r| r.id)) else { return };
    select_run(id);
}

fn select_run(id: u64) {
    st(|s| {
        s.ci_sel = Some(id);
        if s.ci_view.as_ref().is_none_or(|v| v.0.id != id) {
            s.ci_view = None;
            s.ci_log_for = None;
        }
    });
    render_runs();
    if let Some(r) = st(|s| s.runs.iter().find(|r| r.id == id).cloned()) {
        run_header(&r);
    }
    render_jobs();
    set_editor(w("qual.ci.log"), "Loading the log…");
    load_run(id, true);
}

fn run_header(r: &Run) {
    let now = now_secs();
    ui::set_text(w("qual.ci.title"), &format!("#{} {}", r.number, r.title));
    let dur = r.duration(now).map(qcore::duration_text).unwrap_or_default();
    let attempt = if r.attempt > 1 { format!(" · attempt {}", r.attempt) } else { String::new() };
    ui::set_text(w("qual.ci.meta"), &format!("{} · {} · {} · {} · {dur}{attempt}", r.state().replace('_', " "), r.workflow, r.branch, r.event));
    ui::visible(w("qual.ci.actions"), true);
    let active = r.active();
    ui::visible(w("qual.ci.cancel"), active);
    ui::visible(w("qual.ci.rerun"), !active);
    ui::visible(w("qual.ci.rerun-failed"), !active && matches!(r.conclusion.as_str(), "failure" | "cancelled" | "timed_out"));
}

/// The jobs of a run, and its log the first time (or again when the run ended).
fn load_run(id: u64, with_log: bool) {
    let f = folder();
    std::thread::spawn(move || {
        let res = ci::run_view(&f, id);
        rt::post(move || {
            if folder() != f || !root_valid() || st(|s| s.ci_sel) != Some(id) {
                return;
            }
            match res {
                Ok((run, jobs)) => {
                    let ended = st(|s| s.ci_view.as_ref().is_some_and(|v| v.0.active()) && !run.active());
                    run_header(&run);
                    st(|s| {
                        if let Some(r) = s.runs.iter_mut().find(|r| r.id == id) {
                            *r = run.clone();
                        }
                        s.ci_view = Some((run, jobs));
                        if ended {
                            s.ci_log_for = None;
                        }
                    });
                    render_jobs();
                    render_runs();
                    if with_log || ended {
                        load_log(id, false);
                    }
                }
                Err(e) => set_editor(w("qual.ci.log"), &format!("gh: {e}")),
            }
        });
    });
}

fn load_log(id: u64, full: bool) {
    let f = folder();
    if st(|s| s.ci_log_for == Some((id, full))) {
        return;
    }
    let active = st(|s| s.ci_view.as_ref().is_some_and(|v| v.0.active()));
    if active && !full {
        set_editor(w("qual.ci.log"), "The run is in progress: its log comes when it ends (the view follows it every few seconds).");
        return;
    }
    set_editor(w("qual.ci.log"), "Loading the log…");
    std::thread::spawn(move || {
        let res = ci::logs(&f, id, full);
        rt::post(move || {
            if folder() != f || !root_valid() || st(|s| s.ci_sel) != Some(id) {
                return;
            }
            match res {
                Ok(text) => {
                    set_editor(w("qual.ci.log"), if text.trim().is_empty() { "(empty log)" } else { &text });
                    st(|s| s.ci_log_for = Some((id, full)));
                }
                Err(e) => set_editor(w("qual.ci.log"), &format!("gh: {e}")),
            }
        });
    });
}

fn render_jobs() {
    let Some(v) = views() else { return };
    let view = st(|s| s.ci_view.clone());
    let width = v.jobs.width();
    let now = now_secs();
    let mut lines = Vec::new();
    if let Some((_, jobs)) = view {
        for j in &jobs {
            let (icon, col) = state_icon(j.state());
            lines.push(Line {
                bg: Some(Col::Header),
                rule: !lines.is_empty(),
                cells: vec![
                    Cell::new(at(8.0), at(26.0), icon, col),
                    Cell::new(at(30.0), at(width - 70.0), j.name.clone(), Col::Text).bold(),
                    Cell::new(at(width - 68.0), END, j.duration(now).map(qcore::duration_text).unwrap_or_default(), Col::Muted).right(),
                ],
                ..Default::default()
            });
            for s in &j.steps {
                let state = if s.status != "completed" || s.conclusion.is_empty() { s.status.as_str() } else { s.conclusion.as_str() };
                let (icon, col) = state_icon(state);
                lines.push(Line { cells: vec![Cell::new(at(26.0), at(44.0), icon, col), Cell::new(at(48.0), END, format!("{}. {}", s.number, s.name), if state == "failure" { Col::Bad } else { Col::Text })], ..Default::default() });
            }
        }
    }
    v.jobs.set_empty(if st(|s| s.ci_sel.is_some()) { "Loading the jobs…" } else { "Select a run" });
    v.jobs.update_lines(lines);
}

fn ci_action(what: &str, failed: bool) {
    let Some(id) = st(|s| s.ci_sel) else { return };
    let f = folder();
    let ids = id.to_string();
    let (title, args): (&str, Vec<String>) = match (what, failed) {
        ("cancel", _) => {
            if !ui::confirm(app::window(), "Cancel the run", "Stop this workflow run on GitHub?") {
                return;
            }
            ("Run cancelled", vec!["run".into(), "cancel".into(), ids])
        }
        (_, true) => ("Rerunning the failed jobs", vec!["run".into(), "rerun".into(), ids, "--failed".into()]),
        _ => ("Rerunning", vec!["run".into(), "rerun".into(), ids]),
    };
    let title = title.to_string();
    let button: &'static str = match (what, failed) {
        ("cancel", _) => "qual.ci.cancel",
        (_, true) => "qual.ci.rerun-failed",
        _ => "qual.ci.rerun",
    };
    spin(button, true, if what == "cancel" { "Cancelling…" } else { "Rerunning…" }, true);
    std::thread::spawn(move || {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        let res = ci::gh(&f, &a);
        rt::post(move || {
            spin(button, false, "", res.is_ok());
            match res {
                Ok(_) => toast(&title),
                Err(e) => ui::alert(app::window(), "gh", &e),
            }
            if folder() == f && root_valid() {
                st(|s| s.ci_log_for = None);
                rt::later(2.0, load_runs);
                rt::later(2.5, move || load_run(id, false));
            }
        });
    });
}

fn current_branch(dir: &str) -> String {
    crate::os::process::Command::new("git").envs(crate::agents::git_trust_env())
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(dir)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

fn dispatch_dialog() {
    let f = folder();
    let wfs = st(|s| s.workflows.clone());
    let dispatchable: Vec<(Workflow, Vec<ci::Input>)> = wfs
        .into_iter()
        .filter(|w| w.state == "active")
        .filter_map(|w| {
            let text = crate::os::fs::read_to_string(Path::new(&f).join(&w.path)).ok()?;
            ci::dispatch_inputs(&text).map(|i| (w, i))
        })
        .collect();
    if dispatchable.is_empty() {
        return ui::alert(app::window(), "Run workflow", "No workflow of this repository has a workflow_dispatch trigger (in the files of the folder).");
    }
    // the workflow chosen in the list; else asked when there are several
    let pick = match selected_workflow().and_then(|s| dispatchable.iter().position(|(w, _)| w.id == s.id)) {
        Some(i) => i,
        None if dispatchable.len() > 1 => {
            let names: Vec<String> = dispatchable.iter().map(|(w, _)| esc(&w.name)).collect();
            let xml = format!(
                r#"<Border Class="dialog panel" Padding="18" Width="400"><VBox Spacing="10"><Label Text="Run workflow" TextSize="16"/><Label Class="dim" Text="Which workflow?"/><ComboBox Name="qual.dlg.wf" Items="{}" Selected="0"/><HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Next" Style="Primary" OnClicked="dialog.ok"/></HBox></VBox></Border>"#,
                names.join("|")
            );
            let (ok, content) = crate::views::run_dialog(&xml);
            if ok != 1 {
                return;
            }
            unsafe { Rcombo_box_get_selected(find(content, "qual.dlg.wf")) }.max(0) as usize
        }
        None => 0,
    };
    let (wf, inputs) = dispatchable[pick.min(dispatchable.len() - 1)].clone();
    let mut fields = String::new();
    for (i, inp) in inputs.iter().enumerate() {
        fields.push_str(&format!(r#"<Label Text="{}"/>"#, esc(&format!("{}{}", inp.name, if inp.required { " *" } else { "" }))));
        if !inp.description.is_empty() {
            fields.push_str(&format!(r#"<Label Class="dim" Wrap="true" Text="{}"/>"#, esc(&inp.description)));
        }
        fields.push_str(&match inp.kind.as_str() {
            "choice" if !inp.options.is_empty() => {
                let sel = inp.options.iter().position(|o| *o == inp.default).unwrap_or(0);
                format!(r#"<ComboBox Name="qual.dlg.in{i}" Items="{}" Selected="{sel}"/>"#, inp.options.iter().map(|o| esc(o)).collect::<Vec<_>>().join("|"))
            }
            "boolean" => format!(r#"<Checkbox Name="qual.dlg.in{i}" Text="{}" Checked="{}"/>"#, esc(&inp.name), inp.default == "true"),
            _ => format!(r#"<TextInput Name="qual.dlg.in{i}" Text="{}"/>"#, esc(&inp.default)),
        });
    }
    let width = (crate::views::responsive::width() - 32.0).clamp(300.0, 520.0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}"><VBox Spacing="8"><Label Text="{}" TextSize="16"/><Label Class="dim" Text="{}"/><Label Text="Branch or tag"/><TextInput Name="qual.dlg.ref" Text="{}"/><ScrollBox MaxHeight="420"><VBox Spacing="6" Slot.Padding="0,0,8,0">{fields}</VBox></ScrollBox><HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="&#xf04b; Run" Style="Primary" OnClicked="dialog.ok"/></HBox></VBox></Border>"#,
        esc(&format!("Run {}", wf.name)),
        esc(&wf.path),
        esc(&current_branch(&f))
    );
    let (ok, content) = crate::views::run_dialog(&xml);
    if ok != 1 {
        return;
    }
    let git_ref = ui::input_text(find(content, "qual.dlg.ref")).trim().to_string();
    let mut values = Vec::new();
    for (i, inp) in inputs.iter().enumerate() {
        let wid = find(content, &format!("qual.dlg.in{i}"));
        let val = match inp.kind.as_str() {
            "choice" if !inp.options.is_empty() => inp.options.get(unsafe { Rcombo_box_get_selected(wid) }.max(0) as usize).cloned().unwrap_or_default(),
            "boolean" => (unsafe { Rcheckbox_is_checked(wid) } != 0).to_string(),
            _ => ui::input_text(wid),
        };
        if inp.required && val.trim().is_empty() {
            return ui::alert(app::window(), "Run workflow", &format!("{} is required.", inp.name));
        }
        if !val.is_empty() || inp.required {
            values.push((inp.name.clone(), val));
        }
    }
    let args = ci::dispatch_args(&wf.id.to_string(), &git_ref, &values);
    let name = wf.name.clone();
    std::thread::spawn(move || {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        let res = ci::gh(&f, &a);
        rt::post(move || {
            match res {
                Ok(_) => toast(&format!("{name} started")),
                Err(e) => ui::alert(app::window(), "gh workflow run", &e),
            }
            rt::later(3.0, load_runs);
        });
    });
}

fn act_dialog() {
    let f = folder();
    if qcore::which("act").is_none() {
        let notes = w("qual.ci.notes");
        add_note(notes, "act is not installed: it runs GitHub Actions workflows on this machine, in Docker containers.", "", Some("act"), true);
        return;
    }
    let files = ci::workflow_files(Path::new(&f));
    if files.is_empty() {
        return ui::alert(app::window(), "Run locally", "This folder has no .github/workflows/*.yml.");
    }
    let width = (crate::views::responsive::width() - 32.0).clamp(300.0, 480.0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}"><VBox Spacing="8"><Label Text="Run a workflow locally (act)" TextSize="16"/><Label Class="dim" Wrap="true" Text="act runs the jobs in Docker containers on this machine; the first run downloads a runner image."/><Label Text="Workflow"/><ComboBox Name="qual.dlg.file" Items="{}" Selected="0"/><Label Text="Event"/><ComboBox Name="qual.dlg.event" Items="push|pull_request|workflow_dispatch|schedule" Selected="0"/><Label Text="Job (empty: all the jobs of the event)"/><TextInput Name="qual.dlg.job" Placeholder="build"/><HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="&#xf04b; Run" Style="Primary" OnClicked="dialog.ok"/></HBox></VBox></Border>"#,
        files.iter().map(|x| esc(x)).collect::<Vec<_>>().join("|")
    );
    let (ok, content) = crate::views::run_dialog(&xml);
    if ok != 1 {
        return;
    }
    let file = files.get(unsafe { Rcombo_box_get_selected(find(content, "qual.dlg.file")) }.max(0) as usize).cloned().unwrap_or_default();
    let event = ["push", "pull_request", "workflow_dispatch", "schedule"][unsafe { Rcombo_box_get_selected(find(content, "qual.dlg.event")) }.clamp(0, 3) as usize];
    let job = ui::input_text(find(content, "qual.dlg.job")).trim().to_string();
    let mut cmd = format!("act {event} -W {}", deps::shell_word(&format!(".github/workflows/{file}")));
    if !job.is_empty() {
        cmd.push_str(&format!(" -j {}", deps::shell_word(&job)));
    }
    run_in_term(&format!("act: {file}"), &cmd, "");
}

// ---------- 4. lint & test ----------

fn detect_lint() {
    let f = folder();
    if f.is_empty() || !root_valid() {
        return;
    }
    std::thread::spawn(move || {
        let plans = lint::detect(Path::new(&f));
        rt::post(move || {
            if folder() != f || !root_valid() {
                return;
            }
            st(|s| {
                s.plans = plans;
                s.plans_folder = f;
            });
            render_tools();
        });
    });
}

fn render_tools() {
    let box_ = w("qual.lint.tools");
    let notes = w("qual.lint.notes");
    ui::clear(box_);
    ui::clear(notes);
    let (plans, off) = st(|s| (s.plans.clone(), s.lint_off.clone()));
    if plans.is_empty() {
        ui::add_xml(box_, r#"<Label Class="dim" Text="No linter or test runner applies to this folder." Slot.VAlign="Center"/>"#);
    }
    for p in &plans {
        let name = format!("qual.lint.t.{}", p.key);
        let xml = match &p.missing {
            None => format!(r#"<Checkbox Name="{name}" Text="{}" Checked="{}" Tooltip="{}" Slot.VAlign="Center"/>"#, esc(p.label), !off.contains(p.key), esc(&p.command())),
            Some((hint, _)) => format!(r#"<Checkbox Name="{name}" Text="{} (not installed)" Checked="false" Enabled="false" Tooltip="{}" Slot.VAlign="Center"/>"#, esc(p.label), esc(hint)),
        };
        let cb = ui::add_xml(box_, &xml);
        let key = p.key.to_string();
        ui::on_check(cb, move |on| {
            st(|s| {
                if on {
                    s.lint_off.remove(&key);
                } else {
                    s.lint_off.insert(key.clone());
                }
            });
        });
        if let Some((hint, dep)) = &p.missing {
            add_note(notes, &format!("{} is not installed", p.label), hint, *dep, false);
        }
    }
    lint_status();
}

fn load_saved_lint() {
    let f = folder();
    let id = secrets::fingerprint("lint", &f);
    let saved = app::with(|a| a.store.items(LINT_COLLECTION)).into_iter().find(|d| d["id"].as_str() == Some(&id) || d["folder"].as_str() == Some(&f));
    let run = saved.and_then(|d| serde_json::from_value::<LintRun>(d).ok()).filter(|r| r.folder == f);
    st(|s| s.lint = run);
    render_lint();
    render_chips();
    fill_raw_tools();
    lint_status();
}

fn save_lint(run: &LintRun) {
    let id = secrets::fingerprint("lint", &run.folder);
    let mut doc = serde_json::to_value(run).unwrap_or_default();
    doc["id"] = json!(id);
    app::with(|a| a.store.put(LINT_COLLECTION, &id, &doc));
}

fn lint_status() {
    let (run, busy, current) = st(|s| (s.lint.clone(), s.lint_cancel.is_some(), s.lint_current.clone()));
    let text = if busy {
        format!("Running {current}…")
    } else {
        match run {
            Some(r) => {
                let failed = r.runs.iter().filter(|x| x.status == "failed" || x.status == "error").count();
                format!("Last run {}  ·  {} tool{}{}", when(r.at), r.runs.len(), plural(r.runs.len()), if failed > 0 { format!(", {failed} failed") } else { ", all passed".into() })
            }
            None => "Check the tools to run and press Run. Rust: clippy, cargo test · JS/TS: eslint, tsc, npm test · Python: ruff, mypy, pytest · Go: go vet, golangci-lint, go test · PHP: phpstan, phpunit.".into(),
        }
    };
    ui::set_text(w("qual.lint.status"), &text);
}

fn run_lint() {
    let f = folder();
    if f.is_empty() || !Path::new(&f).nx_is_dir() {
        return toast("Choose an existing project folder first");
    }
    if st(|s| s.lint_cancel.is_some()) {
        return;
    }
    let plans: Vec<Plan> = st(|s| s.plans.iter().filter(|p| p.missing.is_none() && !s.lint_off.contains(p.key)).cloned().collect());
    if plans.is_empty() {
        return toast("No tool to run: check one (missing ones have an install hint)");
    }
    let cancel = Arc::new(AtomicBool::new(false));
    st(|s| {
        s.lint_cancel = Some(cancel.clone());
        s.lint_current = plans[0].label.to_string();
    });
    lint_busy(true, true);
    lint_status();
    std::thread::spawn(move || {
        let mut runs = Vec::new();
        for p in &plans {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let (fo, label) = (f.clone(), p.label.to_string());
            rt::post(move || {
                if folder() == fo && root_valid() {
                    st(|s| s.lint_current = label);
                    lint_status();
                }
            });
            runs.push(lint::run_plan(p, Path::new(&f), &cancel));
            let partial = LintRun { folder: f.clone(), at: crate::term::session::now_ms(), runs: runs.clone() };
            let fo = f.clone();
            rt::post(move || {
                if folder() == fo && root_valid() {
                    st(|s| s.lint = Some(partial));
                    render_lint();
                    render_chips();
                }
            });
        }
        let done = LintRun { folder: f.clone(), at: crate::term::session::now_ms(), runs };
        rt::post(move || {
            st(|s| s.lint_cancel = None);
            save_lint(&done);
            if !root_valid() {
                return;
            }
            lint_busy(false, done.runs.iter().all(|r| r.status != "failed" && r.status != "error"));
            if folder() != f {
                return;
            }
            let failed = done.runs.iter().filter(|r| r.status == "failed" || r.status == "error").count();
            st(|s| s.lint = Some(done));
            if failed == 0 {
                toast("✓ Lint & test passed");
            } else {
                crate::views::toast_error(&format!("✗ {failed} tool{} failed", plural(failed)));
            }
            render_lint();
            render_chips();
            fill_raw_tools();
            lint_status();
        });
    });
}

fn lint_busy(busy: bool, ok: bool) {
    ui::visible(w("qual.lint.stop"), busy);
    spin("qual.lint.run", busy, "Running…", ok);
}

fn render_chips() {
    let box_ = w("qual.lint.chips");
    ui::clear(box_);
    let Some(run) = st(|s| s.lint.clone()) else { return };
    for r in &run.runs {
        let (icon, class) = match r.status.as_str() {
            "passed" => ("&#xf058;", "good"),
            "failed" | "error" => ("&#xf057;", "bad"),
            _ => ("&#xf068;", "muted"),
        };
        let time = match r.ms {
            0 => String::new(),
            1..=999 => format!(" · {} ms", r.ms),
            ms => format!(" · {}", qcore::duration_text((ms / 1000) as i64)),
        };
        ui::add_xml(
            box_,
            &format!(
                r#"<Border Class="card" Padding="8,2"><HBox Spacing="6"><Label Class="{class}" Text="{icon}" Slot.VAlign="Center"/><Label Text="{}" Slot.VAlign="Center"/><Label Class="dim" Text="{}" MaxWidth="320" Slot.VAlign="Center"/><Button Text="Output" Style="Flat" OnClicked="qual.lint.raw:{}"/></HBox></Border>"#,
                esc(&r.label),
                esc(&format!("{}{time}", r.summary)),
                esc(&r.key)
            ),
        );
    }
}

fn fill_raw_tools() {
    let run = st(|s| s.lint.clone());
    let (keys, labels): (Vec<String>, Vec<String>) = run.map(|r| r.runs.iter().map(|x| (x.key.clone(), x.label.clone())).unzip()).unwrap_or_default();
    st(|s| s.raw_keys = keys);
    combo_fill(w("qual.lint.raw-tool"), &labels, 0);
    show_raw();
}

fn show_raw() {
    let i = combo_selected("qual.lint.raw-tool");
    let r = st(|s| s.lint.as_ref().and_then(|l| l.runs.get(i.max(0) as usize).cloned()));
    match r {
        Some(r) => {
            ui::set_text(w("qual.lint.raw-cmd"), &format!("{}  ·  exit {}", r.command, r.code.map(|c| c.to_string()).unwrap_or("—".into())));
            set_editor(w("qual.lint.raw"), if r.raw.is_empty() { &r.summary } else { &r.raw });
        }
        None => {
            ui::set_text(w("qual.lint.raw-cmd"), "");
            set_editor(w("qual.lint.raw"), "");
        }
    }
}

fn render_lint() {
    let Some(v) = views() else { return };
    let run = st(|s| s.lint.clone());
    let filter = combo_selected("qual.lint.filter");
    let q = ui::input_text(w("qual.lint.q")).to_lowercase();
    let mut all: Vec<(usize, usize, &lint::Issue)> = Vec::new();
    if let Some(r) = &run {
        for (ti, t) in r.runs.iter().enumerate() {
            for (ii, i) in t.issues.iter().enumerate() {
                let keep = match filter {
                    1 => i.severity == Sev::Error,
                    2 => i.severity == Sev::Warning,
                    3 => true,
                    _ => i.severity != Sev::Info,
                };
                if keep && (q.is_empty() || i.file.to_lowercase().contains(&q) || i.message.to_lowercase().contains(&q)) {
                    all.push((ti, ii, i));
                }
            }
        }
    }
    all.sort_by(|a, b| a.2.file.cmp(&b.2.file).then(a.2.line.cmp(&b.2.line)).then(a.2.severity.cmp(&b.2.severity)));
    let width = v.lint.width();
    let mut lines = Vec::new();
    let mut rows = Vec::new();
    let mut last: Option<&str> = None;
    for (ti, ii, i) in &all {
        if last != Some(i.file.as_str()) {
            last = Some(i.file.as_str());
            let e = all.iter().filter(|x| x.2.file == i.file && x.2.severity == Sev::Error).count();
            let wn = all.iter().filter(|x| x.2.file == i.file && x.2.severity == Sev::Warning).count();
            let mut cells = vec![Cell::new(at(8.0), END, if i.file.is_empty() { "(no file)".into() } else { i.file.clone() }, Col::Text).bold()];
            if e > 0 {
                cells.push(Cell::new(AFTER, END, format!("{e} error{}", plural(e)), Col::Bad).pill(Col::Control, None));
            }
            if wn > 0 {
                cells.push(Cell::new(AFTER, END, format!("{wn} warning{}", plural(wn)), Col::Warn).pill(Col::Control, None));
            }
            lines.push(Line { bg: Some(Col::Header), rule: !lines.is_empty(), cells, ..Default::default() });
            rows.push(None);
        }
        let (icon, col) = match i.severity {
            Sev::Error => ("\u{f057}", Col::Bad),
            Sev::Warning => ("\u{f071}", Col::Warn),
            Sev::Info => ("\u{f05a}", Col::Accent),
        };
        let mut cells = vec![Cell::new(at(14.0), at(30.0), icon, col), Cell::new(at(34.0), at(96.0), if i.line > 0 { format!("{}:{}", i.line, i.col) } else { String::new() }, Col::Muted).mono()];
        let msg = i.message.lines().next().unwrap_or("").to_string();
        if width > 640.0 {
            let tail = if i.code.is_empty() || i.code == "test" { i.tool.clone() } else { format!("{} · {}", i.code, i.tool) };
            cells.push(Cell::new(at(100.0), at(width - 236.0), msg, Col::Text));
            cells.push(Cell::new(at(width - 230.0), END, tail, Col::Muted));
        } else {
            cells.push(Cell::new(at(100.0), END, msg, Col::Text));
        }
        lines.push(Line { cells, ..Default::default() });
        rows.push(Some((*ti, *ii)));
    }
    let (errs, warns) = run
        .as_ref()
        .map(|r| {
            let issues: Vec<&lint::Issue> = r.runs.iter().flat_map(|t| t.issues.iter()).collect();
            (issues.iter().filter(|i| i.severity == Sev::Error).count(), issues.iter().filter(|i| i.severity == Sev::Warning).count())
        })
        .unwrap_or((0, 0));
    ui::set_text(w("qual.lint.summary"), &if run.is_some() { format!("{errs} error{} · {warns} warning{}", plural(errs), plural(warns)) } else { String::new() });
    st(|s| s.lint_rows = rows);
    v.lint.set_empty(if run.is_some() { "No problems" } else { "No run yet: press Run" });
    v.lint.update_lines(lines);
}

fn lint_click(c: Click) {
    let Some(Some((ti, ii))) = st(|s| s.lint_rows.get(c.row).copied()) else { return };
    let issue = st(|s| s.lint.as_ref().and_then(|l| l.runs.get(ti)).and_then(|t| t.issues.get(ii)).cloned());
    if let Some(i) = issue {
        open_file(&i.file, i.line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn note_cards_escape_their_text() {
        let x = note_xml("a <b> & \"c\"", "npm i -D x", None, true);
        assert!(x.contains("a &lt;b&gt; &amp; &quot;c&quot;"));
        assert!(!x.contains("help.open"));
        assert!(note_xml("gh", "", Some("gh"), true).contains("help.open:dep:gh"));
        assert!(!note_xml("x", "", Some("no-such-dep"), true).contains("help.open"));
    }
}
