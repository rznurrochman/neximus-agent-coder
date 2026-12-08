//! The Redis browser: keys found by SCAN (pattern, type, pages that never block the window) in a tree of
//! namespaces split at ':', with type, TTL and memory; the value of the key picked - a string as text or pretty
//! JSON, a hash, list, set, sorted set or stream in a grid - changed item by item; new keys, rename, TTL, delete.
use super::{cell, form, grid, selected_index, txt, w, Field};
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::nosql as menu;
use crate::views::nosql::nscore::bulkops;
use crate::views::nosql::nscore::records::NoConn;
use crate::views::nosql::nscore::redis::{self, KeyInfo};
use crate::views::nosql::nscore::resp::show_bytes;
use crate::views::nosql::nscore::rvalue::{self, Change, RValue};
use crate::views::sql::sqlcore::Value;
use crate::views::sql::sqlui::grid::Grid;
use crate::views::sql::sqlui::kit::{self, Step};
use raven::*;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

const TYPES: [&str; 8] = ["All types", "string", "hash", "list", "set", "zset", "stream", "ReJSON-RL"];
/// Keys per page of SCAN results.
const PAGE: usize = 500;

#[derive(Default)]
struct St {
    conn: String,
    db: u32,
    built: bool,
    gen: u64,
    cursor: String,
    scanning: bool,
    keys: Vec<KeyInfo>,
    seen: HashSet<Vec<u8>>,
    /// namespaces opened in the tree
    open: HashSet<String>,
    nodes: HashMap<Rid, TreeNode>,
    selected: Option<Vec<u8>>,
    info: Option<KeyInfo>,
    value: Option<RValue>,
    length: Option<i64>,
    grid: Option<Rc<Grid>>,
    loading_value: bool,
    narrow: bool,
    detail: bool,
    /// the Select mode: a list with a check box per key instead of the tree (src/views/bulk.rs)
    picking: bool,
}

/// The bulk key of the loaded keys.
pub const BULK_KEYS: &str = "nosql.keys";

#[derive(Clone, Debug)]
enum TreeNode {
    Key(Vec<u8>),
    Ns(String),
}

