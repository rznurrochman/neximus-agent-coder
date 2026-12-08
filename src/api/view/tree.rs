//! The Collections side: workspaces, the tree of collections / folders / requests (drag to move), what the right
//! click offers, imports and exports, and the settings of a collection or folder (auth, scripts, variables).
use super::super::apicore::import;
use super::super::apicore::model::{self, Auth, Req};
use super::{collection, collections, combo_fill, editor, filling, is_filling, menu_under, on_combo, put_collection, put_env, setting, set_setting, st, toast, toast_error, w, ws_collections, Node};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use raven::*;
use serde_json::{json, Value};
use std::ffi::c_void;
use std::rc::Rc;
use crate::views::tools::tools_core::lively;
use crate::views::sort::{self, Mode};
use std::collections::HashMap;

/// The sort dropdown of the collections tree (src/views/sort.rs): collections, and within each the folders and
/// requests of a level. Manual is the order they were dragged to (the order saved in the collection).
pub const SORT_KEY: &str = "api.collections";
pub const SORT_MODES: [Mode; 5] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Kind, Mode::Manual];
/// The last uses of the saved requests (sort::touch_setting: the Postman documents stay as they are).
pub const USED_KEY: &str = "api.requests";

/// The most recent use of a request, or of any request in a folder / collection.
fn last_use(items: &Value, used: &HashMap<String, f64>) -> Option<f64> {
    let mut best: Option<f64> = None;
    for x in items.as_array().into_iter().flatten() {
        let t = if model::is_folder(x) { last_use(&x["item"], used) } else { x["id"].as_str().and_then(|id| used.get(id).copied()) };
        if let Some(t) = t {
            best = Some(best.map_or(t, |b: f64| b.max(t)));
        }
    }
    best
}

/// The items of a level in the order chosen: folders first, then the requests (Manual: as saved).
fn sorted_level<'a>(items: &'a Value, mode: Mode, used: &HashMap<String, f64>) -> Vec<&'a Value> {
    let mut v: Vec<&Value> = items.as_array().into_iter().flatten().collect();
    if mode == Mode::Manual {
        return v;
    }
    let keys = sort::Keys::new(|x: &&Value| x["name"].as_str().unwrap_or("").to_string())
        .used(|x: &&Value| if model::is_folder(x) { last_use(&x["item"], used) } else { x["id"].as_str().and_then(|id| used.get(id).copied()) })
        .kind(|x: &&Value| x["request"]["method"].as_str().unwrap_or("GET").to_uppercase());
    sort::apply(&mut v, mode, &keys);
    v.sort_by_key(|x| !model::is_folder(x));
    v
}

/// The collections of the workspace in the order chosen.
fn sorted_collections(mut cols: Vec<Value>, mode: Mode, used: &HashMap<String, f64>) -> Vec<Value> {
    if mode != Mode::Manual {
        let keys = sort::Keys::new(|c: &Value| model::collection_name(c)).used(|c: &Value| last_use(&c["item"], used));
        sort::apply(&mut cols, mode, &keys);
    }
    cols
}

