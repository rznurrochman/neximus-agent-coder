//! The Git menu, GitKraken-like (legacy/public/js/gitk/menu.js and server/index.js /api/git/repos): the
//! repositories on the left (every agent's folder, plus folders added or cloned here, kept in the "gitRepos" setting
//! as legacy keeps them), the open ones as tabs, and the GitHub account. Each tab is a repository view
//! (src/gitkit/view.rs); `show_for_folder` builds the same view for the Git tab of an agent's window.
#[allow(unused_imports)]
use crate::os::NxPath;
#[path = "../gitkit/mod.rs"]
pub mod gitkit;

use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use crate::views::{toast, toast_error};
use gitkit::view;
use raven::*;
use serde_json::{json, Value};
use crate::views::tools::tools_core::lively;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const DRAG: &str = "gitm-repo";

#[derive(Clone, Debug, PartialEq)]
pub struct Repo {
    pub id: String,
    pub name: String,
    pub folder: String,
    pub run_as: String,
    pub agent: bool,
}

#[derive(Default)]
struct Menu {
    root: Rid,
    /// repo id -> (view number, tab content)
    open: Vec<(String, u32, Rid)>,
    items: HashMap<Rid, String>,
    filter: String,
    visible: bool,
    side_shown: bool,
    narrow: bool,
    switching: bool,
}

thread_local! {
    static MENU: RefCell<Menu> = RefCell::new(Menu::default());
    /// the views built into other containers (the agent window's Git tab): container -> view number
    static EMBED: RefCell<HashMap<Rid, u32>> = RefCell::new(HashMap::new());
    static ADD: RefCell<Rid> = const { RefCell::new(R_INVALID_ID) };
}

fn m<R>(f: impl FnOnce(&mut Menu) -> R) -> R {
    MENU.with(|x| f(&mut x.borrow_mut()))
}

fn wm(name: &str) -> Rid {
    let root = m(|x| x.root);
    if root == 0 || root == R_INVALID_ID || unsafe { Rwidget_is_valid(root) } == 0 {
        return R_INVALID_ID;
    }
    find(root, name)
}

/// The agents' folders, then the repositories added here.
pub fn repos() -> Vec<Repo> {
    let (agents, custom) = app::with(|a| (a.agents.clone(), a.store.setting("gitRepos")));
    let mut list: Vec<Repo> = agents.iter().map(|a| Repo { id: format!("a-{}", a.id()), name: a.name(), folder: a.folder(), run_as: a.run_as(), agent: true }).collect();
    list.extend(custom_repos(&custom.unwrap_or(Value::Null)));
    list
}

fn custom_repos(v: &Value) -> Vec<Repo> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| Some(Repo { id: r["id"].as_str()?.to_string(), name: r["name"].as_str().unwrap_or("").to_string(), folder: r["folder"].as_str()?.to_string(), run_as: String::new(), agent: false }))
                .collect()
        })
        .unwrap_or_default()
}

fn save_custom(list: &[Repo]) {
    // the other fields of an entry (when it was added…) are kept; a new entry gets its date
    let old = app::with(|a| a.store.setting("gitRepos")).and_then(|v| v.as_array().cloned()).unwrap_or_default();
    let v: Vec<Value> = list
        .iter()
        .filter(|r| !r.agent)
        .map(|r| {
            let mut e = old.iter().find(|o| o["id"].as_str() == Some(r.id.as_str())).cloned().filter(Value::is_object).unwrap_or_else(|| json!({"addedAt": sort::now_ms()}));
            e["id"] = json!(r.id);
            e["name"] = json!(r.name);
            e["folder"] = json!(r.folder);
            e
        })
        .collect();
    app::with(|a| a.store.set_setting("gitRepos", &Value::Array(v)));
}

/// The sort dropdown of the repositories (src/views/sort.rs); each group (agents, repositories) is sorted.
const SORT_KEY: &str = "git.repos";
const SORT_MODES: [Mode; 6] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Manual];