thread_local! {
    static S: RefCell<St> = RefCell::new(St::default());
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

pub fn reset() {
    st(|s| {
        let narrow = s.narrow;
        *s = St { narrow, ..Default::default() };
    });
    crate::views::bulk::clear(BULK_KEYS);
}

pub fn init() {
    rt::on("nsr.scan", || scan(true));
    rt::on("nsr.more", || scan(false));
    rt::on("nsr.add", add_key);
    rt::on("nsr.back", || {
        st(|s| s.detail = false);
        apply_layout();
    });
    rt::on("nsr.reload", || {
        if let Some(k) = st(|s| s.selected.clone()) {
            open_key(&k);
        }
    });
    rt::on_arg("nsr.open", |k, _| open_key(k.as_bytes()));
    rt::on("nsr.rename", rename);
    rt::on("nsr.ttl", ttl);
    rt::on("nsr.delete", || {
        if let Some(k) = st(|s| s.selected.clone()) {
            delete_keys(vec![k]);
        }
    });
    rt::on("nsr.copy", || {
        if let Some(k) = st(|s| s.selected.clone()) {
            ui::clipboard_set(&show_bytes(&k));
            menu::toast("Copied");
        }
    });
    rt::on("nsr.save", save_text);
    rt::on("nsr.item-add", add_item);
    rt::on("nsr.item-edit", edit_item);
    rt::on("nsr.item-del", delete_item);
    rt::on("nsr.item-more", more_items);
    rt::on("nsr.select", || {
        st(|s| s.picking = !s.picking);
        if !st(|s| s.picking) {
            crate::views::bulk::clear(BULK_KEYS);
        }
        render_tree();
    });
    register_bulk();
    rt::every(0.3, || {
        if st(|s| s.built) && menu::visible() {
            watch_tree();
        }
        true
    });
}

pub fn build(host: Rid, c: &NoConn) {
    reset();
    let db = menu::redis_db(&c.id);
    st(|s| {
        s.conn = c.id.clone();
        s.db = db;
        s.built = true;
        s.cursor = "0".into();
    });
    let xml = format!(
        r#"<Splitter Name="nsr.split" Slot.Fill="1" MinPaneSize="40">
  <Border Name="nsr.left" Padding="8" Slot.Fill="0.42" MinWidth="240">
    <VBox Spacing="6">
      <WrapBox Spacing="6">
        <TextInput Name="nsr.pattern" Text="*" Placeholder="Pattern, e.g. user:*" Width="190" Tooltip="Glob pattern of SCAN MATCH: * any text, ? one character, [abc] one of"/>
        {types}
        <Button Text="&#xf002; Scan" Style="Primary" OnClicked="nsr.scan"/>
        <Button Text="+ Key" OnClicked="nsr.add"/>
        <Button Name="nsr.selbtn" Text="&#xf046;  Select" Tooltip="Tick keys to delete several at once (Ctrl+A: all loaded, Esc: none)" OnClicked="nsr.select"/>
      </WrapBox>
      <WrapBox Spacing="6">
        <Label Name="nsr.db" Class="tag" Text="" Slot.VAlign="Center"/>
        <Label Name="nsr.info" Class="muted" Text="" Slot.VAlign="Center"/>
        <Button Name="nsr.more" Text="Load more" Style="Flat" OnClicked="nsr.more" Visibility="Collapsed"/>
      </WrapBox>
      <VBox Name="nsr.bulk" Visibility="Collapsed"/>
      <TreeView Name="nsr.keys" Slot.Fill="1"/>
      <ScrollBox Name="nsr.pick" Slot.Fill="1" Visibility="Collapsed"><VBox Name="nsr.picklist" Spacing="3" Slot.Padding="0,0,10,0"/></ScrollBox>
      <Label Name="nsr.empty" Class="muted" Wrap="true" Text="" Visibility="Collapsed"/>
    </VBox>
  </Border>
  <Border Name="nsr.right" Padding="8" Slot.Fill="0.58">
    <VBox Spacing="6">
      <WrapBox Spacing="6">
        <Button Name="nsr.back" Text="‹ Keys" Visibility="Collapsed" OnClicked="nsr.back"/>
        <Label Name="nsr.key" Class="mono" Text="" TextSize="15" Selectable="true" Wrap="true" Slot.VAlign="Center"/>
        <Label Name="nsr.type" Class="tag" Text="" Slot.VAlign="Center" Visibility="Collapsed"/>
      </WrapBox>
      <Label Name="nsr.meta" Class="muted" Text="" Wrap="true"/>
      <WrapBox Name="nsr.actions" Spacing="4" Visibility="Collapsed">
        <Button Text="&#xf021;" Style="Flat" Tooltip="Read the key again" OnClicked="nsr.reload"/>
        <Button Text="Rename…" OnClicked="nsr.rename"/>
        <Button Text="TTL…" Tooltip="Set or remove the time to live" OnClicked="nsr.ttl"/>
        <Button Text="Copy name" Style="Flat" OnClicked="nsr.copy"/>
        <Button Text="&#xf1f8; Delete…" Class="danger" OnClicked="nsr.delete"/>
      </WrapBox>
      <VBox Name="nsr.value" Slot.Fill="1" Spacing="6"/>
      <Label Name="nsr.none" Class="muted" Wrap="true" Text="Pick a key on the left to see its value. Scan finds keys page by page (it never blocks the server); folders group keys at ':'."/>
    </VBox>
  </Border>
</Splitter>"#,
        types = kit::combo_xml("nsr.typef", &TYPES, 0, r#"Width="130" Tooltip="Only keys of this type (SCAN TYPE, Redis 6+)""#),
    );
    ui::add_xml(host, &xml);
    ui::on_text_committed(w("nsr.pattern"), |_| scan(true));
    let tree = w("nsr.keys");
    ui::on_tree_select(tree, |item| {
        if let Some(TreeNode::Key(k)) = st(|s| s.nodes.get(&item).cloned()) {
            open_key(&k);
        }
    });
    ui::on_tree_context(tree, |item, x, y| {
        if let Some(n) = st(|s| s.nodes.get(&item).cloned()) {
            tree_menu(n, x, y);
        }
    });
    crate::views::bulk::keys(BULK_KEYS, w("nsr.left"));
    db_changed_label();
    apply_layout();
    scan(true);
}

pub fn db_changed_label() {
    let (conn, db) = st(|s| (s.conn.clone(), s.db));
    let keys = menu::redis_dbs(&conn).and_then(|(_, d)| d.iter().find(|x| x.0 == db).map(|x| x.1));
    ui::set_text(w("nsr.db"), &format!("db{db}{}", keys.map(|k| format!(" · {}", kit::plural(k as usize, "key", "keys"))).unwrap_or_default()));
}

/// The database picked in the list changed.
pub fn db_changed() {
    if !st(|s| s.built) {
        return;
    }
    let db = menu::redis_db(&st(|s| s.conn.clone()));
    if st(|s| s.db) != db {
        st(|s| {
            s.db = db;
            s.selected = None;
            s.value = None;
            s.info = None;
            s.detail = false;
        });
        render_value();
        apply_layout();
        scan(true);
    }
    db_changed_label();
}

pub fn shown() {}

pub fn width_changed(narrow: bool) {
    st(|s| s.narrow = narrow);
    if st(|s| s.built) {
        apply_layout();
    }
}

/// Side by side, or (phone) the keys then the value with a back button.
fn apply_layout() {
    let (narrow, detail) = st(|s| (s.narrow, s.detail));
    ui::visible(w("nsr.left"), !narrow || !detail);
    ui::visible(w("nsr.right"), !narrow || detail);
    ui::visible(w("nsr.back"), narrow);
}

// ---------- scanning ----------

fn scan(fresh: bool) {
    if !st(|s| s.built) {
        return;
    }
    let pattern = {
        let p = ui::input_text(w("nsr.pattern")).trim().to_string();
        if p.is_empty() { "*".to_string() } else { p }
    };
    let type_ = TYPES.get(kit::combo(w("nsr.split"), "nsr.typef").max(0) as usize).copied().filter(|t| *t != "All types").unwrap_or("").to_string();
    let (conn, db, cursor, gen) = st(|s| {
        if fresh {
            s.gen += 1;
            s.cursor = "0".into();
            s.keys.clear();
            s.seen.clear();
        } else if s.scanning || s.cursor == "0" {
            return (String::new(), 0, String::new(), 0);
        }
        s.scanning = true;
        (s.conn.clone(), s.db, s.cursor.clone(), s.gen)
    });
    if conn.is_empty() {
        return;
    }
    ui::set_text(w("nsr.info"), "Scanning...");
    ui::visible(w("nsr.more"), false);
    menu::with_live(
        &conn,
        move |l| {
            l.redis(Some(db), |c| {
                let start = std::time::Instant::now();
                let mut cur = cursor;
                let mut keys: Vec<Vec<u8>> = Vec::new();
                let mut rounds = 0;
                loop {
                    let (next, found) = c.scan(&cur, &pattern, 1000, &type_)?;
                    keys.extend(found);
                    cur = next;
                    rounds += 1;
                    if cur == "0" || keys.len() >= PAGE || rounds >= 500 || start.elapsed().as_millis() > 1500 {
                        break;
                    }
                }
                keys.sort();
                keys.dedup();
                let mut infos = Vec::new();
                for chunk in keys.chunks(200) {
                    infos.extend(c.key_infos(chunk, true)?);
                }
                Ok((cur, infos))
            })
        },
        move |r| {
            if st(|s| s.gen) != gen {
                return;
            }
            st(|s| s.scanning = false);
            match r {
                Ok((cur, infos)) => {
                    st(|s| {
                        s.cursor = cur;
                        for i in infos {
                            if i.type_ != "none" && s.seen.insert(i.key.clone()) {
                                s.keys.push(i);
                            }
                        }
                        s.keys.sort_by(|a, b| a.key.cmp(&b.key));
                    });
                    render_tree();
                }
                Err(e) => {
                    menu::note_error(&conn_id(), &e);
                    ui::set_text(w("nsr.info"), &e.message);
                }
            }
        },
    );
}

fn conn_id() -> String {
    st(|s| s.conn.clone())
}

#[derive(Default)]
struct Ns {
    children: BTreeMap<String, Ns>,
    keys: Vec<usize>,
    count: usize,
}

fn key_label(k: &KeyInfo) -> String {
    let mut extra = vec![k.type_.clone()];
    if k.ttl_ms >= 0 {
        extra.push(format!("TTL {}", redis::ttl_text(k.ttl_ms)));
    }
    if let Some(m) = k.memory {
        extra.push(kit::bytes(m.max(0) as u64));
    }
    format!("{}   ·  {}", show_bytes(&k.key), extra.join(" · "))
}

fn render_tree() {
    let tree = w("nsr.keys");
    let (keys, open, cursor, sel) = st(|s| (s.keys.clone(), s.open.clone(), s.cursor.clone(), s.selected.clone()));
    let done = cursor == "0";
    ui::set_text(w("nsr.info"), &format!("{}{}", kit::plural(keys.len(), "key", "keys"), if done { "" } else { " so far" }));
    ui::visible(w("nsr.more"), !done);
    ui::visible(w("nsr.empty"), keys.is_empty());
    ui::set_text(w("nsr.empty"), if done { "No keys match. Change the pattern (* finds every key) or the type, or add a key." } else { "No match in this part of the keyspace yet: Load more scans further." });
    // the namespaces
    let mut root = Ns::default();
    for (i, k) in keys.iter().enumerate() {
        let name = show_bytes(&k.key);
        let mut node = &mut root;
        node.count += 1;
        for part in redis::namespaces(&name, ":") {
            node = node.children.entry(part).or_default();
            node.count += 1;
        }
        node.keys.push(i);
    }
    let expand_all = keys.len() <= 60;
    unsafe { Rtree_view_clear_items(tree) };
    let mut nodes = HashMap::new();
    let mut opened = Vec::new();
    let mut select = None;
    fn add(tree: Rid, parent: Rid, ns: &Ns, path: &str, keys: &[KeyInfo], open: &HashSet<String>, expand_all: bool, sel: &Option<Vec<u8>>, nodes: &mut HashMap<Rid, TreeNode>, opened: &mut Vec<Rid>, select: &mut Option<Rid>) {
        for (name, child) in &ns.children {
            let p = format!("{path}{name}:");
            let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&format!("\u{f07b}  {name}   ({})", child.count)).as_ptr()) };
            nodes.insert(item, TreeNode::Ns(p.clone()));
            if expand_all || open.contains(&p) {
                opened.push(item);
            }
            add(tree, item, child, &p, keys, open, expand_all, sel, nodes, opened, select);
        }
        for &i in &ns.keys {
            let k = &keys[i];
            let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&key_label(k)).as_ptr()) };
            nodes.insert(item, TreeNode::Key(k.key.clone()));
            if sel.as_ref() == Some(&k.key) {
                *select = Some(item);
            }
        }
    }
    add(tree, R_INVALID_ID, &root, "", &keys, &open, expand_all, &sel, &mut nodes, &mut opened, &mut select);
    for i in opened {
        unsafe { Rtree_item_set_expanded(i, 1) };
    }
    if let Some(i) = select {
        unsafe { Rtree_view_set_selected_item(tree, i) };
    }
    st(|s| s.nodes = nodes);
    render_pick(&keys);
}

