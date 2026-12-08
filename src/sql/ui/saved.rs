//! Saved queries and bookmarks (the Saved side tab): folders (a folder path, else the query's connection),
//! favourites shown first, open into an editor, rename / move / delete; "Save query…" from the editor; parameters
//! written `{{name}}` or `{{name:default}}` asked in one dialog before a run; and a full-text search of the query
//! history of every connection when the side search has words. Stored in the "sqlQueries" collection
//! (sqlcore::bookmarks has the record, the parameters, the folder tree and the search).
use super::kit::{self, Step};
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sql as menu;
use crate::views::sql::sqlcore::bookmarks::{self, Bookmark, Folder, Found, COLLECTION};
use crate::views::sql::sqlcore::{dialect, records, Kind};
use crate::views::sort::{self, Mode};
use raven::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone)]
enum NodeRef {
    /// its path ("Reports/Monthly", "@<connection id>"; "" for the favourites)
    Folder(String),
    Query(String),
}

use crate::views::tools::tools_core::lively;
/// The order the user dragged the saved queries to (ids).
const ORDER: &str = "sqlQueryOrder";
const DRAG: &str = "sql-saved";
/// The sort dropdown of the Saved tab (src/views/sort.rs): dragging a query switches it to Manual.
const SORT_KEY: &str = "sql.saved";
const SORT_MODES: [Mode; 6] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Manual];

/// The folder tree of `list` in the order of the dropdown (favourites first in each folder).
fn ordered_tree(list: &[Bookmark]) -> Vec<Folder> {
    let mut folders = bookmarks::tree_in_order(list, &conn_name, &lively::order(ORDER));
    let mode = sort::mode(SORT_KEY, &SORT_MODES);
    if mode == Mode::Manual {
        return folders;
    }
    let rank = ranks(list, mode);
    fn resort(f: &mut Folder, list: &[Bookmark], rank: &[usize]) {
        f.items.sort_by_key(|&i| (!list[i].favorite, rank[i]));
        for c in f.folders.iter_mut() {
            resort(c, list, rank);
        }
    }
    for f in folders.iter_mut() {
        resort(f, list, &rank);
    }
    folders
}

/// The place of each query of `list` in the order `mode`.
fn ranks(list: &[Bookmark], mode: Mode) -> Vec<usize> {
    let mut idx: Vec<usize> = (0..list.len()).collect();
    let keys = sort::Keys::new(|&i: &usize| list[i].name.clone())
        .used(|&i: &usize| Some(list[i].last_used as f64).filter(|t| *t > 0.0))
        .created(|&i: &usize| sort::time_of(&serde_json::json!(list[i].created_at)))
        .manual(ORDER, |&i: &usize| list[i].id.clone());
    sort::apply(&mut idx, mode, &keys);
    let mut rank = vec![0; list.len()];
    for (r, i) in idx.into_iter().enumerate() {
        rank[i] = r;
    }
    rank
}

#[derive(Default)]
struct State {
    host: Option<Rid>,
    filter: String,
    nodes: HashMap<Rid, NodeRef>,
    selected: Option<String>,
    found: Vec<Found>,
    search_seq: u64,
    /// the values last given to each parameter
    values: HashMap<String, String>,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State::default());
}

fn st<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

fn all() -> Vec<Bookmark> {
    app::with(|a| a.store.items(COLLECTION)).iter().map(Bookmark::from_json).filter(|b| !b.id.is_empty()).collect()
}

fn get(id: &str) -> Option<Bookmark> {
    all().into_iter().find(|b| b.id == id)
}

fn put(b: &Bookmark) {
    app::with(|a| a.store.put(COLLECTION, &b.id, &b.to_json()));
}

fn conn_name(id: Option<&str>) -> String {
    match id.and_then(menu::conn) {
        Some(c) => c.name,
        None if id.is_some() => "Removed connection".into(),
        None => "Any connection".into(),
    }
}

