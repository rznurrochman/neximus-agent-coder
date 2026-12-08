//! Live checks of the sync against real databases (ignored by default): SQLite files in a temp folder, and the
//! test containers nxtest-sync-pg (PostgreSQL 17, 127.0.0.1:55462, nx/nx) and nxtest-sync-my (MariaDB 11.4,
//! 127.0.0.1:53336, root/nx). They make and drop their own sync_* databases. Run with
//!   cargo test sql_sync_live -- --ignored --test-threads=1
//! in the isolated test environment (backups and snapshots go to its data folder).
use super::*;
use crate::views::sql::sqlcore::records::ConnRec;

fn tmp(name: &str) -> String {
    let d = std::env::temp_dir().join(format!("nx-sync-live-{}", std::process::id()));
    let _ = crate::os::fs::create_dir_all(&d);
    let p = d.join(name);
    let _ = crate::os::fs::remove_file(&p);
    p.to_string_lossy().into_owned()
}

fn connect(kind: Kind, db: &str, file: &str) -> String {
    let rec = ConnRec {
        id: format!("sync-live-{}-{}", kind.as_str(), records::uuid()),
        kind: Some(kind),
        name: format!("sync {} {db}{}", kind.as_str(), file.rsplit('/').next().unwrap_or("")),
        file: file.into(),
        host: "127.0.0.1".into(),
        port: Some(if kind == Kind::Postgres { 55462 } else { 53336 }),
        user: if kind == Kind::Mysql { "root".into() } else { "nx".into() },
        database: db.into(),
        ssl: "off".into(),
        save_password: true,
        create_if_missing: true,
        ..Default::default()
    };
    manager::connect(&rec, &manager::Opening { password: if kind.is_file() { String::new() } else { "nx".into() }, ..Default::default() }).unwrap_or_else(|e| panic!("connect {kind:?}: {}", e.message));
    rec.id
}

fn run(conn: &str, db: Option<&str>, sql: &str) {
    let c = manager::temp(conn, db).unwrap();
    for s in sql.split(";\n").map(str::trim).filter(|s| !s.is_empty()) {
        c.exec(s, &[]).unwrap_or_else(|e| panic!("{s}: {}", e.message));
    }
    c.close();
}

