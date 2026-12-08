//! Import / export of a connection. Redis: the keys matching a pattern to a JSON file (type, TTL and value of
//! each) and back, skipping or replacing keys that exist. MongoDB: a collection (or what a filter picks) to a JSON
//! array or one document per line, in relaxed or canonical extended JSON, and such a file into a collection
//! (insert, or upsert by _id; optionally dropping the collection first). The work runs on a thread with a Stop.
use super::w;
use crate::rt;
use crate::ui;
use crate::views::nosql as menu;
use crate::views::nosql::nscore::ejson::{self, Mode};
use crate::views::nosql::nscore::records::{Kind, NoConn};
use crate::views::nosql::nscore::transfer::{self, ImportMode};
use crate::views::sql::sqlui::kit;
use raven::*;
use std::cell::RefCell;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

const FORMATS: [(&str, Mode, bool, &str); 4] = [
    ("JSON array, relaxed extended JSON", Mode::Relaxed, false, "json"),
    ("JSON array, canonical extended JSON", Mode::Canonical, false, "json"),
    ("One document per line, relaxed", Mode::Relaxed, true, "jsonl"),
    ("One document per line, canonical", Mode::Canonical, true, "jsonl"),
];

#[derive(Default)]
struct St {
    conn: String,
    kind: Option<Kind>,
    abort: Option<Arc<AtomicBool>>,
    dbs: Vec<String>,
}

thread_local! {
    static S: RefCell<St> = RefCell::new(St::default());
}

fn st<R>(f: impl FnOnce(&mut St) -> R) -> R {
    S.with(|s| f(&mut s.borrow_mut()))
}

pub fn init() {
    rt::on("nsx.export", export);
    rt::on("nsx.import", import);
    rt::on("nsx.stop", || {
        if let Some(a) = st(|s| s.abort.clone()) {
            a.store(true, Ordering::SeqCst);
            progress("Stopping...");
        }
    });
}

