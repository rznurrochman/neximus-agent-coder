//! The console of a connection: Redis command lines (quoted arguments, several lines run in turn, on a client of
//! its own so SELECT / MULTI stay there), or MongoDB statements in the shell's form (db.coll.find(...), aggregate,
//! countDocuments, insertOne, updateMany, deleteMany, runCommand, show dbs, use ...). Replies show as a tree, a
//! table or text; what ran is kept per connection (the localNosqlHistory collection: it stays on this machine).
use super::{cell, grid, w};
use crate::app;
use crate::rt;
use crate::ui;
use crate::views::nosql as menu;
use crate::views::nosql::nscore::bson::{Bson, Doc};
use crate::views::nosql::nscore::console::{self, MResult};
use crate::views::nosql::nscore::ejson::{self, Mode};
use crate::views::nosql::nscore::records::{self, Kind, NoConn};
use crate::views::nosql::nscore::redis;
use crate::views::nosql::nscore::resp::{self, Reply};
use crate::views::sql::sqlcore::Value;
use crate::views::sql::sqlui::grid::Grid;
use crate::views::sql::sqlui::kit;
use raven::*;
use serde_json::json;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;

/// Documents a MongoDB statement shows at most.
const MAX_DOCS: usize = 200;
const MAX_HISTORY: usize = 200;

#[derive(Clone)]
enum Out {
    Redis(Vec<(String, Reply)>),
    Mongo(MResult),
    Error(String),
}

#[derive(Default)]
struct St {
    conn: String,
    kind: Option<Kind>,
    /// the database statements run in (MongoDB), per connection
    dbs: HashMap<String, String>,
    /// what was typed, per connection
    drafts: HashMap<String, String>,
    out: Option<Out>,
    view: i32,
    history: Vec<String>,
    grid: Option<Rc<Grid>>,
    running: bool,
}

