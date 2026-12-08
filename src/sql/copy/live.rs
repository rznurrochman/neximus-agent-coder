//! Live checks of transfer, compare and migrations against the shared test servers of phase 2 (MariaDB on
//! 127.0.0.1:53306, PostgreSQL on 127.0.0.1:55432) and SQLite files in /tmp. Ignored unless asked for:
//! NX_T_LIVE=1 NEXIMUS_DATA=<copy>/testdata/state.json cargo test sql_live -- --ignored --test-threads=1
use super::super::diff::{self, migrate, CompareCfg, DataCfg};
use super::super::records::ConnRec;
use super::*;

fn connect(id: &str, kind: Kind, port: u16, user: &str, pw: &str, db: &str, file: &str) {
    let rec = ConnRec { id: id.into(), kind: Some(kind), name: id.into(), host: "127.0.0.1".into(), port: Some(port), user: user.into(), database: db.into(), file: file.into(), ssl: "off".into(), create_if_missing: true, auto_reconnect: true, ..Default::default() };
    manager::connect(&rec, &manager::Opening { password: pw.into(), ..Default::default() }).expect("connect");
}

fn count(id: &str, db: Option<&str>, sql: &str) -> String {
    let (_, c) = manager::main(id, db).unwrap();
    c.exec(sql, &[]).unwrap().text(0, 0)
}