/// The Select mode's list (a check box per loaded key) and its bar; the tree otherwise. Every loaded key is in
/// the bulk list, so a namespace's or a key's own Delete opens the same dialog.
fn render_pick(keys: &[KeyInfo]) {
    use crate::views::bulk;
    let picking = st(|s| s.picking);
    let ids: Vec<String> = keys.iter().map(|k| bulkops::key_id(&k.key)).collect();
    bulk::update(BULK_KEYS, keys.iter().zip(&ids).map(|(k, i)| (i.clone(), show_bytes(&k.key))).collect(), ids.clone());
    ui::visible(w("nsr.keys"), !picking);
    ui::visible(w("nsr.pick"), picking);
    ui::visible(w("nsr.bulk"), picking);
    ui::set_attr(w("nsr.selbtn"), "Style", if picking { "Primary" } else { "Default" });
    if !picking {
        return;
    }
    bulk::draw_bar(BULK_KEYS, w("nsr.bulk"));
    let mut out = String::new();
    for (n, (k, id)) in keys.iter().zip(&ids).enumerate() {
        let ttl = if k.ttl_ms >= 0 { format!("TTL {}", redis::ttl_text(k.ttl_ms)) } else { String::new() };
        out.push_str(&format!(
            r#"<Border Name="nsr.card:{n}" Class="{}" Padding="6,2"><WrapBox Spacing="6">{}<Label Class="tag" Text="{}" Slot.VAlign="Center"/><Label Class="mono" Text="{}" Slot.VAlign="Center"/><Label Class="muted" Text="{}" Slot.VAlign="Center"/></WrapBox></Border>"#,
            bulk::card_class(BULK_KEYS, id),
            bulk::check_xml(BULK_KEYS, id),
            esc(if k.type_ == "ReJSON-RL" { "json" } else { &k.type_ }),
            esc(&show_bytes(&k.key)),
            esc(&ttl),
        ));
    }
    let host = w("nsr.picklist");
    ui::clear(host);
    ui::add_xml(host, &format!(r#"<VBox Spacing="3">{out}</VBox>"#));
    for (n, (k, id)) in keys.iter().zip(&ids).enumerate() {
        let card = find(host, &format!("nsr.card:{n}"));
        let key = k.key.clone();
        crate::remote::lively::card(card, crate::remote::lively::CardHooks::new().click(bulk::card_click(BULK_KEYS, id)).double(move |_| open_key(&key)));
    }
}

/// The bulk list of the keys: Delete, one key after the other (bulkops::delete_key), then the keys that went
/// leave the list without a new scan.
fn register_bulk() {
    use crate::views::bulk::{self, Action, List};
    let info = |id: &str| -> Option<KeyInfo> {
        let k = bulkops::parse_key_id(id).ok()?;
        st(|s| s.keys.iter().find(|x| x.key == k).cloned())
    };
    let del = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("The keys and their values are deleted (UNLINK). This cannot be undone.")
        .applies(move |id, _| if info(id).is_some() { Ok(()) } else { Err("not loaded any more".into()) })
        .detail(move |id, _| info(id).map(|k| if k.ttl_ms >= 0 { format!("{} · TTL {}", k.type_, redis::ttl_text(k.ttl_ms)) } else { k.type_.clone() }))
        .notes(|_, _| {
            let (conn, db) = st(|s| (s.conn.clone(), s.db));
            let name = menu::conn(&conn).map(|c| c.name).unwrap_or_default();
            vec![format!("From db{db} of {name}.")]
        })
        .run(|_| {
            let (conn, db) = st(|s| (s.conn.clone(), s.db));
            if !menu::may_write(&conn, "Delete the keys?") {
                return Err("Nothing was deleted.".into());
            }
            Ok(Box::new(move |id: &str, _: &bulk::Opts| {
                let key = bulkops::parse_key_id(id).map_err(|e| e.message)?;
                crate::views::nosql::nscore::manager::live(&conn).and_then(|l| l.redis(Some(db), |c| bulkops::delete_key(c, &key))).map_err(|e| e.message)
            }) as bulk::Worker)
        });
    bulk::register(
        BULK_KEYS,
        List::new("key", "keys").action(del).redraw(render_tree).done(|sum| {
            let gone: Vec<Vec<u8>> = sum.outcomes.iter().filter(|o| o.ok).filter_map(|o| bulkops::parse_key_id(&o.id).ok()).collect();
            st(|s| {
                s.keys.retain(|k| !gone.contains(&k.key));
                if s.selected.as_ref().is_some_and(|k| gone.contains(k)) {
                    s.selected = None;
                    s.value = None;
                    s.info = None;
                    s.detail = false;
                }
            });
            render_value();
            apply_layout();
            db_changed_label();
        }),
    );
}

/// Folders opened or closed by the user are remembered across scans.
fn watch_tree() {
    let nodes = st(|s| s.nodes.clone());
    let mut open = Vec::new();
    let mut closed = Vec::new();
    for (item, n) in nodes {
        if let TreeNode::Ns(p) = n {
            if unsafe { Rtree_item_is_valid(item) } == 0 {
                continue;
            }
            if unsafe { Rtree_item_is_expanded(item) } != 0 {
                open.push(p);
            } else {
                closed.push(p);
            }
        }
    }
    st(|s| {
        for p in open {
            s.open.insert(p);
        }
        for p in closed {
            s.open.remove(&p);
        }
    });
}

fn tree_menu(n: TreeNode, x: f32, y: f32) {
    let mut items = Vec::new();
    match n {
        TreeNode::Key(k) => {
            let k2 = k.clone();
            items.push(kit::item("Open", move || open_key(&k2)));
            let k2 = k.clone();
            items.push(kit::item("Copy name", move || {
                ui::clipboard_set(&show_bytes(&k2));
                menu::toast("Copied");
            }));
            let k2 = k.clone();
            items.push(kit::item("Delete…", move || delete_keys(vec![k2.clone()])));
        }
        TreeNode::Ns(prefix) => {
            let p = prefix.clone();
            items.push(kit::item(&format!("Scan only {prefix}*"), move || {
                ui::set_input_text(w("nsr.pattern"), &format!("{}*", glob_escape(&p)));
                scan(true);
            }));
            let p = prefix.clone();
            items.push(kit::item("Copy prefix", move || {
                ui::clipboard_set(&p);
                menu::toast("Copied");
            }));
            let p = prefix.clone();
            let keys: Vec<Vec<u8>> = st(|s| s.keys.iter().filter(|k| show_bytes(&k.key).starts_with(&p)).map(|k| k.key.clone()).collect());
            items.push(kit::item(&format!("Delete the {} loaded keys…", keys.len()), move || delete_keys(keys.clone())));
        }
    }
    kit::menu_at(x, y, items);
}

fn glob_escape(s: &str) -> String {
    let mut o = String::new();
    for c in s.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            o.push('\\');
        }
        o.push(c);
    }
    o
}

