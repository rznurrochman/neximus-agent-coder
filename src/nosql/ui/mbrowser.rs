//! The MongoDB browser: a database's collections (counts, create, drop), then a collection's documents - a
//! filter, a projection, a sort and a page size in the shell's syntax, pages, a table of the top-level fields or
//! the documents as JSON - inserted, edited (replaced by _id) and deleted; and its indexes, listed, created and
//! dropped.
use super::{form, grid, selected_index, selected_indexes, w, Field};
use crate::rt;
use crate::ui::{self, esc, find};
use crate::views::nosql as menu;
use crate::views::nosql::nscore::bson::{Bson, Doc};
use crate::views::nosql::nscore::bulkops;
use crate::views::nosql::nscore::ejson::{self, Mode};
use crate::views::nosql::nscore::mongo::Query;
use crate::views::nosql::nscore::records::NoConn;
use crate::views::nosql::nscore::Res;
use crate::views::sql::sqlcore::Value;
use crate::views::sql::sqlui::grid::Grid;
use crate::views::sql::sqlui::kit::{self, Step};
use raven::*;
use std::cell::RefCell;
use std::rc::Rc;

/// Top-level fields shown as columns at most.
const MAX_COLUMNS: usize = 60;

#[derive(Default)]
struct St {
    conn: String,
    built: bool,
    db: String,
    coll: Option<String>,
    docs: Vec<Doc>,
    query: Query,
    total: Option<i64>,
    gen: u64,
    grid: Option<Rc<Grid>>,
    json: bool,
    narrow: bool,
    want_indexes: bool,
    loading: bool,
}