pub fn bind() {
    let tree = w("api.tree");
    ui::on_tree_select(tree, |item| {
        if is_filling() {
            return;
        }
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            if let (Some(id), false) = (&n.item, n.folder) {
                editor::open_item(&n.col, id, true);
            }
        }
    });
    ui::on_tree_activate(tree, |item| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            match (&n.item, n.folder) {
                (Some(id), false) => {
                    sort::touch_setting(USED_KEY, id);
                    editor::open_item(&n.col, id, false)
                }
                _ => unsafe { Rtree_item_set_expanded(item, (Rtree_item_is_expanded(item) == 0) as i32) },
            }
        }
    });
    ui::on_tree_context(tree, |item, x, y| {
        let Some(n) = st(|s| s.nodes.get(&item).cloned()) else { return };
        let a = |act: &str| format!("api.node:{act}|{}|{}", n.col, n.item.clone().unwrap_or_default());
        let items: Vec<(&str, String)> = match (&n.item, n.folder) {
            (None, _) => vec![
                ("New request", a("newreq")),
                ("New folder", a("newfolder")),
                ("-", String::new()),
                ("Run collection", a("run")),
                ("Settings: auth, scripts, variables…", a("settings")),
                ("Mock its examples", a("mock")),
                ("-", String::new()),
                ("Rename…", a("rename")),
                ("Duplicate", a("dup")),
                ("Move to workspace…", a("move-ws")),
                ("Export (Postman v2.1)…", a("export")),
                ("-", String::new()),
                ("Delete", a("delete")),
            ],
            (Some(_), true) => vec![
                ("New request", a("newreq")),
                ("New folder", a("newfolder")),
                ("-", String::new()),
                ("Run folder", a("run")),
                ("Settings: auth, scripts…", a("settings")),
                ("-", String::new()),
                ("Rename…", a("rename")),
                ("Duplicate", a("dup")),
                ("Delete", a("delete")),
            ],
            (Some(_), false) => vec![
                ("Open", a("open")),
                ("Open in a new tab", a("open-new")),
                ("Copy as curl", a("curl")),
                ("-", String::new()),
                ("Rename…", a("rename")),
                ("Duplicate", a("dup")),
                ("Delete", a("delete")),
            ],
        };
        ui::context_menu(app::window(), x, y, &items);
    });
    unsafe { Rtree_view_set_drag_type(tree, cstr("api-tree").as_ptr()) };
    drop_target(tree);
    // renaming in place: double-click a request, or click the selected row again (or F2) for any row
    let rename: Rc<dyn Fn(Rid, f32, f32)> = Rc::new(|item, x, y| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            rename_inline(&n.col, n.item.as_deref(), Some((x, y)));
        }
    });
    let r2 = rename.clone();
    lively::on_event(tree, move |e| {
        if e.type_ == R_EVENT_MOUSE_DOWN && e.button == R_MOUSE_LEFT && e.clicks == 2 {
            let item = unsafe { Rtree_view_get_item_at(tree, e.local_x, e.local_y) };
            if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
                if n.item.is_some() && !n.folder {
                    let (x, y, f) = (e.x, e.y, r2.clone());
                    rt::later(0.0, move || f(item, x, y));
                    return true;
                }
            }
        }
        lively::tree_rename_event(tree, e, rename.clone())
    });
    sort::add_to_with(w("api.col.bar"), SORT_KEY, &SORT_MODES, &[(Mode::Kind, "Method")], render);
    ui::on_text_changed(w("api.tree.q"), |t| {
        st(|s| s.tree_filter = t.trim().to_lowercase());
        render();
    });
    on_combo(w("api.ws"), |i| {
        if is_filling() {
            return;
        }
        let names = workspaces();
        if let Some(n) = names.get(i as usize) {
            set_workspace(n);
        }
    });
    rt::on_arg("api.ws.menu", |_, sender| {
        menu_under(sender, &[("New workspace…", "api.wsa:new".into()), ("Rename workspace…", "api.wsa:rename".into()), ("Delete workspace…", "api.wsa:delete".into())]);
    });
    rt::on_arg("api.wsa", |act, _| {
        let act = act.to_string();
        super::defer(move || workspace_action(&act));
    });
    rt::on("api.col.new", || {
        super::defer(|| {
            if let Some(name) = crate::views::prompt("New collection", "A collection holds folders and requests.", "New collection").filter(|n| !n.trim().is_empty()) {
                let ws = st(|s| s.workspace.clone());
                let c = model::new_collection(name.trim(), &ws);
                put_collection(&c);
                render();
                super::runner::refresh_choices();
            }
        });
    });
    rt::on("api.import", || super::defer(import_file));
    rt::on("api.import.paste", || {
        let t = ui::clipboard_get();
        if t.trim().is_empty() {
            toast_error("The clipboard is empty.");
            return;
        }
        import_text(&t, "the clipboard");
    });
    rt::on_arg("api.node", |arg, _| {
        let parts: Vec<String> = arg.split('|').map(String::from).collect();
        if parts.len() < 3 {
            return;
        }
        let (act, col, item) = (parts[0].clone(), parts[1].clone(), parts[2].clone());
        super::defer(move || node_action(&act, &col, if item.is_empty() { None } else { Some(item.as_str()) }, None));
    });
}

// ---------- workspaces ----------

pub fn workspaces() -> Vec<String> {
    let mut names: Vec<String> = setting("apiWorkspaces").as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect();
    for c in collections() {
        let n = c["workspace"].as_str().unwrap_or(model::DEFAULT_WORKSPACE).to_string();
        if !names.contains(&n) {
            names.push(n);
        }
    }
    let cur = st(|s| s.workspace.clone());
    for n in [model::DEFAULT_WORKSPACE.to_string(), cur] {
        if !n.is_empty() && !names.contains(&n) {
            names.push(n);
        }
    }
    names.sort_by_key(|n| n.to_lowercase());
    names
}