thread_local! {
    static S: RefCell<St> = RefCell::new(St::default());
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

pub fn init() {
    rt::on("nscon.run", run);
    // for scripts: type a statement (percent-encoded) and run it
    rt::on_arg("nscon.exec", |t, _| {
        set_input(&crate::views::nosql::nscore::uri::pct_decode(t));
        run();
    });
    rt::on("nscon.clear", || {
        st(|s| s.out = None);
        render_out();
    });
    rt::on("nscon.history-clear", || {
        let conn = st(|s| s.conn.clone());
        if kit::confirm_action("Clear history", "Forget the commands run on this connection?", "Clear", true) {
            app::with(|a| a.store.delete(records::HISTORY, &conn));
            load_history();
        }
    });
}

fn input_widget() -> Rid {
    if st(|s| s.kind) == Some(Kind::Mongo) { w("nscon.editor") } else { w("nscon.input") }
}

fn input_text() -> String {
    let i = input_widget();
    if i == R_INVALID_ID {
        return String::new();
    }
    if st(|s| s.kind) == Some(Kind::Mongo) { ui::editor_text(i) } else { ui::input_text(i) }
}

fn set_input(t: &str) {
    let i = input_widget();
    if i == R_INVALID_ID {
        return;
    }
    if st(|s| s.kind) == Some(Kind::Mongo) {
        unsafe { Rtext_editor_set_text(i, cstr(t).as_ptr()) };
    } else {
        ui::set_input_text(i, t);
    }
}

pub fn build(host: Rid, c: &NoConn) {
    // keep what was typed for the connection shown before
    let old = st(|s| s.conn.clone());
    if !old.is_empty() && w("nscon.root") != R_INVALID_ID {
        let t = input_text();
        st(|s| s.drafts.insert(old, t));
    }
    st(|s| {
        s.conn = c.id.clone();
        s.kind = Some(c.kind);
        s.out = None;
        s.grid = None;
        s.running = false;
    });
    let view = st(|s| s.view);
    let input = match c.kind {
        Kind::Redis => r#"<HBox Spacing="6"><TextInput Name="nscon.input" Slot.Fill="1" Placeholder="GET user:1   ·   HGETALL session:abc   ·   SCAN 0 MATCH user:* COUNT 100   ·   INFO memory"/><Button Text="&#xf04b; Run" Style="Primary" Tooltip="Run (Enter)" OnClicked="nscon.run"/></HBox>
<Label Class="muted" Wrap="true" Text="Enter runs. Quote arguments with spaces (&quot;a b&quot; or 'a b'); \xHH, \n in double quotes. Several lines run one after the other. This console has its own connection: SELECT and MULTI stay here."/>"#.to_string(),
        Kind::Mongo => r#"<TextEditor Name="nscon.editor" Language="JavaScript" Height="96" LineNumbers="false" Wrap="true" Placeholder="db.users.find({ age: { $gt: 30 } }).sort({ name: 1 }).limit(20)"/>
<HBox Spacing="6"><Button Text="&#xf04b; Run" Style="Primary" Tooltip="Run (Ctrl+Enter)" OnClicked="nscon.run" Slot.VAlign="Top"/><Label Class="muted" Wrap="true" Slot.Fill="1" Slot.VAlign="Center" Text="Ctrl+Enter runs. find, findOne, aggregate, countDocuments, distinct, insertOne / insertMany, updateOne / updateMany, replaceOne, deleteOne / deleteMany, createIndex, getIndexes, db.runCommand({...}), show dbs, show collections, use &lt;db&gt;. Extended JSON and ObjectId(), ISODate() work."/></HBox>"#.to_string(),
    };
    let xml = format!(
        r#"<VBox Name="nscon.root" Slot.Fill="1" Spacing="6" Slot.Padding="8">
  <WrapBox Spacing="6">
    <Label Name="nscon.where" Class="tag" Text="" Slot.VAlign="Center"/>
    <ComboBox Name="nscon.history" Width="260" Tooltip="Commands run on this connection"/>
    {views}
    <Button Text="Clear output" Style="Flat" OnClicked="nscon.clear"/>
    <Button Text="Clear history…" Style="Flat" OnClicked="nscon.history-clear"/>
    <Label Name="nscon.status" Class="muted" Text="" Slot.VAlign="Center"/>
  </WrapBox>
  {input}
  <Overlay Slot.Fill="1">
    <TreeView Name="nscon.tree"/>
    <Custom Name="nscon.grid" Clip="true"/>
    <TextEditor Name="nscon.text" ReadOnly="true" Wrap="true" LineNumbers="false"/>
  </Overlay>
</VBox>"#,
        views = kit::combo_xml("nscon.view", &["Tree", "Table", "Text"], view.clamp(0, 2) as usize, r#"Width="100" Tooltip="How replies show""#),
    );
    ui::add_xml(host, &xml);
    let g = grid(w("nscon.grid"), "No result yet.");
    st(|s| s.grid = Some(g));
    kit::on_combo(w("nscon.view"), |i| {
        st(|s| s.view = i);
        render_out();
    });
    kit::on_combo(w("nscon.history"), |i| {
        if i > 0 {
            if let Some(t) = st(|s| s.history.get(i as usize - 1).cloned()) {
                set_input(&t);
            }
            unsafe { Rcombo_box_set_selected(w("nscon.history"), 0) };
            unsafe { Rwidget_focus(input_widget()) };
        }
    });
    match c.kind {
        Kind::Redis => ui::on_text_committed(w("nscon.input"), |_| run()),
        Kind::Mongo => unsafe { Rwidget_set_event_callback(w("nscon.editor"), Some(editor_keys), std::ptr::null_mut::<c_void>()) },
    }
    if let Some(d) = st(|s| s.drafts.get(&c.id).cloned()) {
        set_input(&d);
    }
    load_history();
    render_where();
    render_out();
}

unsafe extern "C" fn editor_keys(_w: Rid, e: *const REvent, _d: *mut c_void) -> i32 {
    let e = &*e;
    if e.type_ == R_EVENT_KEY_DOWN && e.modifiers & R_MOD_CTRL as u32 != 0 && (e.key == R_KEY_ENTER || e.key == R_KEY_KP_ENTER) {
        rt::later(0.0, run);
        return 1;
    }
    0
}

pub fn shown() {
    let i = input_widget();
    if i != R_INVALID_ID {
        render_where();
        unsafe { Rwidget_focus(i) };
    }
}

/// The database picked in the list: MongoDB statements run there (until `use`).
pub fn selection_changed() {
    let conn = st(|s| s.conn.clone());
    if st(|s| s.kind) == Some(Kind::Mongo) {
        let (db, _) = menu::mongo_sel(&conn);
        st(|s| s.dbs.insert(conn, db));
    }
    render_where();
}

fn mongo_db() -> String {
    let conn = st(|s| s.conn.clone());
    st(|s| s.dbs.get(&conn).cloned()).unwrap_or_else(|| menu::mongo_sel(&conn).0)
}

fn render_where() {
    let wid = w("nscon.where");
    if wid == R_INVALID_ID {
        return;
    }
    let conn = st(|s| s.conn.clone());
    let t = match st(|s| s.kind) {
        Some(Kind::Redis) => {
            let db = menu::live(&conn).and_then(|l| l.console_db()).unwrap_or_else(|| menu::conn(&conn).and_then(|c| c.redis_cfg("").ok()).map(|c| c.db).unwrap_or(0));
            format!("db{db}")
        }
        Some(Kind::Mongo) => format!("db: {}", mongo_db()),
        None => String::new(),
    };
    ui::set_text(wid, &t);
}

// ---------- history ----------

fn load_history() {
    let conn = st(|s| s.conn.clone());
    let doc = app::with(|a| a.store.items(records::HISTORY)).into_iter().find(|d| d["id"].as_str() == Some(conn.as_str()));
    let items: Vec<String> = doc.and_then(|d| d["items"].as_array().cloned()).unwrap_or_default().iter().filter_map(|i| i["text"].as_str().map(String::from)).collect();
    let combo = w("nscon.history");
    let mut labels = vec![if items.is_empty() { "History (empty)".to_string() } else { format!("History ({})", items.len()) }];
    labels.extend(items.iter().map(|t| kit::one_line(t, 90)));
    kit::fill_combo(combo, &labels, 0);
    st(|s| s.history = items);
}

fn remember(text: &str) {
    let conn = st(|s| s.conn.clone());
    let mut items: Vec<serde_json::Value> = app::with(|a| a.store.items(records::HISTORY)).into_iter().find(|d| d["id"].as_str() == Some(conn.as_str())).and_then(|d| d["items"].as_array().cloned()).unwrap_or_default();
    items.retain(|i| i["text"].as_str() != Some(text));
    items.insert(0, json!({ "at": records::now_ms(), "text": text }));
    items.truncate(MAX_HISTORY);
    let doc = json!({ "id": conn, "items": items });
    app::with(|a| a.store.put(records::HISTORY, &conn, &doc));
    load_history();
}

// ---------- running ----------

fn status(t: &str) {
    ui::set_text(w("nscon.status"), t);
}

fn run() {
    if st(|s| s.running) {
        return;
    }
    let text = input_text().trim().to_string();
    if text.is_empty() {
        return;
    }
    let conn = st(|s| s.conn.clone());
    let Some(rec) = menu::conn(&conn) else { return };
    let started = std::time::Instant::now();
    match rec.kind {
        Kind::Redis => {
            let cmds = match console::parse_redis(&text) {
                Ok(c) => c,
                Err(e) => return show(Out::Error(e.message)),
            };
            for c in &cmds {
                let name = String::from_utf8_lossy(&c[0]).to_string();
                if let Some(why) = redis::blocked_in_console(&name) {
                    return show(Out::Error(format!("{}: {why}", name.to_uppercase())));
                }
            }
            let writes = cmds.iter().any(|c| redis::writes(&String::from_utf8_lossy(&c[0])));
            if writes && !menu::may_write(&conn, "This changes data.") {
                return;
            }
            remember(&text);
            st(|s| s.running = true);
            status("Running...");
            menu::with_live(
                &conn,
                move |l| {
                    l.console(|c| {
                        let mut out = Vec::new();
                        for a in cmds {
                            let line = a.iter().map(|x| resp::quote_arg(x)).collect::<Vec<_>>().join(" ");
                            let r = c.cmd(&a)?;
                            if String::from_utf8_lossy(&a[0]).eq_ignore_ascii_case("select") && !r.is_error() {
                                if let Ok(n) = String::from_utf8_lossy(a.get(1).map(|x| x.as_slice()).unwrap_or(b"0")).parse::<u32>() {
                                    c.db = n;
                                }
                            }
                            out.push((line, r));
                        }
                        Ok(out)
                    })
                },
                move |r| {
                    st(|s| s.running = false);
                    status(&kit::format_ms(started.elapsed().as_millis() as u64));
                    match r {
                        Ok(out) => show(Out::Redis(out)),
                        Err(e) => show(Out::Error(e.message)),
                    }
                    render_where();
                },
            );
        }
        Kind::Mongo => {
            let op = match console::parse_mongo(&text) {
                Ok(o) => o,
                Err(e) => return show(Out::Error(e.message)),
            };
            if op.writes() && !menu::may_write(&conn, "This changes data.") {
                return;
            }
            remember(&text);
            let db = mongo_db();
            st(|s| s.running = true);
            status("Running...");
            menu::with_live(
                &conn,
                move |l| l.mongo(|m| console::run_mongo(m, &db, op, MAX_DOCS)),
                move |r| {
                    st(|s| s.running = false);
                    status(&kit::format_ms(started.elapsed().as_millis() as u64));
                    match r {
                        Ok(res) => {
                            if let Some(d) = &res.new_db {
                                let c = st(|s| s.conn.clone());
                                st(|s| s.dbs.insert(c, d.clone()));
                                render_where();
                            }
                            show(Out::Mongo(res));
                        }
                        Err(e) => show(Out::Error(e.message)),
                    }
                },
            );
        }
    }
}

fn show(o: Out) {
    if matches!(o, Out::Error(_)) {
        status("");
    }
    st(|s| s.out = Some(o));
    render_out();
}

// ---------- the output ----------

fn render_out() {
    let (out, view) = st(|s| (s.out.clone(), s.view));
    let (tree, gw, text) = (w("nscon.tree"), w("nscon.grid"), w("nscon.text"));
    if tree == R_INVALID_ID {
        return;
    }
    // an error, or nothing yet: text
    let view = if matches!(out, Some(Out::Error(_)) | None) { 2 } else { view };
    ui::visible(tree, view == 0);
    ui::visible(gw, view == 1);
    ui::visible(text, view == 2);
    match view {
        0 => render_tree(tree, out.as_ref()),
        1 => render_table(out.as_ref()),
        _ => {
            let t = match &out {
                None => "Results show up here.".to_string(),
                Some(o) => as_text(o),
            };
            unsafe { Rtext_editor_set_text(text, cstr(&t).as_ptr()) };
        }
    }
}

fn as_text(o: &Out) -> String {
    match o {
        Out::Error(e) => format!("(error) {e}"),
        Out::Redis(list) => list.iter().map(|(c, r)| format!("> {c}\n{}", resp::render(r))).collect::<Vec<_>>().join("\n\n"),
        Out::Mongo(r) => {
            let mut parts: Vec<String> = r.docs.iter().map(|d| ejson::write_doc(d, Mode::Shell, Some(2))).collect();
            if !r.note.is_empty() {
                parts.push(r.note.clone());
            }
            if r.more {
                parts.push(format!("// only the first {} documents are shown: add .limit() or a filter", r.docs.len()));
            }
            if parts.is_empty() {
                parts.push("// no documents".into());
            }
            parts.join("\n")
        }
    }
}

fn reply_label(r: &Reply) -> String {
    match r {
        Reply::Array(a) | Reply::Set(a) | Reply::Push(a) => format!("[{} items]", a.len()),
        Reply::Map(m) => format!("{{{} pairs}}", m.len()),
        other => kit::one_line(&resp::render(other), 300),
    }
}

fn add_reply(tree: Rid, parent: Rid, prefix: &str, r: &Reply, depth: usize) {
    let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&format!("{prefix}{}", reply_label(r))).as_ptr()) };
    if depth > 30 {
        return;
    }
    match r {
        Reply::Array(a) | Reply::Set(a) | Reply::Push(a) => {
            for (i, x) in a.iter().enumerate().take(5000) {
                add_reply(tree, item, &format!("{}) ", i + 1), x, depth + 1);
            }
        }
        Reply::Map(m) => {
            for (k, v) in m.iter().take(5000) {
                add_reply(tree, item, &format!("{} => ", reply_label(k)), v, depth + 1);
            }
        }
        _ => {}
    }
    if depth <= 1 {
        unsafe { Rtree_item_set_expanded(item, 1) };
    }
}