/// The repositories in the order the dropdown says (Manual: the agents' order, then the order dragged into).
fn sorted_repos() -> Vec<Repo> {
    let mut all = repos();
    let used = sort::used_map(SORT_KEY);
    let (added, agents_created) = app::with(|a| {
        let added: HashMap<String, f64> = a.store.setting("gitRepos").and_then(|v| v.as_array().cloned()).unwrap_or_default().iter().filter_map(|e| Some((e["id"].as_str()?.to_string(), sort::time_field(e, sort::CREATED_FIELDS)?))).collect();
        let agents: HashMap<String, f64> = a.store.items("agents").iter().filter_map(|g| Some((format!("a-{}", g["id"].as_str()?), sort::time_field(g, sort::CREATED_FIELDS)?))).collect();
        (added, agents)
    });
    let keys = sort::Keys::new(|r: &Repo| r.name.clone()).used(|r: &Repo| used.get(&r.id).copied()).created(|r: &Repo| added.get(&r.id).or_else(|| agents_created.get(&r.id)).copied());
    sort::apply(&mut all, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    all
}

fn repo(id: &str) -> Option<Repo> {
    repos().into_iter().find(|r| r.id == id)
}

fn target_of(r: &Repo) -> gitkit::Target {
    gitkit::Target { folder: r.folder.clone(), run_as: r.run_as.clone() }
}

// ---------- the menu ----------

pub fn show(host: Rid) {
    let built = m(|x| x.root != 0 && x.root != R_INVALID_ID);
    if !built {
        build(host);
    }
    m(|x| x.visible = true);
    gitkit::github::load();
    render_list();
    render_github();
    sync_tabs();
    let p = view::prefs();
    let ids: Vec<String> = repos().into_iter().map(|r| r.id).collect();
    if m(|x| x.open.is_empty()) {
        for id in p.tabs.iter().filter(|t| ids.contains(t)) {
            open_tab(id, false);
        }
    }
    let active = p.active.filter(|a| ids.contains(a)).or_else(|| m(|x| x.open.first().map(|o| o.0.clone())));
    activate(active.as_deref());
}

pub fn action() {
    add_dialog();
}

fn build(host: Rid) {
    let w = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("git.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, w) };
    m(|x| {
        x.root = w;
        x.side_shown = true;
    });
    let tabs = find(w, "gitm.tabs");
    unsafe { Rtab_view_set_documents(tabs, 1) };
    ui::on_tab_changed(tabs, |i| {
        if m(|x| x.switching) {
            return;
        }
        let content = unsafe { Rtab_view_get_tab(wm("gitm.tabs"), i) };
        let id = m(|x| x.open.iter().find(|o| o.2 == content).map(|o| o.0.clone()));
        if let Some(id) = id {
            view::defer(move || activate(Some(&id)));
        }
    });
    ui::on_tab_close(tabs, |_, content| {
        let id = m(|x| x.open.iter().find(|o| o.2 == content).map(|o| o.0.clone()));
        if let Some(id) = id {
            close_tab(&id, false);
        }
        true
    });
    let list = find(w, "gitm.list");
    ui::on_tree_select(list, |item| {
        let id = m(|x| x.items.get(&item).cloned());
        if let Some(id) = id {
            view::defer(move || {
                open_tab(&id, true);
                if m(|x| x.narrow) {
                    m(|x| x.side_shown = false);
                    apply_narrow();
                }
            });
        }
    });
    ui::on_tree_context(list, |item, x, y| {
        let Some(id) = m(|s| s.items.get(&item).cloned()) else { return };
        let Some(r) = repo(&id) else { return };
        let e = esc(&id);
        let mut items: Vec<(&str, String)> = vec![("Open", format!("gitm.open:{e}")), ("Open the folder", format!("gitm.folder:{e}")), ("Open a terminal here", format!("gitm.terminal:{e}")), ("Copy path", format!("gitm.copy:{e}"))];
        if !r.agent {
            items.push(("-", String::new()));
            items.push(("Rename (F2)", format!("gitm.rename:{e}")));
            items.push(("Remove from this list", format!("gitm.remove:{e}")));
        }
        ui::context_menu(app::window(), x, y, &items);
    });
    // the repositories added here: drag one onto another to reorder them; click the selected one again (or F2) to
    // rename it; drop a folder from the desktop to add it
    unsafe { Rtree_view_set_drag_type(list, cstr(DRAG).as_ptr()) };
    let rename: Rc<dyn Fn(Rid, f32, f32)> = Rc::new(|item, x, y| {
        if let Some(id) = m(|s| s.items.get(&item).cloned()) {
            rename_inline(&id, Some((x, y)));
        }
    });
    lively::on_event(list, move |e| lively::tree_rename_event(list, e, rename.clone()));
    on_list_drop(list);
    lively::file_target(find(w, "gitm.side"), |p| std::path::Path::new(p).nx_exists(), |paths, _, _| {
        for p in paths {
            let path = std::path::Path::new(&p);
            let dir = if path.nx_is_dir() { path.to_path_buf() } else { path.parent().map(|d| d.to_path_buf()).unwrap_or_default() };
            let folder = dir.canonicalize().unwrap_or(dir).to_string_lossy().into_owned();
            let name = std::path::Path::new(&folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.clone());
            let r = add_custom(&folder, &name);
            crate::views::motion::toast_ok(&format!("Added {}", r.name));
            open_tab(&r.id, true);
        }
    });
    // double-click a tab: rename that repository (the agents' ones are named in the Workspace)
    lively::on_tab_double_click(tabs, |i| {
        let content = unsafe { Rtab_view_get_tab(wm("gitm.tabs"), i) };
        if let Some(id) = m(|x| x.open.iter().find(|o| o.2 == content).map(|o| o.0.clone())) {
            rename_inline(&id, None);
        }
    });
    sort::add_to_with(find(w, "gitm.head"), SORT_KEY, &SORT_MODES, &[(Mode::LastUsed, "Last opened")], render_list);
    ui::on_text_changed(find(w, "gitm.filter"), |t| {
        m(|x| x.filter = t.trim().to_lowercase());
        render_list();
    });
    ui::visible(find(w, "gitm.nogit"), gitkit::find_git().is_none());
    rt::on("gitm.add", || view::defer(add_dialog));
    rt::on("gitm.github", || {
        view::defer(|| {
            gitkit::dialogs::github();
            render_github();
        })
    });
    rt::on("gitm.toggle", || {
        m(|x| x.side_shown = !x.side_shown);
        apply_narrow();
    });
    rt::on_arg("gitm.open", |id, _| {
        let id = id.to_string();
        view::defer(move || open_tab(&id, true));
    });
    rt::on_arg("gitm.folder", |id, _| {
        if let Some(r) = repo(id) {
            if let Err(e) = crate::desktop::open_external(&r.folder) {
                toast_error(&e);
            }
        }
    });
    rt::on_arg("gitm.terminal", |id, _| {
        if let Some(r) = repo(id) {
            let pref = app::with(|a| a.setting_str("desktopTerminal", ""));
            match crate::desktop::open_terminal(&r.folder, &pref) {
                Ok(label) => toast(&format!("Opening {label} in {}", r.folder)),
                Err(e) => toast_error(&e),
            }
        }
    });
    rt::on_arg("gitm.copy", |id, _| {
        if let Some(r) = repo(id) {
            ui::clipboard_set(&r.folder);
            toast("Copied");
        }
    });
    rt::on_arg("gitm.rename", |id, _| rename_inline(id, None));
    rt::on_arg("gitm.remove", |id, _| {
        let id = id.to_string();
        view::defer(move || {
            let Some(r) = repo(&id) else { return };
            // only this list changes (the folder stays): Undo puts it back where it was
            let before = repos();
            let list: Vec<Repo> = before.iter().filter(|x| x.id != id).cloned().collect();
            save_custom(&list);
            close_tab(&id, true);
            render_list();
            crate::views::motion::toast_undo(&format!("{} removed from the list", r.name), move || {
                let now = repos();
                // what was added since stays, after the ones put back
                let mut back = before.clone();
                back.extend(now.into_iter().filter(|x| !before.iter().any(|b| b.id == x.id)));
                save_custom(&back);
                render_list();
                crate::views::motion::toast_ok("Restored");
            });
        });
    });
    rt::on_arg("gitm.dlg", |what, _| {
        let content = ADD.with(|a| *a.borrow());
        if content == R_INVALID_ID {
            return;
        }
        match what {
            "ok" => unsafe { Rdialog_close(content, 1) },
            "cancel" => unsafe { Rdialog_close(content, 0) },
            "pick-folder" | "pick-parent" => {
                let name = if what == "pick-folder" { "add.folder" } else { "add.parent" };
                let input = find(content, name);
                let start = ui::input_text(input);
                let start = if start.is_empty() { crate::store::home().to_string_lossy().into_owned() } else { start };
                if let Some(p) = crate::views::pick_folder("Choose a folder", &start) {
                    ui::set_input_text(input, &p);
                }
            }
            _ => {}
        }
    });
    // the repositories list goes away on a narrow window, behind a button
    rt::every(1.0, || {
        if !m(|x| x.visible) || wm("gitm.split") == R_INVALID_ID {
            return true;
        }
        let (mut x, mut y, mut w, mut h) = (0.0, 0.0, 0.0, 0.0);
        unsafe { Rwidget_get_rect(wm("gitm.split"), &mut x, &mut y, &mut w, &mut h) };
        let narrow = w > 0.0 && w < 760.0;
        if narrow != m(|s| s.narrow) {
            m(|s| {
                s.narrow = narrow;
                s.side_shown = !narrow;
            });
            apply_narrow();
        }
        let shown = crate::app::with(|a| a.view == "git");
        if !shown {
            m(|s| s.visible = false);
            for (_, v, _) in m(|s| s.open.clone()) {
                view::hide(v);
            }
        }
        true
    });
}

fn apply_narrow() {
    let (narrow, shown) = m(|x| (x.narrow, x.side_shown));
    ui::visible(wm("gitm.narrow"), narrow);
    ui::visible(wm("gitm.side"), !narrow || shown);
}

fn render_list() {
    let list = wm("gitm.list");
    if list == R_INVALID_ID {
        return;
    }
    let all = sorted_repos();
    let (filter, open) = m(|x| (x.filter.clone(), x.open.iter().map(|o| o.0.clone()).collect::<Vec<_>>()));
    ui::set_text(wm("gitm.count"), &all.len().to_string());
    unsafe { Rtree_view_clear_items(list) };
    let mut items = HashMap::new();
    let matches = |r: &Repo| filter.is_empty() || r.name.to_lowercase().contains(&filter) || r.folder.to_lowercase().contains(&filter);
    let muted = |item: Rid| {
        let (r, g, b, a) = gitkit::rows::Col::Muted.rgba();
        unsafe { Rtree_item_set_text_color(item, r, g, b, a) };
    };
    for (title, agent, empty) in [("Agents", true, "No agents yet."), ("Repositories", false, "Open a folder or clone a repository with + Repository.")] {
        let group = unsafe { Rtree_view_add_item(list, R_INVALID_ID, cstr(title).as_ptr()) };
        let mut any = false;
        for r in all.iter().filter(|r| r.agent == agent && matches(r)) {
            any = true;
            let text = format!("{} {}  ·  {}{}", if agent { "\u{f06a9}" } else { "\u{f126}" }, r.name, short_folder(&r.folder), if open.contains(&r.id) { "  ●" } else { "" });
            let it = unsafe { Rtree_view_add_item(list, group, cstr(&text).as_ptr()) };
            items.insert(it, r.id.clone());
        }
        if !any {
            let it = unsafe { Rtree_view_add_item(list, group, cstr(empty).as_ptr()) };
            muted(it);
        }
        unsafe { Rtree_item_set_expanded(group, 1) };
    }
    m(|x| x.items = items);
}

fn short_folder(f: &str) -> String {
    let home = crate::store::home().to_string_lossy().into_owned();
    match f.strip_prefix(&home) {
        Some(rest) if !home.is_empty() && home != "/" => format!("~{rest}"),
        _ => f.to_string(),
    }
}

pub fn render_github() {
    let b = wm("gitm.gh");
    if b == R_INVALID_ID {
        return;
    }
    let s = gitkit::github::load();
    if s.connected {
        ui::set_text(b, &format!("\u{f09b} {} · GitHub connected", s.login));
        ui::set_attr(b, "Tooltip", "GitHub connected: click to disconnect");
    } else {
        ui::set_text(b, "\u{f09b} Connect GitHub");
        ui::set_attr(b, "Tooltip", "Pull requests, HTTPS push / pull");
    }
}

/// Tab titles follow renamed agents; repositories that are gone lose their tab.
fn sync_tabs() {
    let all = repos();
    for (id, v, content) in m(|x| x.open.clone()) {
        match all.iter().find(|r| r.id == id) {
            Some(r) => {
                view::set_name(v, &r.name);
                unsafe { Rtab_view_set_tab_title(wm("gitm.tabs"), content, cstr(&r.name).as_ptr()) };
            }
            None => close_tab(&id, true),
        }
    }
}

fn save_tabs() {
    let (tabs, active) = m(|x| (x.open.iter().map(|o| o.0.clone()).collect::<Vec<_>>(), None::<String>));
    let _ = active;
    view::set_prefs(|p| p.tabs = tabs);
}

fn open_tab(id: &str, activate_it: bool) {
    let Some(r) = repo(id) else { return };
    let exists = m(|x| x.open.iter().any(|o| o.0 == id));
    if activate_it {
        // opened from the list (or a drop): "Last opened" of the dropdown
        sort::touch_setting(SORT_KEY, id);
    }
    if !exists {
        let tabs = wm("gitm.tabs");
        let content = widget_from_xml(r#"<VBox Spacing="0"/>"#);
        m(|x| x.switching = true);
        unsafe {
            Rtab_view_add_tab(tabs, cstr(&r.name).as_ptr(), content);
            Rtab_view_set_tab_closable(tabs, content, 1);
        }
        m(|x| x.switching = false);
        let v = view::create(content, target_of(&r), &r.id, &r.name, false);
        m(|x| x.open.push((r.id.clone(), v, content)));
        save_tabs();
    }
    if activate_it {
        activate(Some(id));
    }
}

fn activate(id: Option<&str>) {
    let open = m(|x| x.open.clone());
    let welcome = wm("gitm.welcome");
    for (rid, v, _) in &open {
        if Some(rid.as_str()) != id {
            view::hide(*v);
        }
    }
    match id.and_then(|id| open.iter().find(|o| o.0 == id)) {
        Some((rid, v, content)) => {
            ui::visible(welcome, false);
            m(|x| x.switching = true);
            unsafe { Rtab_view_show_tab(wm("gitm.tabs"), *content) };
            m(|x| x.switching = false);
            view::show(*v);
            let rid = rid.clone();
            view::set_prefs(|p| p.active = Some(rid));
        }
        None => {
            ui::visible(welcome, true);
            view::set_prefs(|p| p.active = None);
        }
    }
    render_list();
}

fn close_tab(id: &str, remove_tab: bool) {
    let found = m(|x| {
        let i = x.open.iter().position(|o| o.0 == id)?;
        Some(x.open.remove(i))
    });
    let Some((_, v, content)) = found else { return };
    view::destroy(v);
    if remove_tab {
        let tabs = wm("gitm.tabs");
        let i = unsafe { Rtab_view_find_tab(tabs, content) };
        if i >= 0 {
            unsafe { Rwidget_destroy(content) };
        }
    }
    save_tabs();
    let next = m(|x| x.open.last().map(|o| o.0.clone()));
    view::defer(move || activate(next.as_deref()));
}

// ---------- renaming, reordering ----------

/// Renames a repository of this list in place (x, y: where; None: at the pointer).
fn rename_inline(id: &str, at: Option<(f32, f32)>) {
    let Some(r) = repo(id) else { return };
    if r.agent {
        return toast("An agent's repository has the agent's name: rename the agent in the Workspace.");
    }
    let id = id.to_string();
    let save = move |name: String| {
        let name: String = name.trim().chars().take(80).collect();
        if name.is_empty() {
            return;
        }
        let list: Vec<Repo> = repos().into_iter().map(|mut x| {
            if x.id == id {
                x.name = name.clone();
            }
            x
        }).collect();
        save_custom(&list);
        render_list();
        sync_tabs();
        crate::views::motion::toast_ok(&format!("Renamed to {name}"));
    };
    match at {
        Some((x, y)) => lively::rename_tree_at(x, y, &r.name, save),
        None => lively::rename_at_pointer(&r.name, save),
    }
}

type DropFn = Box<dyn Fn(&RDropEvent) -> bool>;
unsafe extern "C" fn list_drop_cb(_t: Rid, e: *const RDropEvent, d: *mut std::ffi::c_void) -> i32 {
    (*(d as *const DropFn))(&*e) as i32
}

/// A repository of this list dragged onto another goes before it (the order is the one of "gitRepos"). Folders
/// from the desktop dropped on the list are added.
fn on_list_drop(list: Rid) {
    let f = move |e: &RDropEvent| -> bool {
        let ours = !e.drag_type.is_null() && unsafe { text(e.drag_type) } == DRAG;
        if !ours {
            // a folder from the desktop
            if !e.drag_type.is_null() {
                return false;
            }
            if e.phase == R_DROP_DROPPED {
                let paths: Vec<String> = (0..e.path_count.max(0)).filter_map(|i| unsafe { let p = *e.paths.add(i as usize); (!p.is_null()).then(|| text(p)) }).collect();
                rt::later(0.0, move || {
                    for p in paths {
                        let path = std::path::Path::new(&p);
                        let dir = if path.nx_is_dir() { path.to_path_buf() } else { path.parent().map(|d| d.to_path_buf()).unwrap_or_default() };
                        let folder = dir.canonicalize().unwrap_or(dir).to_string_lossy().into_owned();
                        let name = std::path::Path::new(&folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.clone());
                        let r = add_custom(&folder, &name);
                        crate::views::motion::toast_ok(&format!("Added {}", r.name));
                        open_tab(&r.id, true);
                    }
                });
            }
            return true;
        }
        let src = unsafe { Rtree_view_get_selected_item(list) };
        let target = unsafe { Rtree_view_get_item_at(list, e.local_x, e.local_y) };
        let (from, to) = m(|s| (s.items.get(&src).cloned(), s.items.get(&target).cloned()));
        let (Some(from), Some(to)) = (from, to) else {
            unsafe { Rtree_view_set_drop_highlight(list, R_INVALID_ID, 0) };
            return false;
        };
        let custom = |id: &str| repo(id).is_some_and(|r| !r.agent);
        if from == to || !custom(&from) || !custom(&to) {
            unsafe { Rtree_view_set_drop_highlight(list, R_INVALID_ID, 0) };
            return false;
        }
        if e.phase == R_DROP_DROPPED {
            unsafe { Rtree_view_set_drop_highlight(list, R_INVALID_ID, 0) };
            rt::later(0.0, move || {
                // the shown order is the start of the order by hand, which the list shows from now on
                let all = sorted_repos();
                sort::dragged(SORT_KEY);
                let ids: Vec<String> = all.iter().filter(|r| !r.agent).map(|r| r.id.clone()).collect();
                let order = lively::moved(&ids, &from, Some(&to));
                let list: Vec<Repo> = order.iter().filter_map(|id| all.iter().find(|r| &r.id == id).cloned()).collect();
                save_custom(&list);
                render_list();
            });
        } else {
            unsafe { Rtree_view_set_drop_highlight(list, target, 0) };
        }
        true
    };
    unsafe { Rwidget_set_drop_callback(list, Some(list_drop_cb), Box::into_raw(Box::new(Box::new(f) as DropFn)) as *mut std::ffi::c_void) };
}

// ---------- + Repository ----------

fn add_dialog() {
    let width = {
        let (mut w, mut h) = (0, 0);
        unsafe { Rwindow_get_size(app::window(), &mut w, &mut h) };
        if w > 0 { (w - 32).clamp(300, 600) } else { 600 }
    };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="18" Width="{width}">
  <VBox Spacing="10">
    <Label Text="Add a repository" TextSize="16"/>
    <VBox Spacing="4">
      <Checkbox Name="add.open" Style="Radio" Text="Open a folder on this machine" Checked="true"/>
      <Checkbox Name="add.clone" Style="Radio" Text="Clone from a URL"/>
    </VBox>
    <VBox Name="add.open-box" Spacing="6">
      <Label Class="dim" Text="Folder"/>
      <HBox Spacing="6"><TextInput Name="add.folder" Placeholder="/home/me/projects/app" Slot.Fill="1"/><Button Text="Browse…" OnClicked="gitm.dlg:pick-folder"/></HBox>
      <Label Class="muted" Wrap="true" Text="A folder that is not a repository yet can be initialized after it is added."/>
    </VBox>
    <VBox Name="add.clone-box" Spacing="6" Visibility="Collapsed">
      <Label Class="dim" Text="Repository URL"/>
      <TextInput Name="add.url" Placeholder="https://github.com/me/app.git or git@github.com:me/app.git"/>
      <Label Class="dim" Text="Clone into this folder"/>
      <HBox Spacing="6"><TextInput Name="add.parent" Placeholder="/home/me/projects" Slot.Fill="1"/><Button Text="Browse…" OnClicked="gitm.dlg:pick-parent"/></HBox>
      <Label Class="dim" Text="New folder name (optional)"/>
      <TextInput Name="add.name" Placeholder="from the URL"/>
      <Label Class="muted" Wrap="true" Text="Private GitHub repositories clone over HTTPS with the connected GitHub token, or over SSH with your keys."/>
    </VBox>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="gitm.dlg:cancel"/><Button Name="add.ok" Text="Add" Style="Primary" OnClicked="gitm.dlg:ok"/></HBox>
  </VBox>
</Border>"#
    );
    let content = widget_from_xml(&xml);
    ADD.with(|a| *a.borrow_mut() = content);
    let sync = move |clone: bool| {
        ui::visible(find(content, "add.open-box"), !clone);
        ui::visible(find(content, "add.clone-box"), clone);
        ui::set_text(find(content, "add.ok"), if clone { "Clone" } else { "Add" });
    };
    ui::on_check(find(content, "add.clone"), move |on| sync(on));
    ui::on_check(find(content, "add.open"), move |on| sync(!on));
    for name in ["add.folder", "add.url", "add.parent", "add.name"] {
        ui::on_text_committed(find(content, name), move |_| unsafe {
            Rdialog_close(content, 1);
        });
    }
    unsafe { Rwidget_focus(find(content, "add.folder")) };
    let result = unsafe { Rdialog_run(app::window(), content) };
    ADD.with(|a| *a.borrow_mut() = R_INVALID_ID);
    if result != 1 {
        return;
    }
    let clone = unsafe { Rcheckbox_is_checked(find(content, "add.clone")) } != 0;
    let q = |n: &str| ui::input_text(find(content, n)).trim().to_string();
    if clone {
        let (url, parent, name) = (q("add.url"), q("add.parent"), q("add.name"));
        let parent_ok = !parent.is_empty() && std::path::Path::new(&parent).nx_is_dir();
        if !parent_ok {
            return toast_error("Choose an existing folder to clone into.");
        }
        toast(&format!("Cloning {url}…"));
        view::bg(
            move || gitkit::clone(&parent, &url, &name),
            |r| match r {
                Ok(_) if wm("gitm.tabs") == R_INVALID_ID => {}
                Ok(folder) => {
                    let name = std::path::Path::new(&folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.clone());
                    let r = add_custom(&folder, &name);
                    toast(&format!("Cloned into {folder}"));
                    open_tab(&r.id, true);
                }
                Err(e) => toast_error(&e.to_string()),
            },
        );
        return;
    }
    let input = q("add.folder");
    let input = input.trim_matches('"').to_string();
    if input.is_empty() || !std::path::Path::new(&input).is_absolute() {
        return toast_error("Give the full path of the folder.");
    }
    let folder = std::path::Path::new(&input).canonicalize().map(|p| p.to_string_lossy().into_owned()).unwrap_or(input.clone());
    if !std::path::Path::new(&folder).nx_is_dir() {
        return toast_error(&format!("Folder does not exist: {folder}"));
    }
    let name = std::path::Path::new(&folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.clone());
    let r = add_custom(&folder, &name);
    open_tab(&r.id, true);
}

/// Adds a folder to "gitRepos" (once per folder) and returns it.
fn add_custom(folder: &str, name: &str) -> Repo {
    let mut list = repos();
    if let Some(r) = list.iter().find(|r| !r.agent && r.folder == folder) {
        return r.clone();
    }
    let r = Repo { id: crate::agents::uuid(), name: name.chars().take(80).collect(), folder: folder.to_string(), run_as: String::new(), agent: false };
    list.push(r.clone());
    save_custom(&list);
    render_list();
    r
}

// ---------- the agent window ----------

#[allow(dead_code)] // the agent window's Git tab switches to it (src/views/workspace.rs)
/// Builds the Git view of one folder into `container` (the Git tab of an agent's window); a second call with another
/// folder points the same view at it.
pub fn show_for_folder(container: Rid, folder: &str) {
    let agent = app::with(|a| a.agents.iter().find(|x| x.folder() == folder).cloned());
    let (key, name, run_as) = match &agent {
        Some(a) => (format!("a-{}", a.id()), a.name(), a.run_as()),
        None => (format!("f-{folder}"), std::path::Path::new(folder).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| folder.to_string()), String::new()),
    };
    let target = gitkit::Target { folder: folder.to_string(), run_as };
    gitkit::github::load();
    let existing = EMBED.with(|e| e.borrow().get(&container).copied()).filter(|v| view::get(*v).is_some());
    let id = match existing {
        Some(v) => {
            view::retarget(v, target, &key, &name);
            v
        }
        None => {
            let v = view::create(container, target, &key, &name, true);
            EMBED.with(|e| e.borrow_mut().insert(container, v));
            v
        }
    };
    view::show(id);
}
