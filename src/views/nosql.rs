//! The Redis & MongoDB menu: saved connections (the "nosqlConnections" collection) with their databases on the
//! left, and the connection in use on the right in four tabs - a browser (Redis keys by SCAN in a namespace tree
//! with their values; MongoDB collections with their documents and indexes), a console (Redis commands, MongoDB
//! shell queries), a server monitor and import / export. The engine (clients, protocols, tunnels, parsers) is in
//! src/nosql/, the tabs in src/nosql/ui/.
#[allow(unused_imports)]
use crate::os::NxPath;
#[path = "../nosql/mod.rs"]
pub mod nscore;
#[path = "../nosql/ui/mod.rs"]
pub mod nsui;

use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use crate::views::sql::sqlcore::tunnel::SshServer;
use crate::views::sql::sqlui::kit::{self, Step};
use nscore::manager::{self, Live, Opening};
use nscore::records::{self, ConnInput, Kind, NoConn};
use raven::*;
use serde_json::{json, Value as J};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use crate::views::tools::tools_core::lively;
use std::sync::Arc;

/// What a row of the tree stands for.
#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Conn(String),
    RedisDb(String, u32),
    MongoDb(String, String),
    Coll(String, String, String),
    Note(String),
}

#[derive(Clone, Debug, Default)]
pub struct CollInfo {
    pub name: String,
    pub kind: String,
    pub count: Option<i64>,
}

#[derive(Default)]
struct State {
    built: bool,
    visible: bool,
    conns: Vec<NoConn>,
    current: Option<String>,
    nodes: HashMap<Rid, Node>,
    /// tree rows the user opened ("d|id|db") or closed ("closed|id")
    open: HashSet<String>,
    filter: String,
    /// Redis: (databases, keys per database)
    redis_dbs: HashMap<String, (u32, Vec<(u32, i64)>)>,
    /// MongoDB: (name, size) of the databases
    mongo_dbs: HashMap<String, Vec<(String, i64)>>,
    /// "id|db" → its collections
    colls: HashMap<String, Vec<CollInfo>>,
    loading: HashSet<String>,
    errors: HashMap<String, String>,
    /// the database picked per connection (Redis index / MongoDB name) and the MongoDB collection
    redis_db: HashMap<String, u32>,
    mongo_sel: HashMap<String, (String, Option<String>)>,
    /// what the tabs were built for (connection id, connected)
    tabs_for: Option<(String, bool)>,
    side: bool,
    narrow: bool,
    drawer: bool,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { side: true, ..Default::default() });
}

fn st<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

fn w(name: &str) -> Rid {
    kit::w(name)
}

pub fn toast(t: &str) {
    crate::views::toast(t);
}

pub fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

// ---------- what the tabs use ----------

pub fn conn(id: &str) -> Option<NoConn> {
    st(|s| s.conns.iter().find(|c| c.id == id).cloned())
}

/// The connection shown on the right.
pub fn current() -> Option<NoConn> {
    st(|s| s.current.clone().and_then(|id| s.conns.iter().find(|c| c.id == id).cloned()))
}

pub fn live(id: &str) -> Option<Arc<Live>> {
    manager::live(id).ok()
}

/// The Redis database picked for a connection (the saved one at first).
pub fn redis_db(id: &str) -> u32 {
    if let Some(d) = st(|s| s.redis_db.get(id).copied()) {
        return d;
    }
    conn(id).and_then(|c| c.redis_cfg("").ok()).map(|c| c.db).unwrap_or(0)
}

/// The Redis databases (count, keys per database) when loaded.
pub fn redis_dbs(id: &str) -> Option<(u32, Vec<(u32, i64)>)> {
    st(|s| s.redis_dbs.get(id).cloned())
}

/// The MongoDB database and collection picked.
pub fn mongo_sel(id: &str) -> (String, Option<String>) {
    if let Some(x) = st(|s| s.mongo_sel.get(id).cloned()) {
        return x;
    }
    (live(id).map(|l| l.default_db()).unwrap_or_else(|| "test".into()), None)
}

pub fn mongo_dbs(id: &str) -> Vec<String> {
    st(|s| s.mongo_dbs.get(id).map(|d| d.iter().map(|x| x.0.clone()).collect()).unwrap_or_default())
}

pub fn collections(id: &str, db: &str) -> Option<Vec<CollInfo>> {
    st(|s| s.colls.get(&format!("{id}|{db}")).cloned())
}

/// Picks a Redis database (the browser follows).
pub fn select_redis_db(id: &str, db: u32) {
    st(|s| s.redis_db.insert(id.to_string(), db));
    render_tree();
    nsui::selection_changed();
}

/// Picks a MongoDB database / collection (the browser follows).
pub fn select_mongo(id: &str, db: &str, coll: Option<&str>) {
    st(|s| {
        s.mongo_sel.insert(id.to_string(), (db.to_string(), coll.map(String::from)));
        s.open.insert(format!("d|{id}|{db}"));
    });
    if collections(id, db).is_none() {
        load_collections(id, db);
    }
    render_tree();
    nsui::selection_changed();
}

/// Reads the databases (and the open database's collections) of a connection again.
pub fn reload(id: &str) {
    st(|s| {
        s.redis_dbs.remove(id);
        s.mongo_dbs.remove(id);
        let prefix = format!("{id}|");
        s.colls.retain(|k, _| !k.starts_with(&prefix));
    });
    load_databases(id);
    if conn(id).is_some_and(|c| c.kind == Kind::Mongo) {
        let (db, _) = mongo_sel(id);
        load_collections(id, &db);
    }
}

/// The collections of a database changed (created, dropped, imported).
pub fn reload_collections(id: &str, db: &str) {
    st(|s| s.colls.remove(&format!("{id}|{db}")));
    load_collections(id, db);
}

/// Runs `work` on a thread with the live connection, then `done` on the UI thread.
pub fn with_live<T: Send + 'static>(id: &str, work: impl FnOnce(Arc<Live>) -> nscore::Res<T> + Send + 'static, done: impl FnOnce(nscore::Res<T>) + 'static) {
    let Some(l) = live(id) else {
        done(Err(nscore::Error::new(404, "Not connected.")));
        return;
    };
    kit::bg(move || work(l), done);
}

/// A connection problem shows in the header.
pub fn note_error(id: &str, e: &nscore::Error) {
    if e.status == 502 {
        st(|s| s.errors.insert(id.to_string(), e.message.clone()));
        render_header();
    }
}

/// Before a change on a production connection: a question. False: the user said no (or it is read-only).
pub fn may_write(id: &str, what: &str) -> bool {
    let Some(c) = conn(id) else { return false };
    if c.read_only {
        toast_error("This connection is read-only (Edit the connection to change that).");
        return false;
    }
    if c.is_prod() {
        return kit::confirm_action("Production", &format!("{} is marked as production.\n\n{what}\n\nGo ahead?", c.name), "Go ahead", true);
    }
    true
}

// ---------- the page ----------

pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        build(host);
    }
    st(|s| s.visible = true);
    load_conns();
    render_all();
    nsui::shown();
}

/// The main action of the top bar: a new connection.
pub fn action() {
    connection_dialog(None);
}

pub fn visible() -> bool {
    st(|s| s.visible) && app::with(|a| a.view == "nosql")
}