/// Builds the Saved side tab into `host` (once, when the menu is built).
pub fn build(host: Rid) {
    if host == R_INVALID_ID || st(|s| s.host.is_some()) {
        return;
    }
    st(|s| s.host = Some(host));
    let bar = ui::add_xml(
        host,
        r#"<WrapBox Spacing="4">
  <Button Text="+ Save query…" Style="Primary" Tooltip="Save the selection or the text of the open editor as a query" OnClicked="sqls.new"/>
  <Button Text="Open" Tooltip="Open the query in a new editor (double-click does too)" OnClicked="sqls.open"/>
  <Button Text="★" Tooltip="Favourite: shown first" OnClicked="sqls.star"/>
  <Button Text="Rename…" Tooltip="Rename (F2, or click the selected query again)" OnClicked="sqls.rename"/>
  <Button Text="Move…" Tooltip="Put the query in another folder" OnClicked="sqls.move"/>
  <Button Text="Delete" Class="danger" Tooltip="Delete the saved query (Undo brings it back)" OnClicked="sqls.delete"/>
</WrapBox>"#,
    );
    sort::add_to(bar, SORT_KEY, &SORT_MODES, refresh);
    ui::add_xml(host, r#"<TreeView Name="sqls.tree" Slot.Fill="1"/>"#);
    ui::add_xml(host, r#"<Label Name="sqls.empty" Class="muted" Wrap="true" Text=""/>"#);
    ui::add_xml(
        host,
        r#"<VBox Name="sqls.histbox" Spacing="4" Slot.Fill="1" Visibility="Collapsed">
  <Label Name="sqls.histhead" Class="dim" Text="In the history of every connection" Wrap="true"/>
  <ListView Name="sqls.hist" Slot.Fill="1"/>
</VBox>"#,
    );
    let tree = find(host, "sqls.tree");
    // drag a query onto another (it goes before it) or onto a folder (it moves there); click the selected query
    // again, or F2, to rename it in place
    unsafe { Rtree_view_set_drag_type(tree, cstr(DRAG).as_ptr()) };
    let rename_at: Rc<dyn Fn(Rid, f32, f32)> = Rc::new(|item, x, y| {
        if let Some(NodeRef::Query(id)) = st(|s| s.nodes.get(&item).cloned()) {
            rename_inline(&id, x, y);
        }
    });
    lively::on_event(tree, move |e| lively::tree_rename_event(tree, e, rename_at.clone()));
    let drop = move |e: &RDropEvent| -> bool {
        let src = unsafe { Rtree_view_get_selected_item(tree) };
        let Some(NodeRef::Query(id)) = st(|s| s.nodes.get(&src).cloned()) else { return false };
        let target = unsafe { Rtree_view_get_item_at(tree, e.local_x, e.local_y) };
        let Some(t) = st(|s| s.nodes.get(&target).cloned()) else {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            return false;
        };
        if matches!(&t, NodeRef::Query(q) if *q == id) || matches!(&t, NodeRef::Folder(p) if p.is_empty()) {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            return false;
        }
        if e.phase == R_DROP_DROPPED {
            unsafe { Rtree_view_set_drop_highlight(tree, R_INVALID_ID, 0) };
            rt::later(0.0, move || dropped(&id, &t));
        } else {
            unsafe { Rtree_view_set_drop_highlight(tree, target, 0) };
        }
        true
    };
    on_drop(tree, drop);
    ui::on_tree_select(tree, |item| {
        if let Some(NodeRef::Query(id)) = st(|s| s.nodes.get(&item).cloned()) {
            st(|s| s.selected = Some(id));
        }
    });
    ui::on_tree_activate(tree, |item| {
        if let Some(NodeRef::Query(id)) = st(|s| s.nodes.get(&item).cloned()) {
            open(&id);
        }
    });
    ui::on_tree_context(tree, |item, x, y| {
        let Some(NodeRef::Query(id)) = st(|s| s.nodes.get(&item).cloned()) else { return };
        st(|s| s.selected = Some(id.clone()));
        let fav = get(&id).is_some_and(|b| b.favorite);
        let (a, b, c, d, e, f) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
        kit::menu_at(
            x,
            y,
            vec![
                kit::item("Open in a new editor", move || open(&a)),
                kit::item("Copy the SQL", move || {
                    if let Some(q) = get(&b) {
                        ui::clipboard_set(&q.sql);
                    }
                }),
                kit::sep(),
                kit::item(if fav { "Remove from favourites" } else { "Add to favourites" }, move || star(&c)),
                kit::item("Rename (F2)", move || rename_inline(&d, x, y)),
                kit::item("Move to folder…", move || move_to(&e)),
                kit::sep(),
                kit::item("Delete", move || delete(&f)),
            ],
        );
    });
    crate::views::on_list_activate(find(host, "sqls.hist"), |i| {
        let f = st(|s| s.found.get(i as usize).cloned());
        if let Some(f) = f {
            let sql = format!("{};", f.entry.sql.trim_end().trim_end_matches(';'));
            let conn = menu::conn(&f.conn_id).map(|c| c.id);
            menu::open_editor(conn, Some(f.entry.db).filter(|d| !d.is_empty()), &sql, None, None);
        }
    });
    let selected = || st(|s| s.selected.clone());
    rt::on("sqls.new", || {
        // the selection or the text of the active editor
        let (conn, sql) = active_sql();
        save_query(conn, &sql);
    });
    rt::on("sqls.open", move || match selected() {
        Some(id) => open(&id),
        None => crate::views::toast("Pick a saved query first."),
    });
    rt::on("sqls.star", move || {
        if let Some(id) = selected() {
            star(&id);
        }
    });
    rt::on("sqls.rename", move || {
        if let Some(id) = selected() {
            rename(&id);
        }
    });
    rt::on("sqls.move", move || {
        if let Some(id) = selected() {
            move_to(&id);
        }
    });
    rt::on("sqls.delete", move || {
        if let Some(id) = selected() {
            delete(&id);
        }
    });
}

/// The connection and the SQL of the editor tab in front (its selection, else its text).
fn active_sql() -> (Option<String>, String) {
    match super::editor::active_editor() {
        Some(e) => (super::Tab::conn_id(&*e), e.selection_or_text()),
        None => (menu::current_conn(), String::new()),
    }
}

/// The Saved side tab is shown (again) or the side filter changed.
pub fn render(filter: &str) {
    let Some(host) = st(|s| s.host) else { return };
    st(|s| s.filter = filter.to_string());
    let words = bookmarks::words(filter);
    let list: Vec<Bookmark> = all();
    let shown: Vec<Bookmark> = list.iter().filter(|b| bookmarks::matches(b, &words)).cloned().collect();
    let tree = find(host, "sqls.tree");
    unsafe { Rtree_view_clear_items(tree) };
    let mut nodes = HashMap::new();
    let selected = st(|s| s.selected.clone());
    let filtering = !words.is_empty();
    let mut sel_item = R_INVALID_ID;
    let add_query = |nodes: &mut HashMap<Rid, NodeRef>, parent: Rid, b: &Bookmark, with_place: bool, sel: &mut Rid| {
        let label = format!("{}{}{}", if b.favorite { "★ " } else { "" }, b.name, if with_place { format!("  · {}", if b.folder.is_empty() { conn_name(b.conn_id.as_deref()) } else { b.folder.clone() }) } else { String::new() });
        let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&label).as_ptr()) };
        nodes.insert(item, NodeRef::Query(b.id.clone()));
        if selected.as_deref() == Some(b.id.as_str()) {
            *sel = item;
        }
    };
    // favourites first, in a group of their own
    let favs: Vec<&Bookmark> = shown.iter().filter(|b| b.favorite).collect();
    if !favs.is_empty() {
        let g = unsafe { Rtree_view_add_item(tree, R_INVALID_ID, cstr(&format!("★ Favourites ({})", favs.len())).as_ptr()) };
        nodes.insert(g, NodeRef::Folder(String::new()));
        let mut favs = favs;
        let mode = sort::mode(SORT_KEY, &SORT_MODES);
        if mode == Mode::Manual {
            favs.sort_by_key(|b| b.name.to_lowercase());
        } else {
            let all: Vec<Bookmark> = favs.iter().map(|b| (*b).clone()).collect();
            let rank = ranks(&all, mode);
            let mut idx: Vec<usize> = (0..favs.len()).collect();
            idx.sort_by_key(|&i| rank[i]);
            let sorted: Vec<&Bookmark> = idx.into_iter().map(|i| favs[i]).collect();
            favs = sorted;
        }
        for b in favs {
            add_query(&mut nodes, g, b, true, &mut sel_item);
        }
        unsafe { Rtree_item_set_expanded(g, 1) };
    }
    fn walk(tree: Rid, parent: Rid, f: &Folder, shown: &[Bookmark], nodes: &mut HashMap<Rid, NodeRef>, add: &dyn Fn(&mut HashMap<Rid, NodeRef>, Rid, &Bookmark, &mut Rid), sel: &mut Rid) {
        let count = count(f);
        let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&format!("{}  ({count})", f.name)).as_ptr()) };
        nodes.insert(item, NodeRef::Folder(f.path.clone()));
        for c in &f.folders {
            walk(tree, item, c, shown, nodes, add, sel);
        }
        for &i in &f.items {
            add(nodes, item, &shown[i], sel);
        }
        unsafe { Rtree_item_set_expanded(item, 1) };
    }
    fn count(f: &Folder) -> usize {
        f.items.len() + f.folders.iter().map(count).sum::<usize>()
    }
    let folders = ordered_tree(&shown);
    let add = |nodes: &mut HashMap<Rid, NodeRef>, parent: Rid, b: &Bookmark, sel: &mut Rid| add_query(nodes, parent, b, false, sel);
    for f in &folders {
        walk(tree, R_INVALID_ID, f, &shown, &mut nodes, &add, &mut sel_item);
    }
    st(|s| s.nodes = nodes);
    if sel_item != R_INVALID_ID {
        unsafe { Rtree_view_set_selected_item(tree, sel_item) };
    }
    let empty = find(host, "sqls.empty");
    ui::set_text(
        empty,
        if list.is_empty() {
            "No saved queries yet. In an editor, click Save query… (or + Save query… here). Write {{name}} in a query for a value asked before each run."
        } else if filtering && shown.is_empty() {
            "No saved query matches."
        } else {
            ""
        },
    );
    ui::visible(empty, list.is_empty() || (filtering && shown.is_empty()));
    search_history(filter);
}

