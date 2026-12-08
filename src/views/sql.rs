//! The SQL menu (legacy/public/js/sql.js): saved database connections and their navigator tree on the left, and
//! tabs on the right - SQL editors, tables, ER diagrams and tools. The engine (drivers, dialects, tunnels,
//! exports, backups) is in src/sql/, the screens of the tabs in src/sql/ui/.
#[allow(unused_imports)]
use crate::os::NxPath;
#[path = "../sql/mod.rs"]
pub mod sqlcore;
#[path = "../sql/ui/mod.rs"]
pub mod sqlui;

use crate::views::tools::tools_core::lively;
use crate::app;
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::sort::{self, Mode};
use raven::*;
use serde_json::{json, Value as J};
use sqlcore::connio;
use sqlcore::manager::{self, Meta, Opening};
use sqlcore::records::{self, ConnInput, ConnRec};
use sqlcore::tunnel::SshServer;
use sqlcore::{Completion, Ctx, DbItem, Kind, ObjItem, Objects, SqlError, TableInfo};
use sqlui::kit::{self, w, Step};
use sqlui::Tab;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

const GROUPS: [(&str, &str, &str); 6] = [("tables", "Tables", "table"), ("views", "Views", "view"), ("procedures", "Procedures", "procedure"), ("functions", "Functions", "function"), ("sequences", "Sequences", "sequence"), ("triggers", "Triggers", "trigger")];

#[derive(Clone)]
enum Data {
    Dbs(Vec<DbItem>),
    Objects(Objects),
    Table(TableInfo),
}

#[derive(Default)]
struct Entry {
    data: Option<Data>,
    error: Option<String>,
    loading: bool,
}

/// What a row of the tree stands for.
#[derive(Clone, Debug)]
pub struct Node {
    pub key: String,
    /// conn | database | schema | group | table | view | procedure | function | sequence | trigger | column | index | fk | note
    pub kind: String,
    pub conn: String,
    pub ctx: Ctx,
    pub item: Option<ObjItem>,
    pub group: String,
    pub column: String,
    pub expandable: bool,
}

#[derive(Default)]
struct State {
    built: bool,
    visible: bool,
    conns: Vec<ConnRec>,
    statuses: HashMap<String, manager::Status>,
    metas: HashMap<String, Meta>,
    cache: HashMap<String, Entry>,
    completions: HashMap<String, Option<Completion>>,
    open: HashSet<String>,
    nodes: HashMap<Rid, Node>,
    selected: Option<String>,
    filter: String,
    current: Option<String>,
    tabs: Vec<Rc<dyn Tab>>,
    active: Option<String>,
    scripts: Vec<records::ScriptInfo>,
    history: (Option<String>, Vec<records::HistoryEntry>),
    shown_history: Vec<usize>,
    shown_scripts: Vec<String>,
    /// the rows of the scripts list, as shown_scripts
    script_items: Vec<Rid>,
    signature: String,
    pending: bool,
    persist: bool,
    side: bool,
    /// below 700 px the navigator is a drawer over the whole width: `drawer` while it is open
    narrow: bool,
    drawer: bool,
    /// empty folders made with "New folder…" (records::saved_folders)
    folders: Vec<String>,
    /// navigator folders the user closed (folders are open by default)
    closed_folders: HashSet<String>,
}

thread_local! {
    static S: RefCell<State> = RefCell::new(State { side: true, ..Default::default() });
}

fn st<R>(f: impl FnOnce(&mut State) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

fn toast(t: &str) {
    crate::views::toast(t);
}

fn toast_error(t: &str) {
    crate::views::toast_error(t);
}

// ---------- what the tabs use ----------

pub fn conn(id: &str) -> Option<ConnRec> {
    st(|s| s.conns.iter().find(|c| c.id == id).cloned())
}

pub fn conns() -> Vec<ConnRec> {
    st(|s| s.conns.clone())
}

pub fn status(id: &str) -> manager::Status {
    st(|s| s.statuses.get(id).cloned()).unwrap_or_else(|| manager::status(id))
}

pub fn is_connected(id: &str) -> bool {
    manager::is_connected(id)
}

pub fn meta(id: &str) -> Option<Meta> {
    if let Some(m) = st(|s| s.metas.get(id).cloned()) {
        return Some(m);
    }
    let m = manager::meta(id).ok()?;
    st(|s| s.metas.insert(id.to_string(), m.clone()));
    Some(m)
}

/// The connection last picked in the tree or a tab, else the first.
pub fn current_conn() -> Option<String> {
    st(|s| s.current.clone().filter(|c| s.conns.iter().any(|x| &x.id == c)).or_else(|| s.conns.first().map(|c| c.id.clone())))
}

pub fn databases(id: &str) -> Option<Vec<DbItem>> {
    st(|s| match s.cache.get(&format!("dbs|{id}")).and_then(|e| e.data.clone()) {
        Some(Data::Dbs(d)) => Some(d),
        _ => None,
    })
}

/// Loads the databases of a connection (once), then calls `then`.
pub fn load_databases(id: &str, then: impl Fn() + 'static) {
    if databases(id).is_some() {
        return then();
    }
    let id2 = id.to_string();
    ensure_then(&format!("dbs|{id}"), move || manager::databases(&id2).map(Data::Dbs), then);
}

/// The tables and columns of a database for the editor's autocomplete (None while loading; `then` runs once loaded).
pub fn completion(id: &str, db: Option<&str>, then: impl Fn() + 'static) -> Option<Completion> {
    let key = format!("{id}|{}", db.unwrap_or(""));
    if let Some(c) = st(|s| s.completions.get(&key).cloned()) {
        return c;
    }
    st(|s| s.completions.insert(key.clone(), None));
    let (id2, db2) = (id.to_string(), db.map(String::from));
    kit::bg(
        move || manager::completion(&id2, db2.as_deref()),
        move |r| {
            match r {
                Ok(c) => {
                    st(|s| s.completions.insert(key.clone(), Some(c)));
                }
                Err(_) => {
                    st(|s| s.completions.remove(&key));
                }
            }
            then();
        },
    );
    None
}

/// Names of the tables the tree already knows in that database / schema (for the foreign key form).
pub fn table_names(id: &str, ctx: &Ctx) -> Vec<String> {
    st(|s| match s.cache.get(&obj_key(id, ctx)).and_then(|e| e.data.clone()) {
        Some(Data::Objects(o)) => o.tables.unwrap_or_default().into_iter().map(|t| t.name).collect(),
        _ => Vec::new(),
    })
}

fn obj_key(id: &str, ctx: &Ctx) -> String {
    format!("obj|{id}|{}|{}", ctx.db_str(), ctx.schema_str())
}

fn tbl_key(id: &str, ctx: &Ctx, name: &str) -> String {
    format!("tbl|{id}|{}|{}|{name}", ctx.db_str(), ctx.schema_str())
}

/// Connects a saved connection, asking for what it needs (a password, trusting a host key). True when connected.
pub fn connect(id: &str) -> bool {
    let Some(rec) = conn(id) else { return false };
    if manager::is_connected(id) {
        return true;
    }
    // "Last connected" of the sort dropdown
    sort::touch("databases", id);
    let mut password = String::new();
    if !rec.kind().is_file() && !rec.save_password {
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
    let mut trust: Vec<String> = Vec::new();
    loop {
        let opening = Opening { password: password.clone(), server: server.clone(), trust: trust.clone() };
        let r2 = rec.clone();
        let result = kit::wait(move || manager::connect(&r2, &opening));
        refresh_state();
        match result {
            Ok((_, trusted)) => {
                for (sid, fp) in trusted {
                    remember_host_key(&sid, &fp);
                }
                if let Ok(m) = manager::meta(id) {
                    st(|s| s.metas.insert(id.to_string(), m));
                }
                st(|s| s.current = Some(id.to_string()));
                toggle(&format!("c|{id}"), Some(true));
                toast(&format!("Connected to {}", rec.name));
                return true;
            }
            Err(e) if e.host_key.is_some() => {
                let hk = e.host_key.clone().unwrap_or_default();
                if !confirm_host_key(&hk) {
                    return false;
                }
                trust.push(hk.fingerprint);
            }
            Err(e) if e.status == 401 && !rec.kind().is_file() => match ask_password(&rec, &e.message) {
                Some(p) => password = p,
                None => return false,
            },
            Err(e) => {
                toast_error(&e.message);
                return false;
            }
        }
    }
}

/// The SSH server of a connection's tunnel (with its jump server), passwords decrypted; None without a tunnel.
fn tunnel_server(rec: &ConnRec) -> Result<Option<SshServer>, String> {
    if rec.ssh_server_id.is_empty() || rec.kind().is_file() || rec.kind() == Kind::Libsql {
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

fn confirm_host_key(hk: &sqlcore::HostKey) -> bool {
    let text = if hk.changed {
        format!("WARNING: the host key of {}:{} has CHANGED. This can mean someone is intercepting the connection, or the server was reinstalled.\n\n{} {}\n\nTrust the new key?", hk.host, hk.port, hk.key_type, hk.fingerprint)
    } else {
        format!("The authenticity of {}:{} can't be established yet.\n\n{} key fingerprint:\n{}\n\nTrust this host and connect?", hk.host, hk.port, hk.key_type, hk.fingerprint)
    };
    kit::confirm_action(if hk.changed { "Host key changed" } else { "Unknown host" }, &text, "Trust and connect", hk.changed)
}

fn ask_password(rec: &ConnRec, note: &str) -> Option<String> {
    let note = if note.is_empty() { String::new() } else { format!("{note}\n\n") };
    if rec.kind() == Kind::Libsql {
        let detail = format!("{note}{} · kept in memory until you disconnect. Leave it empty for a server without tokens.", rec.host);
        return crate::views::prompt_password(&format!("Auth token for {}", rec.name), &detail);
    }
    let detail = format!("{note}{}@{} · kept in memory until you disconnect.", if rec.user.is_empty() { "user" } else { &rec.user }, rec.host);
    crate::views::prompt_password(&format!("Password for {}", rec.name), &detail)
}

// ---------- the page ----------

pub fn show(host: Rid) {
    if unsafe { Rwidget_get_child_count(host) } == 0 {
        build(host);
    }
    st(|s| s.visible = true);
    refresh_state();
    render_all();
    if let Some(t) = active_tab() {
        t.show();
    }
    if let Ok(file) = std::env::var("NEXIMUS_SQL_SELFTEST") {
        sqlui::selftest::run(&file);
    }
    if let Ok(spec) = std::env::var("NEXIMUS_SQL_SHOT") {
        sqlui::selftest::shot(&spec);
    }
}

/// The main action of the top bar: a new connection.
pub fn action() {
    connection_dialog(None);
}

fn build(host: Rid) {
    kit::init();
    kit::register_sql();
    let root = unsafe { Rwidget_create_from_xml_file(cstr(&crate::ui_dir().join("sql.xml").to_string_lossy()).as_ptr()) };
    unsafe { Rwidget_add_child(host, root) };
    st(|s| {
        s.built = true;
        s.side = true;
    });
    manager::on_change(|| {
        // many changes in a row: one refresh
        rt::post(|| {
            if !st(|s| std::mem::replace(&mut s.pending, true)) {
                rt::later(0.15, || {
                    st(|s| s.pending = false);
                    refresh_state();
                });
            }
        });
    });
    manager::on_event(|e| rt::post(move || connection_event(e)));
    // idle editor connections close, the others get a keep-alive ping
    rt::every(60.0, || {
        std::thread::spawn(manager::sweep);
        true
    });
    // tree nodes opened with their arrow load what they show
    rt::every(0.3, || {
        if st(|s| s.visible) && crate::app::with(|a| a.view == "sql") {
            watch_expansion();
        }
        true
    });

    let tabs = w("sql.tabs");
    unsafe { Rtab_view_set_documents(tabs, 1) };
    ui::on_tab_changed(tabs, |i| {
        let content = unsafe { Rtab_view_get_tab(w("sql.tabs"), i) };
        if let Some(id) = st(|s| s.tabs.iter().find(|t| t.root() == content).map(|t| t.id())) {
            if st(|s| s.active.as_deref() != Some(id.as_str())) {
                activate_tab(&id);
            }
        }
    });
    ui::on_tab_close(tabs, |_, content| {
        let Some(tab) = st(|s| s.tabs.iter().find(|t| t.root() == content).cloned()) else { return true };
        if !tab.close() {
            return false;
        }
        forget_tab(&tab.id());
        true
    });
    ui::on_text_changed(w("sql.search"), |t| {
        st(|s| s.filter = t.trim().to_lowercase());
        render_side();
    });
    sort::add_to_with(w("sql.conn-sort"), CONN_SORT, &CONN_MODES, &[(Mode::LastUsed, "Last connected"), (Mode::Status, "Connected first"), (Mode::Kind, "Engine")], render_side);
    sort::add_to_with(w("sql.script-sort"), SCRIPT_SORT, &SCRIPT_MODES, &[(Mode::LastUsed, "Last modified")], render_scripts);
    let tree = w("sql.tree");
    ui::on_tree_select(tree, |item| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            select_node(&n);
        }
    });
    ui::on_tree_activate(tree, |item| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            activate_row(&n, item);
        }
    });
    ui::on_tree_context(tree, |item, x, y| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            unsafe { Rtree_view_set_selected_item(w("sql.tree"), item) };
            select_node(&n);
            row_menu(&n, x, y);
        }
    });
    // F5, Delete, and renaming a connection or a folder in place: click the selected row again, or F2
    let rename: Rc<dyn Fn(Rid, f32, f32)> = Rc::new(|item, x, y| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            rename_node_inline(&n, x, y);
        }
    });
    lively::on_event(tree, move |e| lively::tree_rename_event(tree, e, rename.clone()) || unsafe { tree_keys(tree, e, std::ptr::null_mut()) } != 0);
    // double-click a tab to rename it; drop a .sql file on the editors to open it
    lively::on_tab_double_click(tabs, |i| {
        let content = unsafe { Rtab_view_get_tab(w("sql.tabs"), i) };
        if let Some(t) = st(|s| s.tabs.iter().find(|t| t.root() == content).cloned()) {
            rename_tab_inline(&t);
        }
    });
    lively::file_target(w("sql.main"), |p| lively::has_ext(p, &["sql", "txt", "ddl", "psql", "pgsql"]), |paths, _, _| {
        for p in paths {
            match lively::read_text(&p) {
                Ok(t) => {
                    let name = std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    open_editor(current_conn(), None, &t, Some(name), None);
                }
                Err(e) => toast_error(&e),
            }
        }
    });
    rt::on("sql.tabs-menu", || {
        let tabs = st(|s| s.tabs.clone());
        if tabs.is_empty() {
            return;
        }
        let active = st(|s| s.active.clone());
        let mut items = Vec::new();
        if let Some(a) = active.clone() {
            items.push(kit::item("Close", move || close_tabs(|t| t.id() == a)));
            let a2 = active.clone().unwrap_or_default();
            items.push(kit::item("Close the others", move || close_tabs(|t| t.id() != a2)));
        }
        items.push(kit::item("Close all", || close_tabs(|_| true)));
        let (x, y) = kit::mouse();
        kit::menu_at(x, y, items);
    });
    rt::on("sql.add", || connection_dialog(None));
    sqlui::migration::init();
    sqlui::sync::init();
    sqlui::generate::init_actions();
    sqlui::mask::init_actions();
    rt::on("sql.conn-menu", || {
        let (x, y) = kit::mouse();
        kit::menu_at(
            x,
            y,
            vec![
                kit::item("New connection…", || connection_dialog(None)),
                kit::item("New folder…", || new_folder("")),
                kit::sep(),
                kit::item("Export connections…", || export_connections(st(|s| s.conns.iter().map(|c| c.id.clone()).collect()), "all connections")),
                kit::item("Import connections…", import_connections),
            ],
        );
    });
    rt::on("sql.new-script", || {
        open_editor(current_conn(), None, "", None, None);
    });
    rt::on("sql.toggle-side", || {
        st(|s| {
            if s.narrow {
                s.drawer = !s.drawer;
            } else {
                s.side = !s.side;
            }
        });
        apply_side();
    });
    crate::views::responsive::on_width(|width| {
        let narrow = width < crate::views::responsive::PHONE;
        if st(|s| std::mem::replace(&mut s.narrow, narrow) != narrow || !s.built) {
            st(|s| s.drawer = false);
        }
        // a tablet: the navigator gets a bit more of the width (it has a minimum width of its own)
        let side = if width < 1100.0 { 0.46 } else { 0.25 };
        ui::set_attr(w("sql.sidebar"), "Slot.Fill", &side.to_string());
        ui::set_attr(w("sql.main"), "Slot.Fill", &(1.0 - side).to_string());
        apply_side();
    });
    rt::on("sql.script-new", || {
        open_editor(current_conn(), None, "", None, None);
    });
    rt::on("sql.script-open", || {
        if let Some(n) = selected_script() {
            open_script(&n);
        }
    });
    rt::on("sql.script-rename", || {
        if let Some(n) = selected_script() {
            rename_script(&n);
        }
    });
    rt::on("sql.script-delete", || {
        if let Some(n) = selected_script() {
            delete_script(&n);
        }
    });
    rt::on("sql.script-reload", load_scripts);
    let scripts = w("sql.scripts");
    ui::on_tree_activate(scripts, |item| {
        if let Some(n) = script_at(item) {
            open_script(&n);
        }
    });
    ui::on_tree_context(scripts, |item, x, y| {
        let Some(n) = script_at(item) else { return };
        let (a, b, c, d) = (n.clone(), n.clone(), n.clone(), n);
        kit::menu_at(
            x,
            y,
            vec![
                kit::item("Open", move || open_script(&a)),
                kit::item("Copy the text", move || {
                    if let Ok((_, t)) = records::read_script(&b) {
                        ui::clipboard_set(&t);
                    }
                }),
                kit::sep(),
                kit::item("Rename (F2)", move || rename_script_inline(&c, x, y)),
                kit::item("Delete", move || delete_script(&d)),
            ],
        );
    });
    let rename: Rc<dyn Fn(Rid, f32, f32)> = Rc::new(|item, x, y| {
        if let Some(n) = script_at(item) {
            rename_script_inline(&n, x, y);
        }
    });
    lively::on_event(scripts, move |e| lively::tree_rename_event(scripts, e, rename.clone()));
    // .sql files dropped on the list become saved scripts
    lively::file_target(scripts, |p| lively::has_ext(p, &["sql", "txt", "ddl", "psql", "pgsql"]), |paths, _, _| {
        for p in paths {
            let name = std::path::Path::new(&p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match lively::read_text(&p).and_then(|t| records::write_script(&name, &t, true).map_err(|e| e.message)) {
                Ok(n) => crate::views::motion::toast_ok(&format!("Saved as the script {n}")),
                Err(e) => toast_error(&e),
            }
        }
        load_scripts();
    });
    rt::on("sql.hist-reload", load_history);
    rt::on("sql.hist-clear", || {
        let Some(id) = st(|s| s.history.0.clone()) else { return };
        let name = conn(&id).map(|c| c.name).unwrap_or_default();
        if !kit::confirm_action("Clear history", &format!("Forget every statement that was run on {name}?"), "Clear", true) {
            return;
        }
        records::history_clear(&id);
        load_history();
    });
    crate::views::on_list_activate(w("sql.history"), |i| history_pick(i as usize));
    kit::on_combo(w("sql.hconn"), |i| {
        let id = st(|s| s.conns.get(i as usize).map(|c| c.id.clone()));
        if let Some(id) = id {
            st(|s| s.current = Some(id));
            load_history();
        }
    });
    ui::on_tab_changed(w("sql.side"), |i| {
        if i == 1 {
            load_scripts();
        } else if i == 2 {
            load_history();
        }
        // 3: the Saved tab draws itself in render_side
        render_side();
    });
    sqlui::saved::build(w("sql.saved"));
    restore_tabs();
}