fn add_bson(tree: Rid, parent: Rid, key: &str, v: &Bson, depth: usize) {
    let label = match v {
        Bson::Document(d) => format!("{key}{{ {} }}", kit::plural(d.len(), "field", "fields")),
        Bson::Array(a) => format!("{key}[ {} ]", kit::plural(a.len(), "item", "items")),
        other => format!("{key}{}", kit::one_line(&ejson::write(other, Mode::Shell, None), 300)),
    };
    let item = unsafe { Rtree_view_add_item(tree, parent, cstr(&label).as_ptr()) };
    if depth > 40 {
        return;
    }
    match v {
        Bson::Document(d) => {
            for (k, x) in &d.0 {
                add_bson(tree, item, &format!("{k}: "), x, depth + 1);
            }
        }
        Bson::Array(a) => {
            for (i, x) in a.iter().enumerate().take(5000) {
                add_bson(tree, item, &format!("{i}: "), x, depth + 1);
            }
        }
        _ => {}
    }
}

fn render_tree(tree: Rid, out: Option<&Out>) {
    unsafe { Rtree_view_clear_items(tree) };
    match out {
        Some(Out::Redis(list)) => {
            for (c, r) in list {
                let root = unsafe { Rtree_view_add_item(tree, R_INVALID_ID, cstr(&format!("> {}", kit::one_line(c, 200))).as_ptr()) };
                add_reply(tree, root, "", r, 1);
                unsafe { Rtree_item_set_expanded(root, 1) };
            }
        }
        Some(Out::Mongo(r)) => {
            for d in &r.docs {
                let id = d.get("_id").map(|i| format!("_id: {}", kit::one_line(&ejson::write(i, Mode::Shell, None), 80))).unwrap_or_default();
                let root = unsafe { Rtree_view_add_item(tree, R_INVALID_ID, cstr(&format!("{{ {id}{}{} }}", if id.is_empty() { "" } else { " · " }, kit::plural(d.len(), "field", "fields"))).as_ptr()) };
                for (k, x) in &d.0 {
                    add_bson(tree, root, &format!("{k}: "), x, 1);
                }
                if r.docs.len() <= 3 {
                    unsafe { Rtree_item_set_expanded(root, 1) };
                }
            }
            if !r.note.is_empty() {
                unsafe { Rtree_view_add_item(tree, R_INVALID_ID, cstr(&r.note).as_ptr()) };
            }
            if r.more {
                unsafe { Rtree_view_add_item(tree, R_INVALID_ID, cstr(&format!("… only the first {} documents are shown", r.docs.len())).as_ptr()) };
            }
            if r.docs.is_empty() && r.note.is_empty() {
                unsafe { Rtree_view_add_item(tree, R_INVALID_ID, cstr("(no documents)").as_ptr()) };
            }
        }
        _ => {}
    }
}