fn build(host: Rid) {
    kit::init();
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("nosql.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| s.built = true);
    nsui::init();
    rt::on("nosql.add", || connection_dialog(None));
    rt::on("nosql.connect", || {
        if let Some(c) = current() {
            connect(&c.id);
        }
    });
    rt::on("nosql.disconnect", || {
        if let Some(c) = current() {
            disconnect(&c.id);
        }
    });
    rt::on("nosql.edit", || {
        if let Some(c) = current() {
            connection_dialog(Some(c));
        }
    });
    rt::on("nosql.delete", || {
        if let Some(c) = current() {
            delete_conn(&c);
        }
    });
    rt::on("nosql.reload", || {
        if let Some(c) = current() {
            reload(&c.id);
        }
    });
    // for scripts and screenshots: pick a connection by name, a tab, a collection ("db/coll")
    rt::on_arg("nosql.select", |name, _| {
        let id = st(|s| s.conns.iter().find(|c| c.id == name || c.name == name).map(|c| c.id.clone()));
        if let Some(id) = id {
            st(|s| s.current = Some(id));
            render_all();
        }
    });
    rt::on_arg("nosql.tab", |i, _| nsui::show_tab(i.parse().unwrap_or(0)));
    rt::on_arg("nosql.coll", |spec, _| {
        if let (Some(c), Some((db, coll))) = (current(), spec.split_once('|').or_else(|| spec.split_once('/'))) {
            select_mongo(&c.id, db, if coll.is_empty() { None } else { Some(coll) });
            nsui::show_tab(0);
        }
    });
    rt::on("nosql.toggle-side", || {
        st(|s| {
            if s.narrow {
                s.drawer = !s.drawer;
            } else {
                s.side = !s.side;
            }
        });
        apply_side();
    });
    ui::on_text_changed(w("nosql.search"), |t| {
        st(|s| s.filter = t.trim().to_lowercase());
        render_tree();
    });
    sort::add_to_with(w("nosql.sort"), SORT_KEY, &SORT_MODES, &[(Mode::LastUsed, "Last connected"), (Mode::Status, "Connected first"), (Mode::Kind, "Redis / MongoDB")], render_tree);
    let tree = w("nosql.tree");
    ui::on_tree_select(tree, |item| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            select_node(&n, false);
        }
    });
    ui::on_tree_activate(tree, |item| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            select_node(&n, true);
        }
    });
    ui::on_tree_context(tree, |item, x, y| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            unsafe { Rtree_view_set_selected_item(w("nosql.tree"), item) };
            select_node(&n, false);
            row_menu(&n, x, y);
        }
    });
    // click the selected connection again (or F2) to rename it in place
    let rename: Rc<dyn Fn(Rid, f32, f32)> = Rc::new(|item, x, y| {
        if let Some(Node::Conn(id)) = st(|s| s.nodes.get(&item).cloned()) {
            rename_conn_inline(&id, Some((x, y)));
        }
    });
    lively::on_event(tree, move |e| lively::tree_rename_event(tree, e, rename.clone()));
    // database rows opened with their arrow load their collections
    rt::every(0.3, || {
        if visible() {
            watch_expansion();
        }
        true
    });
    let tabs = w("nosql.tabs");
    ui::on_tab_changed(tabs, |_| nsui::shown());
    crate::views::responsive::tab_picker(w("nosql.tabpick"), tabs, &["Browser", "Console", "Monitor", "Import / Export"], crate::views::responsive::PHONE);
    crate::views::responsive::on_width(|width| {
        let narrow = width < crate::views::responsive::PHONE;
        if st(|s| std::mem::replace(&mut s.narrow, narrow) != narrow) {
            st(|s| s.drawer = false);
        }
        let side = if width < 1100.0 { 0.36 } else { 0.24 };
        ui::set_attr(w("nosql.sidebar"), "Slot.Fill", &side.to_string());
        ui::set_attr(w("nosql.main"), "Slot.Fill", &(1.0 - side).to_string());
        apply_side();
        nsui::width_changed(narrow);
    });
    // the menu hidden: its timers stop working
    rt::every(1.0, || {
        let v = app::with(|a| a.view == "nosql");
        if !v && st(|s| s.visible) {
            st(|s| s.visible = false);
            nsui::hidden();
        }
        true
    });
}

/// The list beside the tabs, or (phone) as a drawer over them.
fn apply_side() {
    let (narrow, drawer, side) = st(|s| (s.narrow, s.drawer, s.side));
    ui::visible(w("nosql.sidebar"), if narrow { drawer } else { side });
    ui::visible(w("nosql.main"), !(narrow && drawer));
    ui::visible(w("nosql.side-close"), narrow);
    ui::visible(w("nosql.cover-side"), narrow);
}

/// A phone: the drawer closes on what was picked in it.
fn close_drawer() {
    if st(|s| s.narrow && std::mem::replace(&mut s.drawer, false)) {
        apply_side();
    }
}

fn load_conns() {
    let mut conns: Vec<NoConn> = app::with(|a| a.store.items(records::COLLECTION)).iter().map(NoConn::from_json).filter(|c| !c.id.is_empty()).collect();
    conns.sort_by_key(|c| c.name.to_lowercase());
    st(|s| {
        if s.current.as_ref().is_none_or(|c| !conns.iter().any(|x| &x.id == c)) {
            s.current = conns.first().map(|c| c.id.clone());
        }
        s.conns = conns;
    });
}

fn render_all() {
    render_tree();
    render_header();
}

/// The header of the right side, the cover when there is nothing to show, and the tabs for the connection.
pub fn render_header() {
    if !st(|s| s.built) {
        return;
    }
    let cur = current();
    let n = st(|s| s.conns.len());
    ui::set_text(w("nosql.count"), &if n == 0 { String::new() } else { n.to_string() });
    ui::visible(w("nosql.tree-empty"), n == 0);
    ui::visible(w("nosql.conn-bar"), cur.is_some());
    let Some(c) = cur else {
        ui::set_text(w("nosql.title"), "Redis & MongoDB");
        ui::visible(w("nosql.kind"), false);
        ui::visible(w("nosql.env"), false);
        ui::visible(w("nosql.dot"), false);
        ui::set_text(w("nosql.status"), "");
        ui::visible(w("nosql.cover"), true);
        ui::set_text(w("nosql.cover-title"), "Redis & MongoDB");
        ui::set_text(w("nosql.cover-text"), "No connection yet. Add a Redis server (host and port, or a redis:// / rediss:// URL) or a MongoDB server (a mongodb:// or mongodb+srv:// connection string).");
        ui::visible(w("nosql.cover-connect"), false);
        ui::visible(w("nosql.cover-add"), true);
        if st(|s| s.tabs_for.take().is_some()) {
            nsui::clear_tabs();
        }
        return;
    };
    let connected = manager::is_connected(&c.id);
    let connecting = manager::is_connecting(&c.id);
    ui::visible(w("nosql.dot"), true);
    ui::set_attr(w("nosql.dot"), "Color", if c.color.is_empty() { c.kind.default_color() } else { &c.color });
    ui::set_text(w("nosql.title"), &c.name);
    ui::visible(w("nosql.kind"), true);
    ui::set_text(w("nosql.kind"), c.kind.label());
    let env = match c.env.as_str() {
        "prod" => "production",
        "test" => "test",
        _ => "",
    };
    ui::visible(w("nosql.env"), !env.is_empty());
    ui::set_text(w("nosql.env"), env);
    ui::set_attr(w("nosql.env"), "Class", if c.is_prod() { "tag bad" } else { "tag" });
    let error = st(|s| s.errors.get(&c.id).cloned());
    let status = if connected {
        let l = live(&c.id);
        let mut t = l.as_ref().map(|l| l.version.clone()).unwrap_or_default();
        if let Some(v) = l.as_ref().and_then(|l| l.via.clone()) {
            t.push_str(&format!(" · through {v}"));
        }
        if c.read_only {
            t.push_str(" · read-only");
        }
        if let Some(e) = &error {
            t.push_str(&format!(" · {e}"));
        }
        t
    } else if connecting {
        "Connecting...".into()
    } else {
        format!("{} · not connected", c.address())
    };
    ui::set_text(w("nosql.status"), &status);
    ui::visible(w("nosql.connect-btn"), !connected);
    ui::visible(w("nosql.disconnect-btn"), connected);
    ui::visible(w("nosql.cover"), !connected);
    if !connected {
        ui::set_text(w("nosql.cover-title"), &c.name);
        let why = error.map(|e| format!("\n\nLast error: {e}")).unwrap_or_default();
        ui::set_text(w("nosql.cover-text"), &format!("{} at {} - not connected.{why}", c.kind.label(), c.address()));
        ui::visible(w("nosql.cover-connect"), true);
        ui::visible(w("nosql.cover-add"), false);
    }
    let want = Some((c.id.clone(), connected));
    if st(|s| s.tabs_for != want) {
        st(|s| s.tabs_for = want);
        if connected {
            nsui::build_tabs(&c);
        } else {
            nsui::clear_tabs();
        }
    }
}