pub fn render_workspaces() {
    let names = workspaces();
    let cur = st(|s| s.workspace.clone());
    let i = names.iter().position(|n| *n == cur).unwrap_or(0) as i32;
    combo_fill(w("api.ws"), &names, i);
}

fn save_workspaces(names: &[String]) {
    set_setting("apiWorkspaces", &json!(names));
}

fn set_workspace(name: &str) {
    st(|s| s.workspace = name.to_string());
    set_setting("apiWorkspace", &json!(name));
    render_workspaces();
    render();
    super::runner::refresh_choices();
}

fn workspace_action(act: &str) {
    let cur = st(|s| s.workspace.clone());
    let mut names = workspaces();
    match act {
        "new" => {
            let Some(n) = crate::views::prompt("New workspace", "Workspaces keep groups of collections apart.", "").map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else { return };
            if !names.contains(&n) {
                names.push(n.clone());
            }
            save_workspaces(&names);
            set_workspace(&n);
        }
        "rename" => {
            let Some(n) = crate::views::prompt("Rename workspace", "", &cur).map(|n| n.trim().to_string()).filter(|n| !n.is_empty() && *n != cur) else { return };
            for mut c in collections().into_iter().filter(|c| c["workspace"].as_str().unwrap_or(model::DEFAULT_WORKSPACE) == cur) {
                c["workspace"] = json!(n);
                put_collection(&c);
            }
            names.retain(|x| *x != cur);
            names.push(n.clone());
            save_workspaces(&names);
            set_workspace(&n);
        }
        "delete" => {
            let cols = ws_collections();
            let msg = if cols.is_empty() { format!("Delete the workspace \"{cur}\"?") } else { format!("Delete the workspace \"{cur}\" and its {}?", super::plural(cols.len(), "collection")) };
            if !ui::confirm(app::window(), "Delete workspace", &msg) {
                return;
            }
            for c in cols {
                app::with(|a| a.store.delete(super::COLS, c["id"].as_str().unwrap_or("")));
            }
            names.retain(|x| *x != cur);
            save_workspaces(&names);
            let next = names.first().cloned().unwrap_or_else(|| model::DEFAULT_WORKSPACE.into());
            set_workspace(&next);
        }
        _ => {}
    }
}

// ---------- the tree ----------

fn matches(item: &Value, q: &str) -> bool {
    if q.is_empty() {
        return true;
    }
    let name = item["name"].as_str().unwrap_or("").to_lowercase();
    if name.contains(q) {
        return true;
    }
    if model::is_folder(item) {
        return item["item"].as_array().into_iter().flatten().any(|x| matches(x, q));
    }
    model::url_text(&item["request"]["url"]).to_lowercase().contains(q) || item["request"]["method"].as_str().unwrap_or("").eq_ignore_ascii_case(q)
}

fn remember_expanded() {
    let nodes: Vec<(Rid, Node)> = st(|s| s.nodes.iter().map(|(k, v)| (*k, v.clone())).collect());
    for (rid, n) in nodes {
        if unsafe { Rtree_item_is_valid(rid) } == 0 {
            continue;
        }
        let key = n.item.clone().unwrap_or(n.col.clone());
        let open = unsafe { Rtree_item_is_expanded(rid) } != 0;
        st(|s| {
            if open {
                s.expanded.insert(key);
            } else {
                s.expanded.remove(&key);
            }
        });
    }
}

pub fn method_tag(m: &str) -> String {
    let m = m.to_uppercase();
    let short = match m.as_str() {
        "DELETE" => "DEL".to_string(),
        "OPTIONS" => "OPT".to_string(),
        other => other.to_string(),
    };
    format!("{short:<5}")
}