thread_local! {
    static S: RefCell<St> = RefCell::new(St::default());
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

pub fn reset() {
    st(|s| {
        let (narrow, json) = (s.narrow, s.json);
        *s = St { narrow, json, ..Default::default() };
    });
}

pub fn init() {
    rt::on("nsm.find", || {
        st(|s| s.query.skip = 0);
        find_docs();
    });
    rt::on("nsm.reset", || {
        for (n, v) in [("nsm.filter", ""), ("nsm.proj", ""), ("nsm.sort", ""), ("nsm.limit", "50")] {
            ui::set_input_text(w(n), v);
        }
        st(|s| s.query.skip = 0);
        find_docs();
    });
    rt::on("nsm.prev", || {
        let moved = st(|s| {
            if s.query.skip == 0 {
                return false;
            }
            s.query.skip = (s.query.skip - s.query.limit.max(1)).max(0);
            true
        });
        if moved {
            find_docs();
        }
    });
    rt::on("nsm.next", || {
        let moved = st(|s| {
            if (s.docs.len() as i64) < s.query.limit {
                return false;
            }
            s.query.skip += s.query.limit.max(1);
            true
        });
        if moved {
            find_docs();
        }
    });
    rt::on("nsm.insert", insert_dialog);
    rt::on("nsm.indexes", show_indexes);
    rt::on_arg("nsm.view", |v, _| {
        st(|s| s.json = v == "json");
        if w("nsm.view") != R_INVALID_ID {
            unsafe { Rcombo_box_set_selected(w("nsm.view"), if v == "json" { 1 } else { 0 }) };
            apply_view();
        }
    });
    rt::on("nsm.edit", edit_doc);
    rt::on("nsm.delete", delete_docs);
    register_bulk();
    rt::on("nsm.copy", || {
        if let Some(d) = selected_doc() {
            ui::clipboard_set(&ejson::write_doc(&d, Mode::Relaxed, Some(2)));
            menu::toast("Copied");
        }
    });
    rt::on("nsm.newcoll", || {
        let (conn, db) = st(|s| (s.conn.clone(), s.db.clone()));
        create_collection(&conn, &db, true);
    });
    rt::on("nsm.dropdb", || {
        let (conn, db) = st(|s| (s.conn.clone(), s.db.clone()));
        drop_database(&conn, &db);
    });
    rt::on("nsm.reloadcolls", || {
        let (conn, db) = st(|s| (s.conn.clone(), s.db.clone()));
        menu::reload_collections(&conn, &db);
    });
    rt::on_arg("nsm.open", |name, _| {
        let (conn, db) = st(|s| (s.conn.clone(), s.db.clone()));
        menu::select_mongo(&conn, &db, Some(name));
    });
    rt::on_arg("nsm.drop", |name, _| {
        let (conn, db) = st(|s| (s.conn.clone(), s.db.clone()));
        drop_collection(&conn, &db, name);
    });
    rt::on("nsm.index-new", create_index);
    rt::on("nsm.index-reload", load_indexes);
    rt::on_arg("nsm.index-drop", |name, _| drop_index(name));
    rt::on("nsm.back", || {
        let (conn, db) = st(|s| (s.conn.clone(), s.db.clone()));
        menu::select_mongo(&conn, &db, None);
    });
}

pub fn build(host: Rid, c: &NoConn) {
    reset();
    st(|s| {
        s.conn = c.id.clone();
        s.built = true;
    });
    ui::add_xml(host, r#"<VBox Name="nsm.host" Slot.Fill="1" Spacing="0"/>"#);
    selection_changed();
}

pub fn shown() {}

pub fn width_changed(narrow: bool) {
    st(|s| s.narrow = narrow);
    if st(|s| s.built) {
        apply_split();
    }
}

fn apply_split() {
    let sp = w("nsm.json");
    if sp != R_INVALID_ID {
        ui::set_attr(sp, "Orientation", if st(|s| s.narrow) { "Vertical" } else { "Horizontal" });
    }
}

/// The database or collection picked in the list changed.
pub fn selection_changed() {
    if !st(|s| s.built) {
        return;
    }
    let conn = st(|s| s.conn.clone());
    let (db, coll) = menu::mongo_sel(&conn);
    let same = st(|s| s.db == db && s.coll == coll && w("nsm.root") != R_INVALID_ID);
    if same {
        return;
    }
    let host = w("nsm.host");
    ui::clear(host);
    st(|s| {
        s.db = db.clone();
        s.coll = coll.clone();
        s.docs.clear();
        s.total = None;
        s.grid = None;
        s.query = Query { limit: 50, ..Default::default() };
        s.gen += 1;
    });
    match coll {
        None => build_db_page(host),
        Some(c) => build_collection(host, &c),
    }
}

pub fn collections_loaded(db: &str) {
    if st(|s| s.built && s.db == db && s.coll.is_none()) {
        render_db_page();
    }
}

// ---------- a database ----------

fn build_db_page(host: Rid) {
    let db = st(|s| s.db.clone());
    ui::add_xml(
        host,
        &format!(
            r#"<ScrollBox Name="nsm.root" Slot.Fill="1"><VBox Spacing="8" Slot.Padding="10">
  <WrapBox Spacing="8"><Label Text="{}" TextSize="16" Slot.VAlign="Center"/><Label Class="tag" Text="database" Slot.VAlign="Center"/>
    <Button Text="+ Collection…" Style="Primary" OnClicked="nsm.newcoll"/><Button Text="&#xf021;" Style="Flat" Tooltip="Reload" OnClicked="nsm.reloadcolls"/><Button Text="Drop database…" Class="danger" OnClicked="nsm.dropdb"/></WrapBox>
  <Label Class="muted" Wrap="true" Text="Pick a collection to browse its documents and indexes. Counts come from the collection's metadata."/>
  <WrapBox Name="nsm.colls" Spacing="8"/>
</VBox></ScrollBox>"#,
            esc(&db)
        ),
    );
    render_db_page();
}

fn render_db_page() {
    let host = w("nsm.colls");
    if host == R_INVALID_ID {
        return;
    }
    let (conn, db) = st(|s| (s.conn.clone(), s.db.clone()));
    ui::clear(host);
    let Some(list) = menu::collections(&conn, &db) else {
        crate::views::motion::skeleton(host, 4);
        return;
    };
    if list.is_empty() {
        ui::add_xml(host, r#"<Label Class="muted" Wrap="true" Text="No collections yet. + Collection creates one (a database exists once it has a collection)."/>"#);
        return;
    }
    let mut xml = String::new();
    for c in list.iter().take(500) {
        let n = esc(&c.name);
        let count = c.count.map(|n| kit::plural(n.max(0) as usize, "document", "documents")).unwrap_or_else(|| c.kind.clone());
        xml.push_str(&format!(
            r#"<Border Class="card" Padding="10" Width="230"><VBox Spacing="4"><Label Text="{n}" TextSize="14"/><Label Class="muted" Text="{}"/><HBox Spacing="4"><Button Text="Open" Style="Primary" OnClicked="nsm.open:{n}"/><Spacer Slot.Fill="1"/><Button Text="&#xf1f8;" Style="Flat" Class="danger" Tooltip="Drop the collection" OnClicked="nsm.drop:{n}"/></HBox></VBox></Border>"#,
            esc(&count)
        ));
    }
    ui::add_xml(host, &format!(r#"<WrapBox Spacing="8">{xml}</WrapBox>"#));
}

// ---------- a collection ----------

fn build_collection(host: Rid, coll: &str) {
    let db = st(|s| s.db.clone());
    let json = st(|s| s.json);
    let xml = format!(
        r#"<VBox Name="nsm.root" Slot.Fill="1" Spacing="6" Slot.Padding="8">
  <WrapBox Spacing="6">
    <Button Text="‹ {db}" Style="Flat" Tooltip="The collections of the database" OnClicked="nsm.back"/>
    <Label Text="{coll}" TextSize="16" Slot.VAlign="Center"/>
    <Label Name="nsm.count" Class="muted" Text="" Slot.VAlign="Center"/>
  </WrapBox>
  <TabView Name="nsm.sub" Slot.Fill="1">
    <VBox Slot.Title="Documents" Spacing="6">
      <WrapBox Spacing="6">
        <VBox Spacing="2" Width="330"><Label Class="dim" Text="Filter"/><TextInput Name="nsm.filter" Placeholder="{{ status: 'A', qty: {{ $gt: 10 }} }}"/></VBox>
        <VBox Spacing="2" Width="190"><Label Class="dim" Text="Projection"/><TextInput Name="nsm.proj" Placeholder="{{ name: 1, _id: 0 }}"/></VBox>
        <VBox Spacing="2" Width="150"><Label Class="dim" Text="Sort"/><TextInput Name="nsm.sort" Placeholder="{{ _id: -1 }}"/></VBox>
        <VBox Spacing="2" Width="64"><Label Class="dim" Text="Limit"/><TextInput Name="nsm.limit" Text="50"/></VBox>
        <HBox Spacing="4" Slot.VAlign="Bottom"><Button Text="&#xf002; Find" Style="Primary" OnClicked="nsm.find"/><Button Text="Reset" Style="Flat" OnClicked="nsm.reset"/></HBox>
      </WrapBox>
      <WrapBox Spacing="4">
        {view}
        <Button Text="‹" Tooltip="Previous page" OnClicked="nsm.prev"/>
        <Label Name="nsm.page" Class="dim" Text="" Slot.VAlign="Center"/>
        <Button Text="›" Tooltip="Next page" OnClicked="nsm.next"/>
        <Button Text="+ Insert…" OnClicked="nsm.insert"/>
        <Button Text="&#xf040; Edit…" OnClicked="nsm.edit"/>
        <Button Text="&#xf1f8; Delete…" Class="danger" OnClicked="nsm.delete"/>
        <Button Text="Copy JSON" Style="Flat" OnClicked="nsm.copy"/>
      </WrapBox>
      <Label Name="nsm.err" Class="bad" Text="" Wrap="true" Selectable="true" Visibility="Collapsed"/>
      <Custom Name="nsm.grid" Clip="true" Slot.Fill="1" MinHeight="200"/>
      <Splitter Name="nsm.json" Slot.Fill="1" MinPaneSize="60" Visibility="Collapsed">
        <ListView Name="nsm.list" Slot.Fill="0.45"/>
        <TextEditor Name="nsm.doc" Language="JSON" ReadOnly="true" Wrap="true" Slot.Fill="0.55"/>
      </Splitter>
    </VBox>
    <VBox Slot.Title="Indexes" Spacing="6">
      <WrapBox Spacing="6"><Button Text="+ Create index…" Style="Primary" OnClicked="nsm.index-new"/><Button Text="&#xf021;" Style="Flat" Tooltip="Reload" OnClicked="nsm.index-reload"/></WrapBox>
      <ScrollBox Slot.Fill="1"><VBox Name="nsm.indexes" Spacing="6"/></ScrollBox>
    </VBox>
  </TabView>
</VBox>"#,
        db = esc(&db),
        coll = esc(coll),
        view = kit::combo_xml("nsm.view", &["Table", "JSON"], if json { 1 } else { 0 }, r#"Width="100" Tooltip="A table of the top-level fields, or the documents as JSON""#),
    );
    ui::add_xml(host, &xml);
    for n in ["nsm.filter", "nsm.proj", "nsm.sort", "nsm.limit"] {
        ui::on_text_committed(w(n), |_| {
            st(|s| s.query.skip = 0);
            find_docs();
        });
    }
    let g = grid(w("nsm.grid"), "No documents.");
    st(|s| s.grid = Some(g));
    kit::on_combo(w("nsm.view"), |i| {
        st(|s| s.json = i == 1);
        apply_view();
    });
    crate::views::on_list_select(w("nsm.list"), |i| show_doc(i.max(0) as usize));
    crate::views::on_list_activate(w("nsm.list"), |_| edit_doc());
    ui::on_tab_changed(w("nsm.sub"), |i| {
        if i == 1 {
            load_indexes();
        }
    });
    apply_split();
    apply_view();
    if st(|s| std::mem::replace(&mut s.want_indexes, false)) {
        ui::select_tab(w("nsm.sub"), 1);
        load_indexes();
    }
    find_docs();
}

/// The Indexes tab of the collection (from the list's menu).
pub fn show_indexes() {
    if w("nsm.sub") == R_INVALID_ID {
        st(|s| s.want_indexes = true);
        return;
    }
    ui::select_tab(w("nsm.sub"), 1);
    load_indexes();
}

fn apply_view() {
    let json = st(|s| s.json);
    ui::visible(w("nsm.grid"), !json);
    ui::visible(w("nsm.json"), json);
}

fn parse_box(name: &str, what: &str) -> Result<Doc, String> {
    ejson::parse_doc(&ui::input_text(w(name))).map_err(|e| format!("{what}: {e}"))
}

fn find_docs() {
    let Some(coll) = st(|s| s.coll.clone()) else { return };
    let q = (|| -> Result<Query, String> {
        let limit = ui::input_text(w("nsm.limit")).trim().parse::<i64>().ok().filter(|l| *l > 0).unwrap_or(50).min(5000);
        Ok(Query { filter: parse_box("nsm.filter", "Filter")?, projection: parse_box("nsm.proj", "Projection")?, sort: parse_box("nsm.sort", "Sort")?, skip: st(|s| s.query.skip), limit })
    })();
    let err = w("nsm.err");
    let q = match q {
        Ok(q) => q,
        Err(e) => {
            ui::set_text(err, &e);
            ui::visible(err, true);
            return;
        }
    };
    ui::visible(err, false);
    let (conn, db, gen) = st(|s| {
        s.query = q.clone();
        s.gen += 1;
        s.loading = true;
        (s.conn.clone(), s.db.clone(), s.gen)
    });
    ui::set_text(w("nsm.page"), "Loading...");
    let (db2, coll2, q2) = (db.clone(), coll.clone(), q.clone());
    menu::with_live(
        &conn,
        move |l| l.mongo(|m| m.find(&db2, &coll2, &q2)),
        move |r| {
            if st(|s| s.gen) != gen {
                return;
            }
            st(|s| s.loading = false);
            match r {
                Ok(docs) => {
                    st(|s| s.docs = docs);
                    render_docs();
                }
                Err(e) => {
                    menu::note_error(&st(|s| s.conn.clone()), &e);
                    ui::set_text(w("nsm.err"), &e.message);
                    ui::visible(w("nsm.err"), true);
                    ui::set_text(w("nsm.page"), "");
                }
            }
        },
    );
    // the count of the filter, apart (it can take longer)
    let filter = q.filter.clone();
    let conn2 = st(|s| s.conn.clone());
    menu::with_live(
        &conn2,
        move |l| l.mongo(|m| m.count(&db, &coll, &filter)),
        move |r| {
            if st(|s| s.gen) != gen {
                return;
            }
            st(|s| s.total = r.ok());
            render_page_label();
        },
    );
}

fn render_page_label() {
    let (n, skip, total, q) = st(|s| (s.docs.len(), s.query.skip, s.total, s.query.filter.is_empty()));
    let range = if n == 0 { "no documents".to_string() } else { format!("{}–{}", kit::count(skip as u64 + 1), kit::count(skip as u64 + n as u64)) };
    ui::set_text(w("nsm.page"), &match total {
        Some(t) => format!("{range} of {}", kit::count(t.max(0) as u64)),
        None => range,
    });
    ui::set_text(w("nsm.count"), &total.map(|t| format!("{} {}", kit::plural(t.max(0) as usize, "document", "documents"), if q { "" } else { "match" })).unwrap_or_default());
}

fn value_cell(v: Option<&Bson>) -> Value {
    match v {
        None => Value::Null,
        Some(Bson::Int32(i)) => Value::Int(*i as i64),
        Some(Bson::Int64(i)) => Value::Int(*i),
        Some(Bson::Double(f)) => Value::Float(*f),
        Some(Bson::Bool(b)) => Value::Bool(*b),
        Some(Bson::Null) => Value::Null,
        Some(Bson::String(s)) if s.chars().count() > 2000 => Value::Cut { text: s.chars().take(2000).collect(), size: s.chars().count() },
        Some(Bson::String(s)) => Value::Text(s.clone()),
        Some(v @ (Bson::Document(_) | Bson::Array(_))) => json_cell(v),
        Some(other) => Value::Text(ejson::brief(other, 300)),
    }
}

/// Sub-documents and arrays show as compact JSON in a cell.
fn json_cell(v: &Bson) -> Value {
    let t = ejson::write(v, Mode::Shell, None);
    if t.chars().count() > 300 {
        Value::Cut { text: t.chars().take(300).collect(), size: t.chars().count() }
    } else {
        Value::Text(t)
    }
}

fn render_docs() {
    render_page_label();
    let docs = st(|s| s.docs.clone());
    // the columns: _id, then the fields in the order they are met
    let mut names: Vec<String> = Vec::new();
    for d in &docs {
        for k in d.keys() {
            if names.len() >= MAX_COLUMNS {
                break;
            }
            if !names.iter().any(|n| n == k) {
                names.push(k.to_string());
            }
        }
    }
    if let Some(i) = names.iter().position(|n| n == "_id") {
        let id = names.remove(i);
        names.insert(0, id);
    }
    let mut head: Vec<&str> = vec!["#"];
    head.extend(names.iter().map(|s| s.as_str()));
    let rows: Vec<Vec<Value>> = docs.iter().enumerate().map(|(i, d)| {
        let mut r = vec![Value::Int(i as i64)];
        r.extend(names.iter().map(|n| value_cell(d.get(n))));
        r
    }).collect();
    if let Some(g) = st(|s| s.grid.clone()) {
        super::set_rows(&g, &head, rows);
        g.set_empty_text("No documents match.");
    }
    let list = w("nsm.list");
    unsafe {
        Rlist_view_clear_items(list);
        for d in &docs {
            Rlist_view_add_item(list, cstr(&kit::one_line(&ejson::write_doc(d, Mode::Shell, None), 200)).as_ptr());
        }
    }
    unsafe { Rtext_editor_set_text(w("nsm.doc"), cstr(if docs.is_empty() { "" } else { "// pick a document" }).as_ptr()) };
    if !docs.is_empty() {
        unsafe { Rlist_view_set_selected(list, 0) };
        show_doc(0);
    }
}

fn show_doc(i: usize) {
    let Some(d) = st(|s| s.docs.get(i).cloned()) else { return };
    unsafe { Rtext_editor_set_text(w("nsm.doc"), cstr(&ejson::write_doc(&d, Mode::Relaxed, Some(2))).as_ptr()) };
}

fn selected_rows() -> Vec<usize> {
    if st(|s| s.json) {
        let i = unsafe { Rlist_view_get_selected(w("nsm.list")) };
        return if i >= 0 { vec![i as usize] } else { vec![] };
    }
    st(|s| s.grid.clone()).map(|g| {
        let all = selected_indexes(&g);
        if all.is_empty() { selected_index(&g).into_iter().collect() } else { all }
    }).unwrap_or_default()
}

fn selected_doc() -> Option<Doc> {
    let i = *selected_rows().first()?;
    st(|s| s.docs.get(i).cloned())
}

fn coll_ctx() -> Option<(String, String, String)> {
    st(|s| s.coll.clone().map(|c| (s.conn.clone(), s.db.clone(), c)))
}

/// Runs work on the main client and waits (the window keeps drawing).
fn run<T: Send + 'static>(conn: &str, f: impl FnOnce(&mut crate::views::nosql::nscore::mongo::Mongo) -> Res<T> + Send + 'static) -> Res<T> {
    let c = conn.to_string();
    kit::wait(move || crate::views::nosql::nscore::manager::live(&c).and_then(|l| l.mongo(f)))
}

/// A document editor dialog; returns the documents typed (one, or an array of them when `many`).
fn doc_dialog(title: &str, intro: &str, text: &str, ok: &str, many: bool) -> Option<Vec<Doc>> {
    let body = format!(r#"<Label Class="dim" Wrap="true" Text="{}"/><TextEditor Name="nsd.text" Language="JSON" Height="360" Wrap="true"/>"#, esc(intro));
    let out: Rc<RefCell<Option<Vec<Doc>>>> = Rc::new(RefCell::new(None));
    let o2 = out.clone();
    let initial = text.to_string();
    kit::dialog(
        title,
        680,
        &body,
        &[("ok", ok, "primary")],
        "Cancel",
        move |c| unsafe {
            Rtext_editor_set_text(find(c, "nsd.text"), cstr(&initial).as_ptr());
            Rwidget_focus(find(c, "nsd.text"));
        },
        move |_, c| {
            let t = ui::editor_text(find(c, "nsd.text"));
            let docs = if many { ejson::parse_many(&t) } else { ejson::parse_doc(&t).map(|d| vec![d]) };
            match docs {
                Ok(d) if d.is_empty() => Step::Stay(Some("Type a document { ... }.".into())),
                Ok(d) => {
                    *o2.borrow_mut() = Some(d);
                    Step::Close(1)
                }
                Err(e) => Step::Stay(Some(e.to_string())),
            }
        },
    );
    let v = out.borrow_mut().take();
    v
}

pub fn insert_dialog() {
    let Some((conn, db, coll)) = coll_ctx() else {
        st(|s| s.want_indexes = false);
        return;
    };
    let Some(docs) = doc_dialog(
        &format!("Insert into {coll}"),
        "One document, or several (an array, or one per line). Extended JSON and the shell's forms work: ObjectId(\"...\"), ISODate(\"...\"), NumberLong(1), {\"$date\": ...}. A document without _id gets a new ObjectId.",
        "{\n  \n}",
        "Insert",
        true,
    ) else { return };
    if !menu::may_write(&conn, &format!("Insert {} into {coll}?", kit::plural(docs.len(), "document", "documents"))) {
        return;
    }
    let mut docs = docs;
    for d in docs.iter_mut() {
        if d.get("_id").is_none() {
            d.0.insert(0, ("_id".into(), Bson::ObjectId(crate::views::nosql::nscore::bson::oid_new())));
        }
    }
    let n = docs.len();
    match run(&conn, move |m| m.insert(&db, &coll, docs)) {
        Ok(_) => {
            menu::toast(&format!("Inserted {}", kit::plural(n, "document", "documents")));
            find_docs();
        }
        Err(e) => menu::toast_error(&e.message),
    }
}

fn edit_doc() {
    let Some((conn, db, coll)) = coll_ctx() else { return };
    let Some(d) = selected_doc() else {
        menu::toast_error("Select a document first.");
        return;
    };
    let Some(id) = d.get("_id").cloned() else {
        menu::toast_error("This document has no _id (a view, or a projection without it): it cannot be replaced.");
        return;
    };
    if !st(|s| s.query.projection.is_empty()) {
        menu::toast_error("The documents are shown with a projection: clear it to edit whole documents.");
        return;
    }
    // in the shell's form, which keeps every type: in the relaxed form a NumberLong that fits 32 bits is a plain
    // number and read back as an Int32, so replacing a document (even untouched) changed the types of its fields
    let Some(mut new) = doc_dialog(&format!("Edit document in {coll}"), "The whole document is replaced (by its _id).", &ejson::write_doc(&d, Mode::Shell, Some(2)), "Replace", false) else { return };
    let new = new.remove(0);
    if new.get("_id").is_some_and(|n| *n != id) {
        menu::toast_error("The _id cannot change. To make a copy with another _id, use + Insert.");
        return;
    }
    if new == d {
        return;
    }
    if !menu::may_write(&conn, "Replace the document?") {
        return;
    }
    match run(&conn, move |m| m.replace(&db, &coll, id, new)) {
        Ok(true) => {
            menu::toast("Saved");
            find_docs();
        }
        Ok(false) => menu::toast_error("The document is gone (deleted meanwhile?)."),
        Err(e) => menu::toast_error(&e.message),
    }
}

/// The bulk key of the documents of the page shown.
pub const BULK_DOCS: &str = "nosql.docs";

/// The documents of the page as bulk ids (`_id` as canonical Extended JSON) with their labels; without an _id: none.
fn doc_ids() -> Vec<(String, String)> {
    st(|s| s.docs.iter().filter_map(|d| d.get("_id").map(|i| (bulkops::doc_id(i), format!("_id: {}", ejson::write(i, Mode::Shell, None))))).collect())
}

/// Delete for the documents selected in the table (Shift / Ctrl + click) or the JSON list: the shared bulk dialog,
/// one document after the other by its _id.
fn delete_docs() {
    if coll_ctx().is_none() {
        return;
    }
    let rows = selected_rows();
    let docs: Vec<Doc> = st(|s| rows.iter().filter_map(|i| s.docs.get(*i).cloned()).collect());
    if docs.is_empty() {
        menu::toast_error("Select documents first (Shift / Ctrl + click picks several).");
        return;
    }
    let ids: Vec<String> = docs.iter().filter_map(|d| d.get("_id").map(bulkops::doc_id)).collect();
    if ids.len() != docs.len() {
        menu::toast_error("Documents without _id cannot be deleted from here.");
        return;
    }
    use crate::views::bulk;
    let all = doc_ids();
    let shown: Vec<String> = all.iter().map(|d| d.0.clone()).collect();
    bulk::update(BULK_DOCS, all, shown);
    bulk::open(BULK_DOCS, "delete", ids, None);
}

/// The bulk list of the documents (registered once): Delete by _id, then the page is found again.
fn register_bulk() {
    use crate::views::bulk::{self, Action, List};
    let del = Action::new("delete", "Delete")
        .danger()
        .verb("Deleting")
        .subtitle("Each document is deleted by its _id. This cannot be undone.")
        .notes(|_, _| coll_ctx().map(|(_, db, coll)| vec![format!("From {db}.{coll}.")]).unwrap_or_default())
        .run(|_| {
            let (conn, db, coll) = coll_ctx().ok_or_else(|| "No collection is open.".to_string())?;
            if !menu::may_write(&conn, "Delete the documents?") {
                return Err("Nothing was deleted.".into());
            }
            Ok(Box::new(move |id: &str, _: &bulk::Opts| {
                crate::views::nosql::nscore::manager::live(&conn).and_then(|l| l.mongo(|m| bulkops::delete_doc(m, &db, &coll, id))).map_err(|e| e.message)
            }) as bulk::Worker)
        });
    bulk::register(BULK_DOCS, List::new("document", "documents").action(del).done(|_| find_docs()));
}

// ---------- indexes ----------

fn load_indexes() {
    let Some((conn, db, coll)) = coll_ctx() else { return };
    let host = w("nsm.indexes");
    crate::views::motion::skeleton(host, 3);
    menu::with_live(&conn, move |l| l.mongo(|m| m.indexes(&db, &coll)), |r| {
        let host = w("nsm.indexes");
        if host == R_INVALID_ID {
            return;
        }
        ui::clear(host);
        let list = match r {
            Ok(l) => l,
            Err(e) => {
                ui::add_xml(host, &format!(r#"<Label Class="bad" Wrap="true" Text="{}"/>"#, esc(&e.message)));
                return;
            }
        };
        let mut xml = String::new();
        for ix in &list {
            let name = ix.str("name").unwrap_or("").to_string();
            let keys = ix.doc("key").map(|k| ejson::write_doc(k, Mode::Shell, None)).unwrap_or_default();
            let mut flags = Vec::new();
            if ix.bool("unique") == Some(true) {
                flags.push("unique".to_string());
            }
            if ix.bool("sparse") == Some(true) {
                flags.push("sparse".to_string());
            }
            if let Some(t) = ix.int("expireAfterSeconds") {
                flags.push(format!("TTL {t} s"));
            }
            if let Some(p) = ix.doc("partialFilterExpression") {
                flags.push(format!("partial {}", ejson::write_doc(p, Mode::Shell, None)));
            }
            if ix.bool("hidden") == Some(true) {
                flags.push("hidden".to_string());
            }
            let drop = if name == "_id_" { String::new() } else { format!(r#"<Button Text="Drop…" Class="danger" OnClicked="nsm.index-drop:{}"/>"#, esc(&name)) };
            xml.push_str(&format!(
                r#"<Border Class="card" Padding="8"><VBox Spacing="3"><WrapBox Spacing="8"><Label Text="{}" TextSize="14" Slot.VAlign="Center"/>{}<Spacer Width="8"/>{drop}</WrapBox><Label Class="mono" Text="{}" Wrap="true" Selectable="true"/></VBox></Border>"#,
                esc(&name),
                flags.iter().map(|f| format!(r#"<Label Class="tag" Text="{}" Slot.VAlign="Center"/>"#, esc(f))).collect::<String>(),
                esc(&keys)
            ));
        }
        ui::add_xml(host, &format!(r#"<VBox Spacing="6">{xml}</VBox>"#));
    });
}

fn create_index() {
    let Some((conn, db, coll)) = coll_ctx() else { return };
    let body = r#"<VBox Spacing="3"><Label Class="dim" Text="Keys"/><TextEditor Name="nsi.keys" Language="JSON" Height="80" LineNumbers="false"/><Label Class="muted" Wrap="true" Text="1 ascending, -1 descending, &quot;text&quot;, &quot;2dsphere&quot;, &quot;hashed&quot;. e.g. { email: 1 } or { lastName: 1, firstName: 1 }"/></VBox>
<VBox Spacing="3" Width="300"><Label Class="dim" Text="Name (optional)"/><TextInput Name="nsi.name" Placeholder="made from the keys"/></VBox>
<WrapBox Spacing="12"><Checkbox Name="nsi.unique" Text="Unique"/><Checkbox Name="nsi.sparse" Text="Sparse"/><Checkbox Name="nsi.hidden" Text="Hidden"/></WrapBox>
<VBox Spacing="3" Width="220"><Label Class="dim" Text="Expire documents after (seconds, TTL index)"/><TextInput Name="nsi.ttl" Placeholder="none"/></VBox>
<VBox Spacing="3"><Label Class="dim" Text="Partial filter (optional)"/><TextInput Name="nsi.partial" Placeholder="{ status: { $eq: 'active' } }"/></VBox>"#;
    let done: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let d2 = done.clone();
    kit::dialog(
        &format!("Create index on {coll}"),
        560,
        body,
        &[("ok", "Create index", "primary")],
        "Cancel",
        |c| unsafe {
            Rtext_editor_set_text(find(c, "nsi.keys"), cstr("{  }").as_ptr());
            Rwidget_focus(find(c, "nsi.keys"));
        },
        move |_, c| {
            let keys = match ejson::parse_doc(&ui::editor_text(find(c, "nsi.keys"))) {
                Ok(k) if !k.is_empty() => k,
                Ok(_) => return Step::Stay(Some("Give at least one key.".into())),
                Err(e) => return Step::Stay(Some(format!("Keys: {e}"))),
            };
            let mut opts = Doc::new();
            let name = kit::text_of(c, "nsi.name");
            if !name.is_empty() {
                opts.insert("name", name);
            }
            for (k, n) in [("unique", "nsi.unique"), ("sparse", "nsi.sparse"), ("hidden", "nsi.hidden")] {
                if kit::checked(c, n) {
                    opts.insert(k, true);
                }
            }
            match kit::text_of(c, "nsi.ttl").trim() {
                "" => {}
                t => match t.parse::<i32>() {
                    Ok(s) if s >= 0 => opts.insert("expireAfterSeconds", s),
                    _ => return Step::Stay(Some("The TTL is a whole number of seconds.".into())),
                },
            }
            let partial = kit::text_of(c, "nsi.partial");
            if !partial.trim().is_empty() {
                match ejson::parse_doc(&partial) {
                    Ok(p) => opts.insert("partialFilterExpression", p),
                    Err(e) => return Step::Stay(Some(format!("Partial filter: {e}"))),
                }
            }
            if !menu::may_write(&conn, "Create the index? Building it reads the whole collection.") {
                return Step::Close(0);
            }
            let (c2, db2, coll2) = (conn.clone(), db.clone(), coll.clone());
            match run(&c2, move |m| m.create_index(&db2, &coll2, keys, opts)) {
                Ok(n) => {
                    *d2.borrow_mut() = Some(n);
                    Step::Close(1)
                }
                Err(e) => Step::Stay(Some(e.message)),
            }
        },
    );
    let name = done.borrow().clone();
    if let Some(n) = name {
        menu::toast(&format!("Created index {n}"));
        load_indexes();
    }
}

fn drop_index(name: &str) {
    let Some((conn, db, coll)) = coll_ctx() else { return };
    if !kit::confirm_action("Drop index", &format!("Drop the index {name} of {coll}? Queries that use it get slower; a unique index stops guarding its fields."), "Drop index", true) {
        return;
    }
    if !menu::may_write(&conn, "Drop the index?") {
        return;
    }
    let n = name.to_string();
    match run(&conn, move |m| m.drop_index(&db, &coll, &n)) {
        Ok(()) => {
            menu::toast(&format!("Dropped index {name}"));
            load_indexes();
        }
        Err(e) => menu::toast_error(&e.message),
    }
}

// ---------- collections and databases ----------

/// Asks for a name (and options) and creates a collection in `db`; `open`: then shows it.
pub fn create_collection(conn: &str, db: &str, open: bool) {
    let fields = vec![
        Field::line("Database", db).hint("A new name creates the database too."),
        Field::line("Collection name", ""),
        Field::text("Options (optional)", "", 3, "JSON").hint("e.g. { capped: true, size: 1048576 } or { timeseries: { timeField: 'ts' } } or { validator: { ... } }"),
    ];
    let Some((d, name, opts)) = form("New collection", "", fields, "Create", |v| {
        let d = v[0].trim().to_string();
        let name = v[1].trim().to_string();
        if d.is_empty() || d.contains([' ', '/', '\\', '.', '"', '$']) {
            return Err("A database name cannot hold spaces / \\ . \" $".into());
        }
        if name.is_empty() || name.starts_with("system.") || name.contains('$') {
            return Err("Give a collection name (not system.*, no $).".into());
        }
        let opts = ejson::parse_doc(&v[2]).map_err(|e| format!("Options: {e}"))?;
        Ok((d, name, opts))
    }) else { return };
    if !menu::may_write(conn, "Create the collection?") {
        return;
    }
    let (d2, n2) = (d.clone(), name.clone());
    match run(conn, move |m| m.create_collection(&d2, &n2, opts)) {
        Ok(()) => {
            menu::toast(&format!("Created {d}.{name}"));
            if !menu::mongo_dbs(conn).contains(&d) {
                menu::reload(conn);
            } else {
                menu::reload_collections(conn, &d);
            }
            if open {
                menu::select_mongo(conn, &d, Some(&name));
            }
        }
        Err(e) => menu::toast_error(&e.message),
    }
}

pub fn drop_collection(conn: &str, db: &str, coll: &str) {
    let Some(typed) = crate::views::prompt("Drop collection", &format!("Drop {db}.{coll} with all its documents and indexes? This cannot be undone. Type the collection name to confirm."), "") else { return };
    if typed.trim() != coll {
        if !typed.trim().is_empty() {
            menu::toast_error("The name does not match: nothing was dropped.");
        }
        return;
    }
    if !menu::may_write(conn, "Drop the collection?") {
        return;
    }
    let (d2, c2) = (db.to_string(), coll.to_string());
    match run(conn, move |m| m.drop_collection(&d2, &c2)) {
        Ok(()) => {
            menu::toast(&format!("Dropped {db}.{coll}"));
            menu::reload_collections(conn, db);
            let (sd, sc) = menu::mongo_sel(conn);
            if sd == db && sc.as_deref() == Some(coll) {
                menu::select_mongo(conn, db, None);
            }
        }
        Err(e) => menu::toast_error(&e.message),
    }
}

pub fn drop_database(conn: &str, db: &str) {
    let Some(typed) = crate::views::prompt("Drop database", &format!("Drop the database {db} with every collection in it? This cannot be undone. Type the database name to confirm."), "") else { return };
    if typed.trim() != db {
        if !typed.trim().is_empty() {
            menu::toast_error("The name does not match: nothing was dropped.");
        }
        return;
    }
    if !menu::may_write(conn, "Drop the database?") {
        return;
    }
    let d2 = db.to_string();
    match run(conn, move |m| m.drop_database(&d2)) {
        Ok(()) => {
            menu::toast(&format!("Dropped {db}"));
            let def = crate::views::nosql::nscore::manager::live(conn).map(|l| l.default_db()).unwrap_or_else(|_| "test".into());
            menu::select_mongo(conn, &def, None);
            menu::reload(conn);
        }
        Err(e) => menu::toast_error(&e.message),
    }
}