pub fn build(host: Rid, c: &NoConn) {
    st(|s| {
        s.conn = c.id.clone();
        s.kind = Some(c.kind);
        s.dbs.clear();
    });
    let body = match c.kind {
        Kind::Redis => r#"<Border Class="card" Padding="12"><VBox Spacing="8">
  <Label Text="Export keys" TextSize="15"/>
  <Label Class="muted" Wrap="true" Text="The keys of the database that match the pattern go to a JSON file: name, type, TTL and value of each (strings, hashes, lists, sets, sorted sets, streams; binary text as {&quot;$base64&quot;: ...}). The keys are found with SCAN: the server is not blocked."/>
  <WrapBox Spacing="8">
    <VBox Spacing="2" Width="120"><Label Class="dim" Text="Database"/><Label Name="nsx.db" Class="tag" Text=""/></VBox>
    <VBox Spacing="2" Width="260"><Label Class="dim" Text="Pattern"/><TextInput Name="nsx.pattern" Text="*" Placeholder="user:*"/></VBox>
    <Button Text="&#xf019; Export to file…" Style="Primary" OnClicked="nsx.export" Slot.VAlign="Bottom"/>
  </WrapBox>
</VBox></Border>
<Border Class="card" Padding="12"><VBox Spacing="8">
  <Label Text="Import keys" TextSize="15"/>
  <Label Class="muted" Wrap="true" Text="Reads a file made by Export (a JSON array, or one key per line) into the database shown above, with the TTLs that were left."/>
  <Checkbox Name="nsx.replace" Text="Replace keys that exist (off: they are skipped)"/>
  <WrapBox Spacing="8"><Button Text="&#xf093; Import from file…" OnClicked="nsx.import"/></WrapBox>
</VBox></Border>"#
            .to_string(),
        Kind::Mongo => format!(
            r#"<Border Class="card" Padding="12"><VBox Spacing="8">
  <Label Text="Export documents" TextSize="15"/>
  <Label Class="muted" Wrap="true" Text="A collection, or the documents a filter picks, to a file of extended JSON: relaxed (numbers and dates as people read them) or canonical (every type kept exactly), as a JSON array or one document per line (what mongoimport reads)."/>
  <WrapBox Spacing="8">
    <VBox Spacing="2" Width="200"><Label Class="dim" Text="Database"/><ComboBox Name="nsx.edb"/></VBox>
    <VBox Spacing="2" Width="200"><Label Class="dim" Text="Collection"/><ComboBox Name="nsx.ecoll"/></VBox>
    <VBox Spacing="2" Width="300"><Label Class="dim" Text="Filter (optional)"/><TextInput Name="nsx.filter" Placeholder="{{ status: 'A' }}"/></VBox>
    <VBox Spacing="2" Width="300"><Label Class="dim" Text="Format"/>{formats}</VBox>
    <Button Text="&#xf019; Export to file…" Style="Primary" OnClicked="nsx.export" Slot.VAlign="Bottom"/>
  </WrapBox>
</VBox></Border>
<Border Class="card" Padding="12"><VBox Spacing="8">
  <Label Text="Import documents" TextSize="15"/>
  <Label Class="muted" Wrap="true" Text="Reads a JSON array of documents, or one document per line (extended JSON or the shell's forms), into a collection. A new collection name creates it."/>
  <WrapBox Spacing="8">
    <VBox Spacing="2" Width="200"><Label Class="dim" Text="Database"/><ComboBox Name="nsx.idb"/></VBox>
    <VBox Spacing="2" Width="200"><Label Class="dim" Text="Collection"/><TextInput Name="nsx.icoll" Placeholder="collection name"/></VBox>
    <VBox Spacing="2" Width="300"><Label Class="dim" Text="Documents whose _id exists"/>{modes}</VBox>
  </WrapBox>
  <Checkbox Name="nsx.drop" Text="Drop the collection first (its documents and indexes are lost)"/>
  <WrapBox Spacing="8"><Button Text="&#xf093; Import from file…" OnClicked="nsx.import"/></WrapBox>
</VBox></Border>"#,
            formats = kit::combo_xml("nsx.format", &FORMATS.iter().map(|f| f.0).collect::<Vec<_>>(), 0, ""),
            modes = kit::combo_xml("nsx.mode", &["Fail (insert only)", "Replace them (upsert by _id)"], 0, ""),
        ),
    };
    let xml = format!(
        r#"<ScrollBox Name="nsx.root" Slot.Fill="1"><VBox Spacing="10" Slot.Padding="10" MaxWidth="1100">
  {body}
  <WrapBox Spacing="8"><Label Name="nsx.progress" Text="" Wrap="true" Selectable="true" Slot.VAlign="Center"/><Button Name="nsx.stopbtn" Text="Stop" Class="danger" OnClicked="nsx.stop" Visibility="Collapsed"/></WrapBox>
</VBox></ScrollBox>"#
    );
    ui::add_xml(host, &xml);
    if c.kind == Kind::Mongo {
        kit::on_combo(w("nsx.edb"), |_| fill_colls());
    }
    shown();
}

/// Follows the database / collection picked in the list.
pub fn shown() {
    if w("nsx.root") == R_INVALID_ID {
        return;
    }
    let conn = st(|s| s.conn.clone());
    match st(|s| s.kind) {
        Some(Kind::Redis) => ui::set_text(w("nsx.db"), &format!("db{}", menu::redis_db(&conn))),
        Some(Kind::Mongo) => {
            let (db, coll) = menu::mongo_sel(&conn);
            let mut dbs = menu::mongo_dbs(&conn);
            if !dbs.contains(&db) {
                dbs.push(db.clone());
            }
            let i = dbs.iter().position(|d| *d == db).unwrap_or(0) as i32;
            for name in ["nsx.edb", "nsx.idb"] {
                kit::fill_combo(w(name), &dbs, i);
            }
            st(|s| s.dbs = dbs);
            fill_colls();
            if let Some(c) = coll {
                ui::set_input_text(w("nsx.icoll"), &c);
            }
        }
        None => {}
    }
}

fn fill_colls() {
    let conn = st(|s| s.conn.clone());
    let db = picked_db("nsx.edb");
    let colls: Vec<String> = menu::collections(&conn, &db).unwrap_or_default().into_iter().map(|c| c.name).collect();
    let (_, sel) = menu::mongo_sel(&conn);
    let i = sel.and_then(|s| colls.iter().position(|c| *c == s)).unwrap_or(0) as i32;
    let items = if colls.is_empty() { vec!["(no collections loaded)".to_string()] } else { colls };
    kit::fill_combo(w("nsx.ecoll"), &items, i);
}

fn picked_db(combo: &str) -> String {
    let i = unsafe { Rcombo_box_get_selected(w(combo)) };
    st(|s| s.dbs.get(i.max(0) as usize).cloned()).unwrap_or_default()
}

