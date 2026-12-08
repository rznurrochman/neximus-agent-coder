//! Unit tests of the migration engine (no database needed).
use super::super::copy::{ColMap, Place, TableMap};
use super::super::diff::{Obj, Schema};
use super::plan::{self, Names};
use super::verify::{self, dec_text, float_sig, norm, time_text, Hint, Tally};
use super::*;
use std::collections::HashMap;

fn cm(s: &str, t: &str) -> ColMap {
    ColMap { source: s.into(), target: s.into(), type_: t.into(), include: true, ..Default::default() }
}

#[test]
fn cfg_json_round_trip() {
    let cfg = MigrationCfg {
        source: Place { conn: "a".into(), db: Some("shop".into()), schema: None },
        target: Place { conn: "b".into(), db: Some("shop2".into()), schema: Some("public".into()) },
        new_database: true,
        tables: vec![TableMap { source: "t".into(), target: "t2".into(), columns: vec![cm("id", "integer")] }],
        skip: vec!["view:v".into()],
        catchup: vec![CatchUp { table: "t".into(), column: "updated_at".into() }],
        task_action: "catchup".into(),
        ..Default::default()
    };
    let back = MigrationCfg::from_json(&cfg.to_json());
    assert_eq!(back, cfg);
    assert!(back.skipped("view", "v") && !back.skipped("view", "w"));
    assert_eq!(back.catchup_column("t"), "updated_at");
    assert_eq!(back.catchup_column("x"), "");
    // plain names and defaults
    let v = MigrationCfg::from_json(&json!({ "source": { "conn": "a" }, "target": { "conn": "b" }, "tables": ["x", "y"], "taskAction": "bogus" }));
    assert_eq!(v.tables.len(), 2);
    assert_eq!(v.tables[1].target, "y");
    assert_eq!(v.task_action, "migrate");
    assert!(v.objects.views && v.backup && v.verify);
}

#[test]
fn decimals_floats_and_times_normalize() {
    assert_eq!(dec_text("10.500").as_deref(), Some("10.5"));
    assert_eq!(dec_text("+007.0").as_deref(), Some("7"));
    assert_eq!(dec_text("-0.00").as_deref(), Some("0"));
    assert_eq!(dec_text("-12.340").as_deref(), Some("-12.34"));
    assert_eq!(dec_text("1e5"), None);
    assert_eq!(dec_text("abc"), None);
    assert_eq!(float_sig(0.1f32 as f64, 6), "0.1");
    assert_eq!(float_sig(9.5, 15), "9.5");
    assert_eq!(float_sig(1.0 / 3.0, 15), float_sig(0.333333333333333, 15));
    assert_eq!(time_text("2026-01-02 03:04:05"), "2026-01-02T03:04:05");
    assert_eq!(time_text("2026-01-02T03:04:05.500000"), "2026-01-02T03:04:05.5");
    assert_eq!(time_text("2026-01-02 03:04:05+00"), "2026-01-02T03:04:05");
    assert_eq!(time_text("2026-01-02 01:04:05+02:00"), "2026-01-01T23:04:05");
    assert_eq!(time_text("2026-01-01 23:30:00-0130"), "2026-01-02T01:00:00");
    assert_eq!(time_text("2026-01-02 03:04:05Z"), "2026-01-02T03:04:05");
    assert_eq!(time_text("2026-01-02"), "2026-01-02");
    assert_eq!(time_text("03:04:05.000"), "03:04:05");
    assert_eq!(time_text("not a time"), "not a time");
}

