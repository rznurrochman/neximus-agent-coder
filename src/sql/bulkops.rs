//! The bulk actions of the SQL menu without the UI (desktop: src/sql/ui/tables.rs and the grid's Select mode;
//! web: POST /api/sql/c/{id}/bulk): rows deleted by their primary key, tables dropped or truncated. Each id goes
//! through the function its single action uses (manager::apply_edits, manager::object_action), so the checks are
//! the same: a read-only connection refuses, names are checked and quoted by the dialect, values are bound.
//!
//! A row's id is its key values as loaded, as a JSON array in the order of the key columns (`[5]`, `[1,"a"]`).
//! Each row is deleted in a transaction of its own that must remove exactly one row (else it is rolled back): one
//! result per row, and "Retry failed" retries only the rows that failed. A table's id is its name; each DROP /
//! TRUNCATE is one statement (atomic on its own), shown in the confirmation before it runs.
use super::manager;
use super::{common, dialect, Change, Ctx, Kind, Res, SqlError, Value};

/// The id of a row: its key values as a JSON array. None: a key value the grid holds only in part (binary or
/// cut-off text), so the row cannot be found by it.
pub fn row_id(key: &[Value]) -> Option<String> {
    let mut out = Vec::with_capacity(key.len());
    for v in key {
        out.push(match v {
            Value::Null => serde_json::Value::Null,
            Value::Bool(b) => serde_json::Value::Bool(*b),
            Value::Int(i) => serde_json::Value::from(*i),
            Value::Float(f) => serde_json::Number::from_f64(*f).map(serde_json::Value::Number).unwrap_or(serde_json::Value::Null),
            Value::Text(t) => serde_json::Value::String(t.clone()),
            Value::Bin { .. } | Value::Cut { .. } => return None,
        });
    }
    Some(serde_json::Value::Array(out).to_string())
}

/// The key values of a row id, `n` of them (the key's columns).
pub fn parse_row_id(id: &str, n: usize) -> Res<Vec<Value>> {
    let bad = || SqlError::bad("This row id is not a list of key values.");
    let v: serde_json::Value = serde_json::from_str(id).map_err(|_| bad())?;
    let list = v.as_array().ok_or_else(bad)?;
    if list.len() != n || n == 0 {
        return Err(SqlError::bad(format!("This row id has {} key values; the key has {n} columns.", list.len())));
    }
    list.iter()
        .map(|x| match x {
            serde_json::Value::Null => Ok(Value::Null),
            serde_json::Value::Bool(b) => Ok(Value::Bool(*b)),
            serde_json::Value::Number(n) => Ok(n.as_i64().map(Value::Int).unwrap_or_else(|| Value::Float(n.as_f64().unwrap_or(0.0)))),
            serde_json::Value::String(t) => Ok(Value::Text(t.clone())),
            _ => Err(SqlError::bad("A key value cannot be a binary or cut-off value.")),
        })
        .collect()
}

/// The label of a row in the dialogs: "id = 5", "a = 1, b = x".
pub fn row_label(cols: &[String], key: &[Value]) -> String {
    cols.iter().zip(key).map(|(c, v)| format!("{c} = {}", if v.is_null() { "NULL".to_string() } else { v.full_text() })).collect::<Vec<_>>().join(", ")
}

/// The DELETE of one row by its key.
pub fn delete_change(cols: &[String], key: Vec<Value>) -> Change {
    Change::Delete { key: cols.iter().cloned().zip(key).collect() }
}

/// The DELETE statement of a row with its values written out (what the confirmation shows).
pub fn delete_shown(kind: Kind, ctx: &Ctx, cols: &[String], row: &str) -> Res<String> {
    let key = parse_row_id(row, cols.len())?;
    let s = common::edit_statements(dialect::dialect(kind), ctx, &[delete_change(cols, key)])?;
    Ok(s.into_iter().next().map(|s| s.shown).unwrap_or_default())
}

/// The key columns of a table, or why its rows cannot be deleted one by one.
pub fn table_key(conn: &str, ctx: &Ctx) -> Res<Vec<String>> {
    let info = manager::table(conn, ctx)?;
    info.key().ok_or_else(|| {
        SqlError::bad(if info.kind == "table" {
            format!("{} has no primary key (nor a unique index on NOT NULL columns): its rows cannot be told apart.", ctx.name_str())
        } else {
            format!("{} is a {}, not a table: rows are deleted from tables.", ctx.name_str(), info.kind)
        })
    })
}