// ---------- the tree ----------

fn matches(filter: &str, text: &str) -> bool {
    filter.is_empty() || text.to_lowercase().contains(filter)
}

struct Row {
    depth: usize,
    label: String,
    node: Node,
    open: bool,
    color: Option<String>,
    dim: bool,
    /// the database / collection picked
    accent: bool,
}

fn redis_rows(s: &State, c: &NoConn, f: &str) -> Vec<Row> {
    let cid = c.id.clone();
    let mut out = Vec::new();
    if let Some((n, dbs)) = s.redis_dbs.get(&cid) {
        let picked = s.redis_db.get(&cid).copied().unwrap_or_else(|| c.redis_cfg("").map(|r| r.db).unwrap_or(0));
        let mut hidden = 0;
        for i in 0..*n {
            let keys = dbs.iter().find(|d| d.0 == i).map(|d| d.1).unwrap_or(0);
            // the empty ones only when picked, or the first
            if keys == 0 && i != 0 && picked != i {
                hidden += 1;
                continue;
            }
            let label = format!("db{i}   {}", kit::plural(keys as usize, "key", "keys"));
            if matches(f, &label) || matches(f, &c.name) {
                out.push(Row { depth: 1, label, node: Node::RedisDb(cid.clone(), i), open: false, color: None, dim: keys == 0 && picked != i, accent: picked == i });
            }
        }
        if hidden > 0 && f.is_empty() {
            out.push(Row { depth: 1, label: format!("{hidden} empty databases (right-click › Open database…)"), node: Node::Note(cid.clone()), open: false, color: None, dim: true, accent: false });
        }
    } else if s.loading.contains(&format!("dbs|{cid}")) {
        out.push(Row { depth: 1, label: "Loading...".into(), node: Node::Note(cid), open: false, color: None, dim: true, accent: false });
    }
    out
}

fn mongo_rows(s: &State, c: &NoConn, f: &str) -> Vec<Row> {
    let cid = c.id.clone();
    let mut out = Vec::new();
    let Some(dbs) = s.mongo_dbs.get(&cid) else {
        if s.loading.contains(&format!("dbs|{cid}")) {
            out.push(Row { depth: 1, label: "Loading...".into(), node: Node::Note(cid), open: false, color: None, dim: true, accent: false });
        }
        return out;
    };
    let sel = s.mongo_sel.get(&cid).cloned();
    for (db, size) in dbs {
        let key = format!("{cid}|{db}");
        let colls = s.colls.get(&key);
        let mut sub = Vec::new();
        match colls {
            Some(list) => {
                for coll in list {
                    let picked = sel.as_ref().is_some_and(|(d, c)| d == db && c.as_deref() == Some(&coll.name));
                    let count = coll.count.map(|n| format!("   {}", kit::count(n.max(0) as u64))).unwrap_or_default();
                    let view = if coll.kind == "view" { "  (view)" } else { "" };
                    let label = format!("{}{view}{count}", coll.name);
                    if matches(f, &coll.name) || matches(f, db) || matches(f, &c.name) {
                        sub.push(Row { depth: 2, label, node: Node::Coll(cid.clone(), db.clone(), coll.name.clone()), open: false, color: None, dim: false, accent: picked });
                    }
                }
                if list.is_empty() {
                    sub.push(Row { depth: 2, label: "(no collections)".into(), node: Node::Note(cid.clone()), open: false, color: None, dim: true, accent: false });
                }
            }
            None => sub.push(Row { depth: 2, label: if s.loading.contains(&format!("colls|{key}")) { "Loading...".into() } else { "…".into() }, node: Node::Note(cid.clone()), open: false, color: None, dim: true, accent: false }),
        }
        let picked = sel.as_ref().is_some_and(|(d, _)| d == db);
        let label = format!("{db}{}", if *size > 0 { format!("   {}", kit::bytes(*size as u64)) } else { String::new() });
        let any = sub.iter().any(|r| matches!(r.node, Node::Coll(..)));
        if any || matches(f, db) || matches(f, &c.name) {
            let open = s.open.contains(&format!("d|{key}")) || (!f.is_empty() && any);
            out.push(Row { depth: 1, label, node: Node::MongoDb(cid.clone(), db.clone()), open, color: None, dim: false, accent: picked && sel.as_ref().is_some_and(|x| x.1.is_none()) });
            // closed rows keep one child so that their arrow shows
            out.extend(if open { sub } else { sub.into_iter().take(1).collect() });
        }
    }
    out
}

/// The sort dropdown of the saved connections (src/views/sort.rs).
const SORT_KEY: &str = "nosql.connections";
const SORT_MODES: [Mode; 7] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Kind];

/// The saved connections in the order of the dropdown.
fn sorted_conns(conns: &[NoConn]) -> Vec<NoConn> {
    let mut v = conns.to_vec();
    let keys = sort::Keys::new(|c: &NoConn| c.name.clone())
        .used(|c: &NoConn| sort::time_field(&c.raw, sort::USED_FIELDS))
        .created(|c: &NoConn| sort::time_of(&json!(c.created_at)))
        .status(|c: &NoConn| if manager::is_connected(&c.id) { "0".into() } else if manager::is_connecting(&c.id) { "1".into() } else { "2".into() })
        .kind(|c: &NoConn| c.kind.label().to_string());
    sort::apply(&mut v, sort::mode(SORT_KEY, &SORT_MODES), &keys);
    v
}

fn rows() -> Vec<Row> {
    let conns = sorted_conns(&st(|s| s.conns.clone()));
    st(|s| {
        let f = s.filter.clone();
        let mut out = Vec::new();
        for c in &conns {
            let connected = manager::is_connected(&c.id);
            let children = if !connected {
                Vec::new()
            } else if c.kind == Kind::Redis {
                redis_rows(s, c, &f)
            } else {
                mongo_rows(s, c, &f)
            };
            if !matches(&f, &c.name) && !matches(&f, &c.address()) && children.is_empty() {
                continue;
            }
            let state = if !connected && manager::is_connecting(&c.id) { "  (connecting)" } else { "" };
            let label = format!("{}  {}{state}", if connected { "●" } else { "○" }, c.name);
            let open = connected && (!s.open.contains(&format!("closed|{}", c.id)) || !f.is_empty());
            out.push(Row { depth: 0, label, node: Node::Conn(c.id.clone()), open, color: Some(if c.color.is_empty() { c.kind.default_color().to_string() } else { c.color.clone() }), dim: !connected, accent: false });
            out.extend(children);
        }
        out
    })
}