fn scalar(r: &Reply) -> Value {
    match r {
        Reply::Int(i) => Value::Int(*i),
        Reply::Double(f) => Value::Float(*f),
        Reply::Nil => Value::Null,
        Reply::Bool(b) => Value::Bool(*b),
        Reply::Bulk(b) | Reply::Verbatim(_, b) => cell(b),
        Reply::Array(_) | Reply::Set(_) | Reply::Map(_) | Reply::Push(_) => Value::Text(kit::one_line(&resp::render(r), 400)),
        other => Value::Text(other.text().unwrap_or_default()),
    }
}

/// A table of a reply: pairs, rows of equal length, or a list.
fn reply_table(r: &Reply) -> (Vec<String>, Vec<Vec<Value>>) {
    match r {
        Reply::Map(m) => (vec!["#".into(), "key".into(), "value".into()], m.iter().enumerate().map(|(i, (k, v))| vec![Value::Int(i as i64), scalar(k), scalar(v)]).collect()),
        Reply::Array(a) | Reply::Set(a) | Reply::Push(a) => {
            let widths: Vec<usize> = a.iter().map(|x| match x {
                Reply::Array(i) => i.len(),
                _ => 0,
            }).collect();
            if !a.is_empty() && widths.iter().all(|w| *w > 0 && *w == widths[0]) {
                let n = widths[0];
                let mut head = vec!["#".to_string()];
                head.extend((1..=n).map(|i| i.to_string()));
                return (head, a.iter().enumerate().map(|(i, x)| {
                    let mut row = vec![Value::Int(i as i64)];
                    row.extend(x.items().iter().map(scalar));
                    row
                }).collect());
            }
            (vec!["#".into(), "value".into()], a.iter().enumerate().map(|(i, x)| vec![Value::Int(i as i64 + 1), scalar(x)]).collect())
        }
        other => (vec!["#".into(), "value".into()], vec![vec![Value::Int(1), scalar(other)]]),
    }
}