pub fn render() {
    let tree = w("api.tree");
    if tree == R_INVALID_ID {
        return;
    }
    remember_expanded();
    let order = sort::mode(SORT_KEY, &SORT_MODES);
    let used = if order == Mode::LastUsed { sort::used_map(USED_KEY) } else { HashMap::new() };
    let cols = sorted_collections(ws_collections(), order, &used);
    let q = st(|s| s.tree_filter.clone());
    let selected_key = {
        let sel = unsafe { Rtree_view_get_selected_item(tree) };
        st(|s| s.nodes.get(&sel).map(|n| n.item.clone().unwrap_or(n.col.clone())))
    };
    let active_id = editor::active_req_id();
    filling(|| unsafe {
        Rtree_view_clear_items(tree);
        st(|s| s.nodes.clear());
        let mut select = R_INVALID_ID;
        for c in &cols {
            let cid = c["id"].as_str().unwrap_or("").to_string();
            let name = model::collection_name(c);
            let any = q.is_empty() || name.to_lowercase().contains(&q) || c["item"].as_array().into_iter().flatten().any(|x| matches(x, &q));
            if !any {
                continue;
            }
            let n = model::requests_in(&c["item"]).len();
            let it = Rtree_view_add_item(tree, R_INVALID_ID, cstr(&format!("\u{f1b2}  {name}   ({n})")).as_ptr());
            st(|s| s.nodes.insert(it, Node { col: cid.clone(), item: None, folder: true }));
            let open = !q.is_empty() || st(|s| s.expanded.contains(&cid));
            Rtree_item_set_expanded(it, open as i32);
            if selected_key.as_deref() == Some(&cid) {
                select = it;
            }
            add_items(tree, it, &c["item"], &cid, &q, &selected_key, &active_id, &mut select, order, &used);
        }
        if select != R_INVALID_ID {
            Rtree_view_set_selected_item(tree, select);
        }
    });
    ui::visible(w("api.tree.empty"), cols.is_empty());
}

#[allow(clippy::too_many_arguments)]
unsafe fn add_items(tree: Rid, parent: Rid, items: &Value, col: &str, q: &str, selected: &Option<String>, active: &Option<String>, select: &mut Rid, order: Mode, used: &HashMap<String, f64>) {
    for x in sorted_level(items, order, used) {
        if !matches(x, q) && !(model::is_folder(x) && x["name"].as_str().unwrap_or("").to_lowercase().contains(q)) {
            continue;
        }
        let id = x["id"].as_str().unwrap_or("").to_string();
        let folder = model::is_folder(x);
        let label = if folder {
            format!("\u{f07b}  {}", x["name"].as_str().unwrap_or(""))
        } else {
            format!("{} {}", method_tag(x["request"]["method"].as_str().unwrap_or("GET")), x["name"].as_str().unwrap_or(""))
        };
        let it = Rtree_view_add_item(tree, parent, cstr(&label).as_ptr());
        if !folder {
            let (r, g, b) = method_color(x["request"]["method"].as_str().unwrap_or("GET"));
            Rtree_item_set_text_color(it, r, g, b, 1.0);
        }
        st(|s| s.nodes.insert(it, Node { col: col.to_string(), item: Some(id.clone()), folder }));
        if selected.as_deref() == Some(&id) || (selected.is_none() && active.as_deref() == Some(&id)) {
            *select = it;
        }
        if folder {
            let open = !q.is_empty() || st(|s| s.expanded.contains(&id));
            Rtree_item_set_expanded(it, open as i32);
            add_items(tree, it, &x["item"], col, q, selected, active, select, order, used);
        }
    }
}

/// The status colours of the theme, by method (as API tools show them).
pub fn method_color(m: &str) -> (f32, f32, f32) {
    let rgb = |h: u32| (((h >> 16) & 255) as f32 / 255.0, ((h >> 8) & 255) as f32 / 255.0, (h & 255) as f32 / 255.0);
    let dark = ui::app_is_dark();
    rgb(match (m.to_uppercase().as_str(), dark) {
        ("GET", true) => 0x34D399,
        ("GET", false) => 0x047857,
        ("POST", true) => 0xFBBF24,
        ("POST", false) => 0xB45309,
        ("PUT", true) | ("PATCH", true) => 0x6EA2FF,
        ("PUT", false) | ("PATCH", false) => 0x1D4ED8,
        ("DELETE", true) => 0xFF5470,
        ("DELETE", false) => 0xBE123C,
        (_, true) => 0xA3B2CC,
        (_, false) => 0x475569,
    })
}

// ---------- drag and drop ----------

type DropFn = Box<dyn Fn(&RDropEvent) -> bool>;
unsafe extern "C" fn drop_cb(_t: Rid, e: *const RDropEvent, d: *mut c_void) -> i32 {
    (*(d as *const DropFn))(&*e) as i32
}