// ---------- state ----------

/// Reads the saved connections and their states again, and redraws what changed.
pub fn refresh_state() {
    if !st(|s| s.built) {
        return;
    }
    let raw = app::with(|a| a.store.items("databases"));
    let conns: Vec<ConnRec> = raw.iter().map(ConnRec::from_json).filter(|c| !c.id.is_empty()).collect();
    let statuses: HashMap<String, manager::Status> = conns.iter().map(|c| (c.id.clone(), manager::status(&c.id))).collect();
    let mut gone = Vec::new();
    st(|s| {
        for c in &conns {
            let connected = statuses.get(&c.id).is_some_and(|x| x.state == "connected");
            if !connected && s.metas.remove(&c.id).is_some() {
                gone.push(c.id.clone());
            }
        }
        s.conns = conns;
        s.statuses = statuses;
        s.folders = records::saved_folders();
    });
    for id in &gone {
        // what the tree knew belongs to the connection that is gone
        structure_changed(id);
    }
    let sig = st(|s| {
        let conns = s.conns.iter().map(|c| format!("{}:{}:{}:{}:{}:{}:{}:{}", c.id, c.name, c.color, c.env, c.folder, c.read_only, s.statuses.get(&c.id).map(|x| x.state).unwrap_or(""), s.statuses.get(&c.id).and_then(|x| x.error.clone()).unwrap_or_default())).collect::<Vec<_>>().join(",");
        format!("{conns}|{}", s.folders.join(","))
    });
    let changed = st(|s| std::mem::replace(&mut s.signature, sig.clone()) != sig);
    if changed {
        render_all();
    }
    let tabs = st(|s| s.tabs.clone());
    for t in tabs {
        t.on_state();
    }
}

fn render_all() {
    if !st(|s| s.built) {
        return;
    }
    let n = st(|s| s.conns.len());
    ui::set_text(w("sql.count"), &if n > 0 { n.to_string() } else { String::new() });
    render_side();
    render_tabs();
}

// ---------- the tree ----------

fn ensure_then(key: &str, loader: impl FnOnce() -> Result<Data, SqlError> + Send + 'static, then: impl Fn() + 'static) {
    let start = st(|s| {
        if s.cache.contains_key(key) {
            false
        } else {
            s.cache.insert(key.to_string(), Entry { loading: true, ..Default::default() });
            true
        }
    });
    if !start {
        if !st(|s| s.cache.get(key).is_some_and(|e| e.loading)) {
            then();
        }
        return;
    }
    let key = key.to_string();
    kit::bg(loader, move |r| {
        let still = st(|s| {
            let Some(e) = s.cache.get_mut(&key) else { return false };
            e.loading = false;
            match r {
                Ok(d) => {
                    e.data = Some(d);
                    e.error = None;
                }
                Err(err) => e.error = Some(err.message),
            }
            true
        });
        if still {
            then();
        }
    });
}

/// The data of a key, loading it when it is not there yet (the tree is drawn again once it came).
fn ensure(key: &str, loader: impl FnOnce() -> Result<Data, SqlError> + Send + 'static) -> (Option<Data>, Option<String>, bool) {
    if !st(|s| s.cache.contains_key(key)) {
        ensure_then(key, loader, render_tree);
    }
    st(|s| s.cache.get(key).map(|e| (e.data.clone(), e.error.clone(), e.loading)).unwrap_or((None, None, true)))
}

fn forget(prefix: &str) {
    st(|s| s.cache.retain(|k, _| !k.starts_with(prefix)));
}

/// After anything that changes structure: forget what the tree and the autocomplete knew about that connection.
pub fn structure_changed(id: &str) {
    forget(&format!("dbs|{id}"));
    forget(&format!("sch|{id}|"));
    forget(&format!("obj|{id}|"));
    forget(&format!("tbl|{id}|"));
    st(|s| s.completions.retain(|k, _| !k.starts_with(&format!("{id}|"))));
    render_tree();
}

struct Row {
    parent: Option<usize>,
    label: String,
    color: Option<(f32, f32, f32)>,
    /// a coloured dot before the label (#rrggbb)
    icon: Option<String>,
    node: Node,
}

fn blank(key: String, kind: &str, conn: &str, ctx: Ctx) -> Node {
    Node { key, kind: kind.into(), conn: conn.into(), ctx, item: None, group: String::new(), column: String::new(), expandable: false }
}

fn note(out: &mut Vec<Row>, parent: usize, text: &str, conn: &str) {
    out.push(Row { parent: Some(parent), label: text.to_string(), color: None, icon: None, node: blank(String::new(), "note", conn, Ctx::default()) });
}

fn table_rows(out: &mut Vec<Row>, parent: usize, c: &str, ctx: &Ctx, name: &str, kind: &str, key: &str) {
    let (id, ctx2, name2) = (c.to_string(), ctx.clone(), name.to_string());
    let (data, error, loading) = ensure(&tbl_key(c, ctx, name), move || manager::table(&id, &ctx2.named(&name2)).map(Data::Table));
    if let Some(e) = error {
        note(out, parent, &e, c);
    } else if loading && data.is_none() {
        note(out, parent, "\u{f110}  Loading…", c);
    }
    let Some(Data::Table(info)) = data else { return };
    let base = |k: String, kind: &str| blank(k, kind, c, ctx.named(name));
    for col in &info.columns {
        let mut n = base(format!("{key}|col|{}", col.name), "column");
        n.column = col.name.clone();
        out.push(Row { parent: Some(parent), label: format!("{} {}   {}{}", if col.pk { "\u{f084}" } else { "·" }, col.name, col.type_, if col.nullable { "" } else { " not null" }), color: None, icon: None, node: n });
    }
    if kind != "table" {
        return;
    }
    for i in info.indexes.iter().filter(|i| !i.primary) {
        out.push(Row { parent: Some(parent), label: format!("\u{f0cb} {}   {}({})", i.name, if i.unique { "unique " } else { "" }, i.columns.join(", ")), color: None, icon: None, node: base(format!("{key}|idx|{}", i.name), "index") });
    }
    for f in &info.foreign_keys {
        out.push(Row { parent: Some(parent), label: format!("→ {}   ({}) → {}", f.name, f.columns.join(", "), f.ref_table), color: None, icon: None, node: base(format!("{key}|fk|{}", f.name), "fk") });
    }
}

fn object_rows(out: &mut Vec<Row>, parent: usize, c: &str, ctx: &Ctx, filter: &str, open: &HashSet<String>) {
    let (id, ctx2) = (c.to_string(), ctx.clone());
    let (data, error, loading) = ensure(&obj_key(c, ctx), move || manager::objects(&id, &ctx2).map(Data::Objects));
    if let Some(e) = error {
        note(out, parent, &e, c);
    } else if loading && data.is_none() {
        note(out, parent, "\u{f110}  Loading…", c);
    }
    let Some(Data::Objects(objs)) = data else { return };
    let prefix = format!("{c}|{}|{}", ctx.db_str(), ctx.schema_str());
    for (group, label, kind) in GROUPS {
        let all = match group {
            "tables" => &objs.tables,
            "views" => &objs.views,
            "procedures" => &objs.procedures,
            "functions" => &objs.functions,
            "sequences" => &objs.sequences,
            _ => &objs.triggers,
        };
        let Some(all) = all else { continue };
        if all.is_empty() && group != "tables" && group != "views" {
            continue;
        }
        let items: Vec<&ObjItem> = all.iter().filter(|x| filter.is_empty() || x.name.to_lowercase().contains(filter)).collect();
        if !filter.is_empty() && items.is_empty() {
            continue;
        }
        let gkey = format!("g|{prefix}|{group}");
        let mut g = blank(gkey.clone(), "group", c, ctx.clone());
        g.group = group.into();
        g.expandable = true;
        let count = if filter.is_empty() { all.len().to_string() } else { format!("{} of {}", items.len(), all.len()) };
        out.push(Row { parent: Some(parent), label: format!("{label}   {count}"), color: None, icon: None, node: g });
        let gi = out.len() - 1;
        if !(open.contains(&gkey) || !filter.is_empty()) {
            note(out, gi, "…", c);
            continue;
        }
        if items.is_empty() {
            note(out, gi, if group == "tables" { "No tables yet. Right-click to create one." } else { "None." }, c);
        }
        for item in items {
            let key = format!("o|{prefix}|{kind}|{}", item.id.clone().unwrap_or_else(|| item.name.clone()));
            let expandable = kind == "table" || kind == "view";
            let sub = match kind {
                "table" => item.rows.map(|r| format!("~{}", kit::count(r.max(0) as u64))).unwrap_or_default(),
                "trigger" => format!("on {}", item.table.clone().unwrap_or_default()),
                _ => item.info.clone(),
            };
            let icon = match kind {
                "table" => "\u{f0ce}",
                "view" => "\u{f06e}",
                "procedure" => "\u{f013}",
                "function" => "ƒ",
                "sequence" => "#",
                _ => "\u{f0e7}",
            };
            let mut n = blank(key.clone(), kind, c, ctx.named(&item.name));
            n.item = Some(item.clone());
            n.expandable = expandable;
            out.push(Row { parent: Some(gi), label: format!("{icon} {}{}", item.label.clone().unwrap_or_else(|| item.name.clone()), if sub.is_empty() { String::new() } else { format!("   {sub}") }), color: None, icon: None, node: n });
            let oi = out.len() - 1;
            if expandable {
                if open.contains(&key) {
                    table_rows(out, oi, c, ctx, &item.name, kind, &key);
                } else {
                    note(out, oi, "…", c);
                }
            }
        }
    }
}

/// The navigator's colour of an environment tag (prod red, test amber), readable on the theme in use.
pub fn env_color(env: &str) -> Option<&'static str> {
    let dark = ui::app_is_dark();
    match env {
        "prod" => Some(if dark { "#f87171" } else { "#dc2626" }),
        "test" => Some(if dark { "#fbbf24" } else { "#b45309" }),
        _ => None,
    }
}

/// A small filled dot of a colour, as a texture for tree items and tabs (made once per colour).
fn dot(hex: &str) -> Rid {
    thread_local! { static DOTS: RefCell<HashMap<String, Rid>> = RefCell::new(HashMap::new()); }
    if let Some(t) = DOTS.with(|d| d.borrow().get(hex).copied()) {
        return t;
    }
    let svg = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><circle cx="8" cy="8" r="5.5" fill="{hex}"/></svg>"#);
    let t = unsafe { Rtexture_create_from_svg(svg.as_ptr() as *const _, svg.len(), 1.0) };
    DOTS.with(|d| d.borrow_mut().insert(hex.to_string(), t));
    t
}

/// Is the connection shown while the navigator filter is `filter`? Connected ones always are (their tables are
/// filtered), the others when their name, folder or host matches.
fn conn_shown(c: &ConnRec, filter: &str) -> bool {
    filter.is_empty() || manager::is_connected(&c.id) || c.name.to_lowercase().contains(filter) || c.folder.to_lowercase().contains(filter) || c.host.to_lowercase().contains(filter)
}

/// The folder rows (and in them their folders and connections) inside `parent`, then the connections of `parent`.
fn folder_rows(out: &mut Vec<Row>, parent_row: Option<usize>, parent: &str, all: &[String], conns: &[ConnRec], filter: &str, open: &HashSet<String>) {
    let conn_folders: Vec<String> = conns.iter().map(|c| c.folder.clone()).collect();
    for f in records::sub_folders(all, parent) {
        let count = records::folder_count(&conn_folders, f);
        if !filter.is_empty() && count == 0 {
            continue;
        }
        let closed = filter.is_empty() && st(|s| s.closed_folders.contains(f.as_str()));
        let mut n = blank(format!("f|{f}"), "folder", "", Ctx::default());
        n.group = f.clone();
        n.expandable = true;
        out.push(Row { parent: parent_row, label: format!("{} {}   {count}", if closed { "\u{f07b}" } else { "\u{f07c}" }, records::folder_name(f)), color: None, icon: None, node: n });
        let fi = out.len() - 1;
        folder_rows(out, Some(fi), f, all, conns, filter, open);
        if out.len() == fi + 1 {
            note(out, fi, "Empty. Right-click a connection > Move to folder…", "");
        }
    }
    for c in conns.iter().filter(|c| c.folder == parent) {
        conn_rows(out, parent_row, c, filter, open);
    }
}