/// The history of every connection, searched for the words of the filter (on a thread).
fn search_history(filter: &str) {
    let Some(host) = st(|s| s.host) else { return };
    let words = bookmarks::words(filter);
    let box_ = find(host, "sqls.histbox");
    ui::visible(box_, !words.is_empty());
    let seq = st(|s| {
        s.search_seq += 1;
        s.search_seq
    });
    if words.is_empty() {
        st(|s| s.found.clear());
        return;
    }
    let f = filter.to_string();
    kit::bg(
        move || bookmarks::search_history(&f),
        move |r| {
            if st(|s| s.search_seq) != seq {
                return;
            }
            let Some(host) = st(|s| s.host) else { return };
            let lv = find(host, "sqls.hist");
            unsafe { Rlist_view_clear_items(lv) };
            let found = r.unwrap_or_default();
            for x in &found {
                let h = &x.entry;
                let line = format!("{}{}   {} · {} · {}", if h.ok { "" } else { "✗ " }, kit::one_line(&h.sql, 110), conn_name(Some(&x.conn_id)), records::when(h.at), if h.ok { "ok" } else { "failed" });
                unsafe { Rlist_view_add_item(lv, cstr(&line).as_ptr()) };
            }
            ui::set_text(
                find(host, "sqls.histhead"),
                &if found.is_empty() {
                    "Nothing in the history of any connection matches.".to_string()
                } else {
                    format!("In the history of every connection: {}{} (double-click opens one in an editor)", kit::plural(found.len(), "statement", "statements"), if found.len() >= 200 { ", the newest 200" } else { "" })
                },
            );
            st(|s| s.found = found);
        },
    );
}