fn drop_target(tree: Rid) {
    let f: DropFn = Box::new(move |e: &RDropEvent| {
        let tree = w("api.tree");
        if e.phase == R_DROP_LEAVE {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            return false;
        }
        let kind = if e.drag_type.is_null() { String::new() } else { unsafe { text(e.drag_type) } };
        // a collection file from the desktop (Postman, Insomnia, OpenAPI): imported
        if kind.is_empty() {
            if e.phase == R_DROP_DROPPED {
                let paths: Vec<String> = (0..e.path_count.max(0)).filter_map(|i| unsafe {
                    let p = *e.paths.add(i as usize);
                    (!p.is_null()).then(|| text(p))
                }).collect();
                rt::later(0.0, move || {
                    for p in paths.iter().filter(|p| lively::has_ext(p, &["json", "yaml", "yml"])) {
                        match lively::read_text(p) {
                            Ok(t) => import_text(&t, p),
                            Err(e) => toast_error(&e),
                        }
                    }
                    if !paths.iter().any(|p| lively::has_ext(p, &["json", "yaml", "yml"])) {
                        toast_error("Drop a Postman, Insomnia or OpenAPI file (.json, .yaml).");
                    }
                });
            }
            return true;
        }
        if kind != "api-tree" {
            return false;
        }
        let data = if e.text.is_null() { String::new() } else { unsafe { text(e.text) } };
        let Some(src_rid) = data.split_whitespace().next().and_then(|s| s.parse::<Rid>().ok()) else { return false };
        let Some(src) = st(|s| s.nodes.get(&src_rid).cloned()) else { return false };
        let Some(src_item) = src.item.clone() else { return false };
        let target_rid = unsafe { Rtree_view_get_item_at(tree, e.local_x, e.local_y) };
        let Some(target) = st(|s| s.nodes.get(&target_rid).cloned()) else {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            return false;
        };
        if target.item.as_deref() == Some(src_item.as_str()) {
            return false;
        }
        if e.phase == R_DROP_DROPPED {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            // dragging puts the tree in the order it was dragged to
            sort::dragged(SORT_KEY);
            super::defer(move || move_item(&src.col, &src_item, &target));
        } else {
            unsafe { Rtree_view_set_drop_highlight(tree, target_rid, 0) };
        }
        true
    });
    unsafe { Rwidget_set_drop_callback(tree, Some(drop_cb), Box::into_raw(Box::new(f)) as *mut c_void) };
}

/// Moves an item onto a target: into a folder or a collection (at its end), or before a request.
pub fn move_item(src_col: &str, item: &str, target: &Node) {
    let Some(mut from) = collection(src_col) else { return };
    let same = src_col == target.col;
    if let Some(t) = &target.item {
        if model::is_within(&from["item"], item, t) && same {
            toast_error("A folder cannot go inside itself.");
            return;
        }
    }
    let Some(moved) = model::remove(&mut from["item"], item) else { return };
    let mut to = if same { from.clone() } else { collection(&target.col).unwrap_or_else(|| from.clone()) };
    let ok = match (&target.item, target.folder) {
        (None, _) => model::insert(&mut to["item"], None, None, moved.clone()),
        (Some(f), true) => model::insert(&mut to["item"], Some(f), None, moved.clone()),
        (Some(r), false) => {
            let path = model::find_path(&to["item"], r).unwrap_or_default();
            let parent = model::ancestors(&to["item"], r).last().and_then(|p| p["id"].as_str().map(String::from));
            model::insert(&mut to["item"], parent.as_deref(), path.last().copied(), moved.clone())
        }
    };
    if !ok {
        return;
    }
    if !same {
        put_collection(&from);
    }
    put_collection(&to);
    // the open tabs of what moved now belong to the other collection
    let moved_ids: Vec<String> = {
        let mut v = vec![];
        collect_ids(&moved, &mut v);
        v
    };
    st(|s| {
        for t in s.tabs.iter_mut() {
            if moved_ids.contains(&t.req.id) {
                t.col = Some(target.col.clone());
            }
        }
    });
    if let Some(f) = &target.item {
        st(|s| s.expanded.insert(f.clone()));
    } else {
        st(|s| s.expanded.insert(target.col.clone()));
    }
    render();
}

fn collect_ids(item: &Value, out: &mut Vec<String>) {
    if let Some(id) = item["id"].as_str() {
        out.push(id.to_string());
    }
    for x in item["item"].as_array().into_iter().flatten() {
        collect_ids(x, out);
    }
}

// ---------- what the right click does ----------

/// A saved request renamed from its tab.
pub fn rename_saved(col_id: &str, item: &str, name: &str) {
    node_action("rename-to", col_id, Some(item), Some(name));
}

/// Renames a collection, folder or request in place (x, y: where; None: at the pointer).
fn rename_inline(col_id: &str, item: Option<&str>, at: Option<(f32, f32)>) {
    let Some(col) = collection(col_id) else { return };
    let old = match item {
        None => model::collection_name(&col),
        Some(i) => model::find(&col["item"], i).map(|x| model::s(&x["name"])).unwrap_or_default(),
    };
    let (c, i) = (col_id.to_string(), item.map(String::from));
    let save = move |name: String| node_action("rename-to", &c, i.as_deref(), Some(&name));
    match at {
        Some((x, y)) => lively::rename_tree_at(x, y, &old, save),
        None => lively::rename_at_pointer(&old, save),
    }
}