/// The sort dropdowns (src/views/sort.rs) of the saved connections and of the saved scripts.
const CONN_SORT: &str = "sql.connections";
const CONN_MODES: [Mode; 7] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed, Mode::Newest, Mode::Oldest, Mode::Status, Mode::Kind];
const SCRIPT_SORT: &str = "sql.scripts";
const SCRIPT_MODES: [Mode; 3] = [Mode::NameAsc, Mode::NameDesc, Mode::LastUsed];

/// The saved connections in the order the dropdown says (in each folder of the navigator).
fn sort_conns(conns: &mut Vec<ConnRec>) {
    let keys = sort::Keys::new(|c: &ConnRec| c.name.clone())
        .used(|c: &ConnRec| sort::time_field(&c.raw, sort::USED_FIELDS))
        .created(|c: &ConnRec| sort::time_of(&J::String(c.created_at.clone())))
        .status(|c: &ConnRec| match status(&c.id).state {
            "connected" => "0".to_string(),
            "connecting" => "1".to_string(),
            _ => "2".to_string(),
        })
        .kind(|c: &ConnRec| c.kind.map(|k| k.label().to_string()).unwrap_or_else(|| c.kind_text.clone()));
    sort::apply(conns, sort::mode(CONN_SORT, &CONN_MODES), &keys);
}

fn rows() -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    let filter = st(|s| s.filter.clone());
    let open = st(|s| s.open.clone());
    let mut conns: Vec<ConnRec> = st(|s| s.conns.clone()).into_iter().filter(|c| conn_shown(c, &filter)).collect();
    sort_conns(&mut conns);
    let saved = st(|s| s.folders.clone());
    let conn_folders: Vec<String> = conns.iter().map(|c| c.folder.clone()).collect();
    let all = records::all_folders(&conn_folders, if filter.is_empty() { &saved } else { &[] });
    folder_rows(&mut out, None, "", &all, &conns, &filter, &open);
    out
}

/// A connection's row and, when it is connected and open, what is in it.
fn conn_rows(out: &mut Vec<Row>, parent: Option<usize>, c: &ConnRec, filter: &str, open: &HashSet<String>) {
    let filter = filter.to_string();
    let open = open.clone();
    {
        let key = format!("c|{}", c.id);
        let status = status(&c.id);
        let connected = status.state == "connected";
        let state = match status.state {
            "off" => {
                if status.error.is_some() {
                    "failed".to_string()
                } else {
                    c.kind().label().to_string()
                }
            }
            s => s.to_string(),
        };
        let tags = format!("{}{}", if c.env == "prod" { "  PROD" } else if c.env == "test" { "  TEST" } else { "" }, if c.read_only { "  RO" } else { "" });
        let mut n = blank(key.clone(), "conn", &c.id, Ctx::default());
        n.expandable = connected;
        // production and test connections: the whole row in red / amber, the connection's own colour on its dot
        let (label, color, icon) = match env_color(&c.env) {
            Some(env) => (format!("{}{tags}   {state}", c.name), Some(kit::rgb(env)), Some(c.color.clone())),
            None => (format!("● {}{tags}   {state}", c.name), Some(kit::rgb(&c.color)), None),
        };
        out.push(Row { parent, label, color, icon, node: n });
        let ci = out.len() - 1;
        if !connected {
            return;
        }
        if !open.contains(&key) {
            note(out, ci, "…", &c.id);
            return;
        }
        let Some(m) = meta(&c.id) else {
            note(out, ci, "\u{f110}  Loading…", &c.id);
            return;
        };
        if !m.has_databases {
            object_rows(out, ci, &c.id, &Ctx::default(), &filter, &open);
            return;
        }
        let id = c.id.clone();
        let (dbs, error, loading) = ensure(&format!("dbs|{}", c.id), move || manager::databases(&id).map(Data::Dbs));
        if let Some(e) = error {
            note(out, ci, &e, &c.id);
        } else if loading && dbs.is_none() {
            note(out, ci, "\u{f110}  Loading…", &c.id);
        }
        let Some(Data::Dbs(dbs)) = dbs else { return };
        for d in dbs {
            let dkey = format!("d|{}|{}", c.id, d.name);
            let sub = if d.name == m.default_db { "   default" } else if d.system { "   system" } else { "" };
            let mut dn = blank(dkey.clone(), "database", &c.id, Ctx::db(Some(&d.name)));
            dn.expandable = true;
            out.push(Row { parent: Some(ci), label: format!("\u{f1c0} {}{sub}", d.name), color: None, icon: None, node: dn });
            let di = out.len() - 1;
            if !open.contains(&dkey) {
                note(out, di, "…", &c.id);
                continue;
            }
            if !m.has_schemas {
                object_rows(out, di, &c.id, &Ctx::db(Some(&d.name)), &filter, &open);
                continue;
            }
            let (id, db) = (c.id.clone(), d.name.clone());
            let (schemas, error, loading) = ensure(&format!("sch|{}|{}", c.id, d.name), move || manager::schemas(&id, Some(&db)).map(Data::Dbs));
            if let Some(e) = error {
                note(out, di, &e, &c.id);
            } else if loading && schemas.is_none() {
                note(out, di, "\u{f110}  Loading…", &c.id);
            }
            let Some(Data::Dbs(schemas)) = schemas else { continue };
            for sch in schemas {
                let skey = format!("s|{}|{}|{}", c.id, d.name, sch.name);
                let sub = if Some(sch.name.as_str()) == m.default_schema { "   default" } else if sch.system { "   system" } else { "" };
                let ctx = Ctx { db: Some(d.name.clone()), schema: Some(sch.name.clone()), ..Default::default() };
                let mut sn = blank(skey.clone(), "schema", &c.id, ctx.clone());
                sn.expandable = true;
                out.push(Row { parent: Some(di), label: format!("\u{f07b} {}{sub}", sch.name), color: None, icon: None, node: sn });
                let si = out.len() - 1;
                if open.contains(&skey) {
                    object_rows(out, si, &c.id, &ctx, &filter, &open);
                } else {
                    note(out, si, "…", &c.id);
                }
            }
        }
    }
}

fn render_tree() {
    if !st(|s| s.built && s.visible) {
        return;
    }
    let tree = w("sql.tree");
    let rows = rows();
    unsafe { Rtree_view_clear_items(tree) };
    let mut items: Vec<Rid> = Vec::with_capacity(rows.len());
    let mut nodes = HashMap::new();
    let selected = st(|s| s.selected.clone());
    let mut sel_item = R_INVALID_ID;
    let open = st(|s| s.open.clone());
    let filtering = st(|s| !s.filter.is_empty());
    for r in &rows {
        let parent = r.parent.map(|p| items[p]).unwrap_or(R_INVALID_ID);
        let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&r.label).as_ptr()) };
        if let Some(hex) = &r.icon {
            let t = dot(hex);
            if t != R_INVALID_ID {
                unsafe { Rtree_item_set_icon(item, t, 0.0, 0.0, 1.0, 1.0) };
            }
        }
        if let Some((cr, cg, cb)) = r.color {
            unsafe { Rtree_item_set_text_color(item, cr, cg, cb, 1.0) };
        } else if r.node.kind == "note" {
            unsafe { Rtree_item_set_text_color(item, 0.55, 0.6, 0.7, 1.0) };
        }
        items.push(item);
        if !r.node.key.is_empty() && Some(&r.node.key) == selected.as_ref() {
            sel_item = item;
        }
        nodes.insert(item, r.node.clone());
    }
    // expand once the children are there
    let closed = st(|s| s.closed_folders.clone());
    for (i, r) in rows.iter().enumerate() {
        let folder_open = r.node.kind == "folder" && (filtering || !closed.contains(&r.node.group));
        if r.node.expandable && (folder_open || open.contains(&r.node.key) || (filtering && r.node.kind == "group")) {
            unsafe { Rtree_item_set_expanded(items[i], 1) };
        }
    }
    st(|s| s.nodes = nodes);
    if sel_item != R_INVALID_ID {
        unsafe {
            Rtree_view_set_selected_item(tree, sel_item);
            Rtree_view_scroll_to_item(tree, sel_item);
        }
    }
    ui::visible(w("sql.tree-empty"), rows.is_empty());
    if rows.is_empty() {
        let any = st(|s| !s.conns.is_empty());
        ui::set_text(w("sql.tree-empty"), if any { "No connection matches the filter." } else { EMPTY_TREE });
    }
}

const ENGINES: &str = "MySQL / MariaDB, PostgreSQL, SQLite, SQL Server, DuckDB, ClickHouse, CockroachDB, TiDB or libSQL / Turso";
const EMPTY_TREE: &str = "No database connections yet. Click + Connection to add MySQL / MariaDB, PostgreSQL, SQLite, SQL Server, DuckDB, ClickHouse, CockroachDB, TiDB or libSQL / Turso.";

/// Opened or closed with the arrow: the set of open nodes follows, and what was never loaded loads.
fn watch_expansion() {
    let nodes: Vec<(Rid, String)> = st(|s| s.nodes.iter().filter(|(_, n)| n.expandable).map(|(r, n)| (*r, n.key.clone())).collect());
    let mut opened = Vec::new();
    let mut closed = Vec::new();
    let filtering = st(|s| !s.filter.is_empty());
    for (item, key) in nodes {
        let expanded = unsafe { Rtree_item_is_expanded(item) } != 0;
        if let Some(path) = key.strip_prefix("f|") {
            // folders: open unless closed; only the icon changes
            let was_open = !st(|s| s.closed_folders.contains(path));
            if !filtering && expanded != was_open {
                st(|s| if expanded { s.closed_folders.remove(path) } else { s.closed_folders.insert(path.to_string()) });
                let icon = if expanded { "\u{f07c}" } else { "\u{f07b}" };
                let label = unsafe { text(Rtree_item_get_text(item)) };
                if let Some((_, rest)) = label.split_once(' ') {
                    unsafe { Rtree_item_set_text(item, cstr(&format!("{icon} {rest}")).as_ptr()) };
                }
            }
            continue;
        }
        let known = st(|s| s.open.contains(&key));
        if expanded && !known {
            opened.push(key);
        } else if !expanded && known {
            closed.push(key);
        }
    }
    if !closed.is_empty() {
        st(|s| {
            for k in &closed {
                s.open.remove(k);
            }
        });
    }
    if let Some(k) = opened.first() {
        toggle(k, Some(true));
    }
}

fn toggle(key: &str, force: Option<bool>) {
    let want = force.unwrap_or_else(|| !st(|s| s.open.contains(key)));
    st(|s| {
        if want {
            s.open.insert(key.to_string());
        } else {
            s.open.remove(key);
        }
    });
    // the first look into a database or schema shows its tables right away
    if want && (key.starts_with("d|") || key.starts_with("s|") || key.starts_with("c|")) {
        let parts: Vec<&str> = key.split('|').collect();
        let id = parts.get(1).copied().unwrap_or("");
        if let Some(m) = meta(id) {
            st(|s| {
                if key.starts_with("c|") && !m.has_databases {
                    s.open.insert(format!("g|{id}|||tables"));
                } else if key.starts_with("d|") && !m.has_schemas {
                    s.open.insert(format!("g|{id}|{}||tables", parts.get(2).unwrap_or(&"")));
                } else if key.starts_with("s|") {
                    s.open.insert(format!("g|{id}|{}|{}|tables", parts.get(2).unwrap_or(&""), parts.get(3).unwrap_or(&"")));
                }
                // a server with one interesting database: open the default one with the connection
                if key.starts_with("c|") && m.has_databases && !m.default_db.is_empty() && !s.open.iter().any(|k| k.starts_with(&format!("d|{id}|"))) {
                    s.open.insert(format!("d|{id}|{}", m.default_db));
                    match (m.has_schemas, m.default_schema) {
                        (true, Some(sch)) => {
                            s.open.insert(format!("s|{id}|{}|{sch}", m.default_db));
                            s.open.insert(format!("g|{id}|{}|{sch}|tables", m.default_db));
                        }
                        (false, _) => {
                            s.open.insert(format!("g|{id}|{}||tables", m.default_db));
                        }
                        _ => {}
                    }
                }
            });
        }
    }
    render_tree();
}

fn select_node(n: &Node) {
    if n.key.is_empty() {
        return;
    }
    st(|s| s.selected = Some(n.key.clone()));
    if n.kind == "folder" {
        return;
    }
    let changed = st(|s| s.current.as_deref() != Some(n.conn.as_str()));
    if changed {
        st(|s| s.current = Some(n.conn.clone()));
        if unsafe { Rtab_view_get_active(w("sql.side")) } == 2 {
            load_history();
        }
    }
}

fn activate_row(n: &Node, item: Rid) {
    match n.kind.as_str() {
        "folder" => {
            let path = n.group.clone();
            st(|s| {
                if !s.closed_folders.remove(&path) {
                    s.closed_folders.insert(path.clone());
                }
            });
            render_tree();
        }
        "conn" => {
            if manager::is_connected(&n.conn) {
                let open = unsafe { Rtree_item_is_expanded(item) } != 0;
                toggle(&n.key, Some(!open));
            } else {
                let id = n.conn.clone();
                rt::later(0.0, move || {
                    connect(&id);
                });
            }
        }
        "table" | "view" => {
            open_table(&n.conn, &n.ctx, &n.kind, None, false, Ctx::default());
        }
        "procedure" | "function" | "sequence" | "trigger" => open_object(n),
        "column" => {
            ui::clipboard_set(&n.column);
            toast(&format!("Copied {}", n.column));
        }
        _ if n.expandable => {
            let open = unsafe { Rtree_item_is_expanded(item) } != 0;
            toggle(&n.key, Some(!open));
        }
        _ => {}
    }
}

fn open_object(n: &Node) {
    let item = n.item.clone().unwrap_or_default();
    let extra = Ctx { id: item.id, args: item.args, table: item.table, ..Default::default() };
    open_table(&n.conn, &n.ctx, &n.kind, None, false, extra);
}

fn refresh_node(n: &Node) {
    let id = &n.conn;
    match n.kind.as_str() {
        "conn" => {
            forget(&format!("dbs|{id}"));
            forget(&format!("sch|{id}|"));
            forget(&format!("obj|{id}|"));
            forget(&format!("tbl|{id}|"));
        }
        "database" => {
            forget(&format!("sch|{id}|{}", n.ctx.db_str()));
            forget(&format!("obj|{id}|{}|", n.ctx.db_str()));
            forget(&format!("tbl|{id}|{}|", n.ctx.db_str()));
        }
        "schema" | "group" => {
            forget(&obj_key(id, &n.ctx));
            forget(&format!("tbl|{id}|{}|{}|", n.ctx.db_str(), n.ctx.schema_str()));
        }
        _ => {
            if let Some(name) = &n.ctx.name {
                forget(&tbl_key(id, &n.ctx, name));
            }
        }
    }
    st(|s| s.completions.clear());
    render_tree();
}

/// The name of a table as a script writes it: plain when it can be, quoted otherwise.
pub fn qualified(kind: Kind, has_schemas: bool, ctx: &Ctx) -> String {
    let q = |n: &str| match kind.family() {
        Kind::Mysql | Kind::Clickhouse => format!("`{}`", n.replace('`', "``")),
        Kind::Mssql => format!("[{}]", n.replace(']', "]]")),
        _ => format!("\"{}\"", n.replace('"', "\"\"")),
    };
    let plain = |n: &str| {
        let simple_lower = n.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c == '_') && n.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        let simple_any = n.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if simple_lower || (kind.family() != Kind::Postgres && kind != Kind::Duckdb && simple_any) {
            n.to_string()
        } else {
            q(n)
        }
    };
    let mut parts = Vec::new();
    if has_schemas {
        if let Some(s) = &ctx.schema {
            parts.push(plain(s));
        }
    }
    parts.push(plain(ctx.name_str()));
    parts.join(".")
}