/// Deletes one row by its key (`cols` must be the table's key: `table_key`), in a transaction of its own that is
/// rolled back unless it removed exactly one row. Returns the statement that ran.
pub fn delete_row(conn: &str, ctx: &Ctx, cols: &[String], row: &str) -> Res<String> {
    let key = parse_row_id(row, cols.len())?;
    let change = delete_change(cols, key);
    let shown = manager::preview_edits(conn, ctx, std::slice::from_ref(&change))?.into_iter().next().unwrap_or_default();
    manager::apply_edits(conn, ctx, &[change])?;
    Ok(shown)
}

/// The statement of a table action (drop | truncate) without running it.
pub fn table_statement(conn: &str, action: &str, ctx: &Ctx) -> Res<String> {
    check_action(action)?;
    manager::object_action(conn, action, "table", ctx, false)
}

/// Drops or truncates one table (the same path as the navigator's own Drop / Truncate). Returns the statement.
pub fn table_action(conn: &str, action: &str, ctx: &Ctx) -> Res<String> {
    check_action(action)?;
    manager::object_action(conn, action, "table", ctx, true)
}

fn check_action(action: &str) -> Res<()> {
    match action {
        "drop" | "truncate" => Ok(()),
        _ => Err(SqlError::bad(format!("Unknown table action \"{action}\"."))),
    }
}