fn node_action(act: &str, col_id: &str, item: Option<&str>, extra: Option<&str>) {
    let Some(mut col) = collection(col_id) else { return };
    match act {
        "open" => {
            if let Some(i) = item {
                editor::open_item(col_id, i, false);
            }
        }
        "open-new" => {
            if let Some(i) = item.and_then(|i| model::find(&col["item"], i)) {
                let mut r = Req::from_item(i);
                r.id = crate::agents::uuid();
                r.name = format!("{} (copy)", r.name);
                editor::new_tab(r, None, false);
            }
        }
        "newreq" => {
            let r = Req::new("New request");
            let id = r.id.clone();
            model::insert(&mut col["item"], item, None, r.to_item());
            put_collection(&col);
            st(|s| {
                s.expanded.insert(item.unwrap_or(col_id).to_string());
            });
            render();
            editor::open_item(col_id, &id, false);
        }
        "newfolder" => {
            let Some(name) = crate::views::prompt("New folder", "", "New folder").map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else { return };
            model::insert(&mut col["item"], item, None, model::new_folder(&name));
            put_collection(&col);
            st(|s| {
                s.expanded.insert(item.unwrap_or(col_id).to_string());
            });
            render();
        }
        "rename" => rename_inline(col_id, item, None),
        "rename-to" => {
            let Some(name) = extra.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else { return };
            match item {
                None => col["info"]["name"] = json!(name),
                Some(i) => {
                    if let Some(x) = model::find_mut(&mut col["item"], i) {
                        x["name"] = json!(name);
                    }
                    st(|s| {
                        for t in s.tabs.iter_mut().filter(|t| t.req.id == i) {
                            t.req.name = name.clone();
                            if let Some(sv) = t.saved.as_mut() {
                                sv.name = name.clone();
                            }
                        }
                    });
                    editor::render_tabs();
                    editor::fill_name();
                }
            }
            put_collection(&col);
            render();
            super::runner::refresh_choices();
        }
        "dup" => match item {
            None => {
                let mut c = col.clone();
                let id = crate::agents::uuid();
                c["id"] = json!(id);
                c["info"]["_postman_id"] = json!(id);
                c["info"]["name"] = json!(format!("{} copy", model::collection_name(&col)));
                if let Some(items) = c["item"].as_array_mut() {
                    for it in items {
                        model::renew_ids(it);
                    }
                }
                put_collection(&c);
                render();
            }
            Some(i) => {
                let Some(mut copy) = model::find(&col["item"], i).cloned() else { return };
                model::renew_ids(&mut copy);
                copy["name"] = json!(format!("{} copy", model::s(&copy["name"])));
                let parent = model::ancestors(&col["item"], i).last().and_then(|p| p["id"].as_str().map(String::from));
                let at = model::find_path(&col["item"], i).and_then(|p| p.last().copied()).map(|x| x + 1);
                model::insert(&mut col["item"], parent.as_deref(), at, copy);
                put_collection(&col);
                render();
            }
        },
        "delete" => {
            // (local: Undo puts the collection back as it was)
            let what = match item {
                None => format!("Collection {}", model::collection_name(&col)),
                Some(i) => model::find(&col["item"], i).map(|x| model::s(&x["name"])).unwrap_or_default(),
            };
            let before = col.clone();
            let mut gone = vec![];
            match item {
                None => {
                    for x in col["item"].as_array().into_iter().flatten() {
                        collect_ids(x, &mut gone);
                    }
                    app::with(|a| a.store.delete(super::COLS, col_id));
                }
                Some(i) => {
                    if let Some(x) = model::remove(&mut col["item"], i) {
                        collect_ids(&x, &mut gone);
                    }
                    put_collection(&col);
                }
            }
            // open tabs of what is gone become unsaved requests
            st(|s| {
                for t in s.tabs.iter_mut().filter(|t| gone.contains(&t.req.id)) {
                    t.saved = None;
                    t.col = None;
                }
            });
            editor::render_tabs();
            render();
            super::runner::refresh_choices();
            crate::views::motion::toast_undo(&format!("{what} deleted"), move || {
                put_collection(&before);
                render();
                super::runner::refresh_choices();
                crate::views::motion::toast_ok("Restored");
            });
        }
        "run" => {
            unsafe { Rtab_view_set_active(w("api.main"), 1) };
            super::runner::choose(col_id, item);
        }
        "settings" => settings_dialog(col_id, item),
        "mock" => {
            let n = super::mocks::routes_from_collection(&col);
            unsafe { Rtab_view_set_active(w("api.main"), 3) };
            toast(&format!("{} added to the mock server.", super::plural(n, "route")));
        }
        "move-ws" => {
            let Some(ws) = crate::views::prompt("Move to workspace", "The name of a workspace (a new one is made).", "").map(|n| n.trim().to_string()).filter(|n| !n.is_empty()) else { return };
            col["workspace"] = json!(ws);
            put_collection(&col);
            render_workspaces();
            render();
            toast(&format!("Moved to {ws}."));
        }
        "export" => {
            let name = model::collection_name(&col);
            let doc = model::export_collection(&col);
            super::write_out("Export collection", &super::file_name(&format!("{name}.postman_collection"), "json"), serde_json::to_string_pretty(&doc).unwrap_or_default().as_bytes());
        }
        "curl" => {
            if let Some(i) = item.and_then(|i| model::find(&col["item"], i)) {
                let r = Req::from_item(i);
                if let Some(code) = editor::code_for(&r, Some(&col), "curl") {
                    ui::clipboard_set(&code);
                    toast("Copied as curl.");
                }
            }
        }
        _ => {}
    }
}