/// F5 refreshes the selected node, Delete drops the selected object.
unsafe extern "C" fn tree_keys(_t: Rid, e: *const REvent, _d: *mut std::ffi::c_void) -> i32 {
    let e = &*e;
    if e.type_ != R_EVENT_KEY_DOWN || (e.key != R_KEY_F5 && e.key != R_KEY_DELETE) {
        return 0;
    }
    let item = Rtree_view_get_selected_item(w("sql.tree"));
    let Some(n) = st(|s| s.nodes.get(&item).cloned()) else { return 0 };
    if e.key == R_KEY_F5 {
        rt::later(0.0, move || refresh_node(&n));
        return 1;
    }
    if matches!(n.kind.as_str(), "table" | "view" | "procedure" | "function" | "sequence" | "trigger") && !conn(&n.conn).is_some_and(|c| c.read_only) {
        rt::later(0.0, move || drop_object(&n, &n.kind));
        return 1;
    }
    0
}

/// Closes the tabs `which` picks, each asking as its close button does.
fn close_tabs(which: impl Fn(&Rc<dyn Tab>) -> bool) {
    let list: Vec<Rc<dyn Tab>> = st(|s| s.tabs.iter().filter(|t| which(t)).cloned().collect());
    for t in list {
        if t.close() {
            remove_tab(&t.id());
        }
    }
}

/// A menu item that acts on the node and its connection.
fn act(items: &mut Vec<kit::Item>, label: &str, n: &Node, f: impl Fn(&Node, &str) + 'static) {
    let n = n.clone();
    items.push(kit::item(label, move || f(&n, &n.conn)));
}

/// What a row offers (right-click).
fn row_menu(n: &Node, x: f32, y: f32) {
    if n.kind == "folder" {
        return folder_menu(&n.group, x, y);
    }
    let id = n.conn.clone();
    let Some(c) = conn(&id) else { return };
    let connected = manager::is_connected(&id);
    let m = if connected { meta(&id) } else { None };
    let ro = c.read_only;
    let mut items: Vec<kit::Item> = Vec::new();
    match n.kind.as_str() {
        "conn" => {
            if connected {
                act(&mut items, "Disconnect", n, |_, id| disconnect(id));
            } else {
                act(&mut items, "Connect", n, |_, id| {
                    connect(id);
                });
            }
            act(&mut items, "New SQL script", n, |_, id| {
                open_editor(Some(id.to_string()), None, "", None, None);
            });
            items.push(kit::sep());
            if let Some(m) = &m {
                if !m.has_databases {
                    act(&mut items, "ER diagram", n, |_, id| open_er(id, &Ctx::default()));
                }
                if m.sessions {
                    act(&mut items, "Sessions", n, |_, id| open_tool("sessions", id, None));
                }
                if m.users {
                    let db = m.default_db.clone();
                    act(&mut items, "Users and privileges", n, move |_, id| open_tool("users", id, Some(db.clone())));
                }
                act(&mut items, "Backup / Restore", n, |_, id| sqlui::backup::open(id, None));
                act(&mut items, "Saved tasks", n, |_, _| sqlui::backup::open_tasks());
                if !m.has_databases {
                    act(&mut items, "Generate DDL script", n, |_, id| sqlui::gensql::database_ddl(id, &Ctx::default()));
                }
                act(&mut items, "Convert SQL to another dialect…", n, |_, id| sqlui::gensql::convert_dialog(Some(id.to_string()), ""));
                act(&mut items, "Monitoring dashboard", n, |_, id| sqlui::monitor::open(id));
                act(&mut items, "Query builder", n, |n, id| sqlui::qbuilder::open(id, &n.ctx));
                act(&mut items, "Compare schemas / data…", n, |n, id| sqlui::compare::open(id, &n.ctx));
                act(&mut items, "Sync databases…", n, |n, id| {
                    sqlui::sync::open(id, &n.ctx);
                });
                act(&mut items, "Transfer data…", n, |n, id| sqlui::xfer::open(id, &n.ctx));
                act(&mut items, "Generate data…", n, |n, id| sqlui::generate::open(id, &n.ctx));
                act(&mut items, "Copy with masking…", n, |n, id| sqlui::mask::open(id, &n.ctx));
                act(&mut items, "Migrate whole database…", n, |n, id| sqlui::migration::open(id, &n.ctx));
                act(&mut items, "Migrations…", n, |n, id| sqlui::compare::migrations::open(&sqlcore::copy::Place { conn: id.to_string(), db: n.ctx.db.clone(), schema: n.ctx.schema.clone() }));
                if m.can_create_database && !ro {
                    act(&mut items, "Create database…", n, |_, id| create_container(id, "createDatabase", None));
                }
                act(&mut items, "Refresh", n, |n, _| refresh_node(n));
                items.push(kit::sep());
            }
            act(&mut items, "Edit connection…", n, |_, id| connection_dialog(conn(id)));
            act(&mut items, "Move to folder…", n, |_, id| move_to_folder(&[id.to_string()]));
            act(&mut items, "New folder…", n, |_, id| new_folder(&conn(id).map(|c| c.folder).unwrap_or_default()));
            act(&mut items, "Duplicate", n, |_, id| duplicate(id));
            act(&mut items, "Export connection…", n, |_, id| export_connections(vec![id.to_string()], &conn(id).map(|c| c.name).unwrap_or_default()));
            act(&mut items, "Delete…", n, |_, id| delete_connection(id));
        }
        "database" => {
            let has_schemas = m.as_ref().is_some_and(|m| m.has_schemas);
            act(&mut items, "New SQL script", n, |n, id| {
                open_editor(Some(id.to_string()), n.ctx.db.clone(), "", None, None);
            });
            if !has_schemas {
                act(&mut items, "ER diagram", n, |n, id| open_er(id, &n.ctx));
                if !ro {
                    act(&mut items, "New table…", n, |n, id| {
                        open_table(id, &n.ctx, "table", None, true, Ctx::default());
                    });
                }
            }
            act(&mut items, "Backup / Restore", n, |n, id| sqlui::backup::open(id, n.ctx.db.clone()));
            if !has_schemas {
                act(&mut items, "Query builder", n, |n, id| sqlui::qbuilder::open(id, &n.ctx));
            }
            act(&mut items, "Generate DDL script", n, |n, id| sqlui::gensql::database_ddl(id, &n.ctx));
            act(&mut items, "Convert SQL to another dialect…", n, |_, id| sqlui::gensql::convert_dialog(Some(id.to_string()), ""));
            act(&mut items, "Compare schemas / data…", n, |n, id| sqlui::compare::open(id, &n.ctx));
            act(&mut items, "Sync databases…", n, |n, id| {
                sqlui::sync::open(id, &n.ctx);
            });
            act(&mut items, "Transfer data…", n, |n, id| sqlui::xfer::open(id, &n.ctx));
            act(&mut items, "Generate data…", n, |n, id| sqlui::generate::open(id, &n.ctx));
            act(&mut items, "Copy with masking…", n, |n, id| sqlui::mask::open(id, &n.ctx));
            act(&mut items, "Migrate whole database…", n, |n, id| sqlui::migration::open(id, &n.ctx));
            act(&mut items, "Migrations…", n, |n, id| sqlui::compare::migrations::open(&sqlcore::copy::Place { conn: id.to_string(), db: n.ctx.db.clone(), schema: n.ctx.schema.clone() }));
            if m.as_ref().is_some_and(|m| m.users && m.kind == Kind::Mssql) {
                act(&mut items, "Users and privileges", n, |n, id| open_tool("users", id, n.ctx.db.clone()));
            }
            if m.as_ref().is_some_and(|m| m.can_create_schema) && !ro {
                act(&mut items, "Create schema…", n, |n, id| create_container(id, "createSchema", n.ctx.db.clone()));
            }
            act(&mut items, "Refresh", n, |n, _| refresh_node(n));
            if !ro {
                items.push(kit::sep());
                act(&mut items, "Drop database…", n, |n, _| drop_object(n, "database"));
            }
        }
        "schema" => {
            let pg = m.as_ref().is_some_and(|m| m.kind.family() == Kind::Postgres);
            act(&mut items, "New SQL script", n, move |n, id| {
                let text = if pg { format!("SET search_path TO \"{}\";\n\n", n.ctx.schema_str()) } else { String::new() };
                open_editor(Some(id.to_string()), n.ctx.db.clone(), &text, None, None);
            });
            act(&mut items, "ER diagram", n, |n, id| open_er(id, &n.ctx));
            act(&mut items, "Query builder", n, |n, id| sqlui::qbuilder::open(id, &n.ctx));
            act(&mut items, "Compare schemas / data…", n, |n, id| sqlui::compare::open(id, &n.ctx));
            act(&mut items, "Sync databases…", n, |n, id| {
                sqlui::sync::open(id, &n.ctx);
            });
            act(&mut items, "Transfer data…", n, |n, id| sqlui::xfer::open(id, &n.ctx));
            act(&mut items, "Generate data…", n, |n, id| sqlui::generate::open(id, &n.ctx));
            act(&mut items, "Copy with masking…", n, |n, id| sqlui::mask::open(id, &n.ctx));
            act(&mut items, "Migrate whole database…", n, |n, id| sqlui::migration::open(id, &n.ctx));
            act(&mut items, "Migrations…", n, |n, id| sqlui::compare::migrations::open(&sqlcore::copy::Place { conn: id.to_string(), db: n.ctx.db.clone(), schema: n.ctx.schema.clone() }));
            act(&mut items, "Generate DDL script", n, |n, id| sqlui::gensql::database_ddl(id, &n.ctx));
            act(&mut items, "Convert SQL to another dialect…", n, |_, id| sqlui::gensql::convert_dialog(Some(id.to_string()), ""));
            if !ro {
                act(&mut items, "New table…", n, |n, id| {
                    open_table(id, &n.ctx, "table", None, true, Ctx::default());
                });
            }
            act(&mut items, "Refresh", n, |n, _| refresh_node(n));
            if !ro {
                items.push(kit::sep());
                act(&mut items, "Drop schema…", n, |n, _| drop_object(n, "schema"));
            }
        }
        "group" => {
            if n.group == "tables" && !ro {
                act(&mut items, "New table…", n, |n, id| {
                    open_table(id, &n.ctx, "table", None, true, Ctx::default());
                });
                act(&mut items, "Select tables (truncate / drop)…", n, |n, id| open_tables(id, &n.ctx));
            }
            act(&mut items, "Refresh", n, |n, _| refresh_node(n));
        }
        "table" | "view" => {
            let Some(m) = m.clone() else { return };
            let qn = qualified(m.kind, m.has_schemas, &n.ctx);
            let is_table = n.kind == "table";
            act(&mut items, "Open data", n, |n, id| {
                open_table(id, &n.ctx, &n.kind, Some("data"), false, Ctx::default());
            });
            if is_table {
                act(&mut items, "Edit structure", n, |n, id| {
                    open_table(id, &n.ctx, &n.kind, Some("structure"), false, Ctx::default());
                });
            }
            act(&mut items, "View DDL", n, |n, id| {
                open_table(id, &n.ctx, &n.kind, Some("ddl"), false, Ctx::default());
            });
            let (q1, mssql) = (qn.clone(), m.kind == Kind::Mssql);
            act(&mut items, "New script: SELECT", n, move |n, id| {
                let text = if mssql { format!("SELECT *\nFROM {q1};\n") } else { format!("SELECT *\nFROM {q1}\nLIMIT 100;\n") };
                open_editor(Some(id.to_string()), n.ctx.db.clone(), &text, None, None);
            });
            act(&mut items, "Query builder", n, |n, id| sqlui::qbuilder::open(id, &n.ctx));
            items.push(kit::sep());
            let gens: &[(&str, &str)] = if is_table { &[("create", "CREATE"), ("select", "SELECT"), ("insert", "INSERT"), ("update", "UPDATE"), ("delete", "DELETE"), ("upsert", "UPSERT")] } else { &[("create", "CREATE"), ("select", "SELECT")] };
            for (what, label) in gens {
                let what = what.to_string();
                act(&mut items, &format!("Generate SQL: {label}"), n, move |n, id| sqlui::gensql::table_sql(id, &n.ctx, &n.kind, &what));
            }
            items.push(kit::sep());
            if is_table && !ro {
                act(&mut items, "Generate fake data…", n, |n, id| sqlui::fake::open(id, &n.ctx));
            }
            act(&mut items, "Compare data…", n, |n, id| sqlui::compare::open(id, &n.ctx));
            if n.kind == "table" {
                act(&mut items, "Sync table…", n, |n, id| {
                    sqlui::sync::open(id, &n.ctx);
                });
            }
            act(&mut items, "Transfer data…", n, |n, id| sqlui::xfer::open(id, &n.ctx));
            act(&mut items, "Generate data…", n, |n, id| sqlui::generate::open(id, &n.ctx));
            act(&mut items, "Copy with masking…", n, |n, id| sqlui::mask::open(id, &n.ctx));
            act(&mut items, "Export…", n, |n, id| sqlui::tools::export_dialog(id, n.ctx.db.clone(), sqlcore::transfer::Source { table: Some(n.ctx.clone()), ..Default::default() }, n.ctx.name_str()));
            if is_table && !ro {
                act(&mut items, "Import CSV…", n, |n, id| import_into(n, id));
            }
            act(&mut items, "Copy name", n, move |_, _| {
                ui::clipboard_set(&qn);
                toast("Copied");
            });
            act(&mut items, "Refresh", n, |n, _| refresh_node(n));
            if !ro {
                items.push(kit::sep());
                if is_table {
                    act(&mut items, "Truncate…", n, |n, _| truncate_table(n));
                }
                act(&mut items, &format!("Drop {}…", n.kind), n, |n, _| drop_object(n, &n.kind));
            }
        }
        "procedure" | "function" | "sequence" | "trigger" => {
            act(&mut items, "View DDL", n, |n, _| open_object(n));
            act(&mut items, "Copy name", n, |n, _| {
                ui::clipboard_set(&n.item.as_ref().map(|i| i.name.clone()).unwrap_or_default());
                toast("Copied");
            });
            if !ro {
                items.push(kit::sep());
                act(&mut items, &format!("Drop {}…", n.kind), n, |n, _| drop_object(n, &n.kind));
            }
        }
        "column" => {
            act(&mut items, "Copy name", n, |n, _| {
                ui::clipboard_set(&n.column);
                toast("Copied");
            });
        }
        _ => {}
    }
    kit::menu_at(x, y, items);
}

fn import_into(n: &Node, id: &str) {
    let (id2, ctx) = (id.to_string(), n.ctx.clone());
    match kit::wait(move || manager::table(&id2, &ctx)) {
        Ok(info) => {
            let cols: Vec<(String, String)> = info.columns.iter().filter(|c| c.generated.is_none()).map(|c| (c.name.clone(), c.type_.clone())).collect();
            let node = n.clone();
            sqlui::tools::import_dialog(id, n.ctx.clone(), cols, move || refresh_node(&node));
        }
        Err(e) => toast_error(&e.message),
    }
}

fn drop_object(n: &Node, kind: &str) {
    let item = n.item.clone().unwrap_or_default();
    let ctx = Ctx { args: item.args.clone(), table: item.table.clone(), info: Some(item.info.clone()).filter(|i| !i.is_empty()), ..n.ctx.clone() };
    let id = n.conn.clone();
    let (id2, ctx2, k2) = (id.clone(), ctx.clone(), kind.to_string());
    let sql = match kit::wait(move || manager::object_action(&id2, "drop", &k2, &ctx2, false)) {
        Ok(s) => s,
        Err(e) => return toast_error(&e.message),
    };
    let what = match kind {
        "database" => ctx.db_str().to_string(),
        "schema" => ctx.schema_str().to_string(),
        _ => ctx.name_str().to_string(),
    };
    let c = conn(&id);
    let prod = c.as_ref().is_some_and(|c| c.env == "prod");
    let intro = format!(
        "{what}{} will be gone for good{}.",
        if matches!(kind, "table" | "database" | "schema") { " and everything in it" } else { "" },
        if prod { format!(" from {}, a production connection", c.map(|c| c.name).unwrap_or_default()) } else { String::new() }
    );
    if !kit::confirm_statements(&format!("Drop {kind}"), &intro, &[sql], &format!("Drop {kind}"), true, "") {
        return;
    }
    let (id3, ctx3, k3) = (id.clone(), ctx.clone(), kind.to_string());
    match kit::wait(move || manager::object_action(&id3, "drop", &k3, &ctx3, true)) {
        Ok(_) => {
            toast(&format!("Dropped {what}"));
            // tabs of what is gone are closed
            let doomed: Vec<String> = st(|s| {
                s.tabs
                    .iter()
                    .filter(|t| t.conn_id().as_deref() == Some(id.as_str()))
                    .filter(|t| {
                        let Some(tt) = t.as_any().downcast_ref::<sqlui::table::TableTab>() else { return false };
                        if tt.creating() {
                            return false;
                        }
                        let c2 = tt.ctx();
                        match kind {
                            "database" => c2.db == ctx.db,
                            "schema" => c2.db == ctx.db && c2.schema == ctx.schema,
                            _ => tt.matches(&id, &ctx, kind),
                        }
                    })
                    .map(|t| t.id())
                    .collect()
            });
            for t in doomed {
                remove_tab(&t);
            }
            structure_changed(&id);
        }
        Err(e) => toast_error(&e.message),
    }
}