fn exec(id: &str, db: Option<&str>, sql: &str) {
    let (_, c) = manager::main(id, db).unwrap();
    c.exec(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

fn cm(src: &str, t: &str) -> ColMap {
    ColMap { source: src.into(), target: src.into(), type_: t.into(), include: true, ..Default::default() }
}

#[test]
#[ignore]
fn sql_live_transfer_compare_migrate() {
    if std::env::var("NX_T_LIVE").is_err() {
        return;
    }
    let lite = "/tmp/nx-t-xfer.db";
    let _ = crate::os::fs::remove_file(lite);
    connect("t-my", Kind::Mysql, 53306, "nx", "nx", "shop", "");
    connect("t-pg", Kind::Postgres, 55432, "nx", "", "shop", "");
    connect("t-lite", Kind::Sqlite, 0, "", "", "", lite);
    for sql in [
        "DROP TABLE IF EXISTS t_orders, t_customers",
        "CREATE TABLE t_customers (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(50) NOT NULL, email VARCHAR(100) UNIQUE, active TINYINT(1) NOT NULL DEFAULT 1, balance DECIMAL(10,2) DEFAULT 0.00, born DATE, created DATETIME DEFAULT CURRENT_TIMESTAMP, note TEXT, pic BLOB, kind ENUM('a','b','c') DEFAULT 'a')",
        "CREATE TABLE t_orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT NOT NULL, total DOUBLE, CONSTRAINT fk_t_c FOREIGN KEY (customer_id) REFERENCES t_customers(id) ON DELETE CASCADE, INDEX t_by_c (customer_id))",
        "INSERT INTO t_customers (name, email, active, balance, born, note, pic, kind) VALUES ('Ann', 'ann@x.io', 1, 10.50, '1990-01-02', 'it''s \\\\ fine', X'00FF10', 'b'), ('Bob', NULL, 0, -3, NULL, NULL, NULL, 'c'), ('Cé', 'c@x.io', 1, 0, '2000-12-31', 'ünï', NULL, 'a')",
        "INSERT INTO t_orders (customer_id, total) VALUES (1, 9.5), (1, 1), (2, 100.25), (3, 0)",
    ] {
        exec("t-my", Some("shop"), sql);
    }
    let my = Place { conn: "t-my".into(), db: Some("shop".into()), schema: None };
    let pg = Place { conn: "t-pg".into(), db: Some("shop".into()), schema: Some("public".into()) };
    let sl = Place { conn: "t-lite".into(), db: None, schema: None };
    let cancel = AtomicBool::new(false);
    let mut log = |e: XEv| {
        if let XEv::Log(s) = e {
            eprintln!("  {s}");
        }
    };

    // MariaDB -> PostgreSQL, the types set in the mapping (the shared type mapping is another port's)
    let customers = vec![cm("id", "integer"), cm("name", "varchar(50)"), cm("email", "varchar(100)"), cm("active", "boolean"), cm("balance", "numeric(10,2)"), cm("born", "date"), cm("created", "timestamp"), cm("note", "text"), cm("pic", "bytea"), cm("kind", "varchar(1)")];
    let orders = vec![cm("id", "integer"), cm("customer_id", "integer"), cm("total", "double precision")];
    let cfg = TransferCfg {
        source: my.clone(),
        target: pg.clone(),
        tables: vec![TableMap { source: "t_orders".into(), target: "t_orders".into(), columns: orders }, TableMap { source: "t_customers".into(), target: "t_customers".into(), columns: customers }],
        mode: Mode::Replace,
        batch: 2,
        ..Default::default()
    };
    eprintln!("MariaDB -> PostgreSQL");
    let _ = manager::main("t-pg", Some("shop")).unwrap().1.exec("DROP TABLE IF EXISTS t_orders, t_customers", &[]);
    run_transfer(&cfg, &cancel, &mut log).expect("mariadb -> pg");
    assert_eq!(count("t-pg", Some("shop"), "SELECT count(*) FROM t_customers"), "3");
    assert_eq!(count("t-pg", Some("shop"), "SELECT count(*) FROM t_orders"), "4");
    assert_eq!(count("t-pg", Some("shop"), "SELECT note FROM t_customers WHERE id = 1"), "it's \\ fine");
    assert_eq!(count("t-pg", Some("shop"), "SELECT encode(pic, 'hex') FROM t_customers WHERE id = 1"), "00ff10");
    assert_eq!(count("t-pg", Some("shop"), "SELECT active FROM t_customers WHERE id = 2"), "false");
    assert_eq!(count("t-pg", Some("shop"), "SELECT count(*) FROM pg_constraint WHERE conname = 'fk_t_c'"), "1");
    // the identity goes on after the copied ids
    exec("t-pg", Some("shop"), "INSERT INTO t_customers (name) VALUES ('Dee')");
    assert_eq!(count("t-pg", Some("shop"), "SELECT max(id) FROM t_customers"), "4");
    exec("t-pg", Some("shop"), "DELETE FROM t_customers WHERE id = 4");

    // again into the same tables: emptied first (PostgreSQL truncates parent and child together)
    run_transfer(&TransferCfg { mode: Mode::Truncate, ..cfg.clone() }, &cancel, &mut log).expect("truncate first");
    assert_eq!(count("t-pg", Some("shop"), "SELECT count(*) FROM t_orders"), "4");
    run_transfer(&TransferCfg { mode: Mode::Upsert, ..cfg.clone() }, &cancel, &mut log).expect("upsert");
    assert_eq!(count("t-pg", Some("shop"), "SELECT count(*) FROM t_customers"), "3");
    assert!(run_transfer(&TransferCfg { mode: Mode::Create, ..cfg.clone() }, &cancel, &mut log).is_err());
    // PostgreSQL -> SQLite (the type names are kept: SQLite takes them)
    eprintln!("PostgreSQL -> SQLite");
    let cfg2 = TransferCfg { source: pg.clone(), target: sl.clone(), tables: vec![TableMap { source: "t_customers".into(), target: "t_customers".into(), columns: vec![] }, TableMap { source: "t_orders".into(), target: "t_orders".into(), columns: vec![] }], mode: Mode::Create, ..Default::default() };
    run_transfer(&cfg2, &cancel, &mut log).expect("pg -> sqlite");
    assert_eq!(count("t-lite", None, "SELECT count(*) FROM t_orders"), "4");
    assert_eq!(count("t-lite", None, "SELECT hex(pic) FROM t_customers WHERE id = 1"), "00FF10");

    // SQLite -> MariaDB under new names, upsert, then stopped and continued
    eprintln!("SQLite -> MariaDB");
    let back = vec![cm("id", "int"), cm("name", "varchar(50)"), cm("email", "varchar(100)"), cm("active", "tinyint(1)"), cm("balance", "decimal(10,2)"), cm("born", "date"), cm("created", "datetime"), cm("note", "text"), cm("pic", "blob"), cm("kind", "varchar(1)")];
    exec("t-my", Some("shop"), "DROP TABLE IF EXISTS t_back");
    let cfg3 = TransferCfg { source: sl.clone(), target: my.clone(), tables: vec![TableMap { source: "t_customers".into(), target: "t_back".into(), columns: back }], mode: Mode::Upsert, batch: 1, ..Default::default() };
    let stop = AtomicBool::new(false);
    let r = run_transfer(&cfg3, &stop, &mut |e| {
        if let XEv::Progress { rows, .. } = e {
            if rows >= 2 {
                stop.store(true, Ordering::SeqCst);
            }
        }
    });
    assert_eq!(r.unwrap_err().status, 499);
    assert_eq!(count("t-my", Some("shop"), "SELECT count(*) FROM t_back"), "2");
    assert_eq!(load_progress(&cfg3.key()).get("t_back").map(|p| p.rows), Some(2));
    run_transfer(&cfg3, &cancel, &mut log).expect("continue");
    assert_eq!(count("t-my", Some("shop"), "SELECT count(*) FROM t_back"), "3");
    assert!(load_progress(&cfg3.key()).is_empty());

    // data compare MariaDB t_customers vs t_back: the same, then one change of each kind, then synced
    eprintln!("data compare");
    let dc = DataCfg { source: my.clone(), target: my.clone(), table: "t_customers".into(), target_table: "t_back".into(), chunk: 100, max_rows: 0, keep: 1000 };
    let r = diff::compare_data(&dc, &cancel, &mut |_| {}).unwrap();
    assert_eq!((r.stats.same, r.stats.different, r.stats.only_source, r.stats.only_target), (3, 0, 0, 0), "{:?}", r.diffs);
    exec("t-my", Some("shop"), "UPDATE t_back SET name = 'Robert', balance = 7 WHERE id = 2");
    exec("t-my", Some("shop"), "DELETE FROM t_back WHERE id = 3");
    exec("t-my", Some("shop"), "INSERT INTO t_back (id, name) VALUES (99, 'Extra')");
    let r = diff::compare_data(&dc, &cancel, &mut |_| {}).unwrap();
    assert_eq!((r.stats.same, r.stats.different, r.stats.only_source, r.stats.only_target), (1, 1, 1, 1));
    let tctx = my.ctx("t_back");
    let script = diff::data_script(dialect(Kind::Mysql), &tctx, &r, true, true, true).unwrap();
    eprintln!("{}", script.join(";\n"));
    diff::run_script(&my, &diff::script_text(Kind::Mysql, &script), true, &cancel, &mut |s| eprintln!("  {s}")).unwrap();
    let r = diff::compare_data(&dc, &cancel, &mut |_| {}).unwrap();
    assert_eq!((r.stats.same, r.stats.different, r.stats.only_source, r.stats.only_target), (3, 0, 0, 0));
    // across engines: MariaDB rows against the PostgreSQL copy
    let dc2 = DataCfg { source: my.clone(), target: pg.clone(), table: "t_customers".into(), target_table: String::new(), chunk: 1, max_rows: 0, keep: 1000 };
    let r = diff::compare_data(&dc2, &cancel, &mut |_| {}).unwrap();
    assert_eq!(r.stats.same, 3, "{:?}", r.diffs);

    // structure compare: PostgreSQL (source) against SQLite (target) with a changed column and a new table
    eprintln!("schema compare");
    exec("t-pg", Some("shop"), "ALTER TABLE t_orders ADD COLUMN t_note text");
    exec("t-pg", Some("shop"), "CREATE TABLE t_extra (id integer PRIMARY KEY, label text NOT NULL)");
    let s = diff::load_schema(&pg, &cancel, &mut |_| {}).unwrap();
    let t = diff::load_schema(&sl, &cancel, &mut |_| {}).unwrap();
    let items = diff::compare_schemas(&s, &t, false);
    for i in &items {
        eprintln!("  {} {} {} {} {}", i.status.mark(), i.kind, i.table, i.name, i.detail);
    }
    assert!(items.iter().any(|i| i.kind == "column" && i.name == "t_note" && i.status == diff::Status::OnlySource));
    assert!(items.iter().any(|i| i.kind == "table" && i.name == "t_extra" && i.status == diff::Status::OnlySource));
    let mut ticks = vec![false; items.len()];
    for (k, i) in items.iter().enumerate() {
        ticks[k] = (i.kind == "column" && i.name == "t_note") || i.name == "t_extra";
    }
    let script = diff::schema_script(&s, &t, &items, &ticks).unwrap();
    eprintln!("{}", script.join(";\n"));
    let text = diff::script_text(Kind::Sqlite, &script);

    // the script as a migration of the SQLite file
    eprintln!("migrations");
    let dir = std::path::PathBuf::from("/tmp/nx-t-migrations");
    let _ = crate::os::fs::remove_dir_all(&dir);
    migrate::save_new(&dir, "sync from postgres", &text).unwrap();
    assert!(migrate::applied(&sl).unwrap().is_none(), "listing must not create the history table");
    assert_eq!(migrate::apply_pending(&sl, &dir, &cancel, &mut |s| eprintln!("  {s}")).unwrap(), 1);
    assert_eq!(count("t-lite", None, "SELECT count(*) FROM pragma_table_info('t_orders') WHERE name = 't_note'"), "1");
    let hist = migrate::applied(&sl).unwrap().unwrap();
    assert!(hist[0].success && hist[0].version == "001");
    assert_eq!(migrate::apply_pending(&sl, &dir, &cancel, &mut |_| {}).unwrap(), 0);
    migrate::save_new(&dir, "broken", "CREATE TABLE t_ok (x int);\nCREATE TABLE t_ok (x int);").unwrap();
    assert!(migrate::apply_pending(&sl, &dir, &cancel, &mut |_| {}).is_err());
    assert_eq!(count("t-lite", None, "SELECT count(*) FROM sqlite_master WHERE name = 't_ok'"), "0", "rolled back");
    let ov = migrate::overview(&migrate::list(&dir), migrate::applied(&sl).unwrap().as_deref());
    assert_eq!(ov.pending.len(), 1);
    // the history table on PostgreSQL and MariaDB
    let _ = manager::main("t-pg", Some("shop")).unwrap().1.exec("DROP TABLE IF EXISTS neximus_schema_history", &[]);
    let pdir = std::path::PathBuf::from("/tmp/nx-t-migrations-pg");
    let _ = crate::os::fs::remove_dir_all(&pdir);
    migrate::save_new(&pdir, "one", "CREATE TABLE t_mig (x int)").unwrap();
    assert_eq!(migrate::apply_pending(&pg, &pdir, &cancel, &mut |_| {}).unwrap(), 1);
    assert!(migrate::applied(&pg).unwrap().unwrap()[0].success);
    exec("t-my", Some("shop"), "DROP TABLE IF EXISTS neximus_schema_history");
    assert_eq!(migrate::apply_pending(&my, &pdir, &cancel, &mut |_| {}).unwrap(), 1);
    assert!(migrate::applied(&my).unwrap().unwrap()[0].success);

    // a saved compare task, headless (data, applied)
    exec("t-my", Some("shop"), "UPDATE t_back SET name = 'Changed' WHERE id = 1");
    let task = Task { id: "x".into(), kind: "compare".into(), name: "sync back".into(), conn_id: "t-my".into(), config: CompareCfg { mode: "data".into(), source: my.clone(), target: my.clone(), table: "t_customers".into(), target_table: "t_back".into(), insert: true, update: true, delete: true, apply: true, ..Default::default() }.to_json(), ..Default::default() };
    diff::run_task(&task, &cancel, &mut |s| eprintln!("  task: {s}")).unwrap();
    assert_eq!(count("t-my", Some("shop"), "SELECT name FROM t_back WHERE id = 1"), "Ann");
    // and a saved transfer task
    let t2 = Task { id: "y".into(), kind: "transfer".into(), config: TransferCfg { mode: Mode::Truncate, ..cfg2.clone() }.to_json(), ..Default::default() };
    run_task(&t2, &cancel, &mut |s| eprintln!("  task: {s}")).unwrap();
    assert_eq!(count("t-lite", None, "SELECT count(*) FROM t_orders"), "4");

    // clean up what this test made
    exec("t-pg", Some("shop"), "DROP TABLE IF EXISTS t_orders, t_customers, t_extra, t_mig, neximus_schema_history");
    exec("t-my", Some("shop"), "DROP TABLE IF EXISTS t_back, t_mig, neximus_schema_history, t_orders, t_customers");
    for id in ["t-my", "t-pg", "t-lite"] {
        manager::disconnect(id);
    }
    let _ = crate::os::fs::remove_file(lite);
    let _ = crate::os::fs::remove_dir_all(&dir);
    let _ = crate::os::fs::remove_dir_all(&pdir);
}

/// The monitoring queries on the shared PostgreSQL and MariaDB: a blocking chain made by two sessions of this test,
/// and the waiting one cancelled (only sessions this test opened are killed).
#[test]
#[ignore]
fn sql_live_monitor() {
    use super::super::stats;
    if std::env::var("NX_T_LIVE").is_err() {
        return;
    }
    connect("t-mpg", Kind::Postgres, 55432, "nx", "", "shop", "");
    connect("t-mmy", Kind::Mysql, 53306, "nx", "nx", "shop", "");
    for (id, kind, create) in [("t-mpg", Kind::Postgres, "CREATE TABLE t_lock (id int PRIMARY KEY, x int)"), ("t-mmy", Kind::Mysql, "CREATE TABLE t_lock (id int PRIMARY KEY, x int) ENGINE=InnoDB")] {
        eprintln!("{id}");
        exec(id, Some("shop"), "DROP TABLE IF EXISTS t_lock");
        exec(id, Some("shop"), create);
        exec(id, Some("shop"), "INSERT INTO t_lock VALUES (1, 0)");
        let holder = manager::temp(id, Some("shop")).unwrap();
        let waiter = manager::temp(id, Some("shop")).unwrap();
        holder.exec(if kind == Kind::Mysql { "START TRANSACTION" } else { "BEGIN" }, &[]).unwrap();
        holder.exec("UPDATE t_lock SET x = 1 WHERE id = 1", &[]).unwrap();
        let w2 = waiter.clone();
        let blocked = std::thread::spawn(move || w2.exec("UPDATE t_lock SET x = 2 WHERE id = 1", &[]));
        std::thread::sleep(std::time::Duration::from_millis(800));
        let (live, c) = manager::main(id, Some("shop")).unwrap();
        let s = stats::snapshot(&c, live.kind, 5, true);
        let o = s.overview.clone().unwrap();
        eprintln!("  overview {o:?}");
        assert!(!o.version.is_empty() && o.uptime.is_some() && o.connections.unwrap_or(0.0) >= 2.0);
        assert!(o.cache_hit.is_some());
        let running = stats::shape_running(s.running.rows().expect("running"));
        let (hid, wid) = (holder.id().unwrap().to_string(), waiter.id().unwrap().to_string());
        assert!(running.iter().any(|r| r.id == wid && r.query.contains("x = 2")), "{running:?}");
        let blocks = stats::shape_locks(s.locks.rows().unwrap_or_else(|| panic!("locks {:?}", s.locks)));
        eprintln!("  chains {:?}", stats::chains(&blocks));
        assert!(blocks.iter().any(|b| b.waiting == wid && b.blocking == hid), "{blocks:?}");
        assert!(s.sessions.rows().is_some_and(|r| !r.rows.is_empty()));
        let tables = s.tables.rows().expect("tables");
        assert!(!tables.rows.is_empty());
        eprintln!("  indexes {:?}", match &s.indexes { stats::Part::Rows(r) => format!("{} rows", r.rows.len()), p => format!("{p:?}") });
        // cancel the waiting statement of this test's own session
        manager::kill_session(id, waiter.id().unwrap(), true).unwrap();
        let r = blocked.join().unwrap();
        assert!(r.is_err(), "the waiting update was cancelled");
        holder.exec("ROLLBACK", &[]).unwrap();
        holder.close();
        waiter.close();
        exec(id, Some("shop"), "DROP TABLE t_lock");
        manager::disconnect(id);
    }
    // SQLite: what exists, the rest "not available"
    let lite = "/tmp/nx-t-mon.db";
    let _ = crate::os::fs::remove_file(lite);
    connect("t-mlite", Kind::Sqlite, 0, "", "", "", lite);
    exec("t-mlite", None, "CREATE TABLE a (x int); CREATE INDEX a_x ON a (x)");
    let (_, c) = manager::main("t-mlite", None).unwrap();
    let s = stats::snapshot(&c, Kind::Sqlite, 5, true);
    assert!(s.overview.unwrap().version.starts_with("SQLite"));
    assert!(matches!(s.running, stats::Part::NotAvailable));
    eprintln!("  sqlite tables {:?}", s.tables);
    manager::disconnect("t-mlite");
    let _ = crate::os::fs::remove_file(lite);
}

/// The fake data generator on the shared MariaDB and PostgreSQL: a parent and a child table with a foreign key, an
/// ENUM / CHECK list, a unique email; 300 rows each, checked, then dropped.
#[test]
#[ignore]
fn sql_live_fake() {
    use super::super::fakegen::{self, Gen, Generator};
    if std::env::var("NX_T_LIVE").is_err() {
        return;
    }
    connect("t-fpg", Kind::Postgres, 55432, "nx", "", "shop", "");
    connect("t-fmy", Kind::Mysql, 53306, "nx", "nx", "shop", "");
    let setups: [(&str, Place, &[&str]); 2] = [
        ("t-fmy", Place { conn: "t-fmy".into(), db: Some("shop".into()), schema: None }, &[
            "DROP TABLE IF EXISTS t_fchild, t_fparent",
            "CREATE TABLE t_fparent (id INT AUTO_INCREMENT PRIMARY KEY, email VARCHAR(60) NOT NULL UNIQUE, kind ENUM('gold','silver') NOT NULL, status VARCHAR(10) CHECK (status IN ('new','old')), born DATE, score DECIMAL(5,2), active TINYINT(1), pic BLOB)",
            "CREATE TABLE t_fchild (id INT AUTO_INCREMENT PRIMARY KEY, parent_id INT NOT NULL, note TEXT, FOREIGN KEY (parent_id) REFERENCES t_fparent(id))",
        ]),
        ("t-fpg", Place { conn: "t-fpg".into(), db: Some("shop".into()), schema: Some("public".into()) }, &[
            "DROP TABLE IF EXISTS t_fchild, t_fparent",
            "CREATE TABLE t_fparent (id serial PRIMARY KEY, email varchar(60) NOT NULL UNIQUE, kind varchar(10) NOT NULL CHECK (kind IN ('gold','silver')), status text, born date, score numeric(5,2), active boolean, pic bytea, uid uuid, created timestamptz)",
            "CREATE TABLE t_fchild (id integer GENERATED ALWAYS AS IDENTITY PRIMARY KEY, parent_id integer NOT NULL REFERENCES t_fparent(id), note text)",
        ]),
    ];
    for (id, place, ddl) in setups {
        eprintln!("{id}");
        for s in ddl {
            exec(id, Some("shop"), s);
        }
        let live = manager::live(id).unwrap();
        let d = live.dialect();
        for (table, rows) in [("t_fparent", 300u64), ("t_fchild", 300)] {
            let ctx = place.ctx(table);
            let c = manager::temp(id, Some("shop")).unwrap();
            let plan = fakegen::plan(&c, d, &ctx, 1000).unwrap();
            for col in &plan.cols {
                eprintln!("  {table}.{} {} {}", col.name, col.gen.kind(), col.gen.params());
            }
            if table == "t_fparent" {
                assert_eq!(plan.cols[0].gen, Gen::Skip);
                assert_eq!(plan.cols[1].gen, Gen::Email);
                assert_eq!(plan.cols[2].gen, Gen::Enum(vec!["gold".into(), "silver".into()]));
                if id == "t-fmy" {
                    assert_eq!(plan.cols[3].gen, Gen::Enum(vec!["new".into(), "old".into()]));
                }
            } else {
                assert!(matches!(plan.cols[1].gen, Gen::Pick(ref v) if v.len() == 350));
            }
            let mut g = Generator::new(plan.cols.clone(), &plan.unique, 99);
            fakegen::load_existing(&c, d, &ctx, &mut g, 1000).unwrap();
            let n = fakegen::insert(&c, d, &ctx, &mut g, rows, 128, &AtomicBool::new(false), &mut |_| {}).unwrap();
            assert_eq!(n, rows);
            // a second run of the same seed keeps the emails unique against the existing rows
            if table == "t_fparent" {
                let mut g = Generator::new(plan.cols.clone(), &plan.unique, 99);
                fakegen::load_existing(&c, d, &ctx, &mut g, 1000).unwrap();
                fakegen::insert(&c, d, &ctx, &mut g, 50, 50, &AtomicBool::new(false), &mut |_| {}).unwrap();
            }
            c.close();
        }
        assert_eq!(count(id, Some("shop"), "SELECT count(*) FROM t_fparent"), "350");
        assert_eq!(count(id, Some("shop"), "SELECT count(DISTINCT email) FROM t_fparent"), "350");
        assert_eq!(count(id, Some("shop"), "SELECT count(*) FROM t_fchild c JOIN t_fparent p ON p.id = c.parent_id"), "300");
        exec(id, Some("shop"), "DROP TABLE t_fchild");
        exec(id, Some("shop"), "DROP TABLE t_fparent");
        manager::disconnect(id);
    }
}