fn progress(t: &str) {
    let p = w("nsx.progress");
    if p != R_INVALID_ID {
        ui::set_attr(p, "Class", "");
        ui::set_text(p, t);
    }
}

fn finished(r: Result<String, String>) {
    st(|s| s.abort = None);
    ui::visible(w("nsx.stopbtn"), false);
    let p = w("nsx.progress");
    if p == R_INVALID_ID {
        return;
    }
    match r {
        Ok(t) => {
            ui::set_attr(p, "Class", "good");
            ui::set_text(p, &t);
            menu::toast(&t);
        }
        Err(e) => {
            ui::set_attr(p, "Class", "bad");
            ui::set_text(p, &e);
        }
    }
}

/// Starts a job: the Stop flag and a progress reporter that works from the thread.
fn start(label: &str) -> Option<(Arc<AtomicBool>, impl Fn(usize) + Send + Sync + Clone + 'static)> {
    if st(|s| s.abort.is_some()) {
        menu::toast_error("An import or export is running.");
        return None;
    }
    let abort = Arc::new(AtomicBool::new(false));
    st(|s| s.abort = Some(abort.clone()));
    ui::visible(w("nsx.stopbtn"), true);
    progress(label);
    let what = label.trim_end_matches("...").to_string();
    Some((abort, move |n: usize| {
        let what = what.clone();
        rt::post(move || progress(&format!("{what}: {}...", kit::count(n as u64))));
    }))
}