fn truncate_table(n: &Node) {
    let (id, ctx) = (n.conn.clone(), n.ctx.clone());
    let (id2, ctx2) = (id.clone(), ctx.clone());
    let sql = match kit::wait(move || manager::object_action(&id2, "truncate", "table", &ctx2, false)) {
        Ok(s) => s,
        Err(e) => return toast_error(&e.message),
    };
    if !kit::confirm_statements("Truncate table", &format!("Every row of {} is deleted. The table itself stays.", ctx.name_str()), &[sql], "Delete all rows", true, "") {
        return;
    }
    let (id3, ctx3) = (id.clone(), ctx.clone());
    match kit::wait(move || manager::object_action(&id3, "truncate", "table", &ctx3, true)) {
        Ok(_) => {
            toast(&format!("{} is empty now", ctx.name_str()));
            structure_changed(&id);
        }
        Err(e) => toast_error(&e.message),
    }
}

fn create_container(id: &str, action: &str, db: Option<String>) {
    let what = if action == "createDatabase" { "database" } else { "schema" };
    let (id2, action2) = (id.to_string(), action.to_string());
    let created = Rc::new(RefCell::new(String::new()));
    let c2 = created.clone();
    let body = r#"<TextInput Name="sqlc.name" Placeholder="Name"/>"#;
    let r = kit::dialog(&format!("Create {what}"), 420, body, &[("go", "Create", "primary")], "Cancel", |c| unsafe { Rwidget_focus(find(c, "sqlc.name")) }, move |_, content| {
        let name = kit::text_of(content, "sqlc.name").trim().to_string();
        if name.is_empty() {
            return Step::Stay(Some("Type a name.".into()));
        }
        let ctx = if action2 == "createDatabase" { Ctx::db(Some(&name)) } else { Ctx { db: db.clone(), schema: Some(name.clone()), ..Default::default() } };
        let (id3, a3) = (id2.clone(), action2.clone());
        match kit::wait(move || manager::object_action(&id3, &a3, "", &ctx, true)) {
            Ok(_) => {
                *c2.borrow_mut() = name;
                Step::Close(1)
            }
            Err(e) => Step::Stay(Some(e.message)),
        }
    });
    if r == 1 {
        toast(&format!("Created {what} {}", created.borrow()));
        structure_changed(id);
    }
}

fn disconnect(id: &str) {
    // (the titles are asked for outside the state: the one of an ER tab without a database reads the state itself)
    let dirty: Vec<Rc<dyn Tab>> = st(|s| s.tabs.iter().filter(|t| t.conn_id().as_deref() == Some(id) && t.dirty()).cloned().collect());
    let busy: Vec<String> = dirty.iter().map(|t| t.title()).collect();
    if !busy.is_empty() && !kit::confirm_action("Disconnect", &format!("{} {} unsaved changes. Open transactions are rolled back.", busy.join(", "), if busy.len() == 1 { "has" } else { "have" }), "Disconnect", false) {
        return;
    }
    let id2 = id.to_string();
    kit::wait(move || manager::disconnect(&id2));
    refresh_state();
}

fn duplicate(id: &str) {
    let Some(rec) = app::with(|a| a.store.items("databases")).into_iter().find(|c| c["id"].as_str() == Some(id)) else { return };
    let mut copy = rec.clone();
    let new_id = records::uuid();
    copy["id"] = json!(new_id);
    copy["name"] = json!(format!("{} copy", rec["name"].as_str().unwrap_or("")).chars().take(40).collect::<String>());
    copy["createdAt"] = json!(records::now_iso());
    app::with(|a| a.store.put("databases", &new_id, &copy));
    refresh_state();
}

fn delete_connection(id: &str) {
    let Some(c) = conn(id) else { return };
    if !kit::confirm_action("Delete connection", &format!("Delete the connection {}? Its query history goes with it. The database itself is not touched.", c.name), "Delete", true) {
        return;
    }
    let doomed: Vec<String> = st(|s| s.tabs.iter().filter(|t| t.conn_id().as_deref() == Some(id) && t.kind() != "sql").map(|t| t.id()).collect());
    for t in doomed {
        remove_tab(&t);
    }
    let id2 = id.to_string();
    kit::wait(move || manager::disconnect(&id2));
    app::with(|a| a.store.delete("databases", id));
    records::history_clear(id);
    let _ = crate::os::fs::remove_file(records::sql_dir().join("er").join(format!("{id}.json")));
    toast("Connection deleted");
    refresh_state();
}

// ---------- what connections do on their own ----------

/// A lost connection came back, or an editor tab lost its connection (manager::Event, on the UI thread).
fn connection_event(e: manager::Event) {
    match e {
        manager::Event::Reconnected { id } => {
            let name = conn(&id).map(|c| c.name).unwrap_or_else(|| "the database".into());
            toast(&format!("Reconnected to {name}"));
            refresh_state();
        }
        manager::Event::TabLost { id, tab, tx } => {
            if tx {
                let lost: Option<Rc<dyn Tab>> = st(|s| s.tabs.iter().find(|t| t.id() == tab).cloned());
                let title = lost.map(|t| t.title()).unwrap_or_default();
                let name = conn(&id).map(|c| c.name).unwrap_or_default();
                toast_error(&format!("{title}: the connection to {name} was lost, and with it the open transaction."));
            }
            let tabs = st(|s| s.tabs.clone());
            for t in tabs {
                t.on_state();
            }
        }
    }
}

// ---------- folders ----------

/// Puts connections into a folder (saved documents change; the tree follows).
fn set_folder(ids: &[String], folder: &str) {
    let folder = records::normalize_folder(folder);
    app::with(|a| {
        for mut doc in a.store.items("databases") {
            let id = doc["id"].as_str().unwrap_or("").to_string();
            if ids.contains(&id) {
                doc["folder"] = json!(folder);
                a.store.put("databases", &id, &doc);
            }
        }
    });
    if !folder.is_empty() {
        st(|s| s.closed_folders.remove(&folder));
    }
    refresh_state();
}

/// The folders there are now (of connections and saved empty ones).
fn known_folders() -> Vec<String> {
    let (conns, saved) = st(|s| (s.conns.iter().map(|c| c.folder.clone()).collect::<Vec<_>>(), s.folders.clone()));
    records::all_folders(&conns, &saved)
}

/// The body of a folder picker: the existing folders and a field for a new one.
fn folder_picker_xml(current: &str) -> String {
    let folders = known_folders();
    let mut items = vec!["(no folder)".to_string()];
    items.extend(folders.iter().cloned());
    let at = folders.iter().position(|f| f == current).map(|i| i + 1).unwrap_or(0);
    let refs: Vec<&str> = items.iter().map(|s| s.as_str()).collect();
    format!(
        r#"{}{}<Label Class="muted" Wrap="true" Text="A / in the name makes nested folders, e.g. Work/EU."/>"#,
        kit::field("Folder", &kit::combo_xml("sqlc.mvf", &refs, at, "")),
        kit::field("Or a new folder", r#"<TextInput Name="sqlc.mvnew" Placeholder="e.g. Customers/Acme" MaxLength="120"/>"#)
    )
}

/// What a folder picker chose: the new folder typed, else the one picked.
fn folder_picked(c: Rid) -> String {
    let typed = records::normalize_folder(&kit::text_of(c, "sqlc.mvnew"));
    if !typed.is_empty() {
        return typed;
    }
    let i = kit::combo(c, "sqlc.mvf");
    if i <= 0 {
        return String::new();
    }
    known_folders().get(i as usize - 1).cloned().unwrap_or_default()
}

fn move_to_folder(ids: &[String]) {
    let current = ids.first().and_then(|id| conn(id)).map(|c| c.folder).unwrap_or_default();
    let ids2 = ids.to_vec();
    let what = if ids.len() == 1 { conn(&ids[0]).map(|c| c.name).unwrap_or_default() } else { kit::plural(ids.len(), "connection", "connections") };
    let body = folder_picker_xml(&current);
    let r = kit::dialog(&format!("Move {what} to a folder"), 420, &body, &[("go", "Move", "primary")], "Cancel", |_| {}, move |_, c| {
        set_folder(&ids2, &folder_picked(c));
        Step::Close(1)
    });
    if r == 1 {
        toast("Moved");
    }
}

fn new_folder(parent: &str) {
    let detail = if parent.is_empty() { "Name of the folder (a / makes nested folders)".to_string() } else { format!("A folder inside {parent}") };
    let Some(name) = crate::views::prompt("New folder", &detail, "") else { return };
    let path = records::normalize_folder(&if parent.is_empty() { name } else { format!("{parent}/{name}") });
    if path.is_empty() {
        return;
    }
    let mut saved = records::saved_folders();
    saved.push(path.clone());
    records::save_folders(&saved);
    st(|s| s.closed_folders.remove(&path));
    refresh_state();
    toast(&format!("Folder {path} made: right-click a connection > Move to folder…"));
}

fn rename_folder(path: &str) {
    let Some(name) = crate::views::prompt("Rename folder", "New name (a / moves it into another folder)", records::folder_name(path)) else { return };
    let parent = records::folder_parent(path);
    let to = records::normalize_folder(&if parent.is_empty() || name.contains('/') { name } else { format!("{parent}/{name}") });
    if to.is_empty() || to == path {
        return;
    }
    if records::in_folder(&to, path) {
        return toast_error("A folder cannot go into itself.");
    }
    move_folder(path, &to);
    toast(&format!("Renamed to {to}"));
}

/// Every connection and saved folder in `from` goes to `to` ("" for the top level).
fn move_folder(from: &str, to: &str) {
    app::with(|a| {
        for mut doc in a.store.items("databases") {
            let f = records::normalize_folder(doc["folder"].as_str().unwrap_or(""));
            if let Some(n) = records::renamed_folder(&f, from, to) {
                doc["folder"] = json!(n);
                let id = doc["id"].as_str().unwrap_or("").to_string();
                a.store.put("databases", &id, &doc);
            }
        }
    });
    let saved: Vec<String> = records::saved_folders().into_iter().filter_map(|f| if records::in_folder(&f, from) { records::renamed_folder(&f, from, to).filter(|n| !n.is_empty()) } else { Some(f) }).collect();
    records::save_folders(&saved);
    st(|s| s.closed_folders.retain(|f| !records::in_folder(f, from)));
    refresh_state();
}

fn delete_folder(path: &str) {
    let parent = records::folder_parent(path).to_string();
    let n = st(|s| s.conns.iter().filter(|c| records::in_folder(&c.folder, path)).count());
    let text = if n == 0 {
        format!("Delete the empty folder {path}?")
    } else {
        format!("Delete the folder {path}? Its {} move to {}. No connection is deleted.", kit::plural(n, "connection", "connections"), if parent.is_empty() { "the top level".to_string() } else { parent.clone() })
    };
    if !kit::confirm_action("Delete folder", &text, "Delete folder", false) {
        return;
    }
    move_folder(path, &parent);
}

fn folder_menu(path: &str, x: f32, y: f32) {
    let ids: Vec<String> = st(|s| s.conns.iter().filter(|c| records::in_folder(&c.folder, path)).map(|c| c.id.clone()).collect());
    let p = path.to_string();
    let (p1, p2, p3, p4, p5) = (p.clone(), p.clone(), p.clone(), p.clone(), p.clone());
    let mut items = vec![
        kit::item("New connection here…", move || connection_dialog_in(None, &p1)),
        kit::item("New folder inside…", move || new_folder(&p2)),
        kit::sep(),
        kit::item("Rename folder…", move || rename_folder(&p3)),
    ];
    if !ids.is_empty() {
        let ids2 = ids.clone();
        items.push(kit::item("Export its connections…", move || export_connections(ids2.clone(), &p5)));
        let ids3 = ids.clone();
        items.push(kit::item("Disconnect all", move || {
            for id in &ids3 {
                if manager::is_connected(id) {
                    disconnect(id);
                }
            }
        }));
    }
    items.push(kit::sep());
    items.push(kit::item("Delete folder…", move || delete_folder(&p4)));
    kit::menu_at(x, y, items);
}

// ---------- export / import of connections ----------

/// Saves connections to a file: passwords left out, or sealed with a passphrase.
pub fn export_connections(ids: Vec<String>, what: &str) {
    if ids.is_empty() {
        return toast("There is no connection to export.");
    }
    let n = ids.len();
    let with_pw = st(|s| s.conns.iter().filter(|c| ids.contains(&c.id) && c.has_password()).count());
    let body = format!(
        r#"<Label Text="{}" Wrap="true"/>
<Checkbox Name="sqlc.xpw" Text="Include the saved passwords ({with_pw} of them), encrypted with a passphrase" Checked="false"/>
<VBox Name="sqlc.xpwbox" Spacing="6" Visibility="Collapsed">
  <WrapBox Spacing="10">
    <VBox Spacing="3" Width="220"><Label Class="dim" Text="Passphrase (8 characters or more)"/><TextInput Name="sqlc.xp1" Password="true"/></VBox>
    <VBox Spacing="3" Width="220"><Label Class="dim" Text="The passphrase again"/><TextInput Name="sqlc.xp2" Password="true"/></VBox>
  </WrapBox>
  <Label Class="muted" Wrap="true" Text="AES-256-GCM with a key from the passphrase (PBKDF2-SHA256). Without the passphrase nobody can read the passwords; you need it again to import them."/>
</VBox>
<Label Class="muted" Wrap="true" Text="SSH servers of tunnels are not exported: import them in the SSH menu of the other machine, with the same id, or pick the tunnel again there."/>"#,
        esc(&format!("Export {} ({what}) to a JSON file.", kit::plural(n, "connection", "connections")))
    );
    let file_out = Rc::new(RefCell::new(String::new()));
    let fo = file_out.clone();
    let r = kit::dialog(
        "Export connections",
        500,
        &body,
        &[("go", "Export…", "primary")],
        "Cancel",
        |c| {
            let box_ = find(c, "sqlc.xpwbox");
            ui::on_check(find(c, "sqlc.xpw"), move |on| ui::visible(box_, on));
        },
        move |_, c| {
            let passphrase = if kit::checked(c, "sqlc.xpw") {
                let (a, b) = (kit::text_of(c, "sqlc.xp1"), kit::text_of(c, "sqlc.xp2"));
                if a.chars().count() < 8 {
                    return Step::Stay(Some("The passphrase needs at least 8 characters.".into()));
                }
                if a != b {
                    return Step::Stay(Some("The two passphrases are not the same.".into()));
                }
                Some(a)
            } else {
                None
            };
            let docs: Vec<J> = app::with(|a| a.store.items("databases")).into_iter().filter(|d| d["id"].as_str().is_some_and(|i| ids.contains(&i.to_string()))).collect();
            let mut items = Vec::new();
            let mut unreadable = 0;
            for doc in docs {
                let enc = doc["passwordEnc"].as_str().unwrap_or("").to_string();
                let password = if passphrase.is_some() && !enc.is_empty() {
                    match crate::secrets::unprotect(&enc) {
                        Ok(p) => Some(p),
                        Err(_) => {
                            unreadable += 1;
                            None
                        }
                    }
                } else {
                    None
                };
                items.push(connio::ExportItem { doc, password });
            }
            let Some(file) = kit::save_file("Export connections", &format!("neximus-connections-{}.json", records::stamp()), "") else { return Step::Stay(None) };
            let pp = passphrase.clone();
            let text = match kit::wait(move || connio::export(&items, pp.as_deref())) {
                Ok(t) => t,
                Err(e) => return Step::Stay(Some(e.message)),
            };
            if let Err(e) = crate::os::fs::write(&file, text) {
                return Step::Stay(Some(format!("Cannot write {file}: {e}")));
            }
            *fo.borrow_mut() = if unreadable > 0 { format!("{file} (the passwords of {unreadable} could not be decrypted and were left out)") } else { file };
            Step::Close(1)
        },
    );
    if r == 1 {
        toast(&format!("Exported to {}", file_out.borrow()));
    }
}

/// Reads an export file: a preview with what happens to each connection, then the import.
fn import_connections() {
    let Some(file) = kit::open_file("Import connections") else { return };
    let text = match crate::os::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => return toast_error(&format!("Cannot read {file}: {e}")),
    };
    match connio::parse(&text) {
        Ok(b) => import_preview(b, &file),
        Err(e) => toast_error(&e.message),
    }
}

