//! A self-test of the SQL menu for headless runs (`NEXIMUS_SQL_SELFTEST=/tmp/x.db neximus --test`, with
//! NEXIMUS_DATA pointing at a copy of the data): it makes a throwaway SQLite database, connects to it, and opens
//! every kind of tab and dialog once, so that their XML is built and checked. Dialogs close by themselves.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::kit;
use crate::app;
use crate::views::sql as menu;
use crate::views::sql::sqlcore::records::{self, ConnInput};
use crate::views::sql::sqlcore::transfer::Source;
use crate::views::sql::sqlcore::{Col, Ctx, Value};
use raven::*;

pub fn run(file: &str) {
    // never against the user's own data
    let data = std::env::var("NEXIMUS_DATA").unwrap_or_default();
    if data.is_empty() || !file.starts_with("/tmp/") {
        eprintln!("sql selftest: needs NEXIMUS_DATA (a copy of the data) and a database file in /tmp");
        return;
    }
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    let _ = crate::os::fs::remove_file(file);
    {
        let Ok(db) = rusqlite::Connection::open(file) else { return eprintln!("sql selftest: cannot create {file}") };
        let _ = db.execute_batch(
            "CREATE TABLE customers (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, email TEXT UNIQUE, note BLOB);
             CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), total REAL, at DATETIME);
             CREATE INDEX orders_by_customer ON orders (customer_id);
             CREATE VIEW big AS SELECT * FROM orders WHERE total > 100;
             INSERT INTO customers (name, email, note) VALUES ('Ann', 'ann@example.com', x'00ff'), ('Bob', NULL, NULL);
             INSERT INTO orders (customer_id, total, at) VALUES (1, 150.5, '2026-01-02 03:04:05'), (2, 20, NULL);",
        );
    }
    let input = ConnInput { kind: "sqlite".into(), file: file.into(), name: "selftest".into(), ..Default::default() };
    let Ok(rec) = records::normalize(&input, None, &[]) else { return eprintln!("sql selftest: normalize failed") };
    app::with(|a| a.store.put("databases", &rec.id, &rec.to_json()));
    menu::refresh_state();
    let ok = menu::connect(&rec.id);
    let id = rec.id.clone();
    let pause = |s: f64| kit::wait(move || std::thread::sleep(std::time::Duration::from_secs_f64(s)));
    pause(0.3);
    let editor = menu::open_editor(Some(id.clone()), None, "SELECT * FROM customers;\nSELECT * FROM orders;", None, None);
    fire(&format!("sqle.run:{}", editor.id()));
    pause(0.4);
    fire(&format!("sqle.script:{}", editor.id()));
    pause(0.4);
    fire(&format!("sqle.explain:{}", editor.id()));
    pause(0.2);
    let ctx = Ctx { name: Some("customers".into()), ..Default::default() };
    let table = menu::open_table(&id, &ctx, "table", Some("data"), false, Ctx::default());
    pause(0.4);
    fire(&format!("sqlt.view:{}|structure", table.id()));
    fire(&format!("sqlt.addcol:{}", table.id()));
    fire(&format!("sqlt.addidx:{}", table.id()));
    fire(&format!("sqlt.addfk:{}", table.id()));
    fire(&format!("sqlt.view:{}|ddl", table.id()));
    pause(0.3);
    menu::open_table(&id, &Ctx::default(), "table", None, true, Ctx::default());
    menu::open_table(&id, &ctx.named("big"), "view", Some("data"), false, Ctx::default());
    menu::open_er(&id, &Ctx::default());
    pause(0.4);
    menu::open_tool("backup", &id, None);
    pause(0.2);
    // the dialogs, once each
    menu::connection_dialog(None);
    menu::connection_dialog(menu::conn(&id));
    super::tools::export_dialog(&id, None, Source { sql: Some("SELECT 1".into()), ..Default::default() }, "x");
    super::tools::import_dialog(&id, ctx.clone(), vec![("name".into(), "TEXT".into())], || {});
    super::tools::view_value(&Value::Text("{\"a\": 1}".into()), &Col { name: "v".into(), ..Default::default() }, true);
    super::tools::view_value(&Value::Bin { bytes: vec![0, 1, 2, 255], size: 4 }, &Col::default(), false);
    kit::confirm_statements("Test", "intro", &["SELECT 1".to_string()], "Run", true, "note");
    kit::confirm_action("Test", "text", "Yes", false);
    kit::show_text("Test", "text");
    // the phase-2 screens, once each
    super::qbuilder::selftest(&id);
    super::plan::selftest(&id);
    super::chart::selftest(&id);
    super::compare::selftest(&id);
    super::xfer::selftest(&id);
    super::fake::selftest(&id);
    super::generate::selftest(&id);
    super::mask::selftest(&id);
    super::monitor::selftest(&id);
    super::saved::selftest(&id);
    super::gensql::selftest(&id);
    super::backup::selftest(&id);
    super::editor::selftest(&id);
    super::grid::selftest(&id);
    super::er::selftest(&id);
    crate::views::sql::selftest_connections(&id);
    pause(0.3);
    let tabs = unsafe { Rtab_view_get_tab_count(kit::w("sql.tabs")) };
    let ran: Vec<String> = records::history_list(&id).iter().map(|h| format!("{}{}", if h.ok { "ok " } else { "FAILED " }, kit::one_line(&h.sql, 40))).collect();
    println!("sql selftest: connected {ok}, {tabs} tabs, {}, ran: {}", if menu::is_connected(&id) { "still connected" } else { "disconnected" }, ran.join(" | "));
    // leave no trace in the data copy: no tabs come back on the next run, no connection, no history
    while let Some(t) = menu::find_tab(|_| true) {
        menu::remove_tab(&t.id());
    }
    // (the delayed save of the tab list would come after the test has ended)
    records::save_tabs(&serde_json::json!({ "tabs": [], "active": null }));
    app::with(|a| a.store.delete("databases", &id));
    records::history_clear(&id);
}