fn rows(conn: &str, db: Option<&str>, sql: &str) -> Vec<Vec<String>> {
    let c = manager::temp(conn, db).unwrap();
    let r = c.exec(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {}", e.message));
    c.close();
    r.rows.iter().map(|row| row.iter().map(|v| diff::canon(v)).collect()).collect()
}

fn quiet() -> impl FnMut(&str) {
    |m: &str| eprint!("  | {m}")
}

fn no() -> AtomicBool {
    AtomicBool::new(false)
}

fn apply_ok(p: &Plan, confirm: &str) -> Summary {
    apply(p, &ApplyOpts { confirm: confirm.into(), ..Default::default() }, &no(), &mut quiet()).unwrap_or_else(|e| panic!("apply: {}", e.message))
}

#[test]
#[ignore]
fn sql_sync_live_sqlite_oneway() {
    let (a, b) = (tmp("a.db"), tmp("b.db"));
    let (sa, sb) = (connect(Kind::Sqlite, "", &a), connect(Kind::Sqlite, "", &b));
    run(&sa, None, "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, email TEXT NOT NULL, name TEXT, secret TEXT, updated_at TEXT);\n
        CREATE TABLE orders (id INTEGER PRIMARY KEY, user_id INTEGER REFERENCES users(id), total REAL);\n
        CREATE TABLE skipme (id INTEGER PRIMARY KEY, x TEXT)");
    for i in 1..=30 {
        run(&sa, None, &format!("INSERT INTO users (email, name, secret, updated_at) VALUES ('u{i}@x', 'User {i}', 'pw{i}', '2026-01-01 00:00:{i:02}')"));
        run(&sa, None, &format!("INSERT INTO orders VALUES ({i}, {i}, {i}.5)"));
    }
    // the target has a table not chosen: it must stay untouched
    run(&sb, None, "CREATE TABLE keep_me (id INTEGER PRIMARY KEY, v TEXT);\nINSERT INTO keep_me VALUES (1, 'mine')");
    let mut users = TableRule::new("users");
    users.target = "people".into();
    users.rename.insert("email".into(), "mail".into());
    users.ignore = vec!["secret".into()];
    let cfg = SyncCfg { source: Place { conn: sa.clone(), db: None, schema: None }, target: Place { conn: sb.clone(), db: None, schema: None }, tables: vec![users, TableRule::new("orders")], schema: true, drops: true, delete: true, ..Default::default() };
    // the preview changes nothing
    let p = plan(&cfg, &no(), &mut quiet()).unwrap();
    assert!(p.schema.iter().any(|s| s.contains("CREATE TABLE \"people\"")), "{:?}", p.schema);
    assert!(!p.schema.iter().any(|s| s.contains("secret") || s.contains("keep_me")), "{:?}", p.schema);
    assert_eq!(p.tables.iter().map(|t| t.create_rows).collect::<Vec<_>>(), vec![Some(30), Some(30)]);
    assert!(rows(&sb, None, "SELECT name FROM sqlite_master WHERE name = 'people'").is_empty());
    // apply: the tables are made, then the rows compared again and copied
    let s = apply_ok(&p, "");
    assert_eq!((s.counts.insert, s.counts.update, s.counts.delete), (60, 0, 0), "{}", s.text());
    assert_eq!(rows(&sb, None, "SELECT COUNT(*), MIN(mail), MAX(id) FROM people"), vec![vec!["30".to_string(), "u10@x".into(), "30".into()]]);
    assert!(rows(&sb, None, "SELECT * FROM pragma_table_info('people') WHERE name = 'secret'").is_empty());
    assert_eq!(rows(&sb, None, "SELECT v FROM keep_me"), vec![vec!["mine".to_string()]]);
    // changes on the source: one update, one insert, one delete
    run(&sa, None, "UPDATE users SET name = 'Changed', secret = 'nope' WHERE id = 3;\nINSERT INTO users (email, name) VALUES ('new@x', 'New');\nDELETE FROM orders WHERE id = 30");
    let cfg2 = SyncCfg { schema: false, ..cfg.clone() };
    let p = plan(&cfg2, &no(), &mut quiet()).unwrap();
    let c = p.counts();
    assert_eq!((c.insert, c.update, c.delete), (1, 1, 1), "{c:?}");
    assert!(!p.impact().destructive);
    // a target-side table edit outside the plan is never touched; ignored columns never compared
    let s = apply_ok(&p, "");
    assert!(s.backups.len() == 1 && s.backups[0].contains("sync-backups"), "{:?}", s.backups);
    assert!(std::path::Path::new(&s.backups[0]).exists());
    assert_eq!(rows(&sb, None, "SELECT name FROM people WHERE id = 3"), vec![vec!["Changed".to_string()]]);
    assert_eq!(rows(&sb, None, "SELECT COUNT(*) FROM orders"), vec![vec!["29".to_string()]]);
    assert!(plan(&cfg2, &no(), &mut quiet()).unwrap().empty());
    // a filter: only some rows; the target's other rows are not deleted
    let mut f = cfg2.clone();
    f.tables[1].where_ = "id <= 10".into();
    run(&sa, None, "UPDATE orders SET total = 99 WHERE id IN (5, 15)");
    let p = plan(&f, &no(), &mut quiet()).unwrap();
    assert_eq!((p.tables[1].counts.update, p.tables[1].counts.delete), (1, 0));
    // deletes of many rows are destructive: the typed name is needed
    run(&sa, None, "DELETE FROM orders WHERE id > 5");
    let p = plan(&cfg2, &no(), &mut quiet()).unwrap();
    let imp = p.impact();
    assert!(imp.destructive && imp.deletes == 24, "{imp:?}");
    let e = apply(&p, &ApplyOpts::default(), &no(), &mut quiet()).unwrap_err();
    assert_eq!(e.status, 409);
    let word = e.detail.clone().unwrap();
    assert_eq!(rows(&sb, None, "SELECT COUNT(*) FROM orders"), vec![vec!["29".to_string()]]);
    let s = apply_ok(&p, &word);
    assert_eq!(s.counts.delete, 24);
    assert_eq!(rows(&sb, None, "SELECT COUNT(*) FROM orders"), vec![vec!["5".to_string()]]);
    // the source is never written by a one-way sync
    assert_eq!(rows(&sa, None, "SELECT COUNT(*) FROM users"), vec![vec!["31".to_string()]]);
    manager::disconnect(&sa);
    manager::disconnect(&sb);
}

#[test]
#[ignore]
fn sql_sync_live_sqlite_twoway() {
    let (a, b) = (tmp("ta.db"), tmp("tb.db"));
    let (sa, sb) = (connect(Kind::Sqlite, "", &a), connect(Kind::Sqlite, "", &b));
    for c in [&sa, &sb] {
        run(c, None, "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT, changed TEXT)");
    }
    run(&sa, None, "INSERT INTO notes VALUES (1, 'same', '2026-01-01 10:00:00');\nINSERT INTO notes VALUES (2, 'only a', '2026-01-01 10:00:00');\nINSERT INTO notes VALUES (4, 'a says', '2026-01-01 10:00:00')");
    run(&sb, None, "INSERT INTO notes VALUES (1, 'same', '2026-01-01 10:00:00');\nINSERT INTO notes VALUES (3, 'only b', '2026-01-01 10:00:00');\nINSERT INTO notes VALUES (4, 'b says', '2026-01-01 11:00:00')");
    let mut rule = TableRule::new("notes");
    rule.updated_at = "changed".into();
    let cfg = SyncCfg { mode: "twoway".into(), source: Place { conn: sa.clone(), ..Default::default() }, target: Place { conn: sb.clone(), ..Default::default() }, tables: vec![rule], conflict: "ask".into(), ..Default::default() };
    // first sync: copies both ways, deletes nothing, the differing row is a conflict to ask
    let p = plan(&cfg, &no(), &mut quiet()).unwrap();
    let t = &p.tables[0];
    assert!(t.keys.as_ref().unwrap().fresh);
    assert_eq!((t.counts.insert, t.counts.src_insert, t.counts.conflicts, t.counts.delete, t.counts.src_delete), (1, 1, 1, 0, 0), "{:?}", t.counts);
    assert_eq!(t.conflicts[0].pick, Pick::Skip);
    let s = apply_ok(&p, "");
    assert_eq!(s.conflicts_skipped.len(), 1);
    assert_eq!(rows(&sa, None, "SELECT id FROM notes ORDER BY id"), vec![vec!["1".to_string()], vec!["2".into()], vec!["3".into()], vec!["4".into()]]);
    assert_eq!(rows(&sb, None, "SELECT body FROM notes WHERE id = 4"), vec![vec!["b says".to_string()]]);
    // the skipped conflict comes back; picked "target" now
    let p = plan(&cfg, &no(), &mut quiet()).unwrap();
    assert_eq!(p.tables[0].counts.conflicts, 1);
    let mut res = HashMap::new();
    res.insert(p.tables[0].conflicts[0].id.clone(), Pick::Target);
    apply(&p, &ApplyOpts { resolutions: res, ..Default::default() }, &no(), &mut quiet()).unwrap();
    assert_eq!(rows(&sa, None, "SELECT body FROM notes WHERE id = 4"), vec![vec!["b says".to_string()]]);
    assert!(plan(&cfg, &no(), &mut quiet()).unwrap().empty());
    // a delete on A of an unchanged row goes to B; a change on B goes to A
    run(&sa, None, "DELETE FROM notes WHERE id = 2");
    run(&sb, None, "UPDATE notes SET body = 'b edit', changed = '2026-01-02 00:00:00' WHERE id = 1");
    let p = plan(&cfg, &no(), &mut quiet()).unwrap();
    let c = &p.tables[0].counts;
    assert_eq!((c.delete, c.src_update, c.conflicts), (1, 1, 0), "{c:?}");
    apply_ok(&p, "");
    assert!(rows(&sb, None, "SELECT id FROM notes WHERE id = 2").is_empty());
    assert_eq!(rows(&sa, None, "SELECT body FROM notes WHERE id = 1"), vec![vec!["b edit".to_string()]]);
    // deleted on A, changed on B: the change wins and comes back on A
    run(&sa, None, "DELETE FROM notes WHERE id = 3");
    run(&sb, None, "UPDATE notes SET body = 'kept', changed = '2026-01-03 00:00:00' WHERE id = 3");
    let p = plan(&cfg, &no(), &mut quiet()).unwrap();
    assert_eq!((p.tables[0].counts.src_insert, p.tables[0].counts.delete), (1, 0));
    apply_ok(&p, "");
    assert_eq!(rows(&sa, None, "SELECT body FROM notes WHERE id = 3"), vec![vec!["kept".to_string()]]);
    // changed on both: the newest wins
    run(&sa, None, "UPDATE notes SET body = 'a newer', changed = '2026-02-01 00:00:00' WHERE id = 1");
    run(&sb, None, "UPDATE notes SET body = 'b older', changed = '2026-01-15 00:00:00' WHERE id = 1");
    let newest = SyncCfg { conflict: "newest".into(), ..cfg.clone() };
    let p = plan(&newest, &no(), &mut quiet()).unwrap();
    assert_eq!(p.tables[0].conflicts[0].pick, Pick::Source);
    apply_ok(&p, "");
    assert_eq!(rows(&sb, None, "SELECT body FROM notes WHERE id = 1"), vec![vec!["a newer".to_string()]]);
    assert!(plan(&newest, &no(), &mut quiet()).unwrap().empty());
    manager::disconnect(&sa);
    manager::disconnect(&sb);
}

#[test]
#[ignore]
fn sql_sync_live_pg_maria() {
    let pg0 = connect(Kind::Postgres, "nx", "");
    let my0 = connect(Kind::Mysql, "", "");
    run(&pg0, None, "DROP DATABASE IF EXISTS sync_a;\nCREATE DATABASE sync_a");
    run(&my0, None, "DROP DATABASE IF EXISTS sync_b;\nCREATE DATABASE sync_b");
    let pg = connect(Kind::Postgres, "sync_a", "");
    let my = connect(Kind::Mysql, "sync_b", "");
    run(&pg, None, "CREATE TABLE events (id serial PRIMARY KEY, msg text NOT NULL, amount numeric(10,2), ok boolean, updated_at timestamp NOT NULL DEFAULT now())");
    run(&pg, None, "INSERT INTO events (msg, amount, ok, updated_at) SELECT 'event ' || g, g * 1.25, g % 2 = 0, timestamp '2026-01-01' + g * interval '1 minute' FROM generate_series(1, 50) g");
    let src = Place { conn: pg.clone(), db: Some("sync_a".into()), schema: Some("public".into()) };
    let tgt = Place { conn: my.clone(), db: Some("sync_b".into()), schema: None };
    // one way, structure and rows, PostgreSQL -> MariaDB
    let one = SyncCfg { source: src.clone(), target: tgt.clone(), tables: vec![TableRule::new("events")], schema: true, ..Default::default() };
    let p = plan(&one, &no(), &mut quiet()).unwrap();
    assert!(p.schema.iter().any(|s| s.contains("CREATE TABLE")), "{:?}", p.schema);
    let s = apply_ok(&p, "");
    assert_eq!(s.counts.insert, 50, "{}", s.text());
    assert_eq!(rows(&my, Some("sync_b"), "SELECT COUNT(*), SUM(amount) FROM events"), vec![vec!["50".to_string(), "1593.75".into()]]);
    assert!(plan(&SyncCfg { schema: false, ..one.clone() }, &no(), &mut quiet()).unwrap().empty());
    // continuous by key: new rows only
    let mut rule = TableRule::new("events");
    rule.updated_at = "updated_at".into();
    let cont = SyncCfg { mode: "continuous".into(), source: src.clone(), target: tgt.clone(), tables: vec![rule.clone()], batch: 20, ..Default::default() };
    run(&pg, None, "INSERT INTO events (msg, amount, ok, updated_at) SELECT 'late ' || g, g, true, timestamp '2026-02-01' + g * interval '1 minute' FROM generate_series(1, 45) g");
    let p = plan(&cont, &no(), &mut quiet()).unwrap();
    assert_eq!(p.tables[0].counts.insert, 45, "{:?}", p.tables[0]);
    let s = continuous::run_once(&cont, "", &no(), &mut quiet()).unwrap();
    assert_eq!((s.counts.insert, s.counts.update), (45, 0));
    assert_eq!(rows(&my, Some("sync_b"), "SELECT COUNT(*) FROM events"), vec![vec!["95".to_string()]]);
    let s = continuous::run_once(&cont, "", &no(), &mut quiet()).unwrap();
    assert_eq!(s.counts.insert + s.counts.update, 0);
    // continuous by the updated-at column: changed rows are updated
    let mut upd = cont.clone();
    upd.tables[0].detect = "updated".into();
    run(&pg, None, "UPDATE events SET msg = 'edited', updated_at = timestamp '2026-03-01' WHERE id IN (3, 7)");
    let s = continuous::run_once(&upd, "", &no(), &mut quiet()).unwrap();
    assert_eq!((s.counts.insert, s.counts.update), (0, 2), "{}", s.text());
    assert_eq!(rows(&my, Some("sync_b"), "SELECT msg FROM events WHERE id = 7"), vec![vec!["edited".to_string()]]);
    let s = continuous::run_once(&upd, "", &no(), &mut quiet()).unwrap();
    assert_eq!(s.counts.insert + s.counts.update, 0, "the rows at the mark are read again but not written");
    // two-way across the engines
    let two = SyncCfg { mode: "twoway".into(), source: src.clone(), target: tgt.clone(), tables: vec![rule], conflict: "newest".into(), ..Default::default() };
    let p = plan(&two, &no(), &mut quiet()).unwrap();
    assert_eq!(p.tables[0].error, None);
    assert_eq!(p.tables[0].counts.changes(), 0, "{:?}", p.tables[0].counts);
    apply_ok(&p, "");
    run(&my, Some("sync_b"), "UPDATE events SET msg = 'from maria', updated_at = '2026-04-01 00:00:00' WHERE id = 10;\nDELETE FROM events WHERE id = 11;\nINSERT INTO events (id, msg, amount, ok, updated_at) VALUES (500, 'maria new', 1, 1, '2026-04-01 00:00:00')");
    run(&pg, None, "UPDATE events SET msg = 'pg wins', updated_at = timestamp '2026-05-01' WHERE id = 12;\nUPDATE events SET msg = 'pg old', updated_at = timestamp '2026-03-15' WHERE id = 10");
    let p = plan(&two, &no(), &mut quiet()).unwrap();
    let c = &p.tables[0].counts;
    assert_eq!((c.update, c.src_update, c.src_insert, c.src_delete, c.conflicts), (1, 0, 1, 1, 1), "{c:?}");
    assert_eq!(p.tables[0].conflicts[0].pick, Pick::Target);
    // a pg insert with an explicit id: the sequence follows
    let s = apply_ok(&p, "");
    assert!(s.backups.len() == 2, "{:?}", s.backups);
    assert!(plan(&two, &no(), &mut quiet()).unwrap().empty());
    assert_eq!(rows(&pg, None, "SELECT msg FROM events WHERE id IN (10, 12, 500) ORDER BY id"), vec![vec!["from maria".to_string()], vec!["pg wins".into()], vec!["maria new".into()]]);
    assert!(rows(&pg, None, "SELECT id FROM events WHERE id = 11").is_empty());
    run(&pg, None, "INSERT INTO events (msg, updated_at) VALUES ('after sync', now())");
    assert!(plan(&two, &no(), &mut quiet()).unwrap().tables[0].counts.insert == 1);
    manager::disconnect(&pg);
    manager::disconnect(&my);
    run(&pg0, None, "DROP DATABASE sync_a");
    run(&my0, None, "DROP DATABASE sync_b");
    manager::disconnect(&pg0);
    manager::disconnect(&my0);
}

#[test]
#[ignore]
fn sql_sync_live_task_runner() {
    let (a, b) = (tmp("ka.db"), tmp("kb.db"));
    let (sa, sb) = (connect(Kind::Sqlite, "", &a), connect(Kind::Sqlite, "", &b));
    run(&sa, None, "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)");
    run(&sb, None, "CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT)");
    for i in 1..=40 {
        run(&sb, None, &format!("INSERT INTO t VALUES ({i}, 'x')"));
    }
    run(&sa, None, "INSERT INTO t VALUES (1, 'x')");
    let cfg = SyncCfg { source: Place { conn: sa.clone(), ..Default::default() }, target: Place { conn: sb.clone(), ..Default::default() }, tables: vec![TableRule::new("t")], delete: true, ..Default::default() };
    let mut task = Task { id: records::uuid(), kind: "sync".into(), name: "live".into(), conn_id: sb.clone(), config: cfg.to_json(), ..Default::default() };
    super::super::tasks::save(&task).unwrap();
    // a saved task does not delete 39 rows on its own...
    let e = super::super::tasks::run_and_record(&task, &no(), &mut quiet()).unwrap_err();
    assert_eq!(e.status, 409, "{}", e.message);
    assert_eq!(rows(&sb, None, "SELECT COUNT(*) FROM t"), vec![vec!["40".to_string()]]);
    // ...a dry run reports
    task.config = SyncCfg { dry_run: true, ..cfg.clone() }.to_json();
    super::super::tasks::run_and_record(&task, &no(), &mut quiet()).unwrap();
    assert_eq!(last_report(&task.id).unwrap()["dryRun"], true);
    // ...and with the destructive changes allowed it runs
    task.config = SyncCfg { allow_destructive: true, ..cfg }.to_json();
    super::super::tasks::run_and_record(&task, &no(), &mut quiet()).unwrap();
    assert_eq!(rows(&sb, None, "SELECT COUNT(*) FROM t"), vec![vec!["1".to_string()]]);
    assert_eq!(last_report(&task.id).unwrap()["summary"]["counts"]["delete"], 39);
    assert!(crate::os::fs::read_to_string(super::super::tasks::log_file(&task.id)).unwrap().contains("39 deleted"));
    // the continuous kind in the background: started, runs once, stopped
    let cont = SyncCfg { mode: "continuous".into(), source: Place { conn: sa.clone(), ..Default::default() }, target: Place { conn: sb.clone(), ..Default::default() }, tables: vec![TableRule::new("t")], interval_min: 1, ..Default::default() };
    let ct = Task { id: records::uuid(), kind: "sync".into(), name: "cont".into(), conn_id: sb.clone(), config: cont.to_json(), ..Default::default() };
    super::super::tasks::save(&ct).unwrap();
    run(&sa, None, "INSERT INTO t VALUES (2, 'y');\nINSERT INTO t VALUES (3, 'z')");
    continuous::start(&ct.id).unwrap();
    let mut info = continuous::info(&ct.id).unwrap();
    for _ in 0..100 {
        info = continuous::info(&ct.id).unwrap();
        if info.runs > 0 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert!(info.running && info.runs == 1 && info.last_ok && info.last_rows == 2, "{info:?}");
    continuous::stop(&ct.id);
    std::thread::sleep(std::time::Duration::from_millis(1200));
    assert!(!continuous::info(&ct.id).unwrap().running);
    assert_eq!(rows(&sb, None, "SELECT COUNT(*) FROM t"), vec![vec!["3".to_string()]]);
    for id in [&task.id, &ct.id] {
        super::super::tasks::delete_with(&super::super::tasks::systemd::Units { dir: std::env::temp_dir().join("nx-sync-units"), run: Box::new(|_| Ok(String::new())) }, id).unwrap();
    }
    manager::disconnect(&sa);
    manager::disconnect(&sb);
}