fn refresh() {
    let f = st(|s| s.filter.clone());
    render(&f);
}

fn open(id: &str) {
    let Some(mut b) = get(id) else { return };
    // "Last used" of the sort dropdown
    b.last_used = sort::now_ms();
    put(&b);
    let conn = b.conn_id.clone().filter(|c| menu::conn(c).is_some());
    menu::open_editor(conn, None, &b.sql, Some(b.name.clone()), None);
}

fn star(id: &str) {
    let Some(mut b) = get(id) else { return };
    b.favorite = !b.favorite;
    b.updated_at = records::now_iso();
    put(&b);
    refresh();
}

fn rename(id: &str) {
    let Some(b) = get(id) else { return };
    let body = format!(r#"<TextInput Name="sqls.name" Text="{}" Placeholder="Name"/>"#, esc(&b.name));
    let b2 = b.clone();
    kit::dialog(
        "Rename saved query",
        420,
        &body,
        &[("ok", "Rename", "primary")],
        "Cancel",
        |c| unsafe { Rwidget_focus(find(c, "sqls.name")) },
        move |_, c| match bookmarks::check_name(&kit::text_of(c, "sqls.name")) {
            Ok(n) => {
                let mut b = b2.clone();
                b.name = n;
                b.updated_at = records::now_iso();
                put(&b);
                Step::Close(1)
            }
            Err(e) => Step::Stay(Some(e)),
        },
    );
    refresh();
}

/// A folder field: a text input and the folders already used to pick from.
fn folder_field(current: &str) -> String {
    let used = bookmarks::folders(&all());
    let mut items: Vec<&str> = vec!["Existing folders…"];
    items.extend(used.iter().map(|s| s.as_str()));
    kit::field(
        "Folder (a/b for a subfolder; empty: under the connection)",
        &format!(r#"<VBox Spacing="4"><TextInput Name="sqls.folder" Text="{}" Placeholder="e.g. Reports/Monthly"/>{}</VBox>"#, esc(current), if used.is_empty() { String::new() } else { kit::combo_xml("sqls.folders", &items, 0, "") }),
    )
}

/// Copies the folder picked in the list into the text input.
fn folder_setup(c: Rid) {
    let combo = find(c, "sqls.folders");
    if combo == R_INVALID_ID {
        return;
    }
    let used = bookmarks::folders(&all());
    kit::on_combo(combo, move |i| {
        if i > 0 {
            if let Some(f) = used.get(i as usize - 1) {
                kit::set_text_of(c, "sqls.folder", f);
            }
        }
    });
}

fn move_to(id: &str) {
    let Some(b) = get(id) else { return };
    let body = folder_field(&b.folder);
    let b2 = b.clone();
    kit::dialog("Move saved query", 440, &body, &[("ok", "Move", "primary")], "Cancel", folder_setup, move |_, c| {
        let mut b = b2.clone();
        b.folder = bookmarks::clean_folder(&kit::text_of(c, "sqls.folder"));
        b.updated_at = records::now_iso();
        put(&b);
        Step::Close(1)
    });
    refresh();
}

/// Deletes a saved query; Undo puts it back.
fn delete(id: &str) {
    let Some(b) = get(id) else { return };
    st(|s| {
        if s.selected.as_deref() == Some(id) {
            s.selected = None;
        }
    });
    crate::views::motion::delete_with_undo(COLLECTION, id, &format!("Saved query {}", b.name), refresh);
}

/// Renames in place (a field over the row at x, y).
fn rename_inline(id: &str, x: f32, y: f32) {
    let Some(b) = get(id) else { return };
    let id = id.to_string();
    lively::rename_tree_at(x, y, &b.name, move |name| match bookmarks::check_name(&name) {
        Ok(n) => {
            let Some(mut b) = get(&id) else { return };
            b.name = n;
            b.updated_at = records::now_iso();
            put(&b);
            refresh();
        }
        Err(e) => crate::views::toast_error(&e),
    });
}

/// A query dragged onto a row: before another query (and into its folder), or into a folder.
fn dropped(id: &str, target: &NodeRef) {
    let Some(mut b) = get(id) else { return };
    let before = match target {
        NodeRef::Query(t) => {
            let Some(tb) = get(t) else { return };
            if tb.folder != b.folder || (tb.folder.is_empty() && tb.conn_id != b.conn_id) {
                b.folder = tb.folder.clone();
                if tb.folder.is_empty() {
                    b.conn_id = tb.conn_id.clone();
                }
            }
            Some(t.clone())
        }
        NodeRef::Folder(path) => {
            match path.strip_prefix('@') {
                Some(conn) => {
                    b.folder = String::new();
                    b.conn_id = Some(conn.to_string()).filter(|c| !c.is_empty());
                }
                None => b.folder = path.clone(),
            }
            None
        }
    };
    b.updated_at = records::now_iso();
    put(&b);
    // the order: every query as the tree shows it, this one moved
    let shown: Vec<String> = {
        let list = all();
        let folders = ordered_tree(&list);
        fn walk(f: &Folder, list: &[Bookmark], out: &mut Vec<String>) {
            for c in &f.folders {
                walk(c, list, out);
            }
            out.extend(f.items.iter().map(|&i| list[i].id.clone()));
        }
        let mut out = Vec::new();
        for f in &folders {
            walk(f, &list, &mut out);
        }
        out
    };
    // dragging sorts the queries by hand from now on (the order shown is the start)
    sort::dragged(SORT_KEY);
    lively::save_move(ORDER, &shown, id, before.as_deref());
    st(|s| s.selected = Some(id.to_string()));
    refresh();
}

type DropFn = Box<dyn Fn(&RDropEvent) -> bool>;
unsafe extern "C" fn drop_cb(_t: Rid, e: *const RDropEvent, d: *mut std::ffi::c_void) -> i32 {
    let e = &*e;
    if e.drag_type.is_null() || text(e.drag_type) != DRAG {
        return 0;
    }
    (*(d as *const DropFn))(e) as i32
}
fn on_drop(tree: Rid, f: impl Fn(&RDropEvent) -> bool + 'static) {
    unsafe { Rwidget_set_drop_callback(tree, Some(drop_cb), Box::into_raw(Box::new(Box::new(f) as DropFn)) as *mut std::ffi::c_void) };
}

/// Saves a query (from an editor) as a bookmark: asks for its name, folder, connection and favourite.
pub fn save_query(conn: Option<String>, sql: &str) {
    if sql.trim().is_empty() {
        return crate::views::toast_error("Nothing to save: the editor is empty.");
    }
    let conns = menu::conns();
    let mut names: Vec<String> = vec!["Any connection".into()];
    names.extend(conns.iter().map(|c| c.name.clone()));
    let at = conn.as_ref().and_then(|c| conns.iter().position(|x| &x.id == c)).map(|i| i + 1).unwrap_or(0);
    let first_line = sql.lines().map(|l| l.trim()).find(|l| !l.is_empty() && !l.starts_with("--")).unwrap_or("");
    let params = bookmarks::params(sql);
    let body = format!(
        r#"{}{}{}<Checkbox Name="sqls.fav" Text="Favourite (shown first)"/>
<TextEditor Name="sqls.sql" Language="SQL" ReadOnly="true" Height="140" LineNumbers="false" Wrap="true"/>
<Label Class="muted" Wrap="true" Text="{}"/>"#,
        kit::field("Name", r#"<TextInput Name="sqls.name" Placeholder="e.g. Orders of a customer"/>"#),
        folder_field(""),
        kit::field("Connection", &kit::combo_xml("sqls.conn", &names.iter().map(|s| s.as_str()).collect::<Vec<_>>(), at, "")),
        esc(&if params.is_empty() {
            "Tip: write {{name}} or {{name:default}} where a value should be asked before each run.".to_string()
        } else {
            format!("Asked before each run: {}.", params.iter().map(|p| p.name.clone()).collect::<Vec<_>>().join(", "))
        })
    );
    let sql2 = sql.to_string();
    let suggestion = kit::one_line(first_line, 60);
    let r = kit::dialog(
        "Save query",
        520,
        &body,
        &[("save", "Save", "primary")],
        "Cancel",
        |c| unsafe {
            Rtext_editor_set_text(find(c, "sqls.sql"), cstr(&sql2).as_ptr());
            ui::set_input_text(find(c, "sqls.name"), &suggestion);
            Rwidget_focus(find(c, "sqls.name"));
            folder_setup(c);
        },
        {
            let sql = sql.to_string();
            move |_, c| {
                let name = match bookmarks::check_name(&kit::text_of(c, "sqls.name")) {
                    Ok(n) => n,
                    Err(e) => return Step::Stay(Some(e)),
                };
                let i = kit::combo(c, "sqls.conn");
                let conn = if i > 0 { conns.get(i as usize - 1).map(|c| c.id.clone()) } else { None };
                let mut b = Bookmark::new(&name, &kit::text_of(c, "sqls.folder"), conn, &sql);
                b.favorite = kit::checked(c, "sqls.fav");
                put(&b);
                st(|s| s.selected = Some(b.id.clone()));
                Step::Close(1)
            }
        },
    );
    if r == 1 {
        crate::views::toast("Query saved (Saved tab)");
        refresh();
    }
}

/// The values of a query's {{parameters}}, asked in one dialog (the last values given come back). None when
/// cancelled; empty when the query has no parameters.
pub fn ask_values(sql: &str) -> Option<HashMap<String, String>> {
    let params = bookmarks::params(sql);
    if params.is_empty() {
        return Some(HashMap::new());
    }
    let last = st(|s| s.values.clone());
    let mut body = String::new();
    for (i, p) in params.iter().enumerate() {
        let value = last.get(&p.name).cloned().or(p.default.clone()).unwrap_or_default();
        body.push_str(&kit::field(&p.name, &format!(r#"<TextInput Name="sqlp.v{i}" Text="{}" Placeholder="{}"/>"#, esc(&value), esc(&p.default.clone().map(|d| format!("default: {d}")).unwrap_or_default()))));
    }
    body.push_str(r#"<Label Class="muted" Wrap="true" Text="Numbers go in as they are, other values as quoted text (inside a quoted text of the query: as they are typed). The statement that runs is shown in the Output tab."/>"#);
    let out: Rc<RefCell<Option<HashMap<String, String>>>> = Rc::new(RefCell::new(None));
    let o2 = out.clone();
    let p2 = params.clone();
    kit::dialog(
        &format!("Values for {}", if params.len() == 1 { "the parameter".to_string() } else { format!("{} parameters", params.len()) }),
        460,
        &body,
        &[("run", "Run", "primary")],
        "Cancel",
        |c| unsafe { Rwidget_focus(find(c, "sqlp.v0")) },
        move |_, c| {
            let values: HashMap<String, String> = p2.iter().enumerate().map(|(i, p)| (p.name.clone(), kit::text_of(c, &format!("sqlp.v{i}")))).collect();
            *o2.borrow_mut() = Some(values);
            Step::Close(1)
        },
    );
    let values = out.borrow_mut().take()?;
    st(|s| s.values.extend(values.clone()));
    Some(values)
}

/// The values written into the SQL with the quoting of the dialect.
pub fn fill(sql: &str, values: &HashMap<String, String>, kind: Kind) -> String {
    let d = dialect::dialect(kind);
    bookmarks::substitute(sql, values, &|v| d.str_lit(v))
}

/// ask_values and fill in one: the SQL to run, None when cancelled.
pub fn ask_params(sql: &str, kind: Kind) -> Option<String> {
    let values = ask_values(sql)?;
    Some(if values.is_empty() { sql.to_string() } else { fill(sql, &values, kind) })
}

/// Headless self-test (sqlui::selftest): the Saved tab with an item, the save, rename, move and parameter
/// dialogs, and a history search, against the throwaway SQLite connection. Leaves nothing behind.
pub fn selftest(conn: &str) {
    let clean = || {
        for b in all().into_iter().filter(|b| b.name.starts_with("Selftest ")) {
            app::with(|a| a.store.delete(COLLECTION, &b.id));
        }
    };
    clean();
    let mut b = Bookmark::new("Selftest customers", "Selftest/Sub", Some(conn.to_string()), "SELECT * FROM customers WHERE id = {{id:1}} AND name <> {{name}}");
    b.favorite = true;
    put(&b);
    let plain = Bookmark::new("Selftest plain", "", Some(conn.to_string()), "SELECT 1");
    put(&plain);
    render("");
    st(|s| s.selected = Some(b.id.clone()));
    render("selftest");
    // the history search with words that the self-test ran
    search_history("select customers");
    let pause = |s: f64| kit::wait(move || std::thread::sleep(std::time::Duration::from_secs_f64(s)));
    pause(0.3);
    let found = st(|s| s.found.len());
    rename(&b.id);
    move_to(&b.id);
    save_query(Some(conn.to_string()), "SELECT {{x}}");
    let asked = ask_params(&b.sql, Kind::Sqlite);
    open(&b.id);
    pause(0.1);
    if let Some(t) = menu::find_tab(|t| t.kind() == "sql" && t.title() == "Selftest customers") {
        menu::remove_tab(&t.id());
    }
    let subst = fill(&b.sql, &HashMap::from([("name".to_string(), "O'Neil".to_string())]), Kind::Sqlite);
    println!("sql selftest saved: {} saved, history search found {found}, params dialog {}, {subst}", all().iter().filter(|x| x.name.starts_with("Selftest")).count(), if asked.is_none() { "closed" } else { "ran" });
    clean();
    render("");
}