// ---------- the value ----------

fn open_key(k: &[u8]) {
    let (conn, db) = st(|s| {
        s.selected = Some(k.to_vec());
        s.detail = true;
        s.loading_value = true;
        (s.conn.clone(), s.db)
    });
    apply_layout();
    ui::set_text(w("nsr.key"), &show_bytes(k));
    ui::set_text(w("nsr.meta"), "Loading...");
    let key = k.to_vec();
    let k2 = key.clone();
    menu::with_live(
        &conn,
        move |l| {
            l.redis(Some(db), |c| {
                let info = c.key_infos(&[key.clone()], true)?.into_iter().next().unwrap_or_default();
                if info.type_ == "none" {
                    return Ok((info, None, None));
                }
                let len = c.length(&key, &info.type_)?;
                let v = rvalue::read(c, &key, &info.type_)?;
                Ok((info, Some(v), len))
            })
        },
        move |r| {
            if st(|s| s.selected.as_ref() != Some(&k2)) {
                return;
            }
            st(|s| s.loading_value = false);
            match r {
                Ok((info, v, len)) => {
                    if v.is_none() {
                        menu::toast_error("The key no longer exists.");
                        st(|s| {
                            s.keys.retain(|x| x.key != k2);
                            s.selected = None;
                            s.value = None;
                        });
                        render_tree();
                    } else {
                        // the tree's line follows what was read
                        st(|s| {
                            if let Some(x) = s.keys.iter_mut().find(|x| x.key == k2) {
                                *x = info.clone();
                            }
                            s.info = Some(info);
                            s.value = v;
                            s.length = len;
                        });
                    }
                    render_value();
                }
                Err(e) => {
                    menu::note_error(&conn_id(), &e);
                    ui::set_text(w("nsr.meta"), &e.message);
                }
            }
        },
    );
}