// ---------- import ----------

fn import_file() {
    let Some(path) = super::open_file("Import a Postman, Insomnia or OpenAPI file") else { return };
    match crate::os::fs::read_to_string(&path) {
        Ok(t) => import_text(&t, &path),
        Err(e) => toast_error(&format!("{path}: {e}")),
    }
}

pub fn import_text(t: &str, from: &str) {
    let ws = st(|s| s.workspace.clone());
    match import::import_text(t, &ws) {
        Ok(im) => {
            for c in &im.collections {
                put_collection(c);
                st(|s| s.expanded.insert(c["id"].as_str().unwrap_or("").to_string()));
            }
            for e in &im.environments {
                put_env(e);
            }
            render();
            super::side::render_env_editor();
            super::side::env_picker();
            super::runner::refresh_choices();
            let mut parts = vec![];
            if !im.collections.is_empty() {
                parts.push(super::plural(im.collections.len(), "collection"));
            }
            if !im.environments.is_empty() {
                parts.push(super::plural(im.environments.len(), "environment"));
            }
            toast(&format!("Imported {} ({}) from {from}.", parts.join(" and "), im.kind));
            // a curl command opens at once
            if im.kind == "curl" {
                if let Some(c) = im.collections.first() {
                    if let Some(r) = model::requests_in(&c["item"]).first() {
                        editor::open_item(c["id"].as_str().unwrap_or(""), r["id"].as_str().unwrap_or(""), false);
                    }
                }
            }
        }
        Err(e) => toast_error(&e),
    }
}

// ---------- collection / folder settings ----------

