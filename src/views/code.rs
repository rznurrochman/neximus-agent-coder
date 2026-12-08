//! The Code menu: for one project (an agent's folder or any folder), search & replace across its files, diffs (two
//! files, a file and a Git revision, two folders, a 3-way merge of a conflicted file), the snippets library and the
//! problems the language servers found. New in the native app. The language servers themselves (completion,
//! diagnostics, hover, definition, rename, format in the editors of the agent window) are in src/code/lsp.rs; the
//! logic without widgets is in src/code/.
#[allow(unused_imports)]
use crate::os::NxPath;
#[path = "../code/mod.rs"]
pub mod codecore;

use crate::app;
use crate::views::tools::tools_core::lively;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use crate::views::gitmenu::gitkit::rows::{self, at, frac, ld, rgba, Btn, Cell, Click, Col, Line, RowView, END};
use codecore::lsp;
use codecore::merge::{self, Part, Pick};
use codecore::search::{self, Query};
use codecore::snippets::{self, Snippet};
use codecore::textdiff::{self, FState, Kind};
use raven::*;
use serde_json::{json, Value};
use std::cell::{Cell as StdCell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::ffi::c_void;
use std::os::raw::c_int;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---------- the API for the workspace ----------

#[allow(unused_imports)] // called by the workspace
pub use codecore::lsp::{attach, changed, detach, saved};

/// How a place is opened in the agent window: (folder, file relative to it, 1-based line). For a definition outside
/// the folder (a library), the folder is the file's own folder and `rel` its name.
#[allow(dead_code)] // wired by the workspace
pub fn set_open_handler(f: fn(&str, &str, usize)) {
    lsp::set_open_handler(f);
}

/// How a text is typed at the cursor of the editor that is active in the agent window.
#[allow(dead_code)] // wired by the workspace
pub fn set_insert_handler(f: fn(&str)) {
    INSERT.with(|h| h.set(Some(f)));
}

/// How a text is sent to the CLI of the open agent.
#[allow(dead_code)] // wired by the workspace
pub fn set_send_handler(f: fn(&str)) {
    SEND.with(|h| h.set(Some(f)));
}

/// Asks the language servers to quit (when the app quits; they also end with the app by themselves).
#[allow(dead_code)] // for main.rs
pub fn shutdown_servers() {
    lsp::shutdown();
}

/// The text of a snippet with its placeholders filled with their defaults (for the palette, an agent…).
#[allow(dead_code)] // for the workspace / palette
pub fn snippet_text(id: &str) -> Option<String> {
    let s = load_snippets().into_iter().find(|s| s.id == id)?;
    Some(snippets::expand(&s.body, &BTreeMap::new(), &vars()))
}

/// The snippet shown in the Snippets tab, filled with its defaults.
#[allow(dead_code)] // for the workspace / palette
pub fn current_snippet_text() -> Option<String> {
    let id = st(|s| s.sn_current.clone())?;
    if root() != R_INVALID_ID {
        return Some(snippets::expand(&editor_text("code.sn.body"), &BTreeMap::new(), &vars()));
    }
    snippet_text(&id)
}

// ---------- state ----------

#[derive(Clone, Copy, PartialEq)]
enum SRow {
    File(usize),
    Hit(usize, usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum DRow {
    Head(usize),
    Pair(usize),
    Uni(usize),
    Fold(usize, usize),
}

#[derive(Default, Clone)]
struct Side {
    /// absolute path, "" for none
    path: String,
    label: String,
    /// the text last loaded or saved
    saved: String,
    read_only: bool,
}

struct Undo {
    /// (path, text before, text written)
    files: Vec<(PathBuf, String, String)>,
    editors: Vec<(Rid, String)>,
}

#[derive(Default)]
struct St {
    folder: String,
    folders: Vec<String>,
    filling: bool,
    built: bool,
    // search
    gen: u64,
    cancel: Option<Arc<AtomicBool>>,
    outcome: search::Outcome,
    query: Query,
    collapsed: HashSet<String>,
    srows: Vec<SRow>,
    undo: Option<Undo>,
    // diff
    left: Side,
    right: Side,
    diff: textdiff::Diff,
    uni: Vec<textdiff::URow>,
    drows: Vec<DRow>,
    expanded: HashSet<usize>,
    hunk: usize,
    rediff_at: Option<Instant>,
    dirs: Vec<textdiff::FEntry>,
    dirs_lr: (String, String),
    revs: Vec<String>,
    // merge
    mfiles: Vec<String>,
    mfile: String,
    mparts: Vec<Part>,
    mpicks: Vec<Pick>,
    mgenerated: String,
    // snippets
    snippets: Vec<Snippet>,
    sn_current: Option<String>,
    // problems
    problems: Vec<lsp::Problem>,
    prows: Vec<Option<usize>>,
    problems_due: bool,
    narrow: Option<bool>,
}

/// Highlights of the rows of a view: (side, from column, to column).
type Highlights = Rc<RefCell<Vec<Vec<(u8, usize, usize)>>>>;

/// The row views and what their painters need.
#[derive(Clone)]
struct Views {
    search: Rc<RowView>,
    diff: Rc<RowView>,
    dirs: Rc<RowView>,
    problems: Rc<RowView>,
    search_hl: Highlights,
    diff_hl: Highlights,
    diff_w: Rc<StdCell<f32>>,
}

thread_local! {
    static ST: RefCell<St> = RefCell::new(St::default());
    static ROOT: StdCell<Rid> = const { StdCell::new(R_INVALID_ID) };
    static INSERT: StdCell<Option<fn(&str)>> = const { StdCell::new(None) };
    static SEND: StdCell<Option<fn(&str)>> = const { StdCell::new(None) };
    static VIEWS: RefCell<Option<Views>> = const { RefCell::new(None) };
    static CHAR_W: StdCell<f32> = const { StdCell::new(0.0) };
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    ST.with(|s| f(&mut s.borrow_mut()))
}

fn views() -> Option<Views> {
    VIEWS.with(|v| v.borrow().clone())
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

fn w(name: &str) -> Rid {
    find(root(), name)
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

fn folder() -> String {
    st(|s| s.folder.clone())
}

fn checked(name: &str) -> bool {
    unsafe { Rcheckbox_is_checked(w(name)) != 0 }
}

fn input(name: &str) -> String {
    ui::input_text(w(name))
}

fn editor_text(name: &str) -> String {
    ui::editor_text(w(name))
}

fn set_editor(name: &str, text: &str) {
    unsafe { Rtext_editor_set_text(w(name), cstr(text).as_ptr()) };
}

fn enable(name: &str, on: bool) {
    unsafe { Rwidget_set_enabled(w(name), on as i32) };
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn norm(f: &str) -> String {
    let f = f.trim();
    if f.len() > 1 { f.trim_end_matches('/').to_string() } else { f.to_string() }
}

/// A path typed by the user: absolute, ~/…, or relative to the project.
fn resolve(p: &str) -> String {
    let p = p.trim();
    if p.is_empty() {
        return String::new();
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return crate::store::home().join(rest).to_string_lossy().into_owned();
    }
    if p.starts_with('/') {
        return p.to_string();
    }
    Path::new(&folder()).join(p).to_string_lossy().into_owned()
}

/// A path for display: relative to the project when inside it.
fn short(p: &str) -> String {
    short_in(&folder(), p)
}

/// `short` inside a borrow of the state.
fn short_in(f: &str, p: &str) -> String {
    if !f.is_empty() {
        if let Some(rest) = p.strip_prefix(&format!("{f}/")) {
            return rest.to_string();
        }
    }
    p.to_string()
}

fn char_w() -> f32 {
    CHAR_W.with(|c| {
        if c.get() <= 0.0 {
            let (mut w, mut h) = (0.0f32, 0.0f32);
            unsafe { Rfont_measure_text(rows::mono_font(), 12.0, cstr("0123456789").as_ptr(), &mut w, &mut h) };
            c.set(if w > 0.0 { w / 10.0 } else { 7.2 });
        }
        c.get()
    })
}

fn vars() -> impl Fn(&str) -> Option<String> {
    let project = folder();
    move |name: &str| snippets::variable(name, "", &project, &ui::clipboard_get)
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

fn combo_selected(name: &str) -> i32 {
    unsafe { Rcombo_box_get_selected(w(name)) }
}

fn set_combo(name: &str, i: i32) {
    st(|s| s.filling = true);
    unsafe { Rcombo_box_set_selected(w(name), i) };
    st(|s| s.filling = false);
}

/// Runs `work` in a thread and `done` with its result on the UI thread (dropped if the menu is gone).
fn bg<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static, done: impl FnOnce(T) + 'static) {
    crate::views::gitmenu::gitkit::view::bg(work, move |r| {
        if root() != R_INVALID_ID {
            done(r)
        }
    });
}

fn git(dir: &str, args: &[&str]) -> Result<String, String> {
    let out = crate::os::process::Command::new("git").envs(crate::agents::git_trust_env()).arg("-C").arg(dir).args(args).output().map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn pick_file(title: &str, start: &str, save: Option<&str>) -> Option<String> {
    unsafe {
        let mut desc: RFileDialogDesc = std::mem::zeroed();
        let t = cstr(title);
        let s = cstr(start);
        let name = cstr(save.unwrap_or(""));
        desc.parent = app::window();
        desc.title = t.as_ptr();
        desc.directory = s.as_ptr();
        let r = if save.is_some() {
            desc.file_name = name.as_ptr();
            crate::os::dialog::Rfile_dialog_save(&desc)
        } else {
            crate::os::dialog::Rfile_dialog_open(&desc)
        };
        let p = text(r);
        (!p.is_empty()).then_some(p)
    }
}

fn window_width() -> f32 {
    let r = root();
    let (mut x, mut y, mut ww, mut h) = (0.0, 0.0, 0.0, 0.0);
    if r != R_INVALID_ID {
        unsafe { Rwidget_get_rect(r, &mut x, &mut y, &mut ww, &mut h) };
    }
    if ww <= 0.0 { 1200.0 } else { ww }
}

// ---------- the menu ----------

pub fn show(host: Rid) {
    if host == R_INVALID_ID {
        return;
    }
    if root() != R_INVALID_ID && unsafe { Rwidget_get_parent(root()) } == host {
        fill_projects();
        refresh_problems();
        return;
    }
    let file = crate::ui_dir().join("code.xml");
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
    #[cfg(debug_assertions)]
    if let Ok(dir) = std::env::var("NEXIMUS_CODE_SELFTEST") {
        if dir.starts_with("/tmp/") {
            selftest(&dir);
        }
    }
}

unsafe extern "C" fn root_destroyed(w: Rid, _data: *mut c_void) {
    ROOT.with(|r| {
        if r.get() == w {
            r.set(R_INVALID_ID);
        }
    });
    VIEWS.with(|v| *v.borrow_mut() = None);
}

/// The "+ …" button of the top bar: a new snippet.
pub fn action() {
    if root() == R_INVALID_ID {
        return;
    }
    unsafe { Rtab_view_set_active(w("code.tabs"), 2) };
    new_snippet();
}

fn build() {
    if folder().is_empty() {
        let saved = app::with(|a| a.setting_str("codeFolder", ""));
        st(|s| s.folder = saved);
    }
    make_views();
    on_combo(w("code.project"), |i| {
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
    // search
    ui::on_text_committed(w("code.s.q"), |_| run_search());
    ui::on_text_changed(w("code.s.replace"), |_| render_search());
    // diff
    on_combo(w("code.d.mode"), |_| {
        if !st(|s| s.filling) {
            diff_mode()
        }
    });
    on_combo(w("code.d.view-mode"), |_| render_diff());
    ui::on_check(w("code.d.fold"), |_| render_diff());
    ui::on_check(w("code.d.edit"), |on| ui::visible(w("code.d.editors"), on));
    ui::on_check(w("code.d.same"), |_| render_dirs());
    on_combo(w("code.d.revs"), |i| {
        if st(|s| s.filling) || i <= 0 {
            return;
        }
        if let Some(r) = st(|s| s.revs.get(i as usize - 1).cloned()) {
            ui::set_input_text(w("code.d.rev"), &r);
        }
    });
    ui::on_text_committed(w("code.d.rev"), |_| compare());
    for name in ["code.d.ltext", "code.d.rtext"] {
        ui::on_editor_changed(w(name), || {
            st(|s| s.rediff_at = Some(Instant::now()));
            side_labels();
        });
    }
    on_combo(w("code.m.files"), |i| {
        if st(|s| s.filling) {
            return;
        }
        if let Some(f) = st(|s| s.mfiles.get(i as usize).cloned()) {
            load_merge(&f);
        }
    });
    // snippets
    ui::on_text_changed(w("code.sn.q"), |_| render_snippets());
    ui::on_check(w("code.sn.project"), |_| render_snippets());
    sort::add_to_with(w("code.sn.bar"), SN_SORT, &SN_SORT_MODES, &[(Mode::Kind, "Language")], render_snippets);
    // problems
    on_combo(w("code.p.filter"), |_| render_problems());
    ui::on_check(w("code.p.open"), |_| render_problems());
    lsp::set_listener(|| st(|s| s.problems_due = true));
    ui::on_tab_changed(w("code.tabs"), |i| match i {
        1 => {
            if combo_selected("code.d.mode") == 1 {
                load_revs();
            }
        }
        2 => render_snippets(),
        3 => refresh_problems(),
        _ => {}
    });
    if !st(|s| std::mem::replace(&mut s.built, true)) {
        bind_actions();
        rt::every(0.15, tick);
    }
    st(|s| s.narrow = None);
    fill_projects();
    diff_mode();
    side_labels();
    render_search();
    render_diff();
    render_snippets();
    refresh_problems();
}

fn tick() -> bool {
    if root() == R_INVALID_ID {
        return true;
    }
    let (due, problems) = st(|s| {
        let due = s.rediff_at.is_some_and(|t| t.elapsed() > Duration::from_millis(400));
        if due {
            s.rediff_at = None;
        }
        (due, std::mem::take(&mut s.problems_due))
    });
    if due {
        render_diff();
    }
    if problems {
        refresh_problems();
    }
    // a phone-size window: the panes go on top of each other
    let narrow = window_width() < 700.0;
    if st(|s| s.narrow.replace(narrow)) != Some(narrow) {
        let o = if narrow { "Vertical" } else { "Horizontal" };
        ui::set_attr(w("code.sn.split"), "Orientation", o);
        ui::set_attr(w("code.d.editors"), "Orientation", o);
    }
    true
}

fn make_views() {
    let search = RowView::new(w("code.s.view"), 24.0);
    let diff = RowView::new(w("code.d.view"), 22.0);
    let dirs = RowView::new(w("code.d.fview"), 26.0);
    let problems = RowView::new(w("code.p.view"), 26.0);
    for v in [&search, &diff, &dirs, &problems] {
        v.on_key(|_, _| false);
    }
    // files dropped from the desktop on the diff: two are compared; one goes to the empty side (then compared)
    diff.on_drop(|d| {
        if !d.drag_type.is_empty() {
            return false;
        }
        if d.dropped {
            let files: Vec<String> = d.paths.iter().filter(|p| Path::new(p).nx_is_file()).cloned().collect();
            rt::later(0.0, move || drop_to_compare(files));
        }
        true
    });
    // folders dropped on the folder comparison
    dirs.on_drop(|d| {
        if !d.drag_type.is_empty() {
            return false;
        }
        if d.dropped {
            let folders: Vec<String> = d.paths.iter().filter(|p| Path::new(p).nx_is_dir()).cloned().collect();
            rt::later(0.0, move || {
                match folders.as_slice() {
                    [a, b, ..] => {
                        ui::set_input_text(w("code.d.ldir"), a);
                        ui::set_input_text(w("code.d.rdir"), b);
                    }
                    [a] if input("code.d.ldir").trim().is_empty() => ui::set_input_text(w("code.d.ldir"), a),
                    [a] => ui::set_input_text(w("code.d.rdir"), a),
                    [] => return toast("Drop folders here to compare them"),
                }
                if !input("code.d.ldir").trim().is_empty() && !input("code.d.rdir").trim().is_empty() {
                    compare();
                }
            });
        }
        true
    });
    let search_hl: Highlights = Rc::default();
    let diff_hl: Highlights = Rc::default();
    let diff_w = Rc::new(StdCell::new(0.0f32));
    let hl = search_hl.clone();
    search.set_extra(Some(Box::new(move |p, first, last, y0, rh| {
        let cw = char_w();
        let (r, g, b, _) = Col::Accent.rgba();
        let v = hl.borrow();
        for i in first..last.min(v.len()) {
            let y = y0 + (i - first) as f32 * rh;
            for &(_, a, z) in &v[i] {
                unsafe { Rdraw_rect(p, 64.0 + a as f32 * cw, y + 3.0, (z - a) as f32 * cw, rh - 6.0, 3.0, r, g, b, 0.30) };
            }
        }
    })));
    let hl = diff_hl.clone();
    let dw = diff_w.clone();
    diff.set_extra(Some(Box::new(move |p, first, last, y0, rh| {
        let cw = char_w();
        let width = dw.get();
        let v = hl.borrow();
        for i in first..last.min(v.len()) {
            let y = y0 + (i - first) as f32 * rh;
            for &(side, a, z) in &v[i] {
                // 0 the left of a split, 1 its right, 2 removed (unified), 3 added (unified)
                let (x0, limit, col) = match side {
                    0 => (44.0, width * 0.5 - 2.0, 0xff5470),
                    1 => (width * 0.5 + 44.0, width, 0x34d399),
                    2 => (106.0, width, 0xff5470),
                    _ => (106.0, width, 0x34d399),
                };
                let xa = x0 + a as f32 * cw;
                let xb = (x0 + z as f32 * cw).min(limit);
                if xb > xa {
                    let (r, g, b, a) = rows::hex(col, 0.32);
                    unsafe { Rdraw_rect(p, xa, y + 2.0, xb - xa, rh - 4.0, 2.0, r, g, b, a) };
                }
            }
        }
    })));
    let dw = diff_w.clone();
    diff.on_resize(move |width| {
        let before = dw.get();
        dw.set(width);
        if before <= 0.0 || (width < 600.0) != (before < 600.0) {
            render_diff();
        }
    });
    search.on_click(search_click);
    diff.on_click(diff_click);
    dirs.on_click(dirs_click);
    problems.on_click(problems_click);
    search.set_empty("No results yet");
    diff.set_empty("Pick two files and Compare");
    dirs.set_empty("Pick two folders and Compare");
    problems.set_empty("No problems in the open files");
    VIEWS.with(|v| *v.borrow_mut() = Some(Views { search, diff, dirs, problems, search_hl, diff_hl, diff_w }));
}

fn bind_actions() {
    rt::on("code.folder", || {
        let f = folder();
        if !f.is_empty() {
            let _ = crate::desktop::open_external(&f);
        }
    });
    rt::on("code.s.search", run_search);
    rt::on("code.s.replace-all", || replace_files(None));
    rt::on("code.s.undo", undo_replace);
    rt::on_arg("code.d.pick", |which, _| pick_for(which));
    rt::on("code.d.swap", swap_sides);
    rt::on("code.d.compare", compare);
    rt::on_arg("code.d.save", |side, _| save_side(side == "left"));
    rt::on_arg("code.d.hunk", |d, _| next_hunk(d.parse().unwrap_or(1)));
    rt::on("code.m.refresh", load_conflicted);
    rt::on_arg("code.m.pick", |arg, _| {
        let Some((k, p)) = arg.split_once(':') else { return };
        let pick = match p {
            "ours" => Pick::Ours,
            "theirs" => Pick::Theirs,
            "both" => Pick::Both,
            "both-rev" => Pick::BothReversed,
            "base" => Pick::Base,
            "none" => Pick::None,
            _ => Pick::Unresolved,
        };
        if let Ok(k) = k.parse::<usize>() {
            set_picks(|picks| {
                if k < picks.len() {
                    picks[k] = pick;
                }
            });
        }
    });
    rt::on_arg("code.m.all", |p, _| {
        let pick = if p == "ours" { Pick::Ours } else { Pick::Theirs };
        set_picks(|picks| picks.iter_mut().for_each(|x| *x = pick));
    });
    rt::on_arg("code.m.save", |add, _| save_merge(add == "1"));
    rt::on("code.sn.new", new_snippet);
    rt::on_arg("code.sn.pick", |id, _| select_snippet(id));
    rt::on("code.sn.save", save_snippet);
    rt::on("code.sn.delete", delete_snippet);
    rt::on_arg("code.sn.row", |arg, _| {
        let (op, id) = arg.split_once('|').unwrap_or((arg, ""));
        let id = id.to_string();
        match op {
            "rename" => rename_snippet(&id),
            "delete" => delete_snippet_id(&id),
            "copy" | "dup" => {
                select_snippet(&id);
                if op == "copy" {
                    if let Some(t) = filled_snippet() {
                        snippet_used();
                        ui::clipboard_set(&t);
                        crate::views::motion::toast_ok("Copied");
                    }
                } else {
                    duplicate_snippet();
                }
            }
            _ => {}
        }
    });
    lively::reorder_list_and_files(w("code.sn.list"), SN_DRAG, move_snippet, |p| lively::has_ext(p, &["json", "code-snippets"]), |paths, _, _| {
        for p in paths {
            import_snippet_file(&p);
        }
    });
    // (the empty space under the cards too)
    lively::file_target(unsafe { Rwidget_get_parent(w("code.sn.list")) }, |p| lively::has_ext(p, &["json", "code-snippets"]), |paths, _, _| {
        for p in paths {
            import_snippet_file(&p);
        }
    });
    rt::on("code.sn.dup", duplicate_snippet);
    rt::on("code.sn.copy", || {
        if let Some(t) = filled_snippet() {
            snippet_used();
            ui::clipboard_set(&t);
            toast("Copied");
        }
    });
    rt::on("code.sn.insert", || {
        let Some(t) = filled_snippet() else { return };
        snippet_used();
        match INSERT.with(|h| h.get()) {
            Some(f) => f(&t),
            None => toast("Open a file in the agent window to insert a snippet there"),
        }
    });
    rt::on("code.sn.send", || {
        let Some(t) = filled_snippet() else { return };
        snippet_used();
        match SEND.with(|h| h.get()) {
            Some(f) => f(&t),
            None => {
                ui::clipboard_set(&t);
                toast("Copied: paste it into the agent's CLI");
            }
        }
    });
    rt::on("code.sn.import", import_snippets);
    rt::on("code.sn.export", export_snippets);
    rt::on("code.p.restart", || {
        lsp::restart();
        toast("Language servers restarted");
    });
    rt::on("code.p.servers", servers_dialog);
}

// ---------- the project ----------

fn fill_projects() {
    let agents = app::with(|a| a.agents.clone());
    let extra: Vec<String> = app::with(|a| a.store.setting("codeFolders"))
        .and_then(|v| v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()))
        .unwrap_or_default();
    let mut folders: Vec<String> = Vec::new();
    let mut labels: Vec<String> = Vec::new();
    for a in &agents {
        let f = norm(&a.folder());
        if f.is_empty() || folders.contains(&f) {
            continue;
        }
        labels.push(format!("{}  ·  {}", a.name(), f));
        folders.push(f);
    }
    for f in extra.iter().map(|f| norm(f)) {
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
    let sel = folders.iter().position(|f| *f == current).unwrap_or(0) as i32;
    st(|s| s.folders = folders);
    combo_fill(w("code.project"), &labels, sel);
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
    let f = norm(f);
    app::with(|a| {
        let mut extra: Vec<Value> = a.store.setting("codeFolders").and_then(|v| v.as_array().cloned()).unwrap_or_default();
        if !extra.iter().any(|x| x.as_str() == Some(&f)) {
            extra.push(json!(f));
            a.store.set_setting("codeFolders", &Value::Array(extra));
        }
    });
    set_folder(&f);
    crate::views::motion::toast_ok(&format!("Project: {f}"));
}

fn set_folder(f: &str) {
    let f = norm(f);
    st(|s| {
        s.folder = f.clone();
        s.outcome = search::Outcome::default();
        s.collapsed.clear();
        s.mfiles.clear();
        s.revs.clear();
    });
    app::with(|a| a.store.set_setting("codeFolder", &json!(f)));
    fill_projects();
    ui::set_text(w("code.s.status"), "Search the files of the project (what .gitignore hides is left out).");
    render_search();
    match combo_selected("code.d.mode") {
        1 => load_revs(),
        3 => load_conflicted(),
        _ => {}
    }
    render_snippets();
}

// ---------- search & replace ----------

fn query_from_inputs() -> Query {
    Query {
        text: input("code.s.q"),
        regex: checked("code.s.regex"),
        case: checked("code.s.case"),
        word: checked("code.s.word"),
        include: input("code.s.include"),
        exclude: input("code.s.exclude"),
    }
}

fn run_search() {
    let q = query_from_inputs();
    let root_dir = folder();
    if root_dir.is_empty() {
        return toast("Choose a project first");
    }
    if let Err(e) = search::build_regex(&q) {
        return ui::set_text(w("code.s.status"), &e);
    }
    let flag = Arc::new(AtomicBool::new(false));
    let gen = st(|s| {
        if let Some(c) = s.cancel.take() {
            c.store(true, Ordering::Relaxed);
        }
        s.cancel = Some(flag.clone());
        s.gen += 1;
        s.gen
    });
    ui::set_text(w("code.s.status"), "Searching…");
    let started = Instant::now();
    let q2 = q.clone();
    let busy = lively::busy(w("code.s.go"), "Searching…");
    bg(
        move || search::search(Path::new(&root_dir), &q2, 5000, &flag),
        move |r| {
            lively::done(busy, r.is_ok());
            if st(|s| s.gen) != gen {
                return;
            }
            match r {
                Ok(o) => {
                    let ms = started.elapsed().as_millis();
                    let text = if o.matches == 0 {
                        format!("No match in {} file{} ({ms} ms)", o.scanned, plural(o.scanned))
                    } else {
                        format!(
                            "{} match{} in {} file{} · {} file{} searched in {ms} ms{}",
                            o.matches,
                            if o.matches == 1 { "" } else { "es" },
                            o.files.len(),
                            plural(o.files.len()),
                            o.scanned,
                            plural(o.scanned),
                            if o.truncated { " · stopped at 5000 matches: narrow the search" } else { "" }
                        )
                    };
                    ui::set_text(w("code.s.status"), &text);
                    st(|s| {
                        s.outcome = o;
                        s.query = q;
                        s.collapsed.clear();
                    });
                    render_search();
                    if let Some(v) = views() {
                        v.search.set_scroll_pos(0.0);
                    }
                }
                Err(e) => ui::set_text(w("code.s.status"), &e),
            }
        },
    );
}

/// The part of a long line around its first match, ready to show: (text, highlighted columns).
fn excerpt(text: &str, spans: &[(usize, usize)]) -> (String, Vec<(usize, usize)>) {
    let first = spans.first().map(|s| s.0).unwrap_or(0);
    let mut start = 0;
    if first > 90 {
        start = first - 40;
        while !text.is_char_boundary(start) {
            start -= 1;
        }
    }
    let mut end = text.len().min(start + 600);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let piece = &text[start..end];
    let rel: Vec<(usize, usize)> = spans.iter().filter(|s| s.0 >= start && s.1 <= end).map(|s| (s.0 - start, s.1 - start)).collect();
    let (shown, cols) = textdiff::display(piece, &rel, 4);
    // the indentation is not worth the room
    let trimmed = shown.trim_start();
    let lead_chars = shown.chars().count() - trimmed.chars().count();
    let mut out = trimmed.to_string();
    let mut cols: Vec<(usize, usize)> = cols.into_iter().map(|(a, b)| (a.saturating_sub(lead_chars), b.saturating_sub(lead_chars))).collect();
    if start > 0 {
        out = format!("…{out}");
        cols.iter_mut().for_each(|c| {
            c.0 += 1;
            c.1 += 1;
        });
    }
    (out, cols)
}

fn render_search() {
    let Some(v) = views() else { return };
    let replacing = !input("code.s.replace").is_empty();
    let (lines, hl) = st(|s| {
        let mut lines = Vec::new();
        let mut srows = Vec::new();
        let mut hl = Vec::new();
        for (fi, f) in s.outcome.files.iter().enumerate() {
            let n: usize = f.hits.iter().map(|h| h.spans.len()).sum();
            let collapsed = s.collapsed.contains(&f.rel);
            let (dir, base) = match f.rel.rsplit_once('/') {
                Some((d, b)) => (format!("{d}/"), b.to_string()),
                None => (String::new(), f.rel.clone()),
            };
            lines.push(Line {
                bg: Some(Col::Header),
                rule: fi > 0,
                cells: vec![
                    Cell::new(at(8.0), at(22.0), if collapsed { "▸" } else { "▾" }, Col::Muted),
                    Cell::new(at(24.0), END, base, Col::Text).bold(),
                    Cell::new(rows::AFTER, END, dir, Col::Muted),
                    Cell::new(rows::AFTER, END, format!("{n}"), Col::Accent).pill(Col::Control, None),
                ],
                buttons: vec![if replacing { Btn { label: "Replace in file…".into(), id: 1, danger: false } } else { Btn { label: "Open".into(), id: 2, danger: false } }],
                ..Default::default()
            });
            srows.push(SRow::File(fi));
            hl.push(vec![]);
            if collapsed {
                continue;
            }
            for (hi, h) in f.hits.iter().enumerate() {
                let (text, cols) = excerpt(&h.text, &h.spans);
                lines.push(Line {
                    cells: vec![Cell::new(at(4.0), at(56.0), h.line.to_string(), Col::Muted).mono().right(), Cell::new(at(64.0), END, text, Col::Text).mono()],
                    buttons: if replacing { vec![Btn { label: "Replace".into(), id: 3, danger: false }] } else { vec![] },
                    ..Default::default()
                });
                srows.push(SRow::Hit(fi, hi));
                hl.push(cols.into_iter().map(|(a, b)| (0u8, a, b)).collect());
            }
        }
        s.srows = srows;
        (lines, hl)
    });
    *v.search_hl.borrow_mut() = hl;
    v.search.update_lines(lines);
    enable("code.s.undo", st(|s| s.undo.is_some()));
    enable("code.s.replace-all", st(|s| !s.outcome.files.is_empty()));
}

fn search_click(c: Click) {
    let Some(row) = st(|s| s.srows.get(c.row).copied()) else { return };
    match row {
        SRow::File(fi) => {
            let rel = st(|s| s.outcome.files[fi].rel.clone());
            match c.btn {
                1 => replace_files(Some(rel)),
                2 => open_hit(&rel, 1),
                _ => {
                    st(|s| {
                        if !s.collapsed.remove(&rel) {
                            s.collapsed.insert(rel);
                        }
                    });
                    render_search();
                }
            }
        }
        SRow::Hit(fi, hi) => {
            let (rel, hit) = st(|s| (s.outcome.files[fi].rel.clone(), s.outcome.files[fi].hits[hi].clone()));
            if c.btn == 3 {
                replace_one(&rel, &hit);
            } else {
                open_hit(&rel, hit.line);
            }
        }
    }
}

fn open_hit(rel: &str, line: usize) {
    if !lsp::open_location(&folder(), rel, line) {
        toast(&format!("{rel}:{line}"));
    }
}

/// The text of a file now: the open editor's, else the file's.
fn current_text(path: &Path) -> Option<String> {
    match lsp::editor_for(path) {
        Some(e) => Some(ui::editor_text(e)),
        None => search::read_text(path),
    }
}

fn replace_one(rel: &str, hit: &search::Hit) {
    let q = st(|s| s.query.clone());
    let Ok(re) = search::build_regex(&q) else { return };
    let path = Path::new(&folder()).join(rel);
    let Some(text) = current_text(&path) else { return toast_error(&format!("{rel} cannot be read")) };
    let with = input("code.s.replace");
    let Some(&(start, _)) = hit.spans.first() else { return };
    let Some((out, change)) = search::replace_one(&text, &re, &with, !q.regex, hit.line, start) else {
        return toast("That match is not there any more: search again");
    };
    match write_or_edit(&path, &text, &out) {
        Ok(undo) => {
            st(|s| s.undo = Some(undo));
            toast(&format!("{rel}:{} → {}", change.line, change.after.trim()));
            run_search();
        }
        Err(e) => toast_error(&e),
    }
}

/// Writes a new text: into the open editor of the file (unsaved, it can be undone there), else to the file.
fn write_or_edit(path: &Path, before: &str, after: &str) -> Result<Undo, String> {
    let mut undo = Undo { files: vec![], editors: vec![] };
    // `after` was worked out from `before` a while ago (the preview stayed open): a file or an editor an agent
    // changed meanwhile is left alone, or its change would be lost
    let changed = || format!("{} changed since the preview: not replaced there (search again)", path.display());
    match lsp::editor_for(path) {
        Some(e) => {
            if ui::editor_text(e) != before {
                return Err(changed());
            }
            lsp::replace_editor_text(e, after);
            undo.editors.push((e, before.to_string()));
        }
        None => {
            if search::read_text(path).as_deref() != Some(before) {
                return Err(changed());
            }
            crate::os::fs::write(path, after).map_err(|e| format!("{}: {e}", path.display()))?;
            undo.files.push((path.to_path_buf(), before.to_string(), after.to_string()));
        }
    }
    Ok(undo)
}

/// (rel, path, text, new text, changed lines, matches) of each file a replacement changes.
type Plan = Vec<(String, PathBuf, String, String, Vec<search::Change>, usize)>;

/// Replace in one file (`only`) or in every file of the results: shows the changes, then writes them.
fn replace_files(only: Option<String>) {
    let q = st(|s| s.query.clone());
    let re = match search::build_regex(&q) {
        Ok(r) => r,
        Err(e) => return toast_error(&e),
    };
    let with = input("code.s.replace");
    let root_dir = folder();
    let rels: Vec<String> = st(|s| s.outcome.files.iter().map(|f| f.rel.clone()).filter(|r| only.as_ref().is_none_or(|o| o == r)).collect());
    if rels.is_empty() {
        return toast("Search first");
    }
    // the texts of the open editors are read here, the files in the thread
    let open: Vec<(String, String)> = rels.iter().filter_map(|r| lsp::editor_for(&Path::new(&root_dir).join(r)).map(|e| (r.clone(), ui::editor_text(e)))).collect();
    ui::set_text(w("code.s.status"), "Preparing the changes…");
    let literal = !q.regex;
    bg(
        move || {
            let mut out: Plan = Vec::new();
            for rel in rels {
                let path = Path::new(&root_dir).join(&rel);
                let text = match open.iter().find(|o| o.0 == rel) {
                    Some(o) => Some(o.1.clone()),
                    None => search::read_text(&path),
                };
                let Some(text) = text else { continue };
                let (new, changes, n) = search::replace_all(&text, &re, &with, literal);
                if n > 0 && new != text {
                    out.push((rel, path, text, new, changes, n));
                }
            }
            out
        },
        apply_plan,
    );
}

fn apply_plan(plan: Plan) {
    if plan.is_empty() {
        ui::set_text(w("code.s.status"), "Nothing to replace (the files changed?): search again");
        return;
    }
    let total: usize = plan.iter().map(|p| p.5).sum();
    let mut preview = String::new();
    for (rel, _, _, _, changes, n) in &plan {
        preview.push_str(&format!("{rel}  ({n})\n"));
        for c in changes.iter().take(200) {
            preview.push_str(&format!("{:>6} − {}\n{:>6} + {}\n", c.line, c.before.trim_end(), c.line, c.after.trim_end()));
        }
        if changes.len() > 200 {
            preview.push_str(&format!("       … {} more lines\n", changes.len() - 200));
        }
        preview.push('\n');
    }
    let title = format!("Replace {total} match{} in {} file{}?", if total == 1 { "" } else { "es" }, plan.len(), plural(plan.len()));
    let open_n = plan.iter().filter(|p| lsp::editor_for(&p.1).is_some()).count();
    let detail = if open_n > 0 {
        format!("{open_n} of these files are open in the agent window: they change there (unsaved). The others are written now. Undo replace all puts everything back.")
    } else {
        "The files are written now. Undo replace all puts them back.".to_string()
    };
    if !preview_dialog(&title, &detail, &preview, "Replace") {
        ui::set_text(w("code.s.status"), "Nothing replaced");
        return;
    }
    let mut undo = Undo { files: vec![], editors: vec![] };
    let mut errors = Vec::new();
    for (_, path, text, new, _, _) in &plan {
        match write_or_edit(path, text, new) {
            Ok(u) => {
                undo.files.extend(u.files);
                undo.editors.extend(u.editors);
            }
            Err(e) => errors.push(e),
        }
    }
    st(|s| s.undo = Some(undo));
    if errors.is_empty() {
        toast(&format!("Replaced {total} match{}", if total == 1 { "" } else { "es" }));
    } else {
        ui::alert(app::window(), "Some files were not written", &errors.join("\n"));
    }
    run_search();
}

fn undo_replace() {
    let Some(undo) = st(|s| s.undo.take()) else { return toast("Nothing to undo") };
    let changed: Vec<String> = undo.files.iter().filter(|(p, _, new)| crate::os::fs::read_to_string(p).ok().as_deref() != Some(new.as_str())).map(|(p, _, _)| short(&p.to_string_lossy())).collect();
    if !changed.is_empty() && !ui::confirm(app::window(), "Changed since", &format!("These files changed after the replace:\n{}\n\nPut back the old text anyway?", changed.join("\n"))) {
        st(|s| s.undo = Some(undo));
        return;
    }
    let mut n = 0;
    for (p, old, _) in &undo.files {
        if crate::os::fs::write(p, old).is_ok() {
            n += 1;
        }
    }
    for (e, old) in &undo.editors {
        if unsafe { Rwidget_is_valid(*e) } != 0 {
            lsp::replace_editor_text(*e, old);
            n += 1;
        }
    }
    toast(&format!("Put back {n} file{}", plural(n)));
    render_search();
    if !input("code.s.q").is_empty() {
        run_search();
    }
}

/// A dialog with a long read-only text and Cancel / `ok`. True for `ok`.
fn preview_dialog(title: &str, detail: &str, body: &str, ok: &str) -> bool {
    let content = preview_widget(title, detail, body, ok);
    crate::views::run_dialog_widget(content) == 1
}

fn preview_widget(title: &str, detail: &str, body: &str, ok: &str) -> Rid {
    let width = (window_width() - 24.0).clamp(320.0, 860.0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="{width}" Height="520">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16" Wrap="true"/>
    <Label Class="dim" Text="{}" Wrap="true"/>
    <TextEditor Name="code.preview" ReadOnly="true" LineNumbers="false" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Slot.Fill="1"/>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="{}" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(title),
        esc(detail),
        esc(ok)
    );
    let content = widget_from_xml(&xml);
    let ed = find(content, "code.preview");
    unsafe {
        Rtext_editor_set_text(ed, cstr(body).as_ptr());
        // the lines that go and the lines that come
        for (i, l) in body.lines().enumerate() {
            let t = l.trim_start();
            let lead = (l.len() - t.len()) as i32;
            if let Some(rest) = t.split_once(' ').map(|x| x.1) {
                if rest.starts_with('−') {
                    Rtext_editor_add_marker(ed, i as i32, lead, -1, R_MARKER_ERROR, cstr("removed").as_ptr());
                } else if rest.starts_with('+') {
                    Rtext_editor_add_marker(ed, i as i32, lead, -1, R_MARKER_INFO, cstr("added").as_ptr());
                }
            }
        }
    }
    content
}

// ---------- diff ----------

fn diff_mode() {
    let m = combo_selected("code.d.mode");
    ui::visible(w("code.d.bar-files"), m == 0);
    ui::visible(w("code.d.bar-git"), m == 1);
    ui::visible(w("code.d.bar-dirs"), m == 2);
    ui::visible(w("code.d.bar-merge"), m == 3);
    ui::visible(w("code.d.files"), m <= 1);
    ui::visible(w("code.d.fview"), m == 2);
    ui::visible(w("code.m.body"), m == 3);
    match m {
        1 => load_revs(),
        2 => render_dirs(),
        3 => {
            if st(|s| s.mfiles.is_empty()) {
                load_conflicted();
            }
            render_merge();
        }
        _ => {}
    }
    summary();
}

fn summary() {
    let m = combo_selected("code.d.mode");
    let text = match m {
        0 | 1 => st(|s| {
            if s.left.label.is_empty() && s.right.label.is_empty() {
                String::new()
            } else if s.diff.hunks.is_empty() {
                "Identical".to_string()
            } else {
                format!("+{} −{} · {} change{}", s.diff.added, s.diff.removed, s.diff.hunks.len(), plural(s.diff.hunks.len()))
            }
        }),
        2 => st(|s| {
            if s.dirs.is_empty() {
                return String::new();
            }
            let c = |k: FState| s.dirs.iter().filter(|e| e.state == k).count();
            format!("{} different · {} only left · {} only right · {} identical", c(FState::Different), c(FState::OnlyLeft), c(FState::OnlyRight), c(FState::Same))
        }),
        _ => st(|s| {
            let n = merge::conflicts(&s.mparts).len();
            if s.mfile.is_empty() {
                String::new()
            } else {
                format!("{} · {n} conflict{}", short_in(&s.folder, &s.mfile), plural(n))
            }
        }),
    };
    ui::set_text(w("code.d.summary"), &text);
}

fn pick_for(which: &str) {
    let start = folder();
    match which {
        "ldir" | "rdir" => {
            if let Some(p) = crate::views::pick_folder("Choose a folder", &start) {
                ui::set_input_text(w(if which == "ldir" { "code.d.ldir" } else { "code.d.rdir" }), &p);
            }
        }
        _ => {
            let Some(p) = pick_file("Choose a file", &start, None) else { return };
            match which {
                "left" => ui::set_input_text(w("code.d.left"), &short(&p)),
                "right" => ui::set_input_text(w("code.d.right"), &short(&p)),
                "git" => ui::set_input_text(w("code.d.gfile"), &short(&p)),
                "merge" => load_merge(&p),
                _ => {}
            }
        }
    }
}

/// Files dropped on the diff (the Files comparison).
fn drop_to_compare(files: Vec<String>) {
    if combo_selected("code.d.mode") != 0 {
        unsafe { Rcombo_box_set_selected(w("code.d.mode"), 0) };
        diff_mode();
    }
    match files.as_slice() {
        [a, b, ..] => {
            ui::set_input_text(w("code.d.left"), &short(a));
            ui::set_input_text(w("code.d.right"), &short(b));
        }
        [a] if input("code.d.left").trim().is_empty() => ui::set_input_text(w("code.d.left"), &short(a)),
        [a] => ui::set_input_text(w("code.d.right"), &short(a)),
        [] => return toast("Drop files here to compare them"),
    }
    if !input("code.d.left").trim().is_empty() && !input("code.d.right").trim().is_empty() {
        compare();
    } else {
        toast("Drop a second file to compare");
    }
}

fn swap_sides() {
    let (l, r) = (input("code.d.left"), input("code.d.right"));
    ui::set_input_text(w("code.d.left"), &r);
    ui::set_input_text(w("code.d.right"), &l);
    if st(|s| !s.left.label.is_empty() || !s.right.label.is_empty()) {
        let (lt, rtext) = (editor_text("code.d.ltext"), editor_text("code.d.rtext"));
        st(|s| std::mem::swap(&mut s.left, &mut s.right));
        set_editor("code.d.ltext", &rtext);
        set_editor("code.d.rtext", &lt);
        side_labels();
        render_diff();
    }
}

fn read_side(p: &str) -> Result<Side, String> {
    if p.is_empty() {
        return Ok(Side { path: String::new(), label: "(nothing)".into(), saved: String::new(), read_only: true });
    }
    let meta = crate::os::fs::metadata(p).map_err(|e| format!("{}: {e}", short(p)))?;
    if meta.len() > 8 * 1024 * 1024 {
        return Err(format!("{} is larger than 8 MB", short(p)));
    }
    let bytes = crate::os::fs::read(p).map_err(|e| format!("{}: {e}", short(p)))?;
    if bytes.iter().take(8000).any(|b| *b == 0) {
        return Err(format!("{} is not text", short(p)));
    }
    Ok(Side { path: p.to_string(), label: short(p), saved: String::from_utf8_lossy(&bytes).into_owned(), read_only: false })
}

fn compare() {
    match combo_selected("code.d.mode") {
        0 => {
            let (l, r) = (resolve(&input("code.d.left")), resolve(&input("code.d.right")));
            if l.is_empty() || r.is_empty() {
                return toast("Pick two files");
            }
            match (read_side(&l), read_side(&r)) {
                (Ok(a), Ok(b)) => load_sides(a, b),
                (Err(e), _) | (_, Err(e)) => toast_error(&e),
            }
        }
        1 => compare_git(),
        2 => compare_dirs(),
        _ => {}
    }
}

fn load_sides(a: Side, b: Side) {
    set_editor("code.d.ltext", &a.saved);
    set_editor("code.d.rtext", &b.saved);
    for (name, side) in [("code.d.ltext", &a), ("code.d.rtext", &b)] {
        let path = if side.path.is_empty() { side.label.split(' ').next().unwrap_or("") } else { side.path.as_str() };
        let lang = unsafe { text(Rlanguage_for_file(cstr(path).as_ptr())) };
        unsafe {
            Rtext_editor_set_language(w(name), cstr(&lang).as_ptr());
            Rtext_editor_set_read_only(w(name), side.read_only as i32);
        }
    }
    st(|s| {
        s.left = a;
        s.right = b;
        s.expanded.clear();
        s.hunk = 0;
        s.rediff_at = None;
    });
    side_labels();
    render_diff();
    if let Some(v) = views() {
        v.diff.set_scroll_pos(0.0);
    }
    next_hunk(0);
}

fn side_labels() {
    if root() == R_INVALID_ID {
        return;
    }
    let (l, r) = st(|s| (s.left.clone(), s.right.clone()));
    for (side, name, label, save) in [(&l, "code.d.ltext", "code.d.lname", "code.d.lsave"), (&r, "code.d.rtext", "code.d.rname", "code.d.rsave")] {
        let dirty = !side.read_only && editor_text(name) != side.saved;
        let text = if side.label.is_empty() {
            "—".to_string()
        } else {
            format!("{}{}{}", if dirty { "● " } else { "" }, side.label, if side.read_only { "  (read-only)" } else { "" })
        };
        ui::set_text(w(label), &text);
        enable(save, dirty && !side.path.is_empty());
    }
}

fn save_side(left: bool) {
    let side = st(|s| if left { s.left.clone() } else { s.right.clone() });
    if side.path.is_empty() || side.read_only {
        return;
    }
    let text = editor_text(if left { "code.d.ltext" } else { "code.d.rtext" });
    match crate::os::fs::write(&side.path, &text) {
        Ok(_) => {
            st(|s| if left { s.left.saved = text } else { s.right.saved = text });
            side_labels();
            let open = lsp::editor_for(Path::new(&side.path)).is_some();
            toast(&if open { format!("Saved {} (it is also open in the agent window, with the old text)", side.label) } else { format!("Saved {}", side.label) });
        }
        Err(e) => ui::alert(app::window(), "Not saved", &format!("{}: {e}", side.label)),
    }
}

fn load_revs() {
    let dir = folder();
    if dir.is_empty() || st(|s| !s.revs.is_empty()) {
        return;
    }
    bg(
        move || {
            let mut v: Vec<(String, String)> = Vec::new();
            if let Ok(out) = git(&dir, &["for-each-ref", "--format=%(refname:short)", "refs/heads", "refs/remotes", "refs/tags"]) {
                v.extend(out.lines().filter(|l| !l.is_empty() && !l.ends_with("/HEAD")).take(60).map(|l| (l.to_string(), l.to_string())));
            }
            if let Ok(out) = git(&dir, &["log", "-n", "30", "--format=%h %s"]) {
                v.extend(out.lines().map(|l| (l.split(' ').next().unwrap_or("").to_string(), l.chars().take(70).collect::<String>())));
            }
            v
        },
        |v| {
            let mut labels = vec![if v.is_empty() { "Not a Git repository".to_string() } else { "Pick a branch or a commit…".to_string() }];
            labels.extend(v.iter().map(|x| x.1.clone()));
            st(|s| s.revs = v.into_iter().map(|x| x.0).collect());
            combo_fill(w("code.d.revs"), &labels, 0);
        },
    );
}

fn compare_git() {
    let file = resolve(&input("code.d.gfile"));
    let rev = input("code.d.rev").trim().to_string();
    if file.is_empty() {
        return toast("Pick a file");
    }
    let rev = if rev.is_empty() { "HEAD".to_string() } else { rev };
    let p = PathBuf::from(&file);
    let dir = p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let right = match read_side(&file) {
        Ok(s) => s,
        Err(_) if !p.nx_exists() => Side { path: String::new(), label: format!("{} (deleted)", short(&file)), saved: String::new(), read_only: true },
        Err(e) => return toast_error(&e),
    };
    let label = format!("{} @ {rev}", short(&file));
    bg(
        move || git(&dir, &["show", &format!("{rev}:./{name}")]),
        move |r| match r {
            Ok(text) => load_sides(Side { path: String::new(), label, saved: text, read_only: true }, right),
            Err(e) => {
                if e.contains("exists on disk, but not in") || e.contains("does not exist in") {
                    load_sides(Side { path: String::new(), label: format!("{label} (not there)"), saved: String::new(), read_only: true }, right);
                } else {
                    toast_error(&e);
                }
            }
        },
    );
}

fn num(n: Option<usize>) -> String {
    n.map(|n| (n + 1).to_string()).unwrap_or_default()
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
fn filler() -> Col {
    Col::Rgba(0.5, 0.5, 0.5, 0.07)
}

/// The rows shown when long runs of unchanged lines are folded (3 lines of context are kept around a change).
fn folded(is_same: &[bool], expanded: &HashSet<usize>, fold: bool) -> Vec<DRow> {
    const CONTEXT: usize = 3;
    let mut out = Vec::new();
    let n = is_same.len();
    let mut i = 0;
    while i < n {
        if !is_same[i] || !fold {
            out.push(DRow::Pair(i));
            i += 1;
            continue;
        }
        let mut j = i;
        while j < n && is_same[j] {
            j += 1;
        }
        let keep_head = if i == 0 { 0 } else { CONTEXT };
        let keep_tail = if j == n { 0 } else { CONTEXT };
        if j - i > keep_head + keep_tail + 2 && !expanded.contains(&(i + keep_head)) {
            for k in i..i + keep_head {
                out.push(DRow::Pair(k));
            }
            out.push(DRow::Fold(i + keep_head, j - keep_tail));
            for k in j - keep_tail..j {
                out.push(DRow::Pair(k));
            }
        } else {
            for k in i..j {
                out.push(DRow::Pair(k));
            }
        }
        i = j;
    }
    out
}

type Rows = (Vec<Line>, Vec<DRow>, Vec<Vec<(u8, usize, usize)>>);

fn hunk_head(d: &textdiff::Diff, hi: usize, ro: (bool, bool), out: &mut Rows) {
    let h = &d.hunks[hi];
    let range = |r: &std::ops::Range<usize>| if r.is_empty() { format!("after {}", r.start) } else if r.len() == 1 { format!("{}", r.start + 1) } else { format!("{}–{}", r.start + 1, r.end) };
    let mut buttons = Vec::new();
    if !ro.1 {
        buttons.push(Btn { label: "Copy to right →".into(), id: 1, danger: false });
    }
    if !ro.0 {
        buttons.push(Btn { label: "← Copy to left".into(), id: 2, danger: false });
    }
    out.0.push(Line {
        bg: Some(Col::Header),
        rule: true,
        cells: vec![Cell::new(at(8.0), END, format!("Change {} · left {} · right {}", hi + 1, range(&h.old), range(&h.new)), Col::Accent).mono()],
        buttons,
        ..Default::default()
    });
    out.1.push(DRow::Head(hi));
    out.2.push(vec![]);
}

fn fold_row(a: usize, b: usize, out: &mut Rows) {
    out.0.push(Line { bg: Some(filler()), cells: vec![Cell::new(at(44.0), END, format!("⋯  {} unchanged line{} (click to show)", b - a, plural(b - a)), Col::Muted)], ..Default::default() });
    out.1.push(DRow::Fold(a, b));
    out.2.push(vec![]);
}

fn tabbed(s: &str, spans: &[(usize, usize)]) -> (String, Vec<(usize, usize)>) {
    textdiff::display(textdiff::body(s), spans, 4)
}

fn render_diff() {
    let Some(v) = views() else { return };
    if combo_selected("code.d.mode") > 1 {
        return;
    }
    let (l, r) = (editor_text("code.d.ltext"), editor_text("code.d.rtext"));
    if st(|s| s.left.label.is_empty() && s.right.label.is_empty()) {
        v.diff.set_lines(vec![]);
        return summary();
    }
    let d = textdiff::diff(&l, &r);
    let la = textdiff::lines(&l);
    let lb = textdiff::lines(&r);
    let narrow = v.diff_w.get() > 0.0 && v.diff_w.get() < 600.0;
    let unified = combo_selected("code.d.view-mode") == 1 || narrow;
    let fold = checked("code.d.fold");
    let ro = st(|s| (s.left.read_only, s.right.read_only));
    let expanded = st(|s| s.expanded.clone());
    let uni = textdiff::unified(&d);
    let mut out: Rows = (Vec::new(), Vec::new(), Vec::new());
    let mut last_hunk = None;
    if unified {
        let same: Vec<bool> = uni.iter().map(|u| u.sign == ' ').collect();
        for dr in folded(&same, &expanded, fold) {
            match dr {
                DRow::Pair(i) => {
                    let u = &uni[i];
                    if let Some(h) = u.hunk.filter(|h| Some(*h) != last_hunk) {
                        hunk_head(&d, h, ro, &mut out);
                        last_hunk = Some(h);
                    }
                    let src = if u.sign == '+' { lb[u.new.unwrap_or(0)] } else { la[u.old.unwrap_or(0)] };
                    let (text, cols) = tabbed(src, &u.spans);
                    let (bg, fg, sign) = match u.sign {
                        '-' => (Some(del_bg()), del_fg(), "−"),
                        '+' => (Some(add_bg()), add_fg(), "+"),
                        _ => (None, Col::Text, " "),
                    };
                    out.0.push(Line {
                        bg,
                        cells: vec![
                            Cell::new(at(4.0), at(44.0), num(u.old), Col::Muted).mono().right(),
                            Cell::new(at(48.0), at(88.0), num(u.new), Col::Muted).mono().right(),
                            Cell::new(at(92.0), at(104.0), sign, fg).mono(),
                            Cell::new(at(106.0), END, text, fg).mono(),
                        ],
                        ..Default::default()
                    });
                    out.1.push(DRow::Uni(i));
                    out.2.push(cols.into_iter().map(|(a, b)| (if u.sign == '-' { 2 } else { 3 }, a, b)).collect());
                }
                DRow::Fold(a, b) => fold_row(a, b, &mut out),
                _ => {}
            }
        }
    } else {
        let same: Vec<bool> = d.rows.iter().map(|r| r.kind == Kind::Same).collect();
        for dr in folded(&same, &expanded, fold) {
            match dr {
                DRow::Pair(i) => {
                    let row = &d.rows[i];
                    if let Some(h) = row.hunk.filter(|h| Some(*h) != last_hunk) {
                        hunk_head(&d, h, ro, &mut out);
                        last_hunk = Some(h);
                    }
                    let (lt, lc) = row.old.map(|o| tabbed(la[o], &row.old_spans)).unwrap_or_default();
                    let (rtext, rc) = row.new.map(|n| tabbed(lb[n], &row.new_spans)).unwrap_or_default();
                    let (lbg, lfg) = match row.kind {
                        Kind::Same => (None, Col::Text),
                        Kind::Add => (Some(filler()), Col::Text),
                        _ => (Some(del_bg()), del_fg()),
                    };
                    let (rbg, rfg) = match row.kind {
                        Kind::Same => (None, Col::Text),
                        Kind::Del => (Some(filler()), Col::Text),
                        _ => (Some(add_bg()), add_fg()),
                    };
                    let mut cells = vec![
                        Cell::new(at(0.0), at(40.0), num(row.old), Col::Muted).mono().right(),
                        Cell::new(at(44.0), frac(0.5, -2.0), lt, lfg).mono(),
                        Cell::new(frac(0.5, 0.0), frac(0.5, 40.0), num(row.new), Col::Muted).mono().right(),
                        Cell::new(frac(0.5, 44.0), END, rtext, rfg).mono(),
                    ];
                    if let Some(c) = lbg {
                        cells[0] = cells[0].clone().bg(c);
                        cells[1] = cells[1].clone().bg(c);
                    }
                    if let Some(c) = rbg {
                        cells[2] = cells[2].clone().bg(c);
                        cells[3] = cells[3].clone().bg(c);
                    }
                    out.0.push(Line { cells, ..Default::default() });
                    out.1.push(DRow::Pair(i));
                    let mut h: Vec<(u8, usize, usize)> = lc.into_iter().map(|(a, b)| (0, a, b)).collect();
                    h.extend(rc.into_iter().map(|(a, b)| (1, a, b)));
                    out.2.push(h);
                }
                DRow::Fold(a, b) => fold_row(a, b, &mut out),
                _ => {}
            }
        }
    }
    let (mut lines, mut drows, mut hl) = out;
    if d.hunks.is_empty() {
        lines.insert(0, Line { bg: Some(Col::Header), cells: vec![Cell::new(at(8.0), END, "The two sides are identical", Col::Muted)], ..Default::default() });
        drows.insert(0, DRow::Fold(usize::MAX, usize::MAX));
        hl.insert(0, vec![]);
    }
    st(|s| {
        s.diff = d;
        s.uni = uni;
        s.drows = drows;
        if s.hunk >= s.diff.hunks.len() {
            s.hunk = 0;
        }
    });
    *v.diff_hl.borrow_mut() = hl;
    v.diff.update_lines(lines);
    summary();
    side_labels();
}

fn diff_click(c: Click) {
    let Some(dr) = st(|s| s.drows.get(c.row).copied()) else { return };
    match dr {
        DRow::Head(hi) => {
            if c.btn == 1 || c.btn == 2 {
                copy_hunk(hi, c.btn == 1);
            }
        }
        DRow::Fold(a, _) if a != usize::MAX => {
            st(|s| s.expanded.insert(a));
            render_diff();
        }
        DRow::Pair(i) => {
            let (o, n) = st(|s| s.diff.rows.get(i).map(|r| (r.old, r.new)).unwrap_or((None, None)));
            goto_lines(o, n);
        }
        DRow::Uni(i) => {
            let (o, n) = st(|s| s.uni.get(i).map(|r| (r.old, r.new)).unwrap_or((None, None)));
            goto_lines(o, n);
        }
        _ => {}
    }
}

fn goto_lines(old: Option<usize>, new: Option<usize>) {
    if !checked("code.d.edit") {
        return;
    }
    for (name, l) in [("code.d.ltext", old), ("code.d.rtext", new)] {
        if let Some(l) = l {
            unsafe {
                Rtext_editor_set_cursor(w(name), l as i32, 0);
                Rtext_editor_scroll_to_line(w(name), l as i32);
            }
        }
    }
}

fn copy_hunk(hi: usize, to_right: bool) {
    let (l, r) = (editor_text("code.d.ltext"), editor_text("code.d.rtext"));
    let Some(h) = st(|s| s.diff.hunks.get(hi).cloned()) else { return };
    let out = textdiff::copy_hunk(&l, &r, &h, to_right);
    let target = w(if to_right { "code.d.rtext" } else { "code.d.ltext" });
    lsp::replace_editor_text(target, &out);
    st(|s| s.rediff_at = None);
    render_diff();
    toast(if to_right { "Copied to the right: Save to keep it" } else { "Copied to the left: Save to keep it" });
}

fn next_hunk(step: i32) {
    let Some(v) = views() else { return };
    let (n, cur) = st(|s| (s.diff.hunks.len(), s.hunk));
    if n == 0 {
        return;
    }
    let next = if step == 0 { 0 } else { (cur as i32 + step).rem_euclid(n as i32) as usize };
    st(|s| s.hunk = next);
    if let Some(row) = st(|s| s.drows.iter().position(|d| *d == DRow::Head(next))) {
        v.diff.set_scroll_pos((row as f32 * 22.0 - 44.0).max(0.0));
    }
}

// ---------- folders ----------

fn compare_dirs() {
    let (l, r) = (resolve(&input("code.d.ldir")), resolve(&input("code.d.rdir")));
    if l.is_empty() || r.is_empty() || !Path::new(&l).nx_is_dir() || !Path::new(&r).nx_is_dir() {
        return toast("Pick two folders");
    }
    ui::set_text(w("code.d.summary"), "Comparing…");
    let (l2, r2) = (l.clone(), r.clone());
    bg(
        move || textdiff::compare_dirs(Path::new(&l2), Path::new(&r2), &AtomicBool::new(false)),
        move |v| {
            st(|s| {
                s.dirs = v;
                s.dirs_lr = (l, r);
            });
            render_dirs();
            summary();
        },
    );
}

fn shown_dirs() -> Vec<textdiff::FEntry> {
    let same = checked("code.d.same");
    st(|s| s.dirs.iter().filter(|e| same || e.state != FState::Same).cloned().collect())
}

fn render_dirs() {
    let Some(v) = views() else { return };
    let lines: Vec<Line> = shown_dirs()
        .iter()
        .map(|e| {
            let (label, color) = match e.state {
                FState::Different => ("different", Col::Warn),
                FState::OnlyLeft => ("only left", Col::Bad),
                FState::OnlyRight => ("only right", ld(0x047857, 0x34d399)),
                FState::Same => ("identical", Col::Muted),
            };
            Line {
                cells: vec![Cell::new(at(8.0), at(110.0), label, color).pill(Col::Control, None), Cell::new(at(118.0), END, e.rel.clone(), Col::Text).mono()],
                faded: e.state == FState::Same,
                ..Default::default()
            }
        })
        .collect();
    v.dirs.set_lines(lines);
}

fn dirs_click(c: Click) {
    let Some(e) = shown_dirs().get(c.row).cloned() else { return };
    let (l, r) = st(|s| s.dirs_lr.clone());
    let lp = Path::new(&l).join(&e.rel).to_string_lossy().into_owned();
    let rp = Path::new(&r).join(&e.rel).to_string_lossy().into_owned();
    let (lp, rp) = match e.state {
        FState::OnlyLeft => (lp, String::new()),
        FState::OnlyRight => (String::new(), rp),
        _ => (lp, rp),
    };
    match (read_side(&lp), read_side(&rp)) {
        (Ok(a), Ok(b)) => {
            set_combo("code.d.mode", 0);
            diff_mode();
            ui::set_input_text(w("code.d.left"), &short(&lp));
            ui::set_input_text(w("code.d.right"), &short(&rp));
            load_sides(a, b);
        }
        (Err(e), _) | (_, Err(e)) => toast_error(&e),
    }
}

// ---------- merge ----------

fn load_conflicted() {
    let dir = folder();
    if dir.is_empty() {
        return;
    }
    bg(
        move || git(&dir, &["diff", "--name-only", "--diff-filter=U"]).map(|o| o.lines().filter(|l| !l.is_empty()).map(|l| Path::new(&dir).join(l).to_string_lossy().into_owned()).collect::<Vec<_>>()),
        |r| {
            let mut all = r.unwrap_or_default();
            let current = st(|s| s.mfile.clone());
            if !current.is_empty() && !all.contains(&current) {
                all.push(current.clone());
            }
            let labels: Vec<String> = if all.is_empty() { vec!["No conflicted file in the project (git)".into()] } else { all.iter().map(|f| short(f)).collect() };
            let sel = all.iter().position(|f| *f == current).unwrap_or(0) as i32;
            st(|s| s.mfiles = all.clone());
            combo_fill(w("code.m.files"), &labels, sel);
            if current.is_empty() {
                if let Some(f) = all.first() {
                    load_merge(f);
                }
            }
        },
    );
}

fn load_merge(path: &str) {
    let text = match crate::os::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => return toast_error(&format!("{}: {e}", short(path))),
    };
    let parts = merge::parse(&text);
    let n = merge::conflicts(&parts).len();
    st(|s| {
        s.mfile = path.to_string();
        s.mpicks = vec![Pick::Unresolved; n];
        s.mparts = parts;
        if !s.mfiles.iter().any(|f| f == path) {
            s.mfiles.push(path.to_string());
        }
    });
    let labels: Vec<String> = st(|s| s.mfiles.iter().map(|f| short_in(&s.folder, f)).collect());
    let sel = st(|s| s.mfiles.iter().position(|f| f == path).unwrap_or(0)) as i32;
    combo_fill(w("code.m.files"), &labels, sel);
    if combo_selected("code.d.mode") != 3 {
        set_combo("code.d.mode", 3);
        diff_mode();
    }
    let result = st(|s| merge::resolve(&s.mparts, &s.mpicks));
    set_editor("code.m.result", &result);
    st(|s| s.mgenerated = result);
    render_merge();
    if n == 0 {
        toast("This file has no conflict markers");
    }
}

fn set_picks(f: impl FnOnce(&mut Vec<Pick>)) {
    let edited = st(|s| s.mgenerated.clone()) != editor_text("code.m.result");
    if edited && !ui::confirm(app::window(), "Edited result", "You edited the result by hand. Picking makes it again from the picks: your edits are lost.") {
        return;
    }
    st(|s| f(&mut s.mpicks));
    let result = st(|s| merge::resolve(&s.mparts, &s.mpicks));
    lsp::replace_editor_text(w("code.m.result"), &result);
    st(|s| s.mgenerated = result);
    render_merge();
}

fn first_lines(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = lines.iter().take(max_lines).map(|l| l.replace('\t', "    ")).collect::<Vec<_>>().join("\n");
    if lines.len() > max_lines {
        out.push_str(&format!("\n… {} more lines", lines.len() - max_lines));
    }
    if out.is_empty() {
        out = "(nothing)".into();
    }
    out
}

fn render_merge() {
    if root() == R_INVALID_ID {
        return;
    }
    let list = w("code.m.list");
    ui::clear(list);
    let (parts, picks, file) = st(|s| (s.mparts.clone(), s.mpicks.clone(), s.mfile.clone()));
    if file.is_empty() {
        ui::add_xml(list, r#"<Label Class="muted" Wrap="true" Text="Pick a conflicted file of the project above, or open any file with conflict markers. Each conflict shows our side, the common base (diff3 style) and their side: pick one, then save (and git add)."/>"#);
    }
    let conflicts = merge::conflicts(&parts);
    let resolved = picks.iter().filter(|p| **p != Pick::Unresolved).count();
    ui::set_text(w("code.m.left"), &if conflicts.is_empty() { String::new() } else { format!("{resolved} of {} resolved", conflicts.len()) });
    for (k, c) in conflicts.iter().enumerate() {
        let pick = picks.get(k).copied().unwrap_or(Pick::Unresolved);
        let btn = |p: Pick, key: &str, label: &str| format!(r#"<Button Text="{}" Style="{}" OnClicked="code.m.pick:{k}:{key}"/>"#, esc(label), if pick == p { "Primary" } else { "Flat" });
        let pane = |title: &str, body: &str| {
            format!(
                r#"<Border Class="card" Padding="8" MinWidth="200" Slot.Fill="1"><VBox Spacing="4"><Label Class="dim" Text="{}"/><Label Class="mono" Wrap="true" Selectable="true" Text="{}"/></VBox></Border>"#,
                esc(title),
                esc(&first_lines(body, 30))
            )
        };
        let mut panes = pane(&format!("Ours · {}", if c.ours_label.is_empty() { "current" } else { &c.ours_label }), &c.ours);
        if let Some(b) = &c.base {
            panes.push_str(&pane(&format!("Base · {}", if c.base_label.is_empty() { "common ancestor" } else { &c.base_label }), b));
        }
        panes.push_str(&pane(&format!("Theirs · {}", if c.theirs_label.is_empty() { "incoming" } else { &c.theirs_label }), &c.theirs));
        let mut buttons = btn(Pick::Ours, "ours", "Ours") + &btn(Pick::Theirs, "theirs", "Theirs") + &btn(Pick::Both, "both", "Both") + &btn(Pick::BothReversed, "both-rev", "Theirs + ours");
        if c.base.is_some() {
            buttons.push_str(&btn(Pick::Base, "base", "Base"));
        }
        buttons.push_str(&btn(Pick::None, "none", "Neither"));
        if pick != Pick::Unresolved {
            buttons.push_str(&btn(Pick::Unresolved, "undo", "Unpick"));
        }
        let state = if pick == Pick::Unresolved { r#"<Label Class="bad" Text="unresolved" Slot.VAlign="Center"/>"# } else { r#"<Label Class="good" Text="resolved" Slot.VAlign="Center"/>"# };
        ui::add_xml(
            list,
            &format!(
                r#"<Border Class="card" Padding="10"><VBox Spacing="8"><HBox Spacing="8"><Label Text="Conflict {} · line {}" TextSize="14" Slot.VAlign="Center"/>{state}</HBox><WrapBox Spacing="8">{panes}</WrapBox><WrapBox Spacing="6">{buttons}</WrapBox></VBox></Border>"#,
                k + 1,
                c.line
            ),
        );
    }
    summary();
}

fn save_merge(add: bool) {
    let file = st(|s| s.mfile.clone());
    if file.is_empty() {
        return toast("Pick a file first");
    }
    let text = editor_text("code.m.result");
    if merge::has_markers(&text) && !ui::confirm(app::window(), "Conflicts left", "The result still has conflict markers. Save it anyway?") {
        return;
    }
    if let Err(e) = crate::os::fs::write(&file, &text) {
        return ui::alert(app::window(), "Not saved", &format!("{}: {e}", short(&file)));
    }
    if lsp::editor_for(Path::new(&file)).is_some() {
        toast("Note: the file is also open in the agent window, with its old text");
    }
    if !add {
        return toast(&format!("Saved {}", short(&file)));
    }
    let p = PathBuf::from(&file);
    let dir = p.parent().map(|d| d.to_string_lossy().into_owned()).unwrap_or_default();
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    bg(
        move || git(&dir, &["add", "--", &name]),
        move |r| match r {
            Ok(_) => {
                toast(&format!("Saved and staged {}", short(&file)));
                st(|s| {
                    s.mfiles.retain(|f| *f != file);
                    s.mfile.clear();
                    s.mparts.clear();
                    s.mpicks.clear();
                    s.mgenerated.clear();
                });
                set_editor("code.m.result", "");
                load_conflicted();
                render_merge();
            }
            Err(e) => toast_error(&format!("git add: {e}")),
        },
    );
}

// ---------- snippets ----------

fn load_snippets() -> Vec<Snippet> {
    app::with(|a| a.store.items("snippets")).iter().map(Snippet::from_json).collect()
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn shown_snippets() -> Vec<Snippet> {
    let q = input("code.sn.q");
    let only = checked("code.sn.project");
    let f = folder();
    let mut v: Vec<Snippet> = st(|s| s.snippets.clone()).into_iter().filter(|s| s.in_scope(&f) && (!only || !s.scope.is_empty()) && s.matches(&q)).collect();
    let keys = sort::Keys::new(|s: &Snippet| if s.title.is_empty() { "(untitled)".to_string() } else { s.title.clone() })
        .used(|s: &Snippet| (s.last_used > 0).then_some(s.last_used as f64))
        .created(|s: &Snippet| (s.created_at > 0).then_some(s.created_at as f64))
        .kind(|s: &Snippet| if s.language.is_empty() { "\u{10ffff}".to_string() } else { s.language.clone() })
        .manual(SN_ORDER, |s: &Snippet| s.id.clone());
    sort::apply(&mut v, sort::mode(SN_SORT, &SN_SORT_MODES), &keys);
    v
}

/// The order the user dragged the snippets to (ids).
const SN_ORDER: &str = "codeSnippetOrder";
const SN_DRAG: &str = "code-snippet";
/// The sort dropdown of the snippets (src/views/sort.rs).
const SN_SORT: &str = "code.snippets";
const SN_SORT_MODES: [Mode; 7] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Kind, Mode::Manual];

/// A snippet was copied, inserted or sent: the "Last used" order puts it first.
fn snippet_used() {
    if let Some(id) = st(|s| s.sn_current.clone()).filter(|id| !id.starts_with("new:")) {
        sort::touch("snippets", &id);
        let now = sort::now_ms();
        st(|x| x.snippets.iter_mut().filter(|s| s.id == id).for_each(|s| s.last_used = now));
        if sort::mode(SN_SORT, &SN_SORT_MODES) == Mode::LastUsed {
            render_snippets();
        }
    }
}

fn move_snippet(id: String, before: Option<String>) {
    // dragging sorts the snippets by hand from now on
    sort::dragged(SN_SORT);
    let shown: Vec<String> = shown_snippets().into_iter().map(|s| s.id).collect();
    lively::save_move(SN_ORDER, &shown, &id, before.as_deref());
    render_snippets();
}

/// The title of a snippet, renamed in place.
fn rename_snippet(id: &str) {
    let Some(s) = st(|x| x.snippets.iter().find(|s| s.id == id).cloned()) else { return };
    let id = id.to_string();
    lively::rename_label(w(&format!("code.snl.{id}")), &s.title, move |t| {
        let Some(mut s) = load_snippets().into_iter().find(|s| s.id == id) else { return };
        s.title = t;
        s.updated_at = now_ms();
        app::with(|a| a.store.put("snippets", &s.id, &s.to_json()));
        render_snippets();
        if st(|x| x.sn_current.as_deref() == Some(s.id.as_str())) {
            ui::set_input_text(w("code.sn.title"), &s.title);
        }
    });
}

fn snippet_menu(id: &str, x: f32, y: f32) {
    let e = esc(id);
    let items: Vec<(&str, String)> = vec![
        ("Edit", format!("code.sn.pick:{e}")),
        ("Copy", format!("code.sn.row:copy|{e}")),
        ("-", String::new()),
        ("Rename…", format!("code.sn.row:rename|{e}")),
        ("Duplicate", format!("code.sn.row:dup|{e}")),
        ("Delete", format!("code.sn.row:delete|{e}")),
    ];
    ui::context_menu(app::window(), x, y, &items);
}

/// Snippet files dropped on the list (Neximus JSON, VS Code .code-snippets) are imported.
fn import_snippet_file(p: &str) {
    let text = match lively::read_text(p) {
        Ok(t) => t,
        Err(e) => return toast_error(&e),
    };
    import_snippet_text(&text, p);
}

fn render_snippets() {
    if root() == R_INVALID_ID {
        return;
    }
    let all = load_snippets();
    st(|s| s.snippets = all);
    let list = w("code.sn.list");
    ui::clear(list);
    let shown = shown_snippets();
    let current = st(|s| s.sn_current.clone());
    if shown.is_empty() {
        let none = st(|s| s.snippets.is_empty());
        ui::add_xml(list, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, if none { "No snippets yet: + New, or Import… a VS Code snippets file." } else { "No snippet matches" }));
    }
    for s in &shown {
        let first: String = s.body.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(70).collect();
        let mut tags = String::new();
        if !s.language.is_empty() {
            tags.push_str(&format!(r#"<Border Class="chip" Padding="6,1"><Label Class="dim" Text="{}"/></Border>"#, esc(&s.language)));
        }
        for t in s.tags.iter().take(4) {
            tags.push_str(&format!(r##"<Label Class="muted" Text="#{}" Slot.VAlign="Center"/>"##, esc(t)));
        }
        if !s.scope.is_empty() {
            tags.push_str(r#"<Label Class="muted" Text="&#xf07b; project" Slot.VAlign="Center"/>"#);
        }
        let sel = current.as_deref() == Some(s.id.as_str());
        ui::add_xml(
            list,
            &format!(
                r#"<Border Name="code.snc.{id}" Class="card{}" Padding="8" Tooltip="Double-click to rename · drag to reorder · right-click for more"><VBox Spacing="4"><HBox Spacing="6"><Label Name="code.snl.{id}" Text="{}" Wrap="true" Slot.Fill="1" Slot.VAlign="Center"/><Button Text="{}" Style="{}" OnClicked="code.sn.pick:{}"/></HBox><WrapBox Spacing="6">{tags}</WrapBox><Label Class="mono" Text="{}" Clip="true"/></VBox></Border>"#,
                if sel { " selected" } else { "" },
                esc(if s.title.is_empty() { "(untitled)" } else { &s.title }),
                if sel { "Editing" } else { "&#xf040; Edit" },
                if sel { "Primary" } else { "Flat" },
                esc(&s.id),
                esc(&first),
                id = esc(&s.id),
            ),
        );
        let (i1, i2) = (s.id.clone(), s.id.clone());
        lively::Row::new()
            .drag(SN_DRAG, &s.id, &format!("\u{f121}  {}", s.title))
            .dbl(move || rename_snippet(&i1))
            .menu(move |x, y| snippet_menu(&i2, x, y))
            .attach(ui::find(list, &format!("code.snc.{}", s.id)));
    }
    let known = current.as_ref().is_some_and(|id| id.starts_with("new:") || st(|s| s.snippets.iter().any(|x| &x.id == id)));
    if !known {
        st(|s| s.sn_current = None);
    }
    ui::visible(w("code.sn.fields"), known);
    ui::visible(w("code.sn.empty"), !known);
}

fn fill_form(s: &Snippet) {
    ui::set_input_text(w("code.sn.title"), &s.title);
    ui::set_input_text(w("code.sn.lang"), &s.language);
    ui::set_input_text(w("code.sn.prefix"), &s.prefix);
    ui::set_input_text(w("code.sn.tags"), &s.tags.join(", "));
    ui::set_input_text(w("code.sn.desc"), &s.description);
    unsafe { Rcombo_box_set_selected(w("code.sn.scope"), if s.scope.is_empty() { 0 } else { 1 }) };
    set_editor("code.sn.body", &s.body);
    unsafe { Rtext_editor_set_language(w("code.sn.body"), cstr(&s.language).as_ptr()) };
    let stops = snippets::tabstops(&s.body, &vars());
    let info = if s.created_at > 0 {
        format!("{} placeholder{} · {}", stops.len(), plural(stops.len()), if s.scope.is_empty() { "every project".to_string() } else { format!("only in {}", s.scope) })
    } else {
        "New snippet: Save to keep it".to_string()
    };
    ui::set_text(w("code.sn.info"), &info);
}

fn select_snippet(id: &str) {
    let Some(s) = st(|s| s.snippets.iter().find(|x| x.id == id).cloned()) else { return };
    st(|x| x.sn_current = Some(s.id.clone()));
    render_snippets();
    fill_form(&s);
}

fn new_snippet() {
    let id = format!("new:{}", crate::agents::uuid());
    st(|s| s.sn_current = Some(id));
    render_snippets();
    fill_form(&Snippet::default());
    unsafe { Rwidget_focus(w("code.sn.title")) };
}

fn form_snippet() -> Option<Snippet> {
    let id = st(|s| s.sn_current.clone())?;
    let old = st(|s| s.snippets.iter().find(|x| x.id == id).cloned());
    let scope = if combo_selected("code.sn.scope") == 1 { folder() } else { String::new() };
    let now = now_ms();
    Some(Snippet {
        id: if id.starts_with("new:") { crate::agents::uuid() } else { id },
        title: input("code.sn.title").trim().to_string(),
        language: input("code.sn.lang").trim().to_lowercase(),
        tags: snippets::tags_from(&input("code.sn.tags")),
        body: editor_text("code.sn.body"),
        scope,
        prefix: input("code.sn.prefix").trim().to_string(),
        description: input("code.sn.desc").trim().to_string(),
        created_at: old.as_ref().map(|o| o.created_at).filter(|c| *c > 0).unwrap_or(now),
        updated_at: now,
        last_used: old.as_ref().map(|o| o.last_used).unwrap_or(0),
    })
}

fn save_snippet() {
    let Some(mut s) = form_snippet() else { return };
    if s.title.is_empty() {
        s.title = s.body.lines().next().unwrap_or("").trim().chars().take(40).collect();
        if s.title.is_empty() {
            return toast("Give it a title or a body");
        }
    }
    app::with(|a| a.store.put("snippets", &s.id, &s.to_json()));
    st(|x| x.sn_current = Some(s.id.clone()));
    render_snippets();
    fill_form(&s);
    toast("Snippet saved");
}

fn delete_snippet() {
    let Some(id) = st(|s| s.sn_current.clone()) else { return };
    delete_snippet_id(&id);
}

/// Deletes a snippet (Undo puts it back).
fn delete_snippet_id(id: &str) {
    if st(|s| s.sn_current.as_deref() == Some(id)) {
        st(|s| s.sn_current = None);
    }
    if id.starts_with("new:") {
        return render_snippets();
    }
    let title = st(|s| s.snippets.iter().find(|x| x.id == id).map(|x| x.title.clone())).unwrap_or_default();
    crate::views::motion::delete_with_undo("snippets", id, &format!("Snippet “{title}”"), render_snippets);
}

fn duplicate_snippet() {
    let Some(mut s) = form_snippet() else { return };
    s.id = crate::agents::uuid();
    s.title = format!("{} (copy)", s.title);
    s.created_at = now_ms();
    s.last_used = 0;
    app::with(|a| a.store.put("snippets", &s.id, &s.to_json()));
    st(|x| x.sn_current = Some(s.id.clone()));
    render_snippets();
    fill_form(&s);
}

/// The body of the form with its placeholders filled in (asked for in a dialog when it has some).
fn filled_snippet() -> Option<String> {
    st(|s| s.sn_current.clone())?;
    let body = editor_text("code.sn.body");
    let vars = vars();
    let stops = snippets::tabstops(&body, &vars);
    if stops.is_empty() {
        return Some(snippets::expand(&body, &BTreeMap::new(), &vars));
    }
    let content = fill_widget(&stops);
    if let Some((i, _, _)) = stops.first() {
        unsafe { Rwidget_focus(find(content, &format!("code.fill.{i}"))) };
    }
    if crate::views::run_dialog_widget(content) != 1 {
        return None;
    }
    let mut values = BTreeMap::new();
    for (i, _, choices) in &stops {
        let wd = find(content, &format!("code.fill.{i}"));
        let v = if choices.is_empty() {
            ui::input_text(wd)
        } else {
            let k = unsafe { Rcombo_box_get_selected(wd) };
            choices.get(k.max(0) as usize).cloned().unwrap_or_default()
        };
        values.insert(*i, v);
    }
    Some(snippets::expand(&body, &values, &vars))
}

fn fill_widget(stops: &[(u32, String, Vec<String>)]) -> Rid {
    let mut fields = String::new();
    for (i, d, choices) in stops {
        if choices.is_empty() {
            fields.push_str(&format!(r#"<HBox Spacing="8"><Label Class="dim" Text="${i}" Width="40" Slot.VAlign="Center"/><TextInput Name="code.fill.{i}" Text="{}" Slot.Fill="1"/></HBox>"#, esc(d)));
        } else {
            fields.push_str(&format!(r#"<HBox Spacing="8"><Label Class="dim" Text="${i}" Width="40" Slot.VAlign="Center"/><ComboBox Name="code.fill.{i}" Items="{}" Selected="0" Slot.Fill="1"/></HBox>"#, esc(&choices.join("|"))));
        }
    }
    let width = (window_width() - 24.0).clamp(300.0, 480.0);
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}">
  <VBox Spacing="10">
    <Label Text="Fill in the snippet" TextSize="16"/>
    <Label Class="dim" Text="Each place takes what you type here (a number used twice takes the same text)." Wrap="true"/>
    {fields}
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="OK" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#
    );
    widget_from_xml(&xml)
}

fn import_snippets() {
    let Some(p) = pick_file("Import snippets (JSON, VS Code .code-snippets)", &crate::store::home().to_string_lossy(), None) else { return };
    let text = match crate::os::fs::read_to_string(&p) {
        Ok(t) => t,
        Err(e) => return toast_error(&format!("{p}: {e}")),
    };
    import_snippet_text(&text, &p);
}

fn import_snippet_text(text: &str, p: &str) {
    let list = match snippets::import(text, &snippets::language_of_file(p)) {
        Ok(l) => l,
        Err(e) => return toast_error(&e),
    };
    let existing: HashSet<String> = load_snippets().into_iter().map(|s| s.id).collect();
    let now = now_ms();
    let n = list.len();
    app::with(|a| {
        for mut s in list {
            if s.id.is_empty() || existing.contains(&s.id) {
                s.id = crate::agents::uuid();
            }
            if s.created_at == 0 {
                s.created_at = now;
            }
            s.updated_at = now;
            a.store.put("snippets", &s.id, &s.to_json());
        }
    });
    render_snippets();
    toast(&format!("Imported {n} snippet{}", plural(n)));
}

fn export_snippets() {
    let list = shown_snippets();
    if list.is_empty() {
        return toast("No snippet to export");
    }
    let Some(p) = pick_file("Export snippets: name.json (Neximus) or name.code-snippets (VS Code)", &crate::store::home().to_string_lossy(), Some("snippets.code-snippets")) else { return };
    let text = if p.ends_with(".code-snippets") { snippets::export_vscode(&list) } else { snippets::export_ours(&list) };
    match crate::os::fs::write(&p, text) {
        Ok(_) => toast(&format!("Exported {} snippet{} to {p}", list.len(), plural(list.len()))),
        Err(e) => toast_error(&format!("{p}: {e}")),
    }
}

// ---------- problems ----------

fn refresh_problems() {
    if root() == R_INVALID_ID {
        return;
    }
    let all = lsp::problems();
    st(|s| s.problems = all);
    let servers = lsp::servers_state();
    let state = if servers.is_empty() {
        "No language server is running. Open a file in the agent window: its server starts (when it is installed).".to_string()
    } else {
        servers.iter().map(|(n, r, s)| format!("{n} · {} · {s}", short(r))).collect::<Vec<_>>().join("\n")
    };
    ui::set_text(w("code.p.state"), &state);
    render_problems();
}

fn render_problems() {
    let Some(v) = views() else { return };
    let filter = combo_selected("code.p.filter");
    let open_only = checked("code.p.open");
    let (lines, errs, warns) = st(|s| {
        let errs = s.problems.iter().filter(|p| p.severity == 1).count();
        let warns = s.problems.iter().filter(|p| p.severity == 2).count();
        let mut lines = Vec::new();
        let mut rows = Vec::new();
        let mut last = String::new();
        for (i, p) in s.problems.iter().enumerate() {
            let keep = match filter {
                0 => p.severity <= 2,
                1 => p.severity == 1,
                2 => p.severity == 2,
                _ => true,
            };
            if !keep || (open_only && !p.open) {
                continue;
            }
            if p.path != last {
                last = p.path.clone();
                let n = s.problems.iter().filter(|q| q.path == p.path).count();
                lines.push(Line {
                    bg: Some(Col::Header),
                    rule: !lines.is_empty(),
                    cells: vec![
                        Cell::new(at(8.0), END, short_in(&s.folder, &p.path), Col::Text).bold(),
                        Cell::new(rows::AFTER, END, format!("{n}"), Col::Accent).pill(Col::Control, None),
                        Cell::new(rows::AFTER, END, if p.open { "open" } else { "" }, Col::Muted),
                    ],
                    ..Default::default()
                });
                rows.push(None);
            }
            let (icon, color) = match p.severity {
                1 => ("\u{f057}", Col::Bad),
                2 => ("\u{f071}", Col::Warn),
                _ => ("\u{f05a}", Col::Accent),
            };
            lines.push(Line {
                cells: vec![
                    Cell::new(at(14.0), at(30.0), icon, color),
                    Cell::new(at(34.0), at(96.0), format!("{}:{}", p.line, p.col), Col::Muted).mono(),
                    Cell::new(at(100.0), END, p.message.lines().next().unwrap_or("").to_string(), Col::Text),
                    Cell::new(rows::AFTER, END, p.source.clone(), Col::Muted),
                ],
                ..Default::default()
            });
            rows.push(Some(i));
        }
        s.prows = rows;
        (lines, errs, warns)
    });
    v.problems.update_lines(lines);
    let text = if errs + warns == 0 { "No problems".to_string() } else { format!("{errs} error{} · {warns} warning{}", plural(errs), plural(warns)) };
    ui::set_text(w("code.p.summary"), &text);
}

fn problems_click(c: Click) {
    let Some(Some(i)) = st(|s| s.prows.get(c.row).copied()) else { return };
    let Some(p) = st(|s| s.problems.get(i).cloned()) else { return };
    if !lsp::open_location(&p.folder, &p.rel, p.line) {
        toast(&format!("{}:{}", p.path, p.line));
    }
}

fn servers_dialog() {
    crate::views::run_dialog(&servers_xml());
}

fn servers_xml() -> String {
    let mut rows = String::new();
    for (name, path, install) in lsp::installed() {
        let (state, class) = match &path {
            Some(p) => (format!("installed · {p}"), "good"),
            None => (format!("not installed · {install}"), "muted"),
        };
        rows.push_str(&format!(r#"<VBox Spacing="2"><Label Text="{}"/><Label Class="{class}" Wrap="true" Selectable="true" Text="{}"/></VBox>"#, esc(name), esc(&state)));
    }
    let width = (window_width() - 24.0).clamp(320.0, 640.0);
    format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}" Height="520">
  <VBox Spacing="10">
    <Label Text="Language servers" TextSize="16"/>
    <Label Class="dim" Wrap="true" Text="The server of a file starts when it opens in the agent window, if it is found on PATH (or in ~/.local/bin, ~/.cargo/bin, ~/.bun/bin, ~/.npm-global/bin). After installing one, use Restart servers."/>
    <ScrollBox Slot.Fill="1"><VBox Spacing="10" Slot.Padding="0,0,8,0">{rows}</VBox></ScrollBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Close" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#
    )
}

// ---------- a self-test for headless checks (debug builds) ----------

/// NEXIMUS_CODE_SELFTEST=<a throwaway folder> with --test: fills every tab from files made in that folder (search,
/// diff, folders, merge, a snippet) and runs a language server (clangd) on a C file there, pumping frames, then prints
/// what it saw. Never touches anything else.
#[cfg(debug_assertions)]
fn selftest(dir: &str) {
    let pump = |secs: f64, until: &dyn Fn() -> bool| {
        let t = Instant::now();
        while t.elapsed().as_secs_f64() < secs {
            unsafe { Rdraw_frame() };
            if until() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    };
    let d = Path::new(dir);
    let _ = crate::os::fs::create_dir_all(d.join("sub"));
    let _ = crate::os::fs::create_dir_all(d.join("other/sub"));
    let wr = |p: &str, t: &str| crate::os::fs::write(d.join(p), t).unwrap();
    wr(".gitignore", "ignored.txt\n");
    wr("ignored.txt", "needle\n");
    wr("a.txt", "one\ntwo needle\nthree\n\tfour\n");
    wr("b.txt", "one\n2 needle\nthree\n\tfour!\nfive\n");
    wr("sub/c.txt", "needle needle\n");
    wr("other/a.txt", "one\n");
    wr("other/sub/c.txt", "needle needle\n");
    wr("conflict.txt", "x\n<<<<<<< HEAD\nours\n||||||| base\nbase\n=======\ntheirs\n>>>>>>> feature\ny\n");
    wr("compile_flags.txt", "-std=c11\n");
    wr("main.c", "#include <stdio.h>\n\nint add(int a, int b) { return a + b; }\n\nint main(void) {\n    int total = add(1, 2);\n    printf(\"%d\\n\", totl);\n    return  0;\n}\n");
    st(|s| s.folder = dir.to_string());
    // search
    ui::set_input_text(w("code.s.q"), "needle");
    run_search();
    pump(10.0, &|| st(|s| !s.outcome.files.is_empty()));
    let files: Vec<String> = st(|s| s.outcome.files.iter().map(|f| f.rel.clone()).collect());
    println!("code selftest: search found {:?} ({} matches)", files, st(|s| s.outcome.matches));
    ui::set_input_text(w("code.s.replace"), "pin");
    render_search();
    // diff of two files
    ui::set_input_text(w("code.d.left"), "a.txt");
    ui::set_input_text(w("code.d.right"), "b.txt");
    compare();
    unsafe { Rcheckbox_set_checked(w("code.d.edit"), 1) };
    ui::visible(w("code.d.editors"), true);
    pump(0.3, &|| false);
    println!("code selftest: diff {} rows", st(|s| s.drows.len()));
    println!("code selftest: diff summary: {}", st(|s| format!("+{} −{} in {} hunks", s.diff.added, s.diff.removed, s.diff.hunks.len())));
    copy_hunk(0, true);
    println!("code selftest: after copying hunk 1 to the right: {} hunks", st(|s| s.diff.hunks.len()));
    set_combo("code.d.view-mode", 1);
    render_diff();
    pump(0.2, &|| false);
    // folders
    set_combo("code.d.mode", 2);
    diff_mode();
    ui::set_input_text(w("code.d.ldir"), dir);
    ui::set_input_text(w("code.d.rdir"), &format!("{dir}/other"));
    compare();
    pump(10.0, &|| st(|s| !s.dirs.is_empty()));
    println!("code selftest: folders: {}", st(|s| s.dirs.iter().map(|e| format!("{}={:?}", e.rel, e.state)).collect::<Vec<_>>().join(" ")));
    // merge
    load_merge(&format!("{dir}/conflict.txt"));
    set_picks(|p| p[0] = Pick::Theirs);
    pump(0.2, &|| false);
    println!("code selftest: merge result: {:?}", editor_text("code.m.result"));
    // a snippet (in the test data only), shown then deleted
    let sn = Snippet { id: "selftest-snippet".into(), title: "Test <snippet>".into(), language: "rust".into(), tags: vec!["t".into()], body: "fn ${1:name}() {}".into(), created_at: 1, ..Default::default() };
    app::with(|a| a.store.put("snippets", &sn.id, &sn.to_json()));
    render_snippets();
    select_snippet(&sn.id);
    pump(0.2, &|| false);
    println!("code selftest: snippet expands to {:?}", snippets::expand(&editor_text("code.sn.body"), &BTreeMap::new(), &vars()));
    app::with(|a| a.store.delete("snippets", &sn.id));
    st(|s| s.sn_current = None);
    render_snippets();
    // a language server on main.c
    let text = crate::os::fs::read_to_string(d.join("main.c")).unwrap();
    let ed = ui::add_xml(w("code.sn.form"), r#"<TextEditor Language="C" Visibility="Collapsed"/>"#);
    unsafe { Rtext_editor_set_text(ed, cstr(&text).as_ptr()) };
    lsp::attach(ed, dir, "main.c");
    if !pump(20.0, &|| lsp::ready(ed)) {
        println!("code selftest: no language server answered (is clangd installed?)");
        return;
    }
    pump(20.0, &|| !lsp::problems().is_empty());
    for p in lsp::problems() {
        println!("code selftest: problem {}:{}:{} sev {} {}", p.rel, p.line, p.col, p.severity, p.message);
    }
    println!("code selftest: markers in the editor: {}", lsp::marker_count(ed));
    refresh_problems();
    let done = Rc::new(StdCell::new(0));
    let probe = |method: &str, line: i32, col: i32, extra: Value, show: fn(&Value) -> String| {
        let dn = done.clone();
        let m = method.to_string();
        lsp::probe(ed, method, line, col, extra, move |r| {
            match r {
                Ok(v) => println!("code selftest: {m}: {}", show(&v)),
                Err(e) => println!("code selftest: {m} failed: {e}"),
            }
            dn.set(dn.get() + 1);
        });
    };
    // line 5 (0-based) "    int total = add(1, 2);": `add` at column 16; completion after "    int total = ad"
    probe("textDocument/completion", 5, 18, json!({}), |v| {
        let items = if v.is_array() { v.as_array().cloned() } else { v["items"].as_array().cloned() }.unwrap_or_default();
        format!("{} items, first: {:?}", items.len(), items.iter().take(3).map(|i| i["label"].as_str().unwrap_or("").trim().to_string()).collect::<Vec<_>>())
    });
    probe("textDocument/hover", 5, 17, json!({}), |v| v["contents"]["value"].as_str().unwrap_or(&v.to_string()).chars().take(80).collect());
    probe("textDocument/definition", 5, 17, json!({}), |v| v.to_string().chars().take(160).collect());
    probe("textDocument/rename", 5, 9, json!({ "newName": "sum" }), |v| match lsp::apply_workspace_edit(v, false) {
        Ok((f, n)) => format!("{n} edits in {f} file(s) applied"),
        Err(e) => format!("not applied: {e}"),
    });
    pump(20.0, &|| done.get() >= 4);
    println!("code selftest: text after rename: {:?}", ui::editor_text(ed).lines().nth(5).unwrap_or(""));
    lsp::format_editor(ed);
    pump(5.0, &|| ui::editor_text(ed).contains("return 0;"));
    println!("code selftest: after format: {:?}", ui::editor_text(ed).lines().nth(7).unwrap_or(""));
    // a server that is not installed: told once
    let rs = ui::add_xml(w("code.sn.form"), r#"<TextEditor Visibility="Collapsed"/>"#);
    lsp::attach(rs, dir, "x.rs");
    let t = find(app::window(), "toast");
    if t != R_INVALID_ID {
        println!("code selftest: toast: {}", unsafe { raven::text(Rtoast_get_text(t)) });
    }
    lsp::detach(rs);
    lsp::changed(ed);
    lsp::saved(ed);
    lsp::detach(ed);
    lsp::shutdown();
    pump(0.5, &|| false);
    // what only shows in dialogs and popups: built, not run
    for wd in [preview_widget("t", "d", "a.txt  (1)\n     1 − x\n     1 + y\n", "Replace"), fill_widget(&[(1, "a".into(), vec![]), (2, String::new(), vec!["x".into(), "y".into()])]), widget_from_xml(&servers_xml())] {
        unsafe { Rwidget_destroy(wd) };
    }
    lsp::popup_test("**bold** and `code`\n\n```c\nint x;\n```");
    pump(0.2, &|| false);
    for o in ["Vertical", "Horizontal"] {
        ui::set_attr(w("code.sn.split"), "Orientation", o);
        ui::set_attr(w("code.d.editors"), "Orientation", o);
        pump(0.1, &|| false);
    }
    println!("code selftest: done");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding() {
        let same = vec![true; 20];
        let mut v = same.clone();
        v[10] = false;
        let rows = folded(&v, &HashSet::new(), true);
        // 0..7 hidden (no context needed at the top), 7..10 shown, 10 changed, 11..14 shown, 14..20 hidden
        assert_eq!(rows[0], DRow::Fold(0, 7));
        assert!(rows.contains(&DRow::Pair(7)) && rows.contains(&DRow::Pair(13)));
        assert_eq!(*rows.last().unwrap(), DRow::Fold(14, 20));
        let mut ex = HashSet::new();
        ex.insert(0);
        assert_eq!(folded(&v, &ex, true)[0], DRow::Pair(0));
        assert_eq!(folded(&same, &HashSet::new(), false).len(), 20);
    }

    #[test]
    fn excerpts() {
        let (t, c) = excerpt("    let x = foo;", &[(12, 15)]);
        assert_eq!(t, "let x = foo;");
        assert_eq!(c, vec![(8, 11)]);
        let long = format!("{}needle", "a".repeat(200));
        let (t, c) = excerpt(&long, &[(200, 206)]);
        assert!(t.starts_with('…'));
        assert_eq!(t.chars().skip(c[0].0).take(6).collect::<String>(), "needle");
    }
}