pub fn render_tree() {
    if !st(|s| s.built) {
        return;
    }
    let tree = w("nosql.tree");
    let rows = rows();
    let selected = st(|s| s.current.clone());
    unsafe { Rtree_view_clear_items(tree) };
    let mut nodes = HashMap::new();
    let mut parents: Vec<Rid> = vec![R_INVALID_ID; 4];
    let mut opened: Vec<Rid> = Vec::new();
    let mut select: Option<Rid> = None;
    for r in &rows {
        let parent = if r.depth == 0 { R_INVALID_ID } else { parents[r.depth - 1] };
        let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&r.label).as_ptr()) };
        parents[r.depth] = item;
        if r.accent {
            let (cr, cg, cb, _) = kit::theme(R_COLOR_ACCENT);
            unsafe { Rtree_item_set_text_color(item, cr, cg, cb, 1.0) };
        } else if r.dim {
            let (cr, cg, cb, _) = kit::theme(R_COLOR_TEXT_DISABLED);
            unsafe { Rtree_item_set_text_color(item, cr, cg, cb, 1.0) };
        } else if let Some(c) = &r.color {
            let (cr, cg, cb) = kit::rgb(c);
            unsafe { Rtree_item_set_text_color(item, cr, cg, cb, 1.0) };
        }
        if r.open {
            opened.push(item);
        }
        if let Node::Conn(id) = &r.node {
            if Some(id) == selected.as_ref() {
                select = Some(item);
            }
        }
        nodes.insert(item, r.node.clone());
    }
    for i in opened {
        unsafe { Rtree_item_set_expanded(i, 1) };
    }
    if let Some(i) = select {
        unsafe { Rtree_view_set_selected_item(tree, i) };
    }
    st(|s| s.nodes = nodes);
}

/// Rows opened or closed with their arrow: remembered, and a database's collections loaded.
fn watch_expansion() {
    let nodes = st(|s| s.nodes.clone());
    let mut changed = false;
    for (item, node) in nodes {
        if unsafe { Rtree_item_is_valid(item) } == 0 {
            continue;
        }
        let open = unsafe { Rtree_item_is_expanded(item) } != 0;
        match node {
            Node::MongoDb(id, db) => {
                let key = format!("d|{id}|{db}");
                let was = st(|s| s.open.contains(&key));
                if open != was {
                    st(|s| if open { s.open.insert(key) } else { s.open.remove(&key) });
                    if open && collections(&id, &db).is_none() {
                        load_collections(&id, &db);
                    }
                    changed = open;
                }
            }
            Node::Conn(id) if manager::is_connected(&id) => {
                let key = format!("closed|{id}");
                let was_closed = st(|s| s.open.contains(&key));
                if open == was_closed {
                    st(|s| if open { s.open.remove(&key) } else { s.open.insert(key) });
                }
            }
            _ => {}
        }
    }
    if changed {
        render_tree();
    }
}

fn select_node(n: &Node, activate: bool) {
    match n {
        Node::Conn(id) => {
            let changed = st(|s| std::mem::replace(&mut s.current, Some(id.clone())) != Some(id.clone()));
            if activate && !manager::is_connected(id) {
                connect(id);
                return;
            }
            if changed {
                render_header();
            }
            if activate {
                close_drawer();
            }
        }
        Node::RedisDb(id, db) => {
            st(|s| s.current = Some(id.clone()));
            render_header();
            select_redis_db(id, *db);
            nsui::show_tab(0);
            close_drawer();
        }
        Node::MongoDb(id, db) => {
            st(|s| s.current = Some(id.clone()));
            render_header();
            select_mongo(id, db, None);
            if activate {
                nsui::show_tab(0);
                close_drawer();
            }
        }
        Node::Coll(id, db, coll) => {
            st(|s| s.current = Some(id.clone()));
            render_header();
            select_mongo(id, db, Some(coll));
            nsui::show_tab(0);
            close_drawer();
        }
        Node::Note(id) => {
            if st(|s| s.current.as_deref() != Some(id.as_str())) {
                st(|s| s.current = Some(id.clone()));
                render_header();
            }
        }
    }
}

fn row_menu(n: &Node, x: f32, y: f32) {
    let mut items = Vec::new();
    match n.clone() {
        Node::Conn(id) | Node::Note(id) => {
            let Some(c) = conn(&id) else { return };
            if manager::is_connected(&id) {
                let i = id.clone();
                items.push(kit::item("Disconnect", move || disconnect(&i)));
                let i = id.clone();
                items.push(kit::item("Reload databases", move || reload(&i)));
                if c.kind == Kind::Redis {
                    let i = id.clone();
                    items.push(kit::item("Open database…", move || open_redis_db(&i)));
                } else {
                    let i = id.clone();
                    items.push(kit::item("New collection…", move || {
                        let (db, _) = mongo_sel(&i);
                        nsui::mbrowser::create_collection(&i, &db, true);
                    }));
                }
            } else {
                let i = id.clone();
                items.push(kit::item("Connect", move || {
                    connect(&i);
                }));
            }
            items.push(kit::sep());
            for (t, tab) in [("Console", 1), ("Monitor", 2), ("Import / Export", 3)] {
                let i = id.clone();
                items.push(kit::item(t, move || {
                    st(|s| s.current = Some(i.clone()));
                    render_header();
                    nsui::show_tab(tab);
                    close_drawer();
                }));
            }
            items.push(kit::sep());
            let c2 = c.clone();
            items.push(kit::item("Edit…", move || connection_dialog(Some(c2.clone()))));
            let c2 = c.clone();
            items.push(kit::item("Rename (F2)", move || rename_conn_inline(&c2.id, Some((x, y)))));
            let c2 = c.clone();
            items.push(kit::item("Duplicate", move || duplicate(&c2)));
            let c2 = c.clone();
            items.push(kit::item("Copy address", move || {
                ui::clipboard_set(&if c2.url.is_empty() { c2.address() } else { c2.url.clone() });
                toast("Copied");
            }));
            let c2 = c.clone();
            items.push(kit::item("Delete…", move || delete_conn(&c2)));
        }
        Node::RedisDb(id, db) => {
            let i = id.clone();
            items.push(kit::item("Browse keys", move || {
                select_redis_db(&i, db);
                nsui::show_tab(0);
            }));
            let i = id.clone();
            items.push(kit::item("Export keys…", move || {
                select_redis_db(&i, db);
                nsui::show_tab(3);
            }));
            let i = id.clone();
            items.push(kit::item("Open database…", move || open_redis_db(&i)));
            let i = id.clone();
            items.push(kit::item("Reload", move || reload(&i)));
        }
        Node::MongoDb(id, db) => {
            let (i, d) = (id.clone(), db.clone());
            items.push(kit::item("New collection…", move || nsui::mbrowser::create_collection(&i, &d, true)));
            let (i, d) = (id.clone(), db.clone());
            items.push(kit::item("Reload collections", move || reload_collections(&i, &d)));
            let (i, d) = (id.clone(), db.clone());
            items.push(kit::item("Console here", move || {
                select_mongo(&i, &d, None);
                nsui::show_tab(1);
            }));
            items.push(kit::sep());
            let (i, d) = (id.clone(), db.clone());
            items.push(kit::item("Drop database…", move || nsui::mbrowser::drop_database(&i, &d)));
        }
        Node::Coll(id, db, coll) => {
            let (i, d, c) = (id.clone(), db.clone(), coll.clone());
            items.push(kit::item("Open documents", move || {
                select_mongo(&i, &d, Some(&c));
                nsui::show_tab(0);
            }));
            let (i, d, c) = (id.clone(), db.clone(), coll.clone());
            items.push(kit::item("Indexes", move || {
                select_mongo(&i, &d, Some(&c));
                nsui::show_tab(0);
                nsui::mbrowser::show_indexes();
            }));
            let (i, d, c) = (id.clone(), db.clone(), coll.clone());
            items.push(kit::item("Insert document…", move || {
                select_mongo(&i, &d, Some(&c));
                nsui::show_tab(0);
                nsui::mbrowser::insert_dialog();
            }));
            let (i, d, c) = (id.clone(), db.clone(), coll.clone());
            items.push(kit::item("Export / import…", move || {
                select_mongo(&i, &d, Some(&c));
                nsui::show_tab(3);
            }));
            let c2 = coll.clone();
            items.push(kit::item("Copy name", move || {
                ui::clipboard_set(&c2);
                toast("Copied");
            }));
            items.push(kit::sep());
            let (i, d, c) = (id.clone(), db.clone(), coll.clone());
            items.push(kit::item("Drop collection…", move || nsui::mbrowser::drop_collection(&i, &d, &c)));
        }
    }
    kit::menu_at(x, y, items);
}