fn docs_table(docs: &[Doc]) -> (Vec<String>, Vec<Vec<Value>>) {
    let mut names: Vec<String> = Vec::new();
    for d in docs {
        for k in d.keys() {
            if names.len() < 80 && !names.iter().any(|n| n == k) {
                names.push(k.to_string());
            }
        }
    }
    let mut head = vec!["#".to_string()];
    head.extend(names.iter().cloned());
    let rows = docs.iter().enumerate().map(|(i, d)| {
        let mut r = vec![Value::Int(i as i64 + 1)];
        r.extend(names.iter().map(|n| match d.get(n) {
            None => Value::Null,
            Some(Bson::Int32(x)) => Value::Int(*x as i64),
            Some(Bson::Int64(x)) => Value::Int(*x),
            Some(Bson::Double(x)) => Value::Float(*x),
            Some(Bson::Bool(x)) => Value::Bool(*x),
            Some(Bson::Null) => Value::Null,
            Some(Bson::String(s)) => Value::Text(s.clone()),
            Some(other) => Value::Text(kit::one_line(&ejson::write(other, Mode::Shell, None), 400)),
        }));
        r
    }).collect();
    (head, rows)
}

fn render_table(out: Option<&Out>) {
    let Some(g) = st(|s| s.grid.clone()) else { return };
    let (head, rows) = match out {
        Some(Out::Redis(list)) if list.len() == 1 => reply_table(&list[0].1),
        Some(Out::Redis(list)) => (vec!["#".into(), "command".into(), "reply".into()], list.iter().enumerate().map(|(i, (c, r))| vec![Value::Int(i as i64 + 1), Value::Text(c.clone()), scalar(r)]).collect()),
        Some(Out::Mongo(r)) if r.docs.is_empty() => (vec!["result".into()], vec![vec![Value::Text(if r.note.is_empty() { "(no documents)".into() } else { r.note.clone() })]]),
        Some(Out::Mongo(r)) => docs_table(&r.docs),
        _ => (vec![], vec![]),
    };
    let names: Vec<&str> = head.iter().map(|s| s.as_str()).collect();
    super::set_rows(&g, &names, rows);
}