fn fire(action: &str) {
    unsafe { Raction_fire(cstr(action).as_ptr(), R_INVALID_ID) };
}

/// Development hook for scripted screenshots (`NEXIMUS_SQL_SHOT=/tmp/x/shop.db:MODE`, with NEXIMUS_DATA pointing at
/// a copy of the data): makes a small SQLite shop database with typed columns, connects to it and opens its
/// products table (MODE pick | form) or a query of it (editor | editorform), in the Select mode with rows ticked
/// or with the row form open.
pub fn shot(spec: &str) {
    let data = std::env::var("NEXIMUS_DATA").unwrap_or_default();
    let (file, mode) = spec.rsplit_once(':').unwrap_or((spec, "pick"));
    if data.is_empty() || !file.starts_with("/tmp/") {
        return eprintln!("sql shot: needs NEXIMUS_DATA (a copy of the data) and a database file in /tmp");
    }
    thread_local! { static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
    if DONE.with(|d| d.replace(true)) {
        return;
    }
    if !std::path::Path::new(file).nx_exists() {
        let Ok(db) = rusqlite::Connection::open(file) else { return eprintln!("sql shot: cannot create {file}") };
        let mut sql = String::from(
            "CREATE TABLE products (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, price NUMERIC(10,2), stock INTEGER DEFAULT 0, in_stock BOOLEAN, added DATE, updated_at DATETIME, opens TIME, tags JSON, note TEXT);\n",
        );
        let names = ["Espresso beans", "Green tea", "Oat milk", "Dark chocolate", "Croissant", "Sparkling water", "Honey jar", "Granola", "Cold brew", "Matcha powder", "Almond butter", "Rye bread"];
        for (i, n) in names.iter().enumerate() {
            sql.push_str(&format!(
                "INSERT INTO products (name, price, stock, in_stock, added, updated_at, opens, tags, note) VALUES ('{n}', {}.{:02}, {}, {}, '2026-0{}-1{}', '2026-11-1{} 0{}:15:00', '0{}:30', '[\"{}\", \"shop\"]', {});\n",
                3 + i * 2,
                (i * 37) % 100,
                (i * 7) % 40,
                (i % 3 != 0) as i32,
                1 + i % 9,
                i % 10,
                i % 7,
                i % 10,
                6 + i % 4,
                if i % 2 == 0 { "food" } else { "drink" },
                if i % 4 == 1 { "NULL".to_string() } else { format!("'Note for {n}'") }
            ));
        }
        if let Err(e) = db.execute_batch(&sql) {
            return eprintln!("sql shot: {e}");
        }
    }
    let rec = menu::conns().into_iter().find(|c| c.file == file);
    let rec = match rec {
        Some(r) => r,
        None => {
            let input = ConnInput { kind: "sqlite".into(), file: file.into(), name: "Shop (test)".into(), ..Default::default() };
            let Ok(rec) = records::normalize(&input, None, &[]) else { return eprintln!("sql shot: normalize failed") };
            app::with(|a| a.store.put("databases", &rec.id, &rec.to_json()));
            menu::refresh_state();
            rec
        }
    };
    if !menu::connect(&rec.id) {
        return eprintln!("sql shot: cannot connect");
    }
    let id = rec.id.clone();
    if mode.starts_with("tables") {
        return shot_tables(file, &id, mode);
    }
    let editor = mode.starts_with("editor");
    let grid = if editor {
        let tab = menu::open_editor(Some(id.clone()), None, "SELECT * FROM products;", Some("Products query".into()), None);
        fire(&format!("sqle.run:{}", tab.id()));
        tab.as_any().downcast_ref::<super::editor::EditorTab>().map(|t| t.grid())
    } else {
        let tab = menu::open_table(&id, &Ctx { name: Some("products".into()), ..Default::default() }, "table", Some("data"), false, Ctx::default());
        tab.as_any().downcast_ref::<super::table::TableTab>().map(|t| t.grid())
    };
    let Some(grid) = grid else { return };
    let form = mode.ends_with("form");
    let delete = mode.ends_with("del");
    crate::rt::later(1.0, move || {
        if form {
            grid.row_form(Some(1));
        } else {
            grid.set_picking(true);
            grid.pick_rows(&[1, 2, 4]);
            // MODE pickdel: the Select mode's Delete (the shared bulk dialog)
            if delete {
                let n = grid.pick_bar();
                fire(&format!("sqlpick.del:{n}"));
            }
        }
    });
}

/// MODE tables / tablesdrop / tablestrunc: more tables (one keeps its rows: a trigger refuses deletes) and the
/// Tables tab with three of them ticked; tablesdrop / tablestrunc also open the Drop / Truncate confirmation.
fn shot_tables(file: &str, id: &str, mode: &str) {
    if let Ok(db) = rusqlite::Connection::open(file) {
        let _ = db.execute_batch(
            "CREATE TABLE IF NOT EXISTS customers (id INTEGER PRIMARY KEY, name TEXT);
             CREATE TABLE IF NOT EXISTS orders (id INTEGER PRIMARY KEY, customer INTEGER, total NUMERIC);
             CREATE TABLE IF NOT EXISTS order_lines (order_id INTEGER NOT NULL, line INTEGER NOT NULL, product INTEGER, PRIMARY KEY (order_id, line));
             CREATE TABLE IF NOT EXISTS events_nokey (at TEXT, what TEXT);
             CREATE TABLE IF NOT EXISTS audit_locked (id INTEGER PRIMARY KEY, what TEXT);
             CREATE TRIGGER IF NOT EXISTS audit_keep BEFORE DELETE ON audit_locked BEGIN SELECT RAISE(ABORT, 'audit rows are kept'); END;
             WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM n WHERE x < 40) INSERT INTO customers (name) SELECT 'c' || x FROM n WHERE (SELECT COUNT(*) FROM customers) = 0;",
        );
        let _ = db.execute_batch("INSERT INTO audit_locked (what) SELECT 'login' WHERE (SELECT COUNT(*) FROM audit_locked) = 0; INSERT INTO orders (customer, total) SELECT 1, 9.5 WHERE (SELECT COUNT(*) FROM orders) = 0;");
    }
    menu::structure_changed(id);
    menu::open_tables(id, &Ctx::default());
    let Some(tab) = menu::find_tab(|t| t.kind() == "tables") else { return };
    let key = format!("sql.tables:{}", tab.id());
    let action = match mode {
        "tablesdrop" => Some("drop"),
        "tablestrunc" => Some("truncate"),
        _ => None,
    };
    crate::rt::later(1.2, move || {
        let pick: &[&str] = if action == Some("truncate") { &["audit_locked", "customers", "orders"] } else { &["customers", "events_nokey", "orders"] };
        for t in pick {
            fire(&format!("bulk.t:{key}|{t}"));
        }
        if let Some(a) = action {
            let key = key.clone();
            crate::rt::later(0.4, move || fire(&format!("bulk.a:{key}|{a}")));
        }
    });
}