/// The preview lines of a planned import.
fn import_lines(plan: &[connio::Planned]) -> String {
    let mut xml = String::new();
    for p in plan {
        let (what, class) = match &p.action {
            connio::Action::New => ("new".to_string(), "good"),
            connio::Action::Replace(_) => (format!("replaces {}", p.conflict.clone().unwrap_or_default()), "bad"),
            connio::Action::Skip => (format!("skipped: {} is here already", p.conflict.clone().unwrap_or_default()), "muted"),
            connio::Action::Copy(n) => (format!("added as {n}"), "dim"),
        };
        let info = format!("{}{}{}", p.kind, if p.folder.is_empty() { String::new() } else { format!(" · {}", p.folder) }, if p.has_password { " · password" } else { "" });
        xml.push_str(&format!(
            r#"<WrapBox Spacing="8"><Label Text="{}"/><Label Class="muted" Text="{}"/><Label Class="{class}" Text="{}"/></WrapBox>"#,
            esc(&p.name),
            esc(&info),
            esc(&what)
        ));
    }
    xml
}

fn import_preview(b: connio::Bundle, file: &str) {
    let existing = conns();
    let policy = Rc::new(std::cell::Cell::new(connio::OnConflict::Skip));
    let first = connio::plan(&existing, &b, connio::OnConflict::Skip);
    let conflicts = first.iter().filter(|p| p.conflict.is_some()).count();
    let body = format!(
        r#"<Label Text="{}" Wrap="true"/>
<VBox Name="sqlc.iconf" Spacing="3"><Label Class="dim" Text="{}"/>{}</VBox>
<VBox Name="sqlc.ipwbox" Spacing="3"><Label Class="dim" Text="Passphrase of the passwords"/><TextInput Name="sqlc.ipw" Password="true"/><Checkbox Name="sqlc.inopw" Text="Import without the passwords (asked when connecting)" Checked="false"/></VBox>
<Label Class="dim" Text="Connections"/>
<VBox Name="sqlc.ilist" Spacing="4">{}</VBox>"#,
        esc(&format!("{} in {}{}.", kit::plural(b.entries.len(), "connection", "connections"), std::path::Path::new(file).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(), if b.exported_at.is_empty() { String::new() } else { format!(", exported {}", b.exported_at.get(..16).unwrap_or(&b.exported_at).replace('T', " ")) })),
        esc(&format!("{} {} the same id or name as a connection here", conflicts, if conflicts == 1 { "has" } else { "have" })),
        kit::combo_xml("sqlc.ipol", &["Skip them", "Replace the ones here", "Keep both (the imported one gets a new name)"], 0, ""),
        import_lines(&first)
    );
    let bundle = Rc::new(b);
    let (b1, b2, p1, p2) = (bundle.clone(), bundle.clone(), policy.clone(), policy.clone());
    let ex1 = existing.clone();
    let done = Rc::new(RefCell::new(String::new()));
    let d2 = done.clone();
    let r = kit::dialog(
        "Import connections",
        560,
        &body,
        &[("go", "Import", "primary")],
        "Cancel",
        move |c| {
            ui::visible(find(c, "sqlc.iconf"), conflicts > 0);
            ui::visible(find(c, "sqlc.ipwbox"), b1.has_passwords());
            kit::on_combo(find(c, "sqlc.ipol"), move |i| {
                let pol = match i {
                    1 => connio::OnConflict::Replace,
                    2 => connio::OnConflict::KeepBoth,
                    _ => connio::OnConflict::Skip,
                };
                p1.set(pol);
                let list = find(c, "sqlc.ilist");
                ui::clear(list);
                ui::add_xml(list, &format!(r#"<VBox Spacing="4">{}</VBox>"#, import_lines(&connio::plan(&ex1, &b1, pol))));
            });
        },
        move |_, c| {
            let plan = connio::plan(&existing, &b2, p2.get());
            let passwords = if b2.has_passwords() && !kit::checked(c, "sqlc.inopw") {
                let pp = kit::text_of(c, "sqlc.ipw");
                if pp.is_empty() {
                    return Step::Stay(Some("Type the passphrase the file was exported with, or tick \"Import without the passwords\".".into()));
                }
                let b3: connio::Bundle = (*b2).clone();
                match kit::wait(move || connio::open_passwords(&b3, &pp)) {
                    Ok(p) => p,
                    Err(e) => return Step::Stay(Some(e.message)),
                }
            } else {
                vec![None; b2.entries.len()]
            };
            let servers: Vec<String> = app::with(|a| a.store.items("servers")).iter().filter_map(|s| s["id"].as_str().map(String::from)).collect();
            let (mut added, mut notes) = (0, Vec::new());
            for p in &plan {
                let enc = match passwords.get(p.index).cloned().flatten() {
                    Some(pw) => match crate::secrets::protect(&pw) {
                        Ok(e) => Some(e),
                        Err(e) => return Step::Stay(Some(e)),
                    },
                    None => None,
                };
                let Some((id, doc, note)) = connio::imported_doc(&b2.entries[p.index], p, enc, &servers) else { continue };
                app::with(|a| a.store.put("databases", &id, &doc));
                manager::update_record(&ConnRec::from_json(&doc));
                added += 1;
                if !note.is_empty() {
                    notes.push(format!("{}: {note}", p.name));
                }
            }
            *d2.borrow_mut() = format!("Imported {}{}", kit::plural(added, "connection", "connections"), if notes.is_empty() { String::new() } else { format!(" ({})", notes.join("; ")) });
            Step::Close(1)
        },
    );
    if r == 1 {
        toast(&done.borrow());
        st(|s| s.signature.clear());
        refresh_state();
    }
}

// ---------- the connection dialog ----------

const KIND_LIST: [Kind; 9] = Kind::ALL;

pub fn connection_dialog(existing: Option<ConnRec>) {
    connection_dialog_in(existing, "");
}

/// A word about an engine under the type picker ("" for none).
fn kind_hint(k: Kind) -> &'static str {
    match k {
        Kind::Clickhouse => "ClickHouse through its HTTP interface: port 8123, or 8443 with encryption on (HTTPS).",
        Kind::Libsql => "A Turso database (libsql://mydb-myorg.turso.io, token from \"turso db tokens create\") or a local sqld server (http://127.0.0.1:8080, no token).",
        Kind::Cockroach => "CockroachDB speaks the PostgreSQL protocol (port 26257). CockroachDB Cloud needs encryption on.",
        Kind::Tidb => "TiDB speaks the MySQL protocol (port 4000). TiDB Cloud needs encryption with the certificate checked.",
        Kind::Mssql => "SQL Server (port 1433). For a named instance give the port it listens on.",
        Kind::Duckdb => "A DuckDB database file (run through the duckdb command line tool, which must be installed).",
        Kind::Sqlite => "A SQLite database file on this machine.",
        _ => "",
    }
}

/// The engines that take TLS settings (and certificate files).
fn uses_tls(k: Kind) -> bool {
    !k.is_file() && k != Kind::Libsql
}

/// The connection dialog. folder: the folder of a new connection.
pub fn connection_dialog_in(existing: Option<ConnRec>, folder: &str) {
    if !st(|s| s.built) {
        let host = w("view.sql");
        if host != R_INVALID_ID {
            build(host);
            refresh_state();
        }
    }
    let servers: Vec<J> = app::with(|a| a.store.items("servers")).into_iter().filter(|s| s["protocol"].as_str().unwrap_or("ssh") == "ssh").collect();
    let e = existing.clone().unwrap_or_else(|| ConnRec { folder: records::normalize_folder(folder), auto_reconnect: true, create_if_missing: true, save_password: true, ..Default::default() });
    let kind_index = existing.as_ref().and_then(|c| KIND_LIST.iter().position(|k| Some(*k) == c.kind)).unwrap_or(0);
    let kinds: Vec<&str> = KIND_LIST.iter().map(|k| k.label()).collect();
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
    let ssl_index = records::SSL_MODES.iter().position(|x| *x == e.ssl).unwrap_or(0);
    let env_index = records::ENVS.iter().position(|x| *x == e.env).unwrap_or(0);
    let color = if e.color.is_empty() { KIND_LIST[kind_index].default_color().to_string() } else { e.color.clone() };
    let server_refs: Vec<&str> = server_items.iter().map(|s| s.as_str()).collect();
    let jump_refs: Vec<&str> = jump_items.iter().map(|s| s.as_str()).collect();
    let file_field = |name: &str, value: &str, hint: &str| format!(r#"<HBox Spacing="6"><TextInput Name="sqlc.{name}" Text="{}" Placeholder="{hint}" Slot.Fill="1"/><Button Text="…" Tooltip="Choose a file" OnClicked="sqlc.{name}-browse"/></HBox>"#, esc(value));
    let is_libsql = existing.as_ref().is_some_and(|c| c.kind() == Kind::Libsql);
    let body = format!(
        r#"<WrapBox Spacing="10">
  <VBox Spacing="3" Width="250"><Label Class="dim" Text="Database type"/>{kind}</VBox>
  <VBox Spacing="3" Width="250"><Label Class="dim" Text="Name (optional)"/><HBox Spacing="6"><TextInput Name="sqlc.name" Text="{name}" Placeholder="e.g. shop production" MaxLength="40" Slot.Fill="1"/><ColorPicker Name="sqlc.color" Color="{color}" Popup="true" Alpha="false" Compact="true"/></HBox></VBox>
</WrapBox>
<Label Name="sqlc.kindhint" Class="muted" Wrap="true" Text=""/>
<VBox Spacing="3"><Label Class="dim" Text="Folder in the navigator (optional)"/><HBox Spacing="6"><TextInput Name="sqlc.folder" Text="{folder}" Placeholder="e.g. Work/EU" MaxLength="120" Slot.Fill="1"/><Button Text="▾" Tooltip="Pick an existing folder" OnClicked="sqlc.folder-pick"/></HBox></VBox>
<VBox Name="sqlc.net" Spacing="8">
  <WrapBox Name="sqlc.hostbox" Spacing="10">
    <VBox Spacing="3" Width="280"><Label Class="dim" Text="Host"/><TextInput Name="sqlc.host" Text="{host}" Placeholder="localhost or db.example.com"/></VBox>
    <VBox Spacing="3" Width="130"><Label Class="dim" Text="Port"/><TextInput Name="sqlc.port" Text="{port}" Placeholder="{default_port}"/></VBox>
  </WrapBox>
  <VBox Name="sqlc.urlbox" Spacing="3"><Label Class="dim" Text="Database URL"/><TextInput Name="sqlc.url" Text="{url}" Placeholder="libsql://mydb-myorg.turso.io or http://127.0.0.1:8080"/></VBox>
  <WrapBox Spacing="10">
    <VBox Name="sqlc.userbox" Spacing="3" Width="250"><Label Class="dim" Text="User"/><TextInput Name="sqlc.user" Text="{user}"/></VBox>
    <VBox Spacing="3" Width="250"><Label Name="sqlc.pwlabel" Class="dim" Text="Password"/><TextInput Name="sqlc.password" Password="true" Placeholder="{pw_hint}"/></VBox>
  </WrapBox>
  <VBox Name="sqlc.vaultbox">{vault_row}</VBox>
  <Checkbox Name="sqlc.save" Text="Save the password (encrypted for this user of this machine). Off: ask each time I connect." Checked="{save}"/>
  <VBox Name="sqlc.dbbox" Spacing="3" Width="250"><Label Class="dim" Text="Database (optional)"/><TextInput Name="sqlc.database" Text="{database}" Placeholder="the one to open first"/></VBox>
  <VBox Name="sqlc.tlsbox" Spacing="6">
    <VBox Spacing="3"><Label Name="sqlc.ssllabel" Class="dim" Text="Encryption (TLS / SSL)"/>{ssl}</VBox>
    <WrapBox Name="sqlc.certs" Spacing="10">
      <VBox Spacing="3" Width="250"><Label Class="dim" Text="CA certificate (PEM, optional)"/>{ca}</VBox>
      <VBox Spacing="3" Width="250"><Label Class="dim" Text="Client certificate (PEM, optional)"/>{cert}</VBox>
      <VBox Spacing="3" Width="250"><Label Class="dim" Text="Client key (PEM, optional)"/>{key}</VBox>
    </WrapBox>
    <Label Name="sqlc.certhint" Class="muted" Wrap="true" Text="The CA certificate is the authority the server's certificate must come from (empty: the system's). A client certificate and its key are for servers that ask for one."/>
  </VBox>
  <VBox Name="sqlc.sshbox" Spacing="6">
    <VBox Spacing="3"><Label Class="dim" Text="Reach it through an SSH tunnel"/>{servers}</VBox>
    <VBox Name="sqlc.jumpbox" Spacing="3"><Label Class="dim" Text="Jump server (SSH to the tunnel's server through another one)"/>{jumps}</VBox>
    <Label Name="sqlc.tunnel-hint" Class="muted" Wrap="true" Text="Host and port are then seen from that SSH server: a database on the server itself is 127.0.0.1. The SSH servers are the ones saved in the SSH menu; ProxyJump and ProxyCommand of ~/.ssh/config are followed too."/>
  </VBox>
</VBox>
<VBox Name="sqlc.filebox" Spacing="3">
  <Label Class="dim" Text="Database file on this machine"/>
  <HBox Spacing="6"><TextInput Name="sqlc.file" Text="{file}" Placeholder="/home/me/data/app.db" Slot.Fill="1"/><Button Text="Browse…" OnClicked="sqlc.browse"/></HBox>
  <Checkbox Name="sqlc.create" Text="Create the file if it is missing" Checked="{create}"/>
</VBox>
<WrapBox Spacing="10">
  <VBox Spacing="3" Width="250"><Label Class="dim" Text="Kind of data"/>{env}</VBox>
  <VBox Spacing="6" Width="250" Slot.VAlign="Bottom">
    <Checkbox Name="sqlc.ro" Text="Read-only: never change anything" Checked="{ro}"/>
    <Checkbox Name="sqlc.auto" Text="Reconnect automatically when the connection is lost" Checked="{auto}"/>
  </VBox>
</WrapBox>
<Label Name="sqlc.test" Text="" Wrap="true" Selectable="true"/>"#,
        kind = kit::combo_xml("sqlc.kind", &kinds, kind_index, if existing.is_some() { r#"Enabled="false""# } else { "" }),
        name = esc(&e.name),
        color = esc(&color),
        folder = esc(&e.folder),
        host = esc(if is_libsql { "" } else { &e.host }),
        url = esc(if is_libsql { &e.host } else { "" }),
        port = e.port.map(|p| p.to_string()).unwrap_or_default(),
        default_port = KIND_LIST[kind_index].default_port().map(|p| p.to_string()).unwrap_or_default(),
        user = esc(&e.user),
        pw_hint = if e.has_password() { "(saved - leave empty to keep it)" } else { "" },
        save = e.save_password,
        database = esc(&e.database),
        vault_row = crate::views::vault::link_row_xml("sqlc"),
        ssl = kit::combo_xml("sqlc.ssl", &["Off", "Require: encrypt, do not check the certificate", "Verify: the certificate and the host name must be valid"], ssl_index, ""),
        ca = file_field("ca", &e.ca_file, "system CAs"),
        cert = file_field("cert", &e.cert_file, "none"),
        key = file_field("key", &e.key_file, "none"),
        servers = kit::combo_xml("sqlc.ssh", &server_refs, server_index, ""),
        jumps = kit::combo_xml("sqlc.jump", &jump_refs, jump_index, ""),
        file = esc(&e.file),
        create = e.create_if_missing,
        env = kit::combo_xml("sqlc.env", &["Development", "Test (amber in the navigator)", "Production (red; asks before destructive statements)"], env_index, ""),
        ro = e.read_only,
        auto = e.auto_reconnect,
    );
    let ids = server_ids.clone();
    let editing_focus = existing.is_some();
    let vault_ref = e.raw["vaultRef"].as_str().unwrap_or("").to_string();
    let setup = {
        let ids = ids.clone();
        let keep_color = existing.is_some();
        move |c: Rid| {
            let sync = {
                let ids = ids.clone();
                move |c: Rid, kind_changed: bool| {
                    let k = KIND_LIST[kit::combo(c, "sqlc.kind").clamp(0, KIND_LIST.len() as i32 - 1) as usize];
                    let libsql = k == Kind::Libsql;
                    ui::visible(find(c, "sqlc.net"), !k.is_file());
                    ui::visible(find(c, "sqlc.filebox"), k.is_file());
                    ui::visible(find(c, "sqlc.hostbox"), !libsql);
                    ui::visible(find(c, "sqlc.urlbox"), libsql);
                    ui::visible(find(c, "sqlc.userbox"), !libsql);
                    ui::visible(find(c, "sqlc.vaultbox"), !libsql);
                    ui::visible(find(c, "sqlc.dbbox"), !libsql);
                    ui::visible(find(c, "sqlc.tlsbox"), uses_tls(k));
                    ui::visible(find(c, "sqlc.sshbox"), !libsql);
                    ui::visible(find(c, "sqlc.auto"), !k.is_file());
                    ui::set_text(find(c, "sqlc.pwlabel"), if libsql { "Auth token (optional)" } else { "Password" });
                    ui::set_attr(find(c, "sqlc.save"), "Text", if libsql { "Save the token (encrypted for this user of this machine). Off: ask each time I connect." } else { "Save the password (encrypted for this user of this machine). Off: ask each time I connect." });
                    ui::set_text(find(c, "sqlc.ssllabel"), if k == Kind::Clickhouse { "Encryption (on: HTTPS)" } else { "Encryption (TLS / SSL)" });
                    let hint = kind_hint(k);
                    ui::set_text(find(c, "sqlc.kindhint"), hint);
                    ui::visible(find(c, "sqlc.kindhint"), !hint.is_empty());
                    let https = k == Kind::Clickhouse && kit::combo(c, "sqlc.ssl") > 0;
                    ui::set_attr(find(c, "sqlc.port"), "Placeholder", &if https { "8443".to_string() } else { k.default_port().map(|p| p.to_string()).unwrap_or_default() });
                    if kind_changed && !keep_color {
                        unsafe { Rcolor_picker_set_hex(find(c, "sqlc.color"), cstr(k.default_color()).as_ptr()) };
                    }
                    let ssl_on = kit::combo(c, "sqlc.ssl") > 0;
                    ui::visible(find(c, "sqlc.certs"), ssl_on);
                    ui::visible(find(c, "sqlc.certhint"), ssl_on);
                    let tunnel = ids.get(kit::combo(c, "sqlc.ssh").max(0) as usize).is_some_and(|i| !i.is_empty());
                    ui::visible(find(c, "sqlc.tunnel-hint"), tunnel);
                    ui::visible(find(c, "sqlc.jumpbox"), tunnel && ids.len() > 2);
                }
            };
            sync(c, false);
            let s1 = sync.clone();
            kit::on_combo(find(c, "sqlc.kind"), move |_| s1(c, true));
            let s2 = sync.clone();
            kit::on_combo(find(c, "sqlc.ssh"), move |_| s2(c, false));
            let s3 = sync.clone();
            kit::on_combo(find(c, "sqlc.ssl"), move |_| s3(c, false));
            rt::on("sqlc.browse", move || {
                let k = KIND_LIST[kit::combo(c, "sqlc.kind").clamp(0, KIND_LIST.len() as i32 - 1) as usize];
                if let Some(f) = kit::open_file(&format!("{} database file", k.label())) {
                    kit::set_text_of(c, "sqlc.file", &f);
                }
            });
            for (name, title) in [("ca", "CA certificate (PEM)"), ("cert", "Client certificate (PEM)"), ("key", "Client key (PEM)")] {
                rt::on(&format!("sqlc.{name}-browse"), move || {
                    if let Some(f) = kit::open_file(title) {
                        kit::set_text_of(c, &format!("sqlc.{name}"), &f);
                    }
                });
            }
            rt::on("sqlc.folder-pick", move || {
                let folders = known_folders();
                let mut items = vec![kit::item("(no folder)", move || kit::set_text_of(c, "sqlc.folder", ""))];
                for f in folders {
                    let f2 = f.clone();
                    items.push(kit::item(&f, move || kit::set_text_of(c, "sqlc.folder", &f2)));
                }
                let (x, y) = kit::mouse();
                kit::menu_at(x, y, items);
            });
            // the login may come from a Vault item (and follow it)
            crate::views::vault::link_wire(c, "sqlc", "sqlc.user", "sqlc.password", &vault_ref);
            unsafe { Rwidget_focus(find(c, if editing_focus { "sqlc.name" } else { "sqlc.host" })) };
        }
    };
    let editing = existing.clone();
    let saved_name = Rc::new(RefCell::new(String::new()));
    let sn = saved_name.clone();
    let r = kit::dialog(
        if existing.is_some() { "Edit connection" } else { "Add connection" },
        560,
        &body,
        &[("save", if existing.is_some() { "Save" } else { "Add connection" }, "primary"), ("test", "Test connection", "")],
        "Cancel",
        setup,
        move |button, c| {
            let kind = KIND_LIST[kit::combo(c, "sqlc.kind").clamp(0, KIND_LIST.len() as i32 - 1) as usize];
            let ssh_server_id = ids.get(kit::combo(c, "sqlc.ssh").max(0) as usize).cloned().unwrap_or_default();
            let input = ConnInput {
                kind: kind.as_str().into(),
                name: kit::text_of(c, "sqlc.name"),
                color: unsafe { text(Rcolor_picker_get_hex(find(c, "sqlc.color"))) }.chars().take(7).collect(),
                host: kit::text_of(c, if kind == Kind::Libsql { "sqlc.url" } else { "sqlc.host" }),
                port: kit::text_of(c, "sqlc.port"),
                user: kit::text_of(c, "sqlc.user"),
                password: kit::text_of(c, "sqlc.password"),
                save_password: kit::checked(c, "sqlc.save"),
                database: kit::text_of(c, "sqlc.database"),
                ssl: records::SSL_MODES[kit::combo(c, "sqlc.ssl").clamp(0, 2) as usize].into(),
                ca_file: kit::text_of(c, "sqlc.ca"),
                cert_file: kit::text_of(c, "sqlc.cert"),
                key_file: kit::text_of(c, "sqlc.key"),
                ssh_jump_server_id: if ssh_server_id.is_empty() { String::new() } else { ids.get(kit::combo(c, "sqlc.jump").max(0) as usize).cloned().unwrap_or_default() },
                ssh_server_id,
                file: kit::text_of(c, "sqlc.file"),
                env: records::ENVS[kit::combo(c, "sqlc.env").clamp(0, 2) as usize].into(),
                read_only: kit::checked(c, "sqlc.ro"),
                folder: kit::text_of(c, "sqlc.folder"),
                auto_reconnect: kit::checked(c, "sqlc.auto"),
                create_if_missing: kit::checked(c, "sqlc.create"),
            };
            for (f, what) in [(&input.ca_file, "CA certificate"), (&input.cert_file, "client certificate"), (&input.key_file, "client key")] {
                if uses_tls(kind) && input.ssl != "off" && !f.trim().is_empty() && !std::path::Path::new(f.trim()).nx_is_file() {
                    return Step::Stay(Some(format!("The {what} file {} does not exist.", f.trim())));
                }
            }
            let servers: Vec<J> = app::with(|a| a.store.items("servers"));
            let mut rec = match records::normalize(&input, editing.as_ref(), &servers) {
                Ok(r) => r,
                Err(e) => return Step::Stay(Some(e.message)),
            };
            if button == "test" {
                let out = find(c, "sqlc.test");
                ui::set_attr(out, "Class", "dim");
                ui::set_text(out, "\u{f110}  Connecting…");
                let password = if !input.password.is_empty() { input.password.clone() } else { editing.as_ref().filter(|e| e.has_password()).and_then(|e| crate::secrets::unprotect(&e.password_enc).ok()).unwrap_or_default() };
                let password = crate::views::vault::link_password("sqlc").unwrap_or(password);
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
                        Ok((version, tunnel, trusted)) => {
                            for (sid, fp) in trusted {
                                remember_host_key(&sid, &fp);
                            }
                            if let Some(b) = busy.take() {
                                b.done(true);
                            }
                            ui::set_attr(out, "Class", "good");
                            ui::set_text(out, &format!("Connected{}: {} {version}", tunnel.map(|t| format!(" through {t}")).unwrap_or_default(), rec.kind().label().split(" /").next().unwrap_or("")));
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
            if let Err(e) = records::set_password(&mut rec, &input.password) {
                return Step::Stay(Some(e.message));
            }
            let mut json = rec.to_json();
            // "From the Vault…": the item's login copied in (vaultRef), or typed here (no vaultRef)
            if let Err(e) = crate::views::vault::link_apply("sqlc", "databases", &mut json) {
                return Step::Stay(Some(e));
            }
            let rec = ConnRec::from_json(&json);
            app::with(|a| a.store.put("databases", &rec.id, &json));
            manager::update_record(&rec);
            if !rec.folder.is_empty() {
                st(|s| s.closed_folders.remove(&rec.folder));
            }
            *sn.borrow_mut() = rec.name.clone();
            Step::Close(1)
        },
    );
    if r == 1 {
        toast(&format!("{} {}", if existing.is_some() { "Saved" } else { "Added" }, saved_name.borrow()));
        st(|s| s.signature.clear());
        refresh_state();
    }
}

// ---------- tabs ----------

fn active_tab() -> Option<Rc<dyn Tab>> {
    st(|s| s.active.clone().and_then(|a| s.tabs.iter().find(|t| t.id() == a).cloned()))
}

fn tab_title(t: &Rc<dyn Tab>) -> String {
    format!("{}{}", t.title(), if t.dirty() { " *" } else { "" })
}

fn render_tabs() {
    if !st(|s| s.built) {
        return;
    }
    let tabs = st(|s| s.tabs.clone());
    let tv = w("sql.tabs");
    for t in &tabs {
        unsafe { Rtab_view_set_tab_title(tv, t.root(), cstr(&tab_title(t)).as_ptr()) };
        // a red (production) or amber (test) dot on the tabs of those connections
        let env = t.conn_id().and_then(|id| conn(&id)).and_then(|c| env_color(&c.env));
        let icon = env.map(dot).unwrap_or(R_INVALID_ID);
        unsafe { Rtab_view_set_tab_icon(tv, t.root(), icon, 0.0, 0.0, 1.0, 1.0, 0) };
    }
    let empty = tabs.is_empty();
    ui::visible(w("sql.welcome"), empty);
    ui::visible(tv, !empty);
    if empty {
        let n = st(|s| s.conns.len());
        let welcome = if n > 0 { "Double-click a connection to connect, a table to open its data, or start a script.".to_string() } else { format!("Add a connection to a {ENGINES} database.") };
        ui::set_text(w("sql.welcome-text"), &welcome);
        ui::visible(w("sql.welcome-script"), n > 0);
    }
}

/// The first open tab that matches (for the tabs of other modules).
#[allow(dead_code)]
pub fn find_tab(pred: impl Fn(&Rc<dyn Tab>) -> bool) -> Option<Rc<dyn Tab>> {
    st(|s| s.tabs.iter().find(|t| pred(t)).cloned())
}

/// Shows a new tab (activate: brings it to the front).
pub fn add_tab(tab: Rc<dyn Tab>, activate: bool) {
    let tv = w("sql.tabs");
    unsafe {
        Rtab_view_add_tab(tv, cstr(&tab_title(&tab)).as_ptr(), tab.root());
        Rtab_view_set_tab_closable(tv, tab.root(), 1);
    }
    let id = tab.id();
    st(|s| s.tabs.push(tab));
    if activate {
        activate_tab(&id);
    }
    render_tabs();
    persist_tabs();
}

/// The navigator and the tabs for the width: side by side, or (phone) the navigator as a drawer over the tabs.
fn apply_side() {
    let (narrow, drawer, side) = st(|s| (s.narrow, s.drawer, s.side));
    ui::visible(w("sql.sidebar"), if narrow { drawer } else { side });
    ui::visible(w("sql.main"), !(narrow && drawer));
    ui::visible(w("sql.side-close"), narrow);
    ui::visible(w("sql.welcome-side"), narrow);
}

pub fn activate_tab(id: &str) {
    let Some(next) = st(|s| s.tabs.iter().find(|t| t.id() == id).cloned()) else { return };
    // a phone: the drawer closes on what was opened from it
    if st(|s| s.narrow && std::mem::replace(&mut s.drawer, false)) {
        apply_side();
    }
    if let Some(p) = active_tab() {
        if p.id() != id {
            p.hide();
        }
    }
    st(|s| s.active = Some(id.to_string()));
    unsafe { Rtab_view_show_tab(w("sql.tabs"), next.root()) };
    if let Some(c) = next.conn_id() {
        let changed = st(|s| s.current.as_deref() != Some(c.as_str()));
        if changed {
            st(|s| s.current = Some(c));
            if unsafe { Rtab_view_get_active(w("sql.side")) } == 2 {
                load_history();
            }
        }
    }
    if st(|s| s.visible) {
        next.show();
    }
    persist_tabs();
}

/// The tab is gone from the tab view: forget it.
fn forget_tab(id: &str) {
    let was_active = st(|s| s.active.as_deref() == Some(id));
    st(|s| s.tabs.retain(|t| t.id() != id));
    if was_active {
        st(|s| s.active = None);
        rt::later(0.0, || {
            let i = unsafe { Rtab_view_get_active(w("sql.tabs")) };
            let content = unsafe { Rtab_view_get_tab(w("sql.tabs"), i.max(0)) };
            let id = st(|s| s.tabs.iter().find(|t| t.root() == content).or(s.tabs.last()).map(|t| t.id()));
            if let Some(id) = id {
                activate_tab(&id);
            }
            render_tabs();
        });
    }
    render_tabs();
    persist_tabs();
}

/// Closes a tab without asking (its object is gone).
pub fn remove_tab(id: &str) {
    let Some(tab) = st(|s| s.tabs.iter().find(|t| t.id() == id).cloned()) else { return };
    tab.hide();
    forget_tab(id);
    unsafe { Rwidget_destroy(tab.root()) };
}

/// A tab's title or dirty state changed.
pub fn tab_changed() {
    render_tabs();
    persist_tabs();
}

fn persist_tabs() {
    if st(|s| std::mem::replace(&mut s.persist, true)) {
        return;
    }
    rt::later(0.4, || {
        st(|s| s.persist = false);
        let (tabs, active) = st(|s| (s.tabs.clone(), s.active.clone()));
        let list: Vec<J> = tabs.iter().filter_map(|t| t.state()).collect();
        records::save_tabs(&json!({ "tabs": list, "active": active }));
    });
}

/// Editor tabs come back after a restart, with their text.
fn restore_tabs() {
    let saved = records::load_tabs();
    if let Some(list) = saved["tabs"].as_array() {
        for s in list {
            if s["kind"].as_str() == Some("sql") {
                add_tab(sqlui::editor::EditorTab::restore(s), false);
            }
        }
    }
    let active = saved["active"].as_str().map(String::from);
    let first = st(|s| s.tabs.iter().find(|t| Some(t.id()) == active).or(s.tabs.first()).map(|t| t.id()));
    if let Some(id) = first {
        activate_tab(&id);
    }
    render_tabs();
}

pub fn open_editor(conn_id: Option<String>, db: Option<String>, text: &str, title: Option<String>, script: Option<String>) -> Rc<dyn Tab> {
    let tab: Rc<dyn Tab> = sqlui::editor::EditorTab::new(conn_id.or_else(current_conn), db, text, title, script);
    add_tab(tab.clone(), true);
    tab
}

/// Opens (or shows again) a table, view or routine. view: data | structure | ddl.
pub fn open_table(conn_id: &str, ctx: &Ctx, kind: &str, view: Option<&str>, create: bool, extra: Ctx) -> Rc<dyn Tab> {
    if !create {
        let existing = st(|s| s.tabs.iter().find(|t| t.as_any().downcast_ref::<sqlui::table::TableTab>().is_some_and(|tt| tt.matches(conn_id, ctx, kind))).cloned());
        if let Some(t) = existing {
            activate_tab(&t.id());
            if let (Some(v), Some(tt)) = (view, t.as_any().downcast_ref::<sqlui::table::TableTab>()) {
                tt.show_view(v);
            }
            return t;
        }
    }
    let tab: Rc<dyn Tab> = sqlui::table::TableTab::new(conn_id, ctx.clone(), kind, view, create, extra);
    add_tab(tab.clone(), true);
    tab
}

pub fn open_er(conn_id: &str, ctx: &Ctx) {
    let existing = st(|s| s.tabs.iter().find(|t| t.as_any().downcast_ref::<sqlui::er::ErTab>().is_some_and(|e| e.matches(conn_id, ctx))).map(|t| t.id()));
    if let Some(id) = existing {
        return activate_tab(&id);
    }
    add_tab(sqlui::er::ErTab::new(conn_id, ctx.clone()), true);
}

pub fn open_tool(kind: &str, conn_id: &str, db: Option<String>) {
    if kind == "backup" {
        return sqlui::backup::open(conn_id, db);
    }
    let existing = st(|s| s.tabs.iter().find(|t| t.kind() == kind && t.conn_id().as_deref() == Some(conn_id) && (kind != "users" || t.as_any().downcast_ref::<sqlui::tools::UsersTab>().is_some_and(|u| u.db() == db))).cloned());
    if let Some(t) = existing {
        return activate_tab(&t.id());
    }
    let tab: Rc<dyn Tab> = match kind {
        "users" => sqlui::tools::UsersTab::new(conn_id, db),
        _ => sqlui::tools::SessionsTab::new(conn_id),
    };
    add_tab(tab, true);
}

/// The "Tables" tab of a database / schema (several tables truncated or dropped at once), opened once per place.
pub fn open_tables(conn_id: &str, ctx: &Ctx) {
    let existing = st(|s| {
        s.tabs
            .iter()
            .find(|t| t.as_any().downcast_ref::<sqlui::tables::TablesTab>().is_some_and(|x| x.place().0 == conn_id && x.place().1.db == ctx.db && x.place().1.schema == ctx.schema))
            .cloned()
    });
    if let Some(t) = existing {
        return activate_tab(&t.id());
    }
    add_tab(sqlui::tables::TablesTab::new(conn_id, ctx), true);
}

/// The editor tab showing the saved script `name`.
fn script_tab(name: &str) -> Option<Rc<dyn Tab>> {
    st(|s| s.tabs.iter().find(|t| t.as_any().downcast_ref::<sqlui::editor::EditorTab>().is_some_and(|e| e.script().as_deref() == Some(name))).cloned())
}

// ---------- scripts and history lists ----------

fn render_side() {
    if !st(|s| s.built) {
        return;
    }
    let side = unsafe { Rtab_view_get_active(w("sql.side")) };
    ui::set_attr(w("sql.search"), "Placeholder", match side {
        1 => "Filter scripts...",
        2 => "Filter the history...",
        3 => "Search saved queries and the history...",
        _ => "Filter tables, views...",
    });
    match side {
        1 => render_scripts(),
        2 => render_history(),
        3 => sqlui::saved::render(&st(|s| s.filter.clone())),
        _ => render_tree(),
    }
}

/// Renames a connection or a folder of the tree in place.
fn rename_node_inline(n: &Node, x: f32, y: f32) {
    match n.kind.as_str() {
        "conn" => {
            let Some(c) = conn(&n.conn) else { return };
            let id = c.id.clone();
            lively::rename_tree_at(x, y, &c.name, move |name| rename_connection(&id, &name));
        }
        "folder" => {
            let path = n.group.clone();
            let current = records::folder_name(&path).to_string();
            lively::rename_tree_at(x, y, &current, move |name| {
                let parent = records::folder_parent(&path);
                let to = records::normalize_folder(&if parent.is_empty() || name.contains('/') { name } else { format!("{parent}/{name}") });
                if to.is_empty() || to == path {
                    return;
                }
                if records::in_folder(&to, &path) {
                    return toast_error("A folder cannot go into itself.");
                }
                move_folder(&path, &to);
                crate::views::motion::toast_ok(&format!("Renamed to {to}"));
            });
        }
        _ => {}
    }
}

/// A new name for a saved connection (only its name: the database is not touched).
fn rename_connection(id: &str, name: &str) {
    let name: String = name.trim().chars().take(120).collect();
    if name.is_empty() {
        return;
    }
    let Some(mut doc) = app::with(|a| a.store.items("databases")).into_iter().find(|d| d["id"].as_str() == Some(id)) else { return };
    doc["name"] = serde_json::json!(name);
    app::with(|a| a.store.put("databases", id, &doc));
    refresh_state();
    render_tabs();
    crate::views::motion::toast_ok(&format!("Renamed to {name}"));
}

/// A tab renamed in place: a saved script renames its file, another editor only its title.
fn rename_tab_inline(t: &Rc<dyn Tab>) {
    let Some(e) = t.as_any().downcast_ref::<sqlui::editor::EditorTab>() else {
        return toast("Only the tabs of SQL editors can be renamed.");
    };
    let current = t.title();
    let id = t.id();
    let script = e.script();
    lively::rename_at_pointer(&current, move |name| {
        match &script {
            Some(s) => rename_script_to(s, &name),
            None => {
                if let Some(t) = st(|s| s.tabs.iter().find(|x| x.id() == id).cloned()) {
                    if let Some(e) = t.as_any().downcast_ref::<sqlui::editor::EditorTab>() {
                        e.set_title(&name);
                    }
                }
                render_tabs();
                persist_tabs();
            }
        }
    });
}

pub fn scripts_changed() {
    if unsafe { Rtab_view_get_active(w("sql.side")) } == 1 {
        load_scripts();
    }
}

fn load_scripts() {
    let list = records::scripts();
    st(|s| s.scripts = list);
    render_scripts();
}

fn render_scripts() {
    let (list, filter) = st(|s| (s.scripts.clone(), s.filter.clone()));
    let tv = w("sql.scripts");
    let keep = selected_script_quiet();
    unsafe { Rtree_view_clear_items(tv) };
    let mut shown: Vec<&records::ScriptInfo> = list.iter().filter(|s| filter.is_empty() || s.name.to_lowercase().contains(&filter)).collect();
    let keys = sort::Keys::new(|s: &&records::ScriptInfo| s.name.clone()).used(|s: &&records::ScriptInfo| sort::time_of(&json!(s.mtime)));
    sort::apply(&mut shown, sort::mode(SCRIPT_SORT, &SCRIPT_MODES), &keys);
    let mut items = Vec::new();
    for s in &shown {
        let it = unsafe { Rtree_view_add_item(tv, R_INVALID_ID, cstr(&format!("{}   {} · {}", s.name, kit::bytes(s.size), records::when(s.mtime))).as_ptr()) };
        if keep.as_deref() == Some(s.name.as_str()) {
            unsafe { Rtree_view_set_selected_item(tv, it) };
        }
        items.push(it);
    }
    let names: Vec<String> = shown.iter().map(|s| s.name.clone()).collect();
    let empty = names.is_empty();
    st(|s| {
        s.shown_scripts = names;
        s.script_items = items;
    });
    ui::set_text(w("sql.scripts-empty"), if list.is_empty() { "No saved scripts yet. Write a script and click Save as… (Ctrl+S)." } else { "No script matches." });
    ui::visible(w("sql.scripts-empty"), empty);
}

fn script_at(item: Rid) -> Option<String> {
    st(|s| s.script_items.iter().position(|x| *x == item).and_then(|i| s.shown_scripts.get(i).cloned()))
}

fn selected_script_quiet() -> Option<String> {
    let item = unsafe { Rtree_view_get_selected_item(w("sql.scripts")) };
    script_at(item)
}

fn selected_script() -> Option<String> {
    let name = selected_script_quiet();
    if name.is_none() {
        toast("Pick a script in the list first");
    }
    name
}

fn open_script(name: &str) {
    if let Some(t) = script_tab(name) {
        return activate_tab(&t.id());
    }
    match records::read_script(name) {
        Ok((n, text)) => {
            open_editor(None, None, &text, Some(n.clone()), Some(n));
        }
        Err(e) => {
            toast_error(&e.message);
            load_scripts();
        }
    }
}

fn rename_script(name: &str) {
    let Some(to) = crate::views::prompt("Rename script", "Name", name) else { return };
    rename_script_to(name, &to);
}

fn rename_script_inline(name: &str, x: f32, y: f32) {
    let from = name.to_string();
    lively::rename_tree_at(x, y, name, move |to| rename_script_to(&from, &to));
}

fn rename_script_to(name: &str, to: &str) {
    match records::rename_script(name, to.trim()) {
        Ok(n) => {
            if let Some(t) = script_tab(name) {
                if let Some(e) = t.as_any().downcast_ref::<sqlui::editor::EditorTab>() {
                    e.renamed(&n);
                }
            }
            tab_changed();
            load_scripts();
        }
        Err(e) => toast_error(&e.message),
    }
}

/// Deletes a saved script (a local file); Undo writes it back.
fn delete_script(name: &str) {
    let text = records::read_script(name).map(|(_, t)| t).ok();
    if let Err(e) = records::delete_script(name) {
        return toast_error(&e.message);
    }
    if let Some(t) = text {
        let n = name.to_string();
        crate::views::motion::toast_undo(&format!("Script {name} deleted"), move || match records::write_script(&n, &t, true) {
            Ok(saved) => {
                if let Some(tab) = st(|s| s.tabs.iter().find(|x| x.kind() == "sql" && x.title() == n).cloned()) {
                    if let Some(e) = tab.as_any().downcast_ref::<sqlui::editor::EditorTab>() {
                        if e.script().is_none() {
                            e.renamed(&saved);
                        }
                    }
                }
                load_scripts();
                crate::views::motion::toast_ok("Restored");
            }
            Err(e) => toast_error(&e.message),
        });
    }
    // the open text becomes an unsaved script again
    if let Some(t) = script_tab(name) {
        if let Some(e) = t.as_any().downcast_ref::<sqlui::editor::EditorTab>() {
            e.unsaved();
        }
    }
    load_scripts();
}

fn load_history() {
    let id = current_conn();
    let list = id.as_deref().map(records::history_list).unwrap_or_default();
    st(|s| s.history = (id, list));
    render_history();
}

fn render_history() {
    let (conns, (id, list), filter) = st(|s| (s.conns.clone(), s.history.clone(), s.filter.clone()));
    let names: Vec<String> = conns.iter().map(|c| c.name.clone()).collect();
    let at = conns.iter().position(|c| Some(&c.id) == id.as_ref()).unwrap_or(0) as i32;
    kit::fill_combo(w("sql.hconn"), &names, at);
    let lv = w("sql.history");
    unsafe { Rlist_view_clear_items(lv) };
    let mut shown = Vec::new();
    for (i, h) in list.iter().enumerate() {
        if !filter.is_empty() && !h.sql.to_lowercase().contains(&filter) {
            continue;
        }
        let what = if !h.ok {
            " · failed".to_string()
        } else if let Some(a) = h.affected {
            format!(" · {a} affected")
        } else if h.rows.is_some_and(|r| r > 0) {
            format!(" · {} rows", h.rows.unwrap_or(0))
        } else {
            String::new()
        };
        let line = format!("{}{}   {} · {}{}{what}", if h.ok { "" } else { "✗ " }, kit::one_line(&h.sql, 120), records::when(h.at), kit::format_ms(h.ms.max(0) as u64), if h.db.is_empty() { String::new() } else { format!(" · {}", h.db) });
        unsafe { Rlist_view_add_item(lv, cstr(&line).as_ptr()) };
        shown.push(i);
    }
    let empty = shown.is_empty();
    st(|s| s.shown_history = shown);
    unsafe { Rwidget_set_enabled(w("sql.hist-clear"), (!list.is_empty()) as i32) };
    ui::set_text(w("sql.history-empty"), if id.is_none() { "No connection yet." } else if list.is_empty() { "Statements you run on this connection show up here." } else { "Nothing matches." });
    ui::visible(w("sql.history-empty"), empty);
}

/// A statement of the history goes into the open editor of that connection, else into a new one.
fn history_pick(i: usize) {
    let (id, entry) = st(|s| (s.history.0.clone(), s.shown_history.get(i).and_then(|&j| s.history.1.get(j).cloned())));
    let (Some(id), Some(h)) = (id, entry) else { return };
    let sql = format!("{};", h.sql.trim_end().trim_end_matches(';'));
    if let Some(t) = active_tab() {
        if let Some(e) = t.as_any().downcast_ref::<sqlui::editor::EditorTab>() {
            if t.conn_id().as_deref() == Some(id.as_str()) {
                e.insert(&sql);
                return;
            }
        }
    }
    open_editor(Some(id), Some(h.db).filter(|d| !d.is_empty()), &format!("{sql}\n"), None, None);
}

/// Headless self-test hook (sqlui::selftest) for the connection manager's dialogs: the connection dialog of every
/// engine, the folder picker, export and the import preview (dialogs close by themselves in --test runs).
pub fn selftest_connections(conn_id: &str) {
    for k in Kind::ALL {
        let rec = ConnRec { kind: Some(k), kind_text: k.as_str().into(), name: format!("selftest {}", k.label()), host: if k == Kind::Libsql { "libsql://db-org.turso.io".into() } else { "127.0.0.1".into() }, env: "prod".into(), ssl: "verify".into(), folder: "Selftest/Sub".into(), auto_reconnect: true, ..Default::default() };
        connection_dialog(Some(rec));
    }
    connection_dialog_in(None, "Selftest");
    move_to_folder(&[conn_id.to_string()]);
    export_connections(vec![conn_id.to_string()], "selftest");
    // the import preview of an export of this connection, with a conflict
    let docs: Vec<J> = app::with(|a| a.store.items("databases")).into_iter().filter(|d| d["id"].as_str() == Some(conn_id)).collect();
    let items: Vec<connio::ExportItem> = docs.into_iter().map(|doc| connio::ExportItem { doc, password: None }).collect();
    match connio::export(&items, None).and_then(|t| connio::parse(&t)) {
        Ok(b) => import_preview(b, "/tmp/selftest-connections.json"),
        Err(e) => eprintln!("sql selftest: connections export failed: {}", e.message),
    }
    // the tree with a folder, and the env dot of a tab
    set_folder(&[conn_id.to_string()], "Selftest/Sub");
    render_tree();
    render_tabs();
    set_folder(&[conn_id.to_string()], "");
    if let Err(e) = manager::ensure_writable(conn_id, "Selftest") {
        eprintln!("sql selftest: {}", e.message);
    }
}