pub fn settings_dialog(col_id: &str, item: Option<&str>) {
    let Some(mut col) = collection(col_id) else { return };
    let target = match item {
        Some(i) => match model::find(&col["item"], i) {
            Some(x) => x.clone(),
            None => return,
        },
        None => col.clone(),
    };
    let is_col = item.is_none();
    let name = if is_col { model::collection_name(&col) } else { model::s(&target["name"]) };
    let auth = Auth::from_json(&target["auth"]);
    let (pre, test) = model::scripts(&target);
    let vars_text: String = col["variable"].as_array().into_iter().flatten().map(|v| format!("{} = {}", model::s(&v["key"]), model::s(&v["value"]))).collect::<Vec<_>>().join("\n");
    let desc = if is_col { model::s(&col["info"]["description"]) } else { model::s(&target["description"]) };
    let ed = |name: &str, text: &str, ph: &str, title: &str| {
        format!(r#"<TextEditor Slot.Title="{title}" Name="{name}" LineNumbers="true" Font="fonts/JetBrainsMono-Regular.ttf" TextSize="12" Placeholder="{}">{}</TextEditor>"#, esc(ph), esc(text))
    };
    let xml = format!(
        r#"<Border Class="dialog panel" Padding="16" Width="600">
  <VBox Spacing="10">
    <Label Text="{}" TextSize="16"/>
    <Label Class="dim" Wrap="true" TextSize="12" Text="Its auth is used by the requests inside set to &quot;Inherit&quot;. Its scripts run around every request inside, before the requests' own."/>
    <TabView Height="360">
      <ScrollBox Slot.Title="Auth"><VBox Spacing="6" Slot.Padding="0,6,8,6">
        <HBox Spacing="8"><Label Text="Type" Class="dim" Width="90" Slot.VAlign="Center"/><ComboBox Name="api.dlg.authkind" Slot.Fill="1"/></HBox>
        <VBox Name="api.dlg.auth" Spacing="6"/>
      </VBox></ScrollBox>
      {}
      {}
      {}
      <TextEditor Slot.Title="Description" Name="api.dlg.desc" Markdown="true">{}</TextEditor>
    </TabView>
    <HBox Spacing="8"><Spacer Slot.Fill="1"/><Button Text="Cancel" OnClicked="dialog.cancel"/><Button Text="Save" Style="Primary" OnClicked="dialog.ok"/></HBox>
  </VBox>
</Border>"#,
        esc(&format!("{}: {name}", if is_col { "Collection" } else { "Folder" })),
        ed("api.dlg.pre", &pre, "set header X-Trace = {{$guid}}", "Pre-request"),
        ed("api.dlg.test", &test, "assert status &lt; 500", "Tests"),
        if is_col { ed("api.dlg.vars", &vars_text, "baseUrl = https://api.example.com", "Variables") } else { String::new() },
        esc(&desc)
    );
    let content = widget_from_xml(&xml);
    let kinds: Vec<(&str, &str)> = model::AUTH_KINDS.iter().copied().filter(|(k, _)| !(is_col && *k == "inherit")).collect();
    let labels: Vec<String> = kinds.iter().map(|(_, l)| l.to_string()).collect();
    let kind_i = kinds.iter().position(|(k, _)| *k == auth.kind).unwrap_or(if is_col { 0 } else { 0 }) as i32;
    let combo = find(content, "api.dlg.authkind");
    combo_fill(combo, &labels, kind_i);
    let holder = find(content, "api.dlg.auth");
    let cur = std::rc::Rc::new(std::cell::RefCell::new(auth.clone()));
    editor::auth_form(content, holder, "api.dlg.a", &auth, None);
    {
        let cur = cur.clone();
        let kinds: Vec<String> = kinds.iter().map(|(k, _)| k.to_string()).collect();
        on_combo(combo, move |i| {
            if is_filling() {
                return;
            }
            let k = kinds.get(i as usize).cloned().unwrap_or_else(|| "noauth".into());
            let mut a = editor::read_auth(content, "api.dlg.a", &cur.borrow());
            a.kind = k;
            *cur.borrow_mut() = a.clone();
            editor::auth_form(content, holder, "api.dlg.a", &a, None);
        });
    }
    if crate::views::run_dialog_widget(content) != 1 {
        return;
    }
    let kind_now = kinds.get(combo_get_dlg(combo) as usize).map(|(k, _)| k.to_string()).unwrap_or_else(|| "noauth".into());
    let mut a = editor::read_auth(content, "api.dlg.a", &cur.borrow());
    a.kind = kind_now;
    let pre = ui::editor_text(find(content, "api.dlg.pre"));
    let test = ui::editor_text(find(content, "api.dlg.test"));
    let desc = ui::editor_text(find(content, "api.dlg.desc"));
    let apply = |t: &mut Value| {
        let aj = a.to_json();
        if aj.is_null() {
            if let Some(o) = t.as_object_mut() {
                o.remove("auth");
            }
        } else {
            t["auth"] = aj;
        }
        t["event"] = model::events(&pre, &test);
    };
    if is_col {
        apply(&mut col);
        col["info"]["description"] = json!(desc);
        let vars: Vec<Value> = ui::editor_text(find(content, "api.dlg.vars"))
            .lines()
            .filter_map(|l| {
                let l = l.trim();
                if l.is_empty() || l.starts_with('#') {
                    return None;
                }
                let (k, v) = l.split_once('=').map(|(k, v)| (k.trim(), v.trim())).unwrap_or((l, ""));
                Some(json!({"key": k, "value": v}))
            })
            .collect();
        col["variable"] = Value::Array(vars);
    } else if let Some(t) = model::find_mut(&mut col["item"], item.unwrap_or("")) {
        apply(t);
        t["description"] = json!(desc);
    }
    put_collection(&col);
    toast("Saved.");
    editor::refresh_inherited();
}

fn combo_get_dlg(c: Rid) -> i32 {
    super::combo_get(c)
}