fn open_redis_db(id: &str) {
    let n = redis_dbs(id).map(|d| d.0).unwrap_or(16);
    let Some(v) = crate::views::prompt("Open database", &format!("Database index, 0 to {}", n.saturating_sub(1)), &redis_db(id).to_string()) else { return };
    match v.trim().parse::<u32>() {
        Ok(d) if d < n => {
            select_redis_db(id, d);
            nsui::show_tab(0);
        }
        _ => toast_error(&format!("Pick a number from 0 to {}", n.saturating_sub(1))),
    }
}

// ---------- loading ----------

fn load_databases(id: &str) {
    let key = format!("dbs|{id}");
    if !st(|s| s.loading.insert(key.clone())) {
        return;
    }
    render_tree();
    let Some(c) = conn(id) else { return };
    let id2 = id.to_string();
    let done = move |r: nscore::Res<Result<(u32, Vec<(u32, i64)>), Vec<(String, i64)>>>| {
        st(|s| s.loading.remove(&format!("dbs|{id2}")));
        match r {
            Ok(Ok(d)) => {
                st(|s| s.redis_dbs.insert(id2.clone(), d));
            }
            Ok(Err(mut d)) => {
                // the default database shows even before it has data
                let def = mongo_sel(&id2).0;
                if !d.iter().any(|x| x.0 == def) {
                    d.push((def, 0));
                }
                d.sort_by(|a, b| a.0.cmp(&b.0));
                st(|s| s.mongo_dbs.insert(id2.clone(), d));
            }
            Err(e) => {
                note_error(&id2, &e);
                toast_error(&e.message);
            }
        }
        render_tree();
        nsui::databases_loaded(&id2);
    };
    match c.kind {
        Kind::Redis => with_live(id, |l| l.redis(None, |r| r.databases()).map(Ok), done),
        Kind::Mongo => with_live(id, |l| l.mongo(|m| m.databases()).map(Err), done),
    }
}

fn load_collections(id: &str, db: &str) {
    let key = format!("colls|{id}|{db}");
    if !st(|s| s.loading.insert(key.clone())) {
        return;
    }
    let (id2, db2, db3) = (id.to_string(), db.to_string(), db.to_string());
    with_live(
        id,
        move |l| {
            l.mongo(|m| {
                let list = m.collections(&db2)?;
                let mut out = Vec::new();
                for c in list {
                    let name = c.str("name").unwrap_or("").to_string();
                    let kind = c.str("type").unwrap_or("collection").to_string();
                    // counts from metadata: cheap; views have none
                    let count = if kind == "collection" && out.len() < 300 { m.estimated_count(&db2, &name).ok() } else { None };
                    out.push(CollInfo { name, kind, count });
                }
                Ok(out)
            })
        },
        move |r| {
            st(|s| s.loading.remove(&key));
            match r {
                Ok(list) => {
                    st(|s| s.colls.insert(format!("{id2}|{db3}"), list));
                }
                Err(e) => {
                    note_error(&id2, &e);
                    toast_error(&e.message);
                    st(|s| s.colls.insert(format!("{id2}|{db3}"), Vec::new()));
                }
            }
            render_tree();
            nsui::collections_loaded(&id2, &db3);
        },
    );
}

// ---------- connecting ----------

/// Connects a saved connection, asking for what it needs (a password, trusting a host key). True when connected.
pub fn connect(id: &str) -> bool {
    let Some(rec) = conn(id) else { return false };
    if manager::is_connected(id) {
        return true;
    }
    // "Last connected" of the sort dropdown
    sort::touch(records::COLLECTION, id);
    load_conns();
    let mut password = String::new();
    if rec.wants_password() {
        match ask_password(&rec, "") {
            Some(p) => password = p,
            None => return false,
        }
    } else if rec.has_password() {
        match crate::secrets::unprotect(&rec.password_enc) {
            Ok(p) => password = p,
            Err(_) => {
                ui::alert(kit::win(), "Password", "The saved password could not be decrypted (was it saved by another user of this machine?). Edit the connection and type it again.");
                return false;
            }
        }
    }
    let server = match tunnel_server(&rec) {
        Ok(s) => s,
        Err(e) => {
            toast_error(&e);
            return false;
        }
    };
    st(|s| {
        s.current = Some(id.to_string());
        s.errors.remove(id);
    });
    let mut trust: Vec<String> = Vec::new();
    loop {
        let o = Opening { password: password.clone(), server: server.clone(), trust: trust.clone() };
        let r2 = rec.clone();
        render_header();
        let result = kit::wait(move || manager::connect(&r2, &o));
        match result {
            Ok((_, trusted)) => {
                for (sid, fp) in trusted {
                    remember_host_key(&sid, &fp);
                }
                st(|s| s.open.remove(&format!("closed|{id}")));
                toast(&format!("Connected to {}", rec.name));
                render_all();
                load_databases(id);
                if rec.kind == Kind::Mongo {
                    let (db, _) = mongo_sel(id);
                    select_mongo(id, &db, None);
                }
                close_drawer();
                return true;
            }
            Err(e) if e.host_key.is_some() => {
                let hk = e.host_key.clone().unwrap_or_default();
                if !confirm_host_key(&hk) {
                    render_all();
                    return false;
                }
                trust.push(hk.fingerprint);
            }
            Err(e) if e.status == 401 => match ask_password(&rec, &e.message) {
                Some(p) => password = p,
                None => {
                    render_all();
                    return false;
                }
            },
            Err(e) => {
                st(|s| s.errors.insert(id.to_string(), e.message.clone()));
                render_all();
                toast_error(&e.message);
                return false;
            }
        }
    }
}

pub fn disconnect(id: &str) {
    let i = id.to_string();
    nsui::disconnecting(id);
    kit::wait(move || manager::disconnect(&i));
    st(|s| {
        s.redis_dbs.remove(id);
        s.mongo_dbs.remove(id);
        let prefix = format!("{id}|");
        s.colls.retain(|k, _| !k.starts_with(&prefix));
        s.errors.remove(id);
    });
    render_all();
}