#[test]
fn values_read_the_same_across_engines() {
    // MySQL TINYINT(1) 1 against PostgreSQL true
    let h = verify::hint(Kind::Mysql, "tinyint(1)", Kind::Postgres, "boolean");
    assert_eq!(h, Hint::Bool);
    assert_eq!(norm(&Value::Int(1), h), norm(&Value::Bool(true), h));
    assert_eq!(norm(&Value::Text("t".into()), h), "1");
    // decimals as text with their own scale
    let h = verify::hint(Kind::Mysql, "decimal(10,2)", Kind::Postgres, "numeric(10,2)");
    assert_eq!(h, Hint::Dec);
    assert_eq!(norm(&Value::Text("10.50".into()), h), norm(&Value::Text("10.5".into()), h));
    assert_eq!(norm(&Value::Text("0.00".into()), h), norm(&Value::Int(0), h));
    // single precision floats
    let h = verify::hint(Kind::Mysql, "float", Kind::Postgres, "real");
    assert_eq!(h, Hint::Float(6));
    assert_eq!(norm(&Value::Float(0.1f32 as f64), h), norm(&Value::Float(0.1), h));
    // times with and without a zone
    let h = verify::hint(Kind::Mysql, "datetime", Kind::Postgres, "timestamp with time zone");
    assert_eq!(h, Hint::Time);
    assert_eq!(norm(&Value::Text("2026-03-04 05:06:07".into()), h), norm(&Value::Text("2026-03-04 05:06:07+00".into()), h));
    // binary as bytes or as PostgreSQL's hex text
    let h = verify::hint(Kind::Mysql, "blob", Kind::Postgres, "bytea");
    assert_eq!(norm(&Value::Bin { bytes: vec![0, 255, 16], size: 3 }, h), norm(&Value::Text("\\x00ff10".into()), h));
    // CHAR padding and NULLs
    let h = verify::hint(Kind::Mssql, "char(5)", Kind::Postgres, "character(5)");
    assert_eq!(norm(&Value::Text("ab   ".into()), h), "ab");
    assert_ne!(norm(&Value::Null, h), norm(&Value::Text("".into()), h));
    // JSON with its keys in another order
    let h = verify::hint(Kind::Mysql, "json", Kind::Postgres, "jsonb");
    assert_eq!(norm(&Value::Text(r#"{"b": 1, "a": [1, 2]}"#.into()), h), norm(&Value::Text(r#"{"a":[1,2],"b":1}"#.into()), h));
    // unicode text stays as it is
    assert_eq!(norm(&Value::Text("ünï ✓".into()), Hint::Text), "ünï ✓");
}

#[test]
fn tally_matches_rows_by_key() {
    let mut t = Tally::new(vec![0], vec!["id".into()], 10);
    for (id, v) in [("1", "a"), ("2", "b"), ("3", "c")] {
        t.push(true, vec![id.into(), v.into()]);
    }
    for (id, v) in [("1", "a"), ("2", "B"), ("4", "d")] {
        t.push(false, vec![id.into(), v.into()]);
    }
    t.finish();
    assert!(!t.equal());
    assert_eq!((t.different, t.only_source, t.only_target), (1, 1, 1));
    assert!(t.samples.iter().any(|s| s == "id=2 differs"));
    assert!(t.samples.iter().any(|s| s == "id=3 only on the source"));
    assert!(t.samples.iter().any(|s| s == "id=4 only on the target"));
    // same rows in another order (no key): equal by count and checksum
    let mut u = Tally::new(Vec::new(), Vec::new(), 10);
    u.push(true, vec!["x".into()]);
    u.push(true, vec!["y".into()]);
    u.push(false, vec!["y".into()]);
    u.push(false, vec!["x".into()]);
    u.finish();
    assert!(u.equal());
}

#[test]
fn index_and_constraint_names_stay_unique() {
    let mut n = Names::new(Kind::Postgres, ["orders".to_string(), "users".to_string()].into_iter());
    assert_eq!(n.unique("orders", "idx_customer"), "idx_customer");
    // the same name on another table: prefixed with the table
    assert_eq!(n.unique("users", "idx_customer"), "users_idx_customer");
    // a table's name is taken on PostgreSQL
    assert_eq!(n.unique("users", "orders"), "users_orders");
    let mut m = Names::new(Kind::Mysql, ["orders".to_string()].into_iter());
    assert_eq!(m.unique("x", "orders"), "orders");
    let long = "a".repeat(80);
    assert_eq!(n.unique("t", &long).len(), 63);
}

fn table(name: &str, cols: Vec<ColumnInfo>, indexes: Vec<IndexInfo>, fks: Vec<FkInfo>) -> TableInfo {
    TableInfo { kind: "table".into(), name: name.into(), columns: cols, indexes, foreign_keys: fks, ..Default::default() }
}

fn col(n: &str, t: &str, pk: bool) -> ColumnInfo {
    ColumnInfo { name: n.into(), type_: t.into(), nullable: !pk, pk, ..Default::default() }
}

#[test]
fn indexes_and_foreign_keys_for_the_target() {
    let td = super::super::dialect::dialect(Kind::Mysql);
    let map = TableMap { source: "posts".into(), target: "posts".into(), columns: vec![cm("id", "int"), cm("body", "longtext"), cm("user_id", "int")] };
    let mut used = Names::new(Kind::Mysql, std::iter::empty());
    let idx = IndexInfo { name: "by_body".into(), columns: vec!["body".into(), "user_id".into()], ..Default::default() };
    let it = plan::index_item(Kind::Mysql, td, "`posts`", &TableInfo::default(), &map, &idx, &mut used);
    assert_eq!(it.sql, vec!["CREATE INDEX `by_body` ON `posts` (`body`(191), `user_id`)".to_string()]);
    assert!(!it.notes.is_empty());
    // an index of a column left out
    let mut m2 = map.clone();
    m2.columns[1].include = false;
    let it = plan::index_item(Kind::Mysql, td, "`posts`", &TableInfo::default(), &m2, &idx, &mut used);
    assert_eq!(it.status, Status::NotConverted);
    // SQL Server: a unique index of a nullable column leaves the NULLs out
    let ms = super::super::dialect::dialect(Kind::Mssql);
    let uq = IndexInfo { name: "uq_body".into(), columns: vec!["user_id".into()], unique: true, ..Default::default() };
    let info2 = table("posts", vec![col("user_id", "int", false)], Vec::new(), Vec::new());
    let it = plan::index_item(Kind::Mssql, ms, "[posts]", &info2, &map, &uq, &mut used);
    assert_eq!(it.sql, vec!["CREATE UNIQUE INDEX [uq_body] ON [posts] ([user_id]) WHERE [user_id] IS NOT NULL".to_string()]);
    // a foreign key to a table of the migration, and one to a table outside it
    let users = TableMap { source: "users".into(), target: "people".into(), columns: vec![cm("id", "int")] };
    let names: HashMap<String, &TableMap> = [("posts".to_string(), &map), ("users".to_string(), &users)].into_iter().collect();
    let place = Place { conn: "x".into(), db: Some("shop".into()), schema: None };
    let fk = FkInfo { name: "fk_user".into(), columns: vec!["user_id".into()], ref_table: "users".into(), ref_columns: vec!["id".into()], on_delete: "CASCADE".into(), on_update: "SET DEFAULT".into(), ..Default::default() };
    let it = plan::fk_item(Kind::Mysql, td, &place, "`shop`.`posts`", &map, &fk, &names, &mut used);
    assert_eq!(it.sql, vec!["ALTER TABLE `shop`.`posts` ADD CONSTRAINT `fk_user` FOREIGN KEY (`user_id`) REFERENCES `shop`.`people` (`id`) ON DELETE CASCADE".to_string()]);
    assert!(it.notes.iter().any(|n| n.contains("SET DEFAULT")));
    let other = FkInfo { ref_table: "elsewhere".into(), ..fk.clone() };
    assert_eq!(plan::fk_item(Kind::Mysql, td, &place, "`posts`", &map, &other, &names, &mut used).status, Status::Skipped);
    // SQLite: part of the CREATE TABLE
    let sd = super::super::dialect::dialect(Kind::Sqlite);
    let it = plan::fk_item(Kind::Sqlite, sd, &Place::default(), "\"posts\"", &map, &fk, &names, &mut used);
    assert!(it.sql.is_empty() && it.status == Status::Pending);
}

fn schema(kind: Kind, place: Place, tables: Vec<TableInfo>, objects: Vec<Obj>) -> Schema {
    Schema { kind: Some(kind), place, tables, objects, ..Default::default() }
}

#[test]
fn objects_are_converted_or_marked() {
    let src = schema(Kind::Mysql, Place { conn: "m".into(), db: Some("shop".into()), schema: None }, Vec::new(), Vec::new());
    let view = Obj { kind: "view".into(), name: "v_paid".into(), ctx: Ctx::default(), ddl: "CREATE ALGORITHM=UNDEFINED DEFINER=`root`@`%` SQL SECURITY DEFINER VIEW `v_paid` AS select `shop`.`orders`.`id` AS `id`,`shop`.`orders`.`total` AS `total` from `shop`.`orders` where (`shop`.`orders`.`paid` = 1)".into() };
    let it = plan::object_item(&view, &src, Kind::Postgres, &Place::default());
    assert_ne!(it.status, Status::NotConverted, "{it:?}");
    let sql = it.sql.join(";");
    assert!(sql.contains("\"orders\""), "{sql}");
    assert!(!sql.contains("shop") && !sql.contains("DEFINER") && !sql.contains('`'), "{sql}");
    // a routine across engines: not converted, its DDL kept
    let proc_ = Obj { kind: "procedure".into(), name: "p".into(), ctx: Ctx::default(), ddl: "CREATE DEFINER=`root`@`%` PROCEDURE `p`() BEGIN SELECT 1; END".into() };
    let it = plan::object_item(&proc_, &src, Kind::Postgres, &Place::default());
    assert_eq!(it.status, Status::NotConverted);
    assert!(it.original.contains("PROCEDURE"));
    // within MySQL: as it is, without the definer
    let it = plan::object_item(&proc_, &src, Kind::Tidb, &Place::default());
    assert_eq!(it.sql, vec!["CREATE PROCEDURE `p`() BEGIN SELECT 1; END".to_string()]);
    // PostgreSQL's schema in front of names
    let pg = schema(Kind::Postgres, Place { conn: "p".into(), db: Some("shop".into()), schema: Some("public".into()) }, Vec::new(), Vec::new());
    let v = Obj { kind: "view".into(), name: "v".into(), ctx: Ctx::default(), ddl: "CREATE OR REPLACE VIEW public.v AS\n SELECT o.id, o.total\n   FROM public.orders o\n  WHERE o.paid;".into() };
    let it = plan::object_item(&v, &pg, Kind::Mysql, &Place::default());
    assert_ne!(it.status, Status::NotConverted, "{it:?}");
    assert!(it.sql.join(";").contains("FROM orders o") && !it.sql.join(";").contains("public"), "{:?}", it.sql);
    // a sequence into MySQL: not converted
    let s = Obj { kind: "sequence".into(), name: "s".into(), ctx: Ctx::default(), ddl: "CREATE SEQUENCE public.s START 5".into() };
    assert_eq!(plan::object_item(&s, &pg, Kind::Mysql, &Place::default()).status, Status::NotConverted);
    let it = plan::object_item(&s, &pg, Kind::Mssql, &Place::default());
    assert_ne!(it.status, Status::NotConverted, "{it:?}");
}

#[test]
fn checks_are_converted() {
    let src = schema(Kind::Mysql, Place { conn: "m".into(), db: Some("shop".into()), schema: None }, Vec::new(), Vec::new());
    let map = TableMap { source: "items".into(), target: "items".into(), columns: vec![cm("price", "numeric(10,2)")] };
    let c = super::super::diff::Check { name: "price_pos".into(), def: "(`price` >= 0)".into() };
    let it = plan::check_item(Kind::Mysql, Kind::Postgres, &src, "\"public\".\"items\"", &map, &c);
    assert_ne!(it.status, Status::NotConverted, "{it:?}");
    assert!(it.sql[0].starts_with("ALTER TABLE \"public\".\"items\" ADD CONSTRAINT \"price_pos\" CHECK"), "{:?}", it.sql);
    assert!(it.sql[0].contains("\"price\" >= 0"), "{:?}", it.sql);
    let it = plan::check_item(Kind::Mysql, Kind::Sqlite, &src, "\"items\"", &map, &c);
    assert_eq!(it.status, Status::NotConverted);
}

#[test]
fn export_lists_what_needs_a_hand() {
    let items = vec![
        Item { kind: "view".into(), name: "ok".into(), status: Status::Created, ..Default::default() },
        Item { kind: "trigger".into(), name: "trg".into(), table: "t".into(), status: Status::NotConverted, original: "CREATE TRIGGER trg ...".into(), error: "code of MySQL".into(), ..Default::default() },
        Item { kind: "view".into(), name: "bad".into(), status: Status::Failed, original: "CREATE VIEW bad AS SELECT x".into(), sql: vec!["CREATE VIEW \"bad\" AS SELECT x".into()], error: "column x does not exist".into(), ..Default::default() },
    ];
    let text = export_not_converted(&items, "MySQL", "PostgreSQL");
    assert!(text.contains("trigger t.trg (not converted)") && text.contains("CREATE TRIGGER trg ...;"));
    assert!(text.contains("view bad (failed)") && text.contains("-- CREATE VIEW \"bad\""));
    assert!(!text.contains("view ok"));
    let s = summary(&items);
    assert_eq!((s["created"].as_u64(), s["notConverted"].as_u64(), s["failed"].as_u64()), (Some(1), Some(1), Some(1)));
    // the report survives its JSON
    let it = Item::from_json(&items[2].to_json());
    assert_eq!(it, items[2]);
}

#[test]
fn plan_of_a_small_schema() {
    let users = table("users", vec![ColumnInfo { auto_increment: true, ..col("id", "int", true) }, col("email", "varchar(100)", false), col("active", "tinyint(1)", false)], vec![IndexInfo { name: "email".into(), columns: vec!["email".into()], unique: true, ..Default::default() }], Vec::new());
    let orders = table("orders", vec![col("id", "int", true), col("user_id", "int", false)], vec![IndexInfo { name: "by_user".into(), columns: vec!["user_id".into()], ..Default::default() }], vec![FkInfo { name: "fk_o_u".into(), columns: vec!["user_id".into()], ref_table: "users".into(), ref_columns: vec!["id".into()], ..Default::default() }]);
    let src = schema(Kind::Mysql, Place { conn: "m".into(), db: Some("shop".into()), schema: None }, vec![users, orders], Vec::new());
    let cfg = MigrationCfg { skip: vec!["index:orders.by_user".into()], ..Default::default() };
    let target = Place { conn: "p".into(), db: Some("shop".into()), schema: Some("public".into()) };
    let p = plan::build(&cfg, Kind::Mysql, Kind::Postgres, src, &target).unwrap();
    assert_eq!(p.tables.len(), 2);
    let active = p.tables[0].map.columns.iter().find(|c| c.source == "active").unwrap();
    assert_eq!(active.type_.to_ascii_lowercase(), "boolean");
    let kinds: Vec<(String, Status)> = p.items.iter().map(|i| (format!("{} {}", i.kind, i.name), i.status)).collect();
    assert!(kinds.contains(&("index email".into(), Status::Pending)), "{kinds:?}");
    assert!(kinds.contains(&("index by_user".into(), Status::Skipped)), "{kinds:?}");
    assert!(kinds.contains(&("foreign key fk_o_u".into(), Status::Pending)), "{kinds:?}");
    // PostgreSQL: an index cannot be called like a table ("email" is free here)
    let fk = p.items.iter().find(|i| i.kind == "foreign key").unwrap();
    assert!(fk.sql[0].contains("REFERENCES \"public\".\"users\" (\"id\")"), "{:?}", fk.sql);
    let j = p.to_json();
    assert_eq!(j["tables"][0]["key"][0], "id");
}

#[test]
fn read_only_switches() {
    assert!(catchup::read_only_sql(Kind::Postgres, "shop").unwrap().0[0].contains("default_transaction_read_only = on"));
    assert_eq!(catchup::read_only_sql(Kind::Mysql, "shop").unwrap().1, "SET GLOBAL read_only = OFF");
    assert!(catchup::read_only_sql(Kind::Sqlite, "").is_none());
}