/// The statement of a table action from the dialect alone (the dialog of a tab that has no live call to spare).
pub fn table_statement_for(kind: Kind, action: &str, ctx: &Ctx) -> Res<String> {
    let d = dialect::dialect(kind);
    match action {
        "drop" => d.drop_sql(ctx, "table"),
        "truncate" => d.truncate_sql(ctx),
        _ => Err(SqlError::bad(format!("Unknown table action \"{action}\"."))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::views::sql::sqlcore::{manager, records};

    fn ctx(name: &str) -> Ctx {
        Ctx { name: Some(name.into()), ..Default::default() }
    }

    #[test]
    fn sql_bulk_row_ids_round_trip() {
        let key = vec![Value::Int(5), Value::Text("a\"b".into()), Value::Null, Value::Bool(true)];
        let id = row_id(&key).unwrap();
        assert_eq!(id, r#"[5,"a\"b",null,true]"#);
        assert_eq!(parse_row_id(&id, 4).unwrap(), key);
        assert!(parse_row_id(&id, 3).is_err());
        assert!(parse_row_id("5", 1).is_err());
        assert!(parse_row_id("[]", 0).is_err());
        assert!(parse_row_id(r#"[{"x":1}]"#, 1).is_err());
        assert_eq!(row_id(&[Value::Bin { bytes: vec![1], size: 9 }]), None);
        assert_eq!(row_label(&["a".into(), "b".into()], &[Value::Int(1), Value::Null]), "a = 1, b = NULL");
    }

    #[test]
    fn sql_bulk_statements_per_dialect() {
        let cols = vec!["id".to_string(), "k".to_string()];
        let id = r#"[1,"x'; DROP TABLE t; --"]"#;
        let lite = delete_shown(Kind::Sqlite, &ctx("my t"), &cols, id).unwrap();
        assert_eq!(lite, r#"DELETE FROM "my t" WHERE "id" = 1 AND "k" = 'x''; DROP TABLE t; --'"#);
        let pg = delete_shown(Kind::Postgres, &Ctx { schema: Some("public".into()), ..ctx("t") }, &cols, r#"[2,null]"#).unwrap();
        assert_eq!(pg, r#"DELETE FROM "public"."t" WHERE "id" = 2 AND "k" IS NULL"#);
        let my = delete_shown(Kind::Mysql, &Ctx { db: Some("shop".into()), ..ctx("t") }, &cols, r#"[3,"a"]"#).unwrap();
        assert_eq!(my, "DELETE FROM `shop`.`t` WHERE `id` = 3 AND `k` = 'a'");
        assert_eq!(table_statement_for(Kind::Sqlite, "drop", &ctx("t\"x")).unwrap(), r#"DROP TABLE "t""x""#);
        assert_eq!(table_statement_for(Kind::Postgres, "truncate", &Ctx { schema: Some("public".into()), ..ctx("t") }).unwrap(), r#"TRUNCATE TABLE "public"."t""#);
        assert_eq!(table_statement_for(Kind::Mysql, "truncate", &Ctx { db: Some("shop".into()), ..ctx("t") }).unwrap(), "TRUNCATE TABLE `shop`.`t`");
        assert!(table_statement_for(Kind::Sqlite, "alter", &ctx("t")).is_err());
    }

    #[test]
    fn sql_bulk_sqlite_end_to_end() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-sql-bulk-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let file = dir.join("b.db").to_string_lossy().into_owned();
        let rec = records::normalize(&records::ConnInput { kind: "sqlite".into(), file: file.clone(), ..Default::default() }, None, &[]).unwrap();
        manager::connect(&rec, &manager::Opening::default()).unwrap();
        let c = rec.id.as_str();
        let run = |sql: &str| {
            let (_, cl) = manager::main(c, None).unwrap();
            cl.exec(sql, &[]).unwrap()
        };
        run("CREATE TABLE p (id INTEGER PRIMARY KEY, name TEXT)");
        run("INSERT INTO p (id, name) VALUES (1, 'a'), (2, 'b'), (3, 'c')");
        run("CREATE TABLE pair (a INTEGER NOT NULL, b TEXT NOT NULL, v TEXT, PRIMARY KEY (a, b))");
        run("INSERT INTO pair VALUES (1, 'x', 'one'), (1, 'y', 'two'), (2, 'x', 'three')");
        run("CREATE TABLE nokey (a INTEGER, b TEXT)");
        run("INSERT INTO nokey VALUES (1, 'x'), (1, 'x')");
        run("CREATE TABLE gone1 (x INTEGER)");
        run("CREATE TABLE gone2 (x INTEGER)");
        run("INSERT INTO gone2 VALUES (1), (2)");
        let count = |t: &str| run(&format!("SELECT COUNT(*) FROM {t}")).text(0, 0).parse::<i64>().unwrap();

        // by the primary key, one row each
        let key = table_key(c, &ctx("p")).unwrap();
        assert_eq!(key, vec!["id".to_string()]);
        assert_eq!(delete_row(c, &ctx("p"), &key, "[2]").unwrap(), r#"DELETE FROM "p" WHERE "id" = 2"#);
        assert_eq!(count("p"), 2);
        // a row someone else deleted: nothing changes, the transaction is rolled back
        let e = delete_row(c, &ctx("p"), &key, "[2]").unwrap_err();
        assert!(e.message.contains("no row"), "{}", e.message);
        // a composite key
        let key2 = table_key(c, &ctx("pair")).unwrap();
        assert_eq!(key2, vec!["a".to_string(), "b".to_string()]);
        delete_row(c, &ctx("pair"), &key2, r#"[1,"y"]"#).unwrap();
        assert_eq!(count("pair"), 2);
        assert_eq!(run("SELECT v FROM pair ORDER BY v").text(0, 0), "one");
        // refused without a key
        let e = table_key(c, &ctx("nokey")).unwrap_err();
        assert!(e.message.contains("no primary key"), "{}", e.message);
        // a key that matches two rows (the wrong columns given as the key) is rolled back: both rows stay
        let e = delete_row(c, &ctx("nokey"), &["a".to_string()], "[1]").unwrap_err();
        assert!(e.message.contains("2 rows"), "{}", e.message);
        assert_eq!(count("nokey"), 2);

        // tables: the statement first, then the run
        assert_eq!(table_statement(c, "truncate", &ctx("gone2")).unwrap(), r#"DELETE FROM "gone2""#);
        table_action(c, "truncate", &ctx("gone2")).unwrap();
        assert_eq!(count("gone2"), 0);
        assert_eq!(table_action(c, "drop", &ctx("gone1")).unwrap(), r#"DROP TABLE "gone1""#);
        assert!(table_action(c, "drop", &ctx("gone1")).is_err());
        assert!(table_action(c, "rename", &ctx("gone2")).is_err());
        manager::disconnect(c);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