fn ask_password(rec: &NoConn, note: &str) -> Option<String> {
    let note = if note.is_empty() { String::new() } else { format!("{note}\n\n") };
    let user = rec.user_label();
    let detail = format!("{note}{}{} · kept in memory until you disconnect.", if user.is_empty() { String::new() } else { format!("{user}@") }, rec.address());
    crate::views::prompt_password(&format!("Password for {}", rec.name), &detail)
}

/// The SSH server of a connection's tunnel (with its jump server), passwords decrypted; None without a tunnel.
fn tunnel_server(rec: &NoConn) -> Result<Option<SshServer>, String> {
    if rec.ssh_server_id.is_empty() {
        return Ok(None);
    }
    let mut s = ssh_server(&rec.ssh_server_id)?;
    if !rec.ssh_jump_server_id.is_empty() {
        let j = ssh_server(&rec.ssh_jump_server_id).map_err(|e| e.replace("of the tunnel", "used as jump server"))?;
        s.jump = Some(Box::new(j));
    }
    Ok(Some(s))
}

fn ssh_server(id: &str) -> Result<SshServer, String> {
    let server = app::with(|a| a.store.items("servers")).into_iter().find(|s| s["id"].as_str() == Some(id)).ok_or("The SSH server of the tunnel no longer exists.")?;
    let enc = server["passwordEnc"].as_str().unwrap_or("");
    let password = if enc.is_empty() { String::new() } else { crate::secrets::unprotect(enc).map_err(|_| format!("The saved password of {} could not be decrypted.", server["name"].as_str().unwrap_or("")))? };
    Ok(SshServer::from_json(&server, password))
}

fn remember_host_key(server_id: &str, fingerprint: &str) {
    app::with(|a| {
        if let Some(mut s) = a.store.items("servers").into_iter().find(|s| s["id"].as_str() == Some(server_id)) {
            s["knownHostKey"] = json!(fingerprint);
            a.store.put("servers", server_id, &s);
        }
    });
}

fn confirm_host_key(hk: &nscore::HostKey) -> bool {
    let text = if hk.changed {
        format!("WARNING: the host key of {}:{} has CHANGED. This can mean someone is intercepting the connection, or the server was reinstalled.\n\n{} {}\n\nTrust the new key?", hk.host, hk.port, hk.key_type, hk.fingerprint)
    } else {
        format!("The authenticity of {}:{} can't be established yet.\n\n{} key fingerprint:\n{}\n\nTrust this host and connect?", hk.host, hk.port, hk.key_type, hk.fingerprint)
    };
    kit::confirm_action(if hk.changed { "Host key changed" } else { "Unknown host" }, &text, "Trust and connect", hk.changed)
}

// ---------- saved connections ----------

/// A new name for a saved connection (only the name: the server is not touched).
fn rename_conn_inline(id: &str, at: Option<(f32, f32)>) {
    let Some(c) = conn(id) else { return };
    let id = id.to_string();
    let save = move |name: String| {
        let name: String = name.trim().chars().take(120).collect();
        if name.is_empty() {
            return;
        }
        let Some(mut doc) = app::with(|a| a.store.items(records::COLLECTION)).into_iter().find(|d| d["id"].as_str() == Some(id.as_str())) else { return };
        doc["name"] = json!(name);
        app::with(|a| a.store.put(records::COLLECTION, &id, &doc));
        load_conns();
        render_all();
        crate::views::motion::toast_ok(&format!("Renamed to {name}"));
    };
    match at {
        Some((x, y)) => lively::rename_tree_at(x, y, &c.name, save),
        None => lively::rename_at_pointer(&c.name, save),
    }
}

fn delete_conn(c: &NoConn) {
    if !kit::confirm_action("Delete connection", &format!("Delete the connection {} ({})? Its saved password and console history go too. The data on the server is not touched.", c.name, c.address()), "Delete", true) {
        return;
    }
    if manager::is_connected(&c.id) {
        disconnect(&c.id);
    }
    let id = c.id.clone();
    app::with(|a| {
        a.store.delete(records::COLLECTION, &id);
        a.store.delete(records::HISTORY, &id);
    });
    st(|s| {
        if s.current.as_deref() == Some(id.as_str()) {
            s.current = None;
        }
    });
    load_conns();
    render_all();
    toast(&format!("Deleted {}", c.name));
}

fn duplicate(c: &NoConn) {
    let mut d = c.clone();
    d.id = records::uuid();
    d.name = format!("{} (copy)", c.name);
    d.created_at = crate::views::sql::sqlcore::records::now_iso();
    let json = d.to_json();
    app::with(|a| a.store.put(records::COLLECTION, &d.id, &json));
    st(|s| s.current = Some(d.id.clone()));
    load_conns();
    render_all();
    toast(&format!("Added {}", d.name));
}