fn file_name(s: &str) -> String {
    s.chars().map(|c| if c.is_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect()
}

fn export() {
    let conn = st(|s| s.conn.clone());
    let Some(rec) = menu::conn(&conn) else { return };
    match rec.kind {
        Kind::Redis => {
            let db = menu::redis_db(&conn);
            let pattern = {
                let p = ui::input_text(w("nsx.pattern")).trim().to_string();
                if p.is_empty() { "*".to_string() } else { p }
            };
            let Some(path) = kit::save_file("Export keys", &format!("{}-db{db}-keys.json", file_name(&rec.name)), "") else { return };
            let Some((abort, prog)) = start("Exporting keys...") else { return };
            let p2 = path.clone();
            menu::with_live(
                &conn,
                move |l| {
                    let f = crate::os::fs::File::create(&p2).map_err(|e| crate::views::nosql::nscore::Error::new(500, format!("Cannot write {p2}: {e}")))?;
                    let mut out = std::io::BufWriter::new(f);
                    // its own connection: the browser stays usable meanwhile
                    let mut c = l.new_redis()?;
                    if db != 0 {
                        c.select(db)?;
                    }
                    let n = transfer::export_redis(&mut c, &pattern, &mut out, &abort, &prog)?;
                    out.flush().map_err(|e| crate::views::nosql::nscore::Error::new(500, e.to_string()))?;
                    c.close();
                    Ok(n)
                },
                move |r| finished(r.map(|n| format!("Exported {} to {path}", kit::plural(n, "key", "keys"))).map_err(|e| e.message)),
            );
        }
        Kind::Mongo => {
            let db = picked_db("nsx.edb");
            let Some(coll) = menu::collections(&conn, &db).unwrap_or_default().get(unsafe { Rcombo_box_get_selected(w("nsx.ecoll")) }.max(0) as usize).map(|c| c.name.clone()) else {
                menu::toast_error("Pick a collection (open the database in the list to load them).");
                return;
            };
            let filter = match ejson::parse_doc(&ui::input_text(w("nsx.filter"))) {
                Ok(f) => f,
                Err(e) => {
                    finished(Err(format!("Filter: {e}")));
                    return;
                }
            };
            let (_, mode, lines, ext) = FORMATS[kit::combo(w("nsx.root"), "nsx.format").clamp(0, 3) as usize];
            let Some(path) = kit::save_file("Export documents", &format!("{}.{}.{ext}", file_name(&db), file_name(&coll)), "") else { return };
            let Some((abort, prog)) = start("Exporting documents...") else { return };
            let p2 = path.clone();
            menu::with_live(
                &conn,
                move |l| {
                    let f = crate::os::fs::File::create(&p2).map_err(|e| crate::views::nosql::nscore::Error::new(500, format!("Cannot write {p2}: {e}")))?;
                    let mut out = std::io::BufWriter::new(f);
                    let mut m = l.new_mongo()?;
                    let n = transfer::export_mongo(&mut m, &db, &coll, filter, mode, lines, &mut out, &abort, &prog)?;
                    out.flush().map_err(|e| crate::views::nosql::nscore::Error::new(500, e.to_string()))?;
                    m.close();
                    Ok(n)
                },
                move |r| finished(r.map(|n| format!("Exported {} to {path}", kit::plural(n, "document", "documents"))).map_err(|e| e.message)),
            );
        }
    }
}

fn import() {
    let conn = st(|s| s.conn.clone());
    let Some(rec) = menu::conn(&conn) else { return };
    match rec.kind {
        Kind::Redis => {
            let db = menu::redis_db(&conn);
            let replace = kit::checked(w("nsx.root"), "nsx.replace");
            let Some(path) = kit::open_file("Import keys") else { return };
            let text = match crate::os::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) => return finished(Err(format!("Cannot read {path}: {e}"))),
            };
            let entries = match transfer::redis_entries(&text) {
                Ok(e) => e,
                Err(e) => return finished(Err(e.message)),
            };
            let what = format!("Import {} into db{db} of {}?{}", kit::plural(entries.len(), "key", "keys"), rec.name, if replace { " Keys that exist are replaced." } else { " Keys that exist are skipped." });
            if !kit::confirm_action("Import keys", &what, "Import", replace) || !menu::may_write(&conn, &what) {
                return;
            }
            let Some((abort, prog)) = start("Importing keys...") else { return };
            menu::with_live(
                &conn,
                move |l| {
                    let mut c = l.new_redis()?;
                    if db != 0 {
                        c.select(db)?;
                    }
                    let r = transfer::import_redis(&mut c, &entries, replace, &abort, &prog);
                    c.close();
                    r
                },
                move |r| {
                    let c = st(|s| s.conn.clone());
                    menu::reload(&c);
                    finished(r.map(|(n, skipped)| format!("Imported {}{}", kit::plural(n, "key", "keys"), if skipped > 0 { format!(", skipped {skipped} that exist") } else { String::new() })).map_err(|e| e.message));
                },
            );
        }
        Kind::Mongo => {
            let db = picked_db("nsx.idb");
            let coll = ui::input_text(w("nsx.icoll")).trim().to_string();
            if coll.is_empty() || coll.contains('$') {
                menu::toast_error("Type the collection to import into.");
                return;
            }
            let mode = if kit::combo(w("nsx.root"), "nsx.mode") == 1 { ImportMode::Upsert } else { ImportMode::Insert };
            let drop = kit::checked(w("nsx.root"), "nsx.drop");
            let Some(path) = kit::open_file("Import documents") else { return };
            let text = match crate::os::fs::read_to_string(&path) {
                Ok(t) => t,
                Err(e) => return finished(Err(format!("Cannot read {path}: {e}"))),
            };
            progress("Reading the file...");
            let docs = match kit::wait(move || ejson::parse_many(&text)) {
                Ok(d) => d,
                Err(e) => return finished(Err(format!("{path}: {e}"))),
            };
            let what = format!("Import {} into {db}.{coll} of {}?{}", kit::plural(docs.len(), "document", "documents"), rec.name, if drop { "\n\nThe collection is DROPPED first: what it holds now is lost." } else { "" });
            if !kit::confirm_action("Import documents", &what, "Import", drop) || !menu::may_write(&conn, &what) {
                progress("");
                return;
            }
            let Some((abort, prog)) = start("Importing documents...") else { return };
            let (db2, coll2) = (db.clone(), coll.clone());
            menu::with_live(
                &conn,
                move |l| {
                    let mut m = l.new_mongo()?;
                    if drop {
                        if let Err(e) = m.drop_collection(&db2, &coll2) {
                            if e.status != 404 && !e.message.contains("ns not found") {
                                return Err(e);
                            }
                        }
                    }
                    let r = transfer::import_mongo(&mut m, &db2, &coll2, docs, mode, &abort, &prog);
                    m.close();
                    r
                },
                move |r| {
                    let c = st(|s| s.conn.clone());
                    if menu::mongo_dbs(&c).contains(&db) {
                        menu::reload_collections(&c, &db);
                    } else {
                        menu::reload(&c);
                    }
                    finished(r.map(|n| format!("Imported {} into {db}.{coll}", kit::plural(n, "document", "documents"))).map_err(|e| e.message));
                },
            );
        }
    }
}