fn render_value() {
    let host = w("nsr.value");
    ui::clear(host);
    st(|s| s.grid = None);
    let (info, value, length) = st(|s| (s.info.clone(), s.value.clone(), s.length));
    let shown = value.is_some() && info.is_some();
    ui::visible(w("nsr.none"), !shown);
    ui::visible(w("nsr.actions"), shown);
    ui::visible(w("nsr.type"), shown);
    let (Some(info), Some(value)) = (info, value) else {
        ui::set_text(w("nsr.key"), "");
        ui::set_text(w("nsr.meta"), "");
        return;
    };
    ui::set_text(w("nsr.key"), &show_bytes(&info.key));
    ui::set_text(w("nsr.type"), &info.type_);
    let mut meta = vec![format!("TTL: {}", redis::ttl_text(info.ttl_ms))];
    if let Some(m) = info.memory {
        meta.push(format!("memory {}", kit::bytes(m.max(0) as u64)));
    }
    if let Some(n) = length {
        meta.push(if info.type_ == "string" { kit::plural(n as usize, "byte", "bytes") } else { kit::plural(n as usize, "item", "items") });
    }
    ui::set_text(w("nsr.meta"), &meta.join(" · "));
    match &value {
        RValue::Str { bytes, total } => {
            let cut = (*total as usize) > bytes.len();
            let json = rvalue::pretty_json(bytes);
            let text_ok = std::str::from_utf8(bytes).is_ok();
            ui::add_xml(
                host,
                &format!(
                    r#"<VBox Spacing="6" Slot.Fill="1"><WrapBox Spacing="6">{}<Button Name="nsr.savebtn" Text="&#xf0c7; Save" Style="Primary" OnClicked="nsr.save"/><Label Name="nsr.note" Class="muted" Text="{}" Wrap="true" Slot.VAlign="Center"/></WrapBox><TextEditor Name="nsr.text" Slot.Fill="1" Wrap="true" LineNumbers="false" MinHeight="160"/></VBox>"#,
                    kit::combo_xml("nsr.fmt", &["Text", "JSON (pretty)"], if json.is_some() { 1 } else { 0 }, r#"Width="150" Tooltip="Show the value as typed, or as indented JSON""#),
                    esc(&if cut {
                        format!("Only the first {} are shown: too long to edit here.", kit::bytes(bytes.len() as u64))
                    } else if !text_ok {
                        "Binary value: shown with \\x escapes; saving writes the text as shown.".to_string()
                    } else {
                        String::new()
                    })
                ),
            );
            ui::visible(w("nsr.savebtn"), !cut);
            set_string_text(json.is_some());
            kit::on_combo(w("nsr.fmt"), |i| set_string_text(i == 1));
        }
        RValue::Json(t) => {
            ui::add_xml(host, r#"<VBox Spacing="6" Slot.Fill="1"><WrapBox Spacing="6"><Button Text="&#xf0c7; Save" Style="Primary" OnClicked="nsr.save"/><Label Class="muted" Text="A RedisJSON document (JSON.SET on save)" Slot.VAlign="Center"/></WrapBox><TextEditor Name="nsr.text" Language="JSON" Slot.Fill="1" Wrap="true" MinHeight="160"/></VBox>"#);
            let pretty = rvalue::pretty_json(t.as_bytes()).unwrap_or_else(|| t.clone());
            unsafe { Rtext_editor_set_text(w("nsr.text"), cstr(&pretty).as_ptr()) };
        }
        RValue::Other(t) => {
            ui::add_xml(host, &format!(r#"<Label Class="muted" Wrap="true" Text="{}"/>"#, esc(&format!("Keys of type {t} cannot be shown here. The console runs its module's commands."))));
        }
        _ => {
            let (add, edit) = match &value {
                RValue::Stream { .. } => ("+ Add entry…", ""),
                RValue::Hash { .. } => ("+ Add field…", "Edit…"),
                RValue::ZSet { .. } => ("+ Add member…", "Edit…"),
                RValue::Set { .. } => ("+ Add member…", "Edit…"),
                _ => ("+ Add item…", "Edit…"),
            };
            let edit_btn = if edit.is_empty() { String::new() } else { format!(r#"<Button Text="{edit}" OnClicked="nsr.item-edit"/>"#) };
            ui::add_xml(
                host,
                &format!(
                    r#"<VBox Spacing="6" Slot.Fill="1"><WrapBox Spacing="4"><Button Text="{add}" OnClicked="nsr.item-add"/>{edit_btn}<Button Text="Remove…" Class="danger" OnClicked="nsr.item-del"/><Button Name="nsr.itemmore" Text="Load more" Style="Flat" OnClicked="nsr.item-more"/><Label Name="nsr.items" Class="muted" Text="" Slot.VAlign="Center"/></WrapBox><Custom Name="nsr.grid" Clip="true" Slot.Fill="1" MinHeight="180"/></VBox>"#
                ),
            );
            let g = grid(w("nsr.grid"), "Empty.");
            st(|s| s.grid = Some(g.clone()));
            fill_grid(&g, &value);
        }
    }
}

fn set_string_text(pretty: bool) {
    let Some(RValue::Str { bytes, .. }) = st(|s| s.value.clone()) else { return };
    let t = if pretty { rvalue::pretty_json(&bytes).unwrap_or_else(|| show_bytes(&bytes)) } else if std::str::from_utf8(&bytes).is_ok() { String::from_utf8_lossy(&bytes).into_owned() } else { show_bytes(&bytes) };
    let ed = w("nsr.text");
    unsafe {
        Rtext_editor_set_language(ed, cstr(if pretty { "JSON" } else { "None" }).as_ptr());
        Rtext_editor_set_text(ed, cstr(&t).as_ptr());
    }
}

fn fill_grid(g: &Grid, v: &RValue) {
    let (columns, rows): (Vec<&str>, Vec<Vec<Value>>) = match v {
        RValue::Hash { items, .. } => (vec!["#", "field", "value"], items.iter().enumerate().map(|(i, (f, x))| vec![Value::Int(i as i64), cell(f), cell(x)]).collect()),
        RValue::List { items, start, .. } => (vec!["#", "index", "value"], items.iter().enumerate().map(|(i, x)| vec![Value::Int(i as i64), Value::Int(start + i as i64), cell(x)]).collect()),
        RValue::Set { items, .. } => (vec!["#", "member"], items.iter().enumerate().map(|(i, x)| vec![Value::Int(i as i64), cell(x)]).collect()),
        RValue::ZSet { items, .. } => (vec!["#", "member", "score"], items.iter().enumerate().map(|(i, (m, s))| vec![Value::Int(i as i64), cell(m), Value::Float(*s)]).collect()),
        RValue::Stream { items, .. } => (
            vec!["#", "id", "fields"],
            items.iter().enumerate().map(|(i, (id, f))| vec![Value::Int(i as i64), txt(id.clone()), txt(f.iter().map(|(a, b)| format!("{}={}", show_bytes(a), show_bytes(b))).collect::<Vec<_>>().join("  "))]).collect(),
        ),
        _ => (vec![], vec![]),
    };
    super::set_rows(g, &columns, rows);
    let total = match v {
        RValue::Hash { total, .. } | RValue::List { total, .. } | RValue::Set { total, .. } | RValue::ZSet { total, .. } | RValue::Stream { total, .. } => *total,
        _ => 0,
    };
    ui::set_text(w("nsr.items"), &format!("{} of {}", kit::count(v.count() as u64), kit::count(total.max(0) as u64)));
    ui::visible(w("nsr.itemmore"), v.has_more());
}

fn more_items() {
    let (conn, db, key, v) = st(|s| (s.conn.clone(), s.db, s.selected.clone(), s.value.clone()));
    let (Some(key), Some(v)) = (key, v) else { return };
    let k2 = key.clone();
    menu::with_live(
        &conn,
        move |l| l.redis(Some(db), |c| rvalue::more(c, &key, &v, false)),
        move |r| match r {
            Ok(v) => {
                if st(|s| s.selected.as_ref() == Some(&k2)) {
                    st(|s| s.value = Some(v.clone()));
                    if let Some(g) = st(|s| s.grid.clone()) {
                        fill_grid(&g, &v);
                    }
                }
            }
            Err(e) => menu::toast_error(&e.message),
        },
    );
}

/// Runs a change on the key, then reads it again.
fn change(what: &str, f: impl FnOnce(&mut redis::Redis, &[u8]) -> crate::views::nosql::nscore::Res<()> + Send + 'static) {
    let (conn, db, key) = st(|s| (s.conn.clone(), s.db, s.selected.clone()));
    let Some(key) = key else { return };
    if !menu::may_write(&conn, what) {
        return;
    }
    let k2 = key.clone();
    let r = kit::wait(move || match crate::views::nosql::nscore::manager::live(&conn) {
        Ok(l) => l.redis(Some(db), |c| f(c, &key)),
        Err(e) => Err(e),
    });
    match r {
        Ok(()) => open_key(&k2),
        Err(e) => menu::toast_error(&e.message),
    }
}

fn save_text() {
    let ed = w("nsr.text");
    if ed == R_INVALID_ID {
        return;
    }
    let text = ui::editor_text(ed);
    let Some(v) = st(|s| s.value.clone()) else { return };
    match v {
        RValue::Json(_) => {
            if serde_json::from_str::<serde_json::Value>(&text).is_err() {
                menu::toast_error("That is not valid JSON.");
                return;
            }
            change("Save the JSON document?", move |c, k| c.call(&[b"JSON.SET".to_vec(), k.to_vec(), b"$".to_vec(), text.into_bytes()]).map(|_| ()));
        }
        RValue::Str { bytes, .. } => {
            // "JSON (pretty)" saves compact JSON when the value was compact
            let pretty = kit::combo(w("nsr.value"), "nsr.fmt") == 1;
            let out = if pretty && !String::from_utf8_lossy(&bytes).contains('\n') {
                match serde_json::from_str::<serde_json::Value>(&text) {
                    Ok(j) => j.to_string().into_bytes(),
                    Err(e) => {
                        menu::toast_error(&format!("Not valid JSON: {e}"));
                        return;
                    }
                }
            } else if std::str::from_utf8(&bytes).is_err() {
                // shown with escapes: read them back
                match crate::views::nosql::nscore::resp::split_args(&format!("\"{}\"", text.replace('"', "\\\""))) {
                    Ok(mut a) if a.len() == 1 => a.remove(0),
                    _ => text.into_bytes(),
                }
            } else {
                text.into_bytes()
            };
            change("Save the new value?", move |c, k| rvalue::set_string(c, k, &out));
        }
        _ => {}
    }
}

// ---------- items ----------

fn current_item() -> Option<usize> {
    st(|s| s.grid.clone()).and_then(|g| selected_index(&g))
}

fn bytes_of(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

fn add_item() {
    let Some(v) = st(|s| s.value.clone()) else { return };
    match v {
        RValue::Hash { .. } => {
            if let Some((f, x)) = form("Add field", "", vec![Field::line("Field", ""), Field::text("Value", "", 6, "None")], "Add", |v| if v[0].is_empty() { Err("Type a field name.".into()) } else { Ok((v[0].clone(), v[1].clone())) }) {
                change("Add the field?", move |c, k| rvalue::apply(c, k, &Change::HashSet(None, bytes_of(&f), bytes_of(&x))));
            }
        }
        RValue::List { .. } => {
            let (x, y) = kit::mouse();
            kit::menu_at(x, y, vec![kit::item("Add at the end (RPUSH)…", || push(false)), kit::item("Add at the start (LPUSH)…", || push(true))]);
        }
        RValue::Set { .. } => {
            if let Some(m) = form("Add member", "", vec![Field::text("Member", "", 4, "None")], "Add", |v| Ok(v[0].clone())) {
                change("Add the member?", move |c, k| rvalue::apply(c, k, &Change::SetAdd(None, bytes_of(&m))));
            }
        }
        RValue::ZSet { .. } => {
            if let Some((m, sc)) = form("Add member", "", vec![Field::text("Member", "", 3, "None"), Field::line("Score", "0")], "Add", |v| parse_score(&v[1]).map(|s| (v[0].clone(), s))) {
                change("Add the member?", move |c, k| rvalue::apply(c, k, &Change::ZAdd(None, bytes_of(&m), sc)));
            }
        }
        RValue::Stream { .. } => {
            let r = form(
                "Add stream entry",
                "",
                vec![Field::line("ID", "*").hint("* lets the server pick it (milliseconds-sequence)."), Field::text("Fields", "", 6, "None").hint("One field per line: name=value")],
                "Add",
                |v| parse_fields(&v[1]).map(|f| (v[0].trim().to_string(), f)),
            );
            if let Some((id, fields)) = r {
                change("Add the entry?", move |c, k| rvalue::apply(c, k, &Change::XAdd(id, fields)));
            }
        }
        _ => {}
    }
}

fn push(head: bool) {
    if let Some(x) = form(if head { "Add at the start" } else { "Add at the end" }, "", vec![Field::text("Value", "", 6, "None")], "Add", |v| Ok(v[0].clone())) {
        change("Add the item?", move |c, k| rvalue::apply(c, k, &Change::ListPush(head, bytes_of(&x))));
    }
}

fn parse_score(s: &str) -> Result<f64, String> {
    match s.trim() {
        "+inf" | "inf" => Ok(f64::INFINITY),
        "-inf" => Ok(f64::NEG_INFINITY),
        t => t.parse::<f64>().map_err(|_| "The score must be a number.".to_string()),
    }
}

fn parse_fields(t: &str) -> Result<Vec<(Vec<u8>, Vec<u8>)>, String> {
    let mut out = Vec::new();
    for l in t.lines().filter(|l| !l.trim().is_empty()) {
        let (f, v) = l.split_once('=').ok_or_else(|| format!("No = in \"{l}\""))?;
        out.push((f.trim().as_bytes().to_vec(), v.as_bytes().to_vec()));
    }
    if out.is_empty() {
        return Err("Give at least one field (name=value).".into());
    }
    Ok(out)
}

fn need_item() -> Option<usize> {
    let i = current_item();
    if i.is_none() {
        menu::toast_error("Select a row first.");
    }
    i
}

fn edit_item() {
    let Some(i) = need_item() else { return };
    let Some(v) = st(|s| s.value.clone()) else { return };
    match v {
        RValue::Hash { items, .. } => {
            let Some((f, x)) = items.get(i).cloned() else { return };
            let fields = vec![Field::line("Field", &show_bytes(&f)), Field::text("Value", &show_bytes(&x), 8, "None")];
            if let Some((nf, nx)) = form("Edit field", "", fields, "Save", |v| if v[0].is_empty() { Err("Type a field name.".into()) } else { Ok((v[0].clone(), v[1].clone())) }) {
                let nf = if nf == show_bytes(&f) { f.clone() } else { bytes_of(&nf) };
                change("Save the field?", move |c, k| rvalue::apply(c, k, &Change::HashSet(Some(f), nf, bytes_of(&nx))));
            }
        }
        RValue::List { items, start, .. } => {
            let Some(x) = items.get(i).cloned() else { return };
            if let Some(nx) = form("Edit item", &format!("Index {}", start + i as i64), vec![Field::text("Value", &show_bytes(&x), 8, "None")], "Save", |v| Ok(v[0].clone())) {
                let idx = start + i as i64;
                change("Save the item?", move |c, k| rvalue::apply(c, k, &Change::ListSet(idx, bytes_of(&nx))));
            }
        }
        RValue::Set { items, .. } => {
            let Some(m) = items.get(i).cloned() else { return };
            if let Some(nm) = form("Edit member", "The old member is removed and the new one added.", vec![Field::text("Member", &show_bytes(&m), 4, "None")], "Save", |v| Ok(v[0].clone())) {
                change("Replace the member?", move |c, k| rvalue::apply(c, k, &Change::SetAdd(Some(m), bytes_of(&nm))));
            }
        }
        RValue::ZSet { items, .. } => {
            let Some((m, sc)) = items.get(i).cloned() else { return };
            let fields = vec![Field::text("Member", &show_bytes(&m), 3, "None"), Field::line("Score", &rvalue::score_text(sc))];
            if let Some((nm, nsc)) = form("Edit member", "", fields, "Save", |v| parse_score(&v[1]).map(|s| (v[0].clone(), s))) {
                let nm = if nm == show_bytes(&m) { m.clone() } else { bytes_of(&nm) };
                change("Save the member?", move |c, k| rvalue::apply(c, k, &Change::ZAdd(Some(m), nm, nsc)));
            }
        }
        _ => {}
    }
}

fn delete_item() {
    let Some(i) = need_item() else { return };
    let Some(v) = st(|s| s.value.clone()) else { return };
    let (label, ch) = match v {
        RValue::Hash { items, .. } => match items.get(i) {
            Some((f, _)) => (format!("field {}", show_bytes(f)), Change::HashDel(f.clone())),
            None => return,
        },
        RValue::List { items, start, .. } => match items.get(i) {
            Some(x) => (format!("item {} ({})", start + i as i64, kit::one_line(&show_bytes(x), 60)), Change::ListDel(start + i as i64)),
            None => return,
        },
        RValue::Set { items, .. } => match items.get(i) {
            Some(m) => (format!("member {}", kit::one_line(&show_bytes(m), 60)), Change::SetDel(m.clone())),
            None => return,
        },
        RValue::ZSet { items, .. } => match items.get(i) {
            Some((m, _)) => (format!("member {}", kit::one_line(&show_bytes(m), 60)), Change::ZDel(m.clone())),
            None => return,
        },
        RValue::Stream { items, .. } => match items.get(i) {
            Some((id, _)) => (format!("entry {id}"), Change::XDel(id.clone())),
            None => return,
        },
        _ => return,
    };
    if !kit::confirm_action("Remove", &format!("Remove the {label}?"), "Remove", true) {
        return;
    }
    change("Remove it?", move |c, k| rvalue::apply(c, k, &ch));
}

// ---------- keys ----------

fn rename() {
    let Some(key) = st(|s| s.selected.clone()) else { return };
    let conn = conn_id();
    let Some(new) = form("Rename key", "", vec![Field::line("New name", &show_bytes(&key))], "Rename", |v| if v[0].is_empty() { Err("Type a name.".into()) } else { Ok(v[0].clone()) }) else { return };
    if !menu::may_write(&conn, "Rename the key?") {
        return;
    }
    let db = st(|s| s.db);
    let (c2, k2, n2) = (conn.clone(), key.clone(), new.clone());
    let mut r = kit::wait(move || crate::views::nosql::nscore::manager::live(&c2).and_then(|l| l.redis(Some(db), |c| rvalue::rename(c, &k2, n2.as_bytes(), false))));
    if let Err(e) = &r {
        if e.status == 409 && kit::confirm_action("Replace key", &format!("A key named {new} exists. Replace it (its value is lost)?"), "Replace", true) {
            let (c2, k2, n2) = (conn.clone(), key.clone(), new.clone());
            r = kit::wait(move || crate::views::nosql::nscore::manager::live(&c2).and_then(|l| l.redis(Some(db), |c| rvalue::rename(c, &k2, n2.as_bytes(), true))));
        } else if e.status == 409 {
            return;
        }
    }
    match r {
        Ok(()) => {
            menu::toast(&format!("Renamed to {new}"));
            st(|s| {
                s.keys.retain(|k| k.key != key && k.key != new.as_bytes());
                s.seen.remove(&key);
                s.seen.insert(new.as_bytes().to_vec());
                s.keys.push(KeyInfo { key: new.as_bytes().to_vec(), ..Default::default() });
                s.keys.sort_by(|a, b| a.key.cmp(&b.key));
            });
            render_tree();
            open_key(new.as_bytes());
        }
        Err(e) => menu::toast_error(&e.message),
    }
}

fn ttl() {
    let Some(info) = st(|s| s.info.clone()) else { return };
    let now = if info.ttl_ms > 0 { (info.ttl_ms / 1000).max(1).to_string() } else { String::new() };
    let Some(secs) = form("Time to live", &format!("Now: {}. Empty (or 0) removes the TTL: the key stays.", redis::ttl_text(info.ttl_ms)), vec![Field::line("Seconds", &now)], "Set", |v| match v[0].trim() {
        "" | "0" => Ok(None),
        t => t.parse::<i64>().ok().filter(|n| *n > 0).map(Some).ok_or_else(|| "A whole number of seconds.".to_string()),
    }) else { return };
    change(if secs.is_some() { "Set the TTL?" } else { "Remove the TTL?" }, move |c, k| rvalue::set_ttl(c, k, secs));
}

/// A key's own Delete and a namespace's "Delete the N loaded keys…": the shared bulk dialog (one result per key).
fn delete_keys(keys: Vec<Vec<u8>>) {
    if keys.is_empty() {
        return;
    }
    let ids: Vec<String> = keys.iter().map(|k| bulkops::key_id(k)).collect();
    crate::views::bulk::open(BULK_KEYS, "delete", ids, None);
}

const NEW_TYPES: [&str; 6] = ["string", "hash", "list", "set", "zset", "stream"];

fn add_key() {
    let conn = conn_id();
    if conn.is_empty() {
        return;
    }
    let body = format!(
        r#"<WrapBox Spacing="10">
  <VBox Spacing="3" Width="300"><Label Class="dim" Text="Key name"/><TextInput Name="nsk.name" Placeholder="e.g. user:42"/></VBox>
  <VBox Spacing="3" Width="140"><Label Class="dim" Text="Type"/>{types}</VBox>
  <VBox Spacing="3" Width="120"><Label Class="dim" Text="TTL (s, optional)"/><TextInput Name="nsk.ttl" Placeholder="none"/></VBox>
</WrapBox>
<VBox Spacing="3"><Label Name="nsk.alabel" Class="dim" Text="Value"/><TextEditor Name="nsk.a" Height="120" LineNumbers="false" Wrap="true"/></VBox>
<VBox Name="nsk.bbox" Spacing="3"><Label Name="nsk.blabel" Class="dim" Text=""/><TextInput Name="nsk.b"/></VBox>"#,
        types = kit::combo_xml("nsk.type", &NEW_TYPES, 0, ""),
    );
    let db = st(|s| s.db);
    let created: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let cr = created.clone();
    let c2 = conn.clone();
    kit::dialog(
        &format!("New key in db{db}"),
        560,
        &body,
        &[("ok", "Create", "primary")],
        "Cancel",
        |c| {
            let sync = move |c: Rid| {
                let t = NEW_TYPES[kit::combo(c, "nsk.type").clamp(0, 5) as usize];
                let (a, b) = match t {
                    "hash" => ("First field", "Its value"),
                    "list" => ("First item", ""),
                    "set" => ("First member", ""),
                    "zset" => ("First member", "Its score"),
                    "stream" => ("First entry: field", "Its value"),
                    _ => ("Value", ""),
                };
                ui::set_text(find(c, "nsk.alabel"), a);
                ui::set_text(find(c, "nsk.blabel"), b);
                ui::visible(find(c, "nsk.bbox"), !b.is_empty());
            };
            sync(c);
            kit::on_combo(find(c, "nsk.type"), move |_| sync(c));
            unsafe { Rwidget_focus(find(c, "nsk.name")) };
        },
        move |_, c| {
            let name = kit::text_of(c, "nsk.name");
            if name.is_empty() {
                return Step::Stay(Some("Type a key name.".into()));
            }
            let t = NEW_TYPES[kit::combo(c, "nsk.type").clamp(0, 5) as usize].to_string();
            let a = ui::editor_text(find(c, "nsk.a"));
            let b = kit::text_of(c, "nsk.b");
            let ttl = match kit::text_of(c, "nsk.ttl").trim() {
                "" => None,
                x => match x.parse::<i64>() {
                    Ok(n) if n > 0 => Some(n),
                    _ => return Step::Stay(Some("The TTL is a whole number of seconds.".into())),
                },
            };
            if t == "hash" && a.trim().is_empty() || t == "stream" && a.trim().is_empty() {
                return Step::Stay(Some("Give the first field.".into()));
            }
            if !menu::may_write(&c2, "Create the key?") {
                return Step::Close(0);
            }
            let (conn, n2) = (c2.clone(), name.clone());
            let r = kit::wait(move || crate::views::nosql::nscore::manager::live(&conn).and_then(|l| l.redis(Some(db), |c| rvalue::create(c, n2.as_bytes(), &t, a.trim_end_matches('\n').as_bytes(), b.as_bytes(), ttl))));
            match r {
                Ok(()) => {
                    *cr.borrow_mut() = Some(name);
                    Step::Close(1)
                }
                Err(e) => Step::Stay(Some(e.message)),
            }
        },
    );
    let name = created.borrow().clone();
    if let Some(name) = name {
        menu::toast(&format!("Created {name}"));
        st(|s| {
            if s.seen.insert(name.as_bytes().to_vec()) {
                s.keys.push(KeyInfo { key: name.as_bytes().to_vec(), type_: String::new(), ttl_ms: -1, memory: None });
                s.keys.sort_by(|a, b| a.key.cmp(&b.key));
            }
        });
        render_tree();
        open_key(name.as_bytes());
    }
}