/// The connection dialog (a new one, or editing a saved one).
pub fn connection_dialog(existing: Option<NoConn>) {
    if !st(|s| s.built) {
        let host = w("view.nosql");
        if host != R_INVALID_ID {
            build(host);
            load_conns();
        }
    }
    let servers: Vec<J> = app::with(|a| a.store.items("servers")).into_iter().filter(|s| s["protocol"].as_str().unwrap_or("ssh") == "ssh").collect();
    let e = existing.clone().unwrap_or_else(|| NoConn { save_password: true, ..Default::default() });
    let mut server_items = vec!["No tunnel: connect directly".to_string()];
    let mut jump_items = vec!["No jump server: reach it directly".to_string()];
    let mut server_ids = vec![String::new()];
    for s in &servers {
        let user = s["username"].as_str().filter(|u| !u.is_empty()).map(|u| format!("{u}@")).unwrap_or_default();
        let label = format!("{} ({user}{})", s["name"].as_str().unwrap_or(""), s["host"].as_str().unwrap_or(""));
        server_items.push(label.clone());
        jump_items.push(format!("Through {label}"));
        server_ids.push(s["id"].as_str().unwrap_or("").to_string());
    }
    let server_index = server_ids.iter().position(|i| *i == e.ssh_server_id && !i.is_empty()).unwrap_or(0);
    let jump_index = server_ids.iter().position(|i| *i == e.ssh_jump_server_id && !i.is_empty()).unwrap_or(0);
    let env_index = records::ENVS.iter().position(|x| *x == e.env).unwrap_or(0);
    let kind_index = if existing.as_ref().is_some_and(|c| c.kind == Kind::Mongo) { 1 } else { 0 };
    let color = if e.color.is_empty() { e.kind.default_color().to_string() } else { e.color.clone() };
    let server_refs: Vec<&str> = server_items.iter().map(|s| s.as_str()).collect();
    let jump_refs: Vec<&str> = jump_items.iter().map(|s| s.as_str()).collect();
    let file_field = |name: &str, value: &str, hint: &str| format!(r#"<HBox Spacing="6"><TextInput Name="nsc.{name}" Text="{}" Placeholder="{hint}" Slot.Fill="1"/><Button Text="…" Tooltip="Choose a file" OnClicked="nsc.{name}-browse"/></HBox>"#, esc(value));
    let url_mode = !e.url.is_empty();
    let body = format!(
        r#"<WrapBox Spacing="10">
  <VBox Spacing="3" Width="250"><Label Class="dim" Text="Server"/>{kind}</VBox>
  <VBox Spacing="3" Width="250"><Label Class="dim" Text="Name (optional)"/><HBox Spacing="6"><TextInput Name="nsc.name" Text="{name}" Placeholder="e.g. cache production" MaxLength="60" Slot.Fill="1"/><ColorPicker Name="nsc.color" Color="{color}" Popup="true" Alpha="false" Compact="true"/></HBox></VBox>
</WrapBox>
<VBox Spacing="3" Width="250"><Label Class="dim" Text="Connect with"/>{mode}</VBox>
<VBox Name="nsc.urlbox" Spacing="3">
  <Label Class="dim" Text="Connection string"/>
  <TextInput Name="nsc.url" Text="{url}" Placeholder=""/>
  <Label Name="nsc.urlhint" Class="muted" Wrap="true" Text=""/>
</VBox>
<VBox Name="nsc.fields" Spacing="8">
  <WrapBox Spacing="10">
    <VBox Spacing="3" Width="280"><Label Class="dim" Text="Host"/><TextInput Name="nsc.host" Text="{host}" Placeholder="localhost or cache.example.com"/></VBox>
    <VBox Spacing="3" Width="130"><Label Class="dim" Text="Port"/><TextInput Name="nsc.port" Text="{port}" Placeholder="6379"/></VBox>
  </WrapBox>
  <WrapBox Spacing="10">
    <VBox Spacing="3" Width="250"><Label Name="nsc.userlabel" Class="dim" Text="User (optional)"/><TextInput Name="nsc.user" Text="{user}"/></VBox>
    <VBox Spacing="3" Width="250"><Label Name="nsc.dblabel" Class="dim" Text="Database index"/><TextInput Name="nsc.database" Text="{database}" Placeholder="0"/></VBox>
  </WrapBox>
</VBox>
<VBox Spacing="3" Width="250"><Label Class="dim" Text="Password"/><TextInput Name="nsc.password" Password="true" Placeholder="{pw_hint}"/></VBox>
{vault_row}
<Checkbox Name="nsc.save" Text="Save the password" Checked="{save}"/>
<Label Class="muted" Wrap="true" Text="Saved encrypted, for this user of this machine. Off: it is asked for each time you connect."/>
<VBox Spacing="6">
  <Checkbox Name="nsc.tls" Text="Encrypt the connection (TLS)" Checked="{tls}"/>
  <VBox Name="nsc.tlsbox" Spacing="6">
    <Checkbox Name="nsc.insecure" Text="Do not check the certificate" Checked="{insecure}"/>
    <Label Class="muted" Wrap="true" Text="Only for self-signed test servers: anyone in between could read the traffic."/>
    <WrapBox Spacing="10">
      <VBox Spacing="3" Width="250"><Label Class="dim" Text="CA certificate (PEM, optional)"/>{ca}</VBox>
      <VBox Spacing="3" Width="250"><Label Class="dim" Text="Client certificate (PEM, optional)"/>{cert}</VBox>
      <VBox Spacing="3" Width="250"><Label Class="dim" Text="Client key (PEM, optional)"/>{key}</VBox>
    </WrapBox>
  </VBox>
</VBox>
<VBox Spacing="6">
  <VBox Spacing="3"><Label Class="dim" Text="Reach it through an SSH tunnel"/>{servers}</VBox>
  <VBox Name="nsc.jumpbox" Spacing="3"><Label Class="dim" Text="Jump server (SSH to the tunnel's server through another one)"/>{jumps}</VBox>
  <Label Name="nsc.tunnel-hint" Class="muted" Wrap="true" Text="Hosts are then seen from that SSH server: a server on the SSH machine itself is 127.0.0.1. The SSH servers are the ones saved in the SSH menu."/>
</VBox>
<WrapBox Spacing="10">
  <VBox Spacing="3" Width="250"><Label Class="dim" Text="Kind of data"/>{env}</VBox>
  <Checkbox Name="nsc.ro" Text="Read-only: never change anything" Checked="{ro}" Slot.VAlign="Bottom"/>
</WrapBox>
<Label Name="nsc.test" Text="" Wrap="true" Selectable="true"/>"#,
        kind = kit::combo_xml("nsc.kind", &["Redis", "MongoDB"], kind_index, if existing.is_some() { r#"Enabled="false""# } else { "" }),
        mode = kit::combo_xml("nsc.mode", &["Host and port", "Connection string (URL)"], if url_mode { 1 } else { 0 }, ""),
        name = esc(&e.name),
        color = esc(&color),
        url = esc(&e.url),
        host = esc(if url_mode { "" } else { &e.host }),
        port = e.port.filter(|_| !url_mode).map(|p| p.to_string()).unwrap_or_default(),
        user = esc(if url_mode { "" } else { &e.user }),
        database = esc(if url_mode { "" } else { &e.database }),
        pw_hint = if e.has_password() { "(saved - leave empty to keep it)" } else { "" },
        save = e.save_password,
        vault_row = crate::views::vault::link_row_xml("nsc"),
        tls = e.tls,
        insecure = e.tls_insecure,
        ca = file_field("ca", &e.ca_file, "system CAs"),
        cert = file_field("cert", &e.cert_file, "none"),
        key = file_field("key", &e.key_file, "none (or in the certificate file)"),
        servers = kit::combo_xml("nsc.ssh", &server_refs, server_index, ""),
        jumps = kit::combo_xml("nsc.jump", &jump_refs, jump_index, ""),
        env = kit::combo_xml("nsc.env", &["Development", "Test", "Production (asks before every change)"], env_index, ""),
        ro = e.read_only,
    );
    let ids = server_ids.clone();
    let keep_color = existing.is_some();
    let vault_ref = e.raw["vaultRef"].as_str().unwrap_or("").to_string();
    let setup = {
        let ids = ids.clone();
        move |c: Rid| {
            let sync = {
                let ids = ids.clone();
                move |c: Rid, kind_changed: bool| {
                    let mongo = kit::combo(c, "nsc.kind") == 1;
                    let url = kit::combo(c, "nsc.mode") == 1;
                    ui::visible(find(c, "nsc.urlbox"), url);
                    ui::visible(find(c, "nsc.fields"), !url);
                    ui::set_attr(find(c, "nsc.url"), "Placeholder", if mongo { "mongodb+srv://user@cluster0.example.net/app" } else { "redis://user@host:6379/0 or rediss://host:6380" });
                    ui::set_text(
                        find(c, "nsc.urlhint"),
                        if mongo {
                            "mongodb:// or mongodb+srv://. Options read from the string: authSource, authMechanism (SCRAM-SHA-256, SCRAM-SHA-1, PLAIN, MONGODB-X509), tls, tlsCAFile, tlsCertificateKeyFile, tlsAllowInvalidCertificates, replicaSet, directConnection. A password in the string is moved to the password field (saved encrypted)."
                        } else {
                            "redis:// or rediss:// (TLS on). A password in the URL is moved to the password field (saved encrypted)."
                        },
                    );
                    ui::set_attr(find(c, "nsc.port"), "Placeholder", if mongo { "27017" } else { "6379" });
                    ui::set_text(find(c, "nsc.userlabel"), if mongo { "User (optional)" } else { "User (Redis 6 ACL, optional)" });
                    ui::set_text(find(c, "nsc.dblabel"), if mongo { "Database (optional)" } else { "Database index" });
                    ui::set_attr(find(c, "nsc.database"), "Placeholder", if mongo { "test" } else { "0" });
                    if kind_changed && !keep_color {
                        unsafe { Rcolor_picker_set_hex(find(c, "nsc.color"), cstr(if mongo { Kind::Mongo } else { Kind::Redis }.default_color()).as_ptr()) };
                    }
                    ui::visible(find(c, "nsc.tlsbox"), kit::checked(c, "nsc.tls") || url);
                    let tunnel = ids.get(kit::combo(c, "nsc.ssh").max(0) as usize).is_some_and(|i| !i.is_empty());
                    ui::visible(find(c, "nsc.tunnel-hint"), tunnel);
                    ui::visible(find(c, "nsc.jumpbox"), tunnel && ids.len() > 2);
                }
            };
            sync(c, false);
            let s1 = sync.clone();
            kit::on_combo(find(c, "nsc.kind"), move |_| s1(c, true));
            let s2 = sync.clone();
            kit::on_combo(find(c, "nsc.mode"), move |_| s2(c, false));
            let s3 = sync.clone();
            kit::on_combo(find(c, "nsc.ssh"), move |_| s3(c, false));
            let s4 = sync.clone();
            ui::on_check(find(c, "nsc.tls"), move |_| s4(c, false));
            for (name, title) in [("ca", "CA certificate (PEM)"), ("cert", "Client certificate (PEM)"), ("key", "Client key (PEM)")] {
                rt::on(&format!("nsc.{name}-browse"), move || {
                    if let Some(f) = kit::open_file(title) {
                        kit::set_text_of(c, &format!("nsc.{name}"), &f);
                    }
                });
            }
            // the login may come from a Vault item (and follow it)
            crate::views::vault::link_wire(c, "nsc", "nsc.user", "nsc.password", &vault_ref);
            unsafe { Rwidget_focus(find(c, if kit::combo(c, "nsc.mode") == 1 { "nsc.url" } else { "nsc.host" })) };
        }
    };
    let editing = existing.clone();
    let saved: Rc<RefCell<Option<NoConn>>> = Rc::new(RefCell::new(None));
    let sv = saved.clone();
    let r = kit::dialog(
        if existing.is_some() { "Edit connection" } else { "Add connection" },
        580,
        &body,
        &[("save", if existing.is_some() { "Save" } else { "Add connection" }, "primary"), ("test", "Test connection", "")],
        "Cancel",
        setup,
        move |button, c| {
            let url = kit::combo(c, "nsc.mode") == 1;
            let ssh_server_id = ids.get(kit::combo(c, "nsc.ssh").max(0) as usize).cloned().unwrap_or_default();
            let input = ConnInput {
                kind: if kit::combo(c, "nsc.kind") == 1 { "mongo" } else { "redis" }.into(),
                name: kit::text_of(c, "nsc.name"),
                color: unsafe { text(Rcolor_picker_get_hex(find(c, "nsc.color"))) }.chars().take(7).collect(),
                host: if url { String::new() } else { kit::text_of(c, "nsc.host") },
                port: if url { String::new() } else { kit::text_of(c, "nsc.port") },
                user: if url { String::new() } else { kit::text_of(c, "nsc.user") },
                password: kit::text_of(c, "nsc.password"),
                save_password: kit::checked(c, "nsc.save"),
                database: if url { String::new() } else { kit::text_of(c, "nsc.database") },
                url: if url { kit::text_of(c, "nsc.url") } else { String::new() },
                tls: kit::checked(c, "nsc.tls"),
                tls_insecure: kit::checked(c, "nsc.insecure"),
                ca_file: kit::text_of(c, "nsc.ca"),
                cert_file: kit::text_of(c, "nsc.cert"),
                key_file: kit::text_of(c, "nsc.key"),
                ssh_jump_server_id: if ssh_server_id.is_empty() { String::new() } else { ids.get(kit::combo(c, "nsc.jump").max(0) as usize).cloned().unwrap_or_default() },
                ssh_server_id,
                env: records::ENVS[kit::combo(c, "nsc.env").clamp(0, 2) as usize].into(),
                read_only: kit::checked(c, "nsc.ro"),
            };
            if url && input.url.trim().is_empty() {
                return Step::Stay(Some("Paste the connection string.".into()));
            }
            for (f, what) in [(&input.ca_file, "CA certificate"), (&input.cert_file, "client certificate"), (&input.key_file, "client key")] {
                let p = nscore::net::expand_home(f.trim());
                if !f.trim().is_empty() && !std::path::Path::new(&p).nx_is_file() {
                    return Step::Stay(Some(format!("The {what} file {p} does not exist.")));
                }
            }
            let servers: Vec<J> = app::with(|a| a.store.items("servers"));
            let (mut rec, password) = match records::normalize(&input, editing.as_ref(), &servers) {
                Ok(r) => r,
                Err(e) => return Step::Stay(Some(e.message)),
            };
            if url && input.password.is_empty() && !password.is_empty() {
                // the password of the string moves to its field; the string shows as it will be saved
                kit::set_text_of(c, "nsc.url", &rec.url);
                kit::set_text_of(c, "nsc.password", &password);
            }
            if button == "test" {
                let out = find(c, "nsc.test");
                ui::set_attr(out, "Class", "dim");
                ui::set_text(out, "Connecting...");
                let password = if !password.is_empty() { password.clone() } else { editing.as_ref().filter(|e| e.has_password()).and_then(|e| crate::secrets::unprotect(&e.password_enc).ok()).unwrap_or_default() };
                let password = crate::views::vault::link_password("nsc").unwrap_or(password);
                let server = match tunnel_server(&rec) {
                    Ok(s) => s,
                    Err(e) => return Step::Stay(Some(e)),
                };
                let mut busy = Some(crate::views::motion::busy(find(c, "sqld.b.test"), "Testing…"));
                let mut trust = Vec::new();
                loop {
                    let o = Opening { password: password.clone(), server: server.clone(), trust: trust.clone() };
                    let r2 = rec.clone();
                    match kit::wait(move || manager::test(&r2, &o)) {
                        Ok((version, via, trusted)) => {
                            for (sid, fp) in trusted {
                                remember_host_key(&sid, &fp);
                            }
                            if let Some(b) = busy.take() {
                                b.done(true);
                            }
                            ui::set_attr(out, "Class", "good");
                            ui::set_text(out, &format!("Connected{}: {version}", via.map(|t| format!(" through {t}")).unwrap_or_default()));
                            return Step::Stay(None);
                        }
                        Err(e) if e.host_key.is_some() => {
                            let hk = e.host_key.clone().unwrap_or_default();
                            if confirm_host_key(&hk) {
                                trust.push(hk.fingerprint);
                                continue;
                            }
                            if let Some(b) = busy.take() {
                                b.done(false);
                            }
                            ui::set_attr(out, "Class", "bad");
                            ui::set_text(out, "Not connected: the SSH server's host key was not trusted.");
                            return Step::Stay(None);
                        }
                        Err(e) => {
                            if let Some(b) = busy.take() {
                                b.done(false);
                            }
                            ui::set_attr(out, "Class", "bad");
                            ui::set_text(out, &e.message);
                            return Step::Stay(None);
                        }
                    }
                }
            }
            if let Err(e) = records::set_password(&mut rec, &password) {
                return Step::Stay(Some(e.message));
            }
            let mut json = rec.to_json();
            // "From the Vault…": the item's login copied in (vaultRef), or typed here (no vaultRef)
            if let Err(e) = crate::views::vault::link_apply("nsc", records::COLLECTION, &mut json) {
                return Step::Stay(Some(e));
            }
            let rec = NoConn::from_json(&json);
            app::with(|a| a.store.put(records::COLLECTION, &rec.id, &json));
            manager::set_read_only(&rec.id, rec.read_only);
            *sv.borrow_mut() = Some(rec);
            Step::Close(1)
        },
    );
    if r == 1 {
        if let Some(rec) = saved.borrow().clone() {
            toast(&format!("{} {}", if existing.is_some() { "Saved" } else { "Added" }, rec.name));
            st(|s| s.current = Some(rec.id.clone()));
        }
        load_conns();
        st(|s| s.tabs_for = None);
        render_all();
    }
}
