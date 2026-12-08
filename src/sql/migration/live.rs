//! Live checks of whole-database migrations against throw-away servers: MySQL on 127.0.0.1:53316 and
//! PostgreSQL on 127.0.0.1:55442 (containers nxtest-mig-*), SQLite files in the temp folder. Ignored unless asked:
//! NX_T_LIVE=1 cargo test sql_live_migration -- --ignored --test-threads=1
//! (ports and passwords: NX_MIG_MY_PORT, NX_MIG_PG_PORT, user / password nx / nx).
use super::super::copy::Place;
use super::super::records::ConnRec;
use super::*;
use std::sync::atomic::AtomicBool;

fn port(var: &str, def: u16) -> u16 {
    std::env::var(var).ok().and_then(|v| v.parse().ok()).unwrap_or(def)
}

fn connect(id: &str, kind: Kind, port: u16, db: &str, file: &str) {
    manager::disconnect(id);
    let rec = ConnRec { id: id.into(), kind: Some(kind), name: id.into(), host: "127.0.0.1".into(), port: Some(port), user: "nx".into(), database: db.into(), file: file.into(), ssl: "off".into(), create_if_missing: true, auto_reconnect: true, ..Default::default() };
    manager::connect(&rec, &manager::Opening { password: "nx".into(), ..Default::default() }).unwrap_or_else(|e| panic!("connect {id}: {}", e.message));
}

fn exec(id: &str, db: Option<&str>, sql: &str) {
    let c = manager::temp(id, db).unwrap();
    c.exec(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {}", e.message));
    c.close();
}

fn try_exec(id: &str, db: Option<&str>, sql: &str) {
    if let Ok(c) = manager::temp(id, db) {
        let _ = c.exec(sql, &[]);
        c.close();
    }
}

fn one(id: &str, db: Option<&str>, sql: &str) -> String {
    let c = manager::temp(id, db).unwrap();
    let r = c.exec(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {}", e.message)).text(0, 0);
    c.close();
    r
}

fn log(e: run::MEv) {
    if let run::MEv::Log(s) = e {
        eprintln!("  {s}");
    }
}

fn status_of<'a>(rep: &'a run::Report, kind: &str, name: &str) -> Option<&'a Item> {
    rep.items.iter().find(|i| i.kind == kind && i.name == name)
}

fn show(rep: &run::Report) {
    eprintln!("{}", rep.summary_line());
    for i in &rep.items {
        eprintln!("  [{}] {}{}{}", i.status.label(), i.label(), if i.error.is_empty() { String::new() } else { format!(" — {}", i.error) }, if i.notes.is_empty() { String::new() } else { format!(" ({})", i.notes.join("; ")) });
    }
    for v in &rep.verify {
        eprintln!("  {}", v.line());
    }
}

const MY_SCHEMA: &[&str] = &[
    "DROP DATABASE IF EXISTS mig_src",
    "CREATE DATABASE mig_src CHARACTER SET utf8mb4",
    "CREATE TABLE mig_src.customers (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(80) NOT NULL, email VARCHAR(120), active TINYINT(1) NOT NULL DEFAULT 1, balance DECIMAL(12,2) DEFAULT 0.00, born DATE, created DATETIME DEFAULT CURRENT_TIMESTAMP, updated_at DATETIME(3) NULL, rating FLOAT, note TEXT, pic BLOB, UNIQUE KEY uq_email (email), KEY by_name (name), CONSTRAINT balance_ok CHECK (balance > -1000))",
    "CREATE TABLE mig_src.orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT NOT NULL, total DECIMAL(10,2) NOT NULL, paid TINYINT(1) NOT NULL DEFAULT 0, placed_at DATETIME NOT NULL, KEY by_customer (customer_id), CONSTRAINT fk_orders_customer FOREIGN KEY (customer_id) REFERENCES customers(id) ON DELETE CASCADE)",
    "CREATE TABLE mig_src.order_log (id BIGINT AUTO_INCREMENT PRIMARY KEY, order_id INT NOT NULL, what VARCHAR(40) NOT NULL)",
    "INSERT INTO mig_src.customers (name, email, active, balance, born, created, updated_at, rating, note, pic) VALUES ('Ann', 'ann@x.io', 1, 10.50, '1990-01-02', '2026-01-02 03:04:05', '2026-01-02 03:04:05.250', 4.5, 'it''s \\\\ fine', X'00FF10'), ('Bob', NULL, 0, -3, NULL, '2026-02-03 04:05:06', NULL, NULL, NULL, NULL), ('Cé ünï ✓', 'c@x.io', 1, 0, '2000-12-31', '2026-03-04 05:06:07', '2026-03-04 05:06:07.000', 0.1, '日本語 🙂', NULL)",
    "INSERT INTO mig_src.orders (customer_id, total, paid, placed_at) VALUES (1, 9.50, 1, '2026-01-05 10:00:00'), (1, 1.00, 0, '2026-01-06 11:00:00'), (2, 100.25, 1, '2026-02-01 12:00:00'), (3, 0, 0, '2026-03-05 13:00:00')",
    "CREATE VIEW mig_src.v_paid AS SELECT o.id, o.total, c.name FROM mig_src.orders o JOIN mig_src.customers c ON c.id = o.customer_id WHERE o.paid = 1",
    "CREATE VIEW mig_src.v_paid_big AS SELECT id, total FROM mig_src.v_paid WHERE total > 5",
    "CREATE TRIGGER mig_src.trg_order_log AFTER INSERT ON mig_src.orders FOR EACH ROW INSERT INTO mig_src.order_log (order_id, what) VALUES (NEW.id, 'created')",
    "CREATE FUNCTION mig_src.f_double(x INT) RETURNS INT DETERMINISTIC RETURN x * 2",
];

fn my_place(db: &str) -> Place {
    Place { conn: "mig-my".into(), db: Some(db.into()), schema: None }
}

fn pg_place(db: &str) -> Place {
    Place { conn: "mig-pg".into(), db: Some(db.into()), schema: Some("public".into()) }
}

fn setup_servers() -> bool {
    if std::env::var("NX_T_LIVE").is_err() {
        return false;
    }
    connect("mig-my", Kind::Mysql, port("NX_MIG_MY_PORT", 53316), "shop", "");
    connect("mig-pg", Kind::Postgres, port("NX_MIG_PG_PORT", 55442), "shop", "");
    true
}

fn fresh_pg_db(db: &str) {
    manager::drop_database_clients("mig-pg", db);
    try_exec("mig-pg", Some("shop"), &format!("DROP DATABASE IF EXISTS {db} WITH (FORCE)"));
}

#[test]
#[ignore]
fn sql_live_migration_mysql_to_postgres() {
    if !setup_servers() {
        return;
    }
    for s in MY_SCHEMA {
        exec("mig-my", None, s);
    }
    fresh_pg_db("mig_to");
    let cancel = AtomicBool::new(false);
    let cfg = MigrationCfg { source: my_place("mig_src"), target: pg_place("mig_to"), new_database: true, batch: 2, ..Default::default() };

    // the plan
    let p = plan::plan(&cfg, &cancel, &mut |_| {}).expect("plan");
    assert!(!p.target_exists);
    assert_eq!(p.tables.len(), 3);
    assert!(p.items.iter().any(|i| i.kind == "trigger" && i.status == Status::NotConverted));

    // a dry run leaves nothing behind
    let dry = run::migrate(&cfg, true, &cancel, &mut log).expect("dry run");
    show(&dry);
    assert!(dry.ok, "{:?}", dry.error);
    assert!(dry.dry_place.contains("nx_dryrun_"), "{}", dry.dry_place);
    let dbs = manager::databases("mig-pg").unwrap();
    assert!(!dbs.iter().any(|d| d.name.starts_with("nx_dryrun_")), "the dry-run database is still there");
    assert!(!dbs.iter().any(|d| d.name == "mig_to"));

    // the real run, into a new database
    let rep = run::migrate(&cfg, false, &cancel, &mut log).expect("migrate");
    show(&rep);
    assert!(rep.ok, "{:?}", rep.error);
    assert_eq!(rep.tables.iter().map(|t| t.rows).sum::<u64>(), 3 + 4);
    assert!(rep.verify.iter().all(|v| v.equal), "verification");
    assert!(matches!(status_of(&rep, "view", "v_paid").map(|i| i.status), Some(Status::Created | Status::Notes)));
    assert!(matches!(status_of(&rep, "view", "v_paid_big").map(|i| i.status), Some(Status::Created | Status::Notes)), "a view of a view");
    assert_eq!(status_of(&rep, "trigger", "trg_order_log").map(|i| i.status), Some(Status::NotConverted));
    assert!(matches!(status_of(&rep, "index", "by_name").map(|i| i.status), Some(Status::Created)));
    assert!(matches!(status_of(&rep, "foreign key", "fk_orders_customer").map(|i| i.status), Some(Status::Created)));
    let db = Some("mig_to");
    assert_eq!(one("mig-pg", db, "SELECT count(*) FROM v_paid"), "2");
    assert_eq!(one("mig-pg", db, "SELECT note FROM customers WHERE id = 1"), "it's \\ fine");
    assert_eq!(one("mig-pg", db, "SELECT name FROM customers WHERE id = 3"), "Cé ünï ✓");
    assert_eq!(one("mig-pg", db, "SELECT note FROM customers WHERE id = 3"), "日本語 🙂");
    assert_eq!(one("mig-pg", db, "SELECT encode(pic, 'hex') FROM customers WHERE id = 1"), "00ff10");
    assert_eq!(one("mig-pg", db, "SELECT active::text FROM customers WHERE id = 2"), "false");
    assert_eq!(one("mig-pg", db, "SELECT balance::text FROM customers WHERE id = 1"), "10.50");
    assert_eq!(one("mig-pg", db, "SELECT count(*) FROM customers WHERE email IS NULL AND born IS NULL"), "1");
    assert_eq!(one("mig-pg", db, "SELECT count(*) FROM pg_constraint WHERE conname = 'fk_orders_customer'"), "1");
    assert_eq!(one("mig-pg", db, "SELECT count(*) FROM pg_indexes WHERE indexname = 'by_name'"), "1");
    // the identity goes on after the copied ids
    exec("mig-pg", db, "INSERT INTO customers (name) VALUES ('Dee')");
    assert_eq!(one("mig-pg", db, "SELECT max(id) FROM customers"), "4");
    exec("mig-pg", db, "DELETE FROM customers WHERE id = 4");
    // the foreign key works
    exec("mig-pg", db, "DELETE FROM customers WHERE id = 2");
    assert_eq!(one("mig-pg", db, "SELECT count(*) FROM orders WHERE customer_id = 2"), "0");

    // verification on its own sees a difference
    let checks = verify::verify(&verify::VerifyCfg { source: cfg.source.clone(), target: cfg.target.clone(), tables: Vec::new(), samples: 5 }, &cancel, &mut |_| {}).unwrap();
    let c = checks.iter().find(|c| c.table == "customers").unwrap();
    assert!(!c.equal && c.only_source == 1 && c.samples.iter().any(|s| s == "id=2 only on the source"), "{c:?}");

    // the export of what needs a hand
    let text = export_not_converted(&rep.items, "MySQL", "PostgreSQL");
    assert!(text.contains("trg_order_log") && text.contains("CREATE"));

    // rollback drops the database it created
    run::rollback(&rep.id, false, &mut |s| eprintln!("  {s}")).expect("rollback");
    assert!(!manager::databases("mig-pg").unwrap().iter().any(|d| d.name == "mig_to"));
    assert!(run::rollback(&rep.id, false, &mut |_| {}).is_err(), "twice");
    run::delete_report(&rep.id);
    run::delete_report(&dry.id);
}

#[test]
#[ignore]
fn sql_live_migration_postgres_to_mysql() {
    if !setup_servers() {
        return;
    }
    fresh_pg_db("mig_pgsrc");
    exec("mig-pg", Some("shop"), "CREATE DATABASE mig_pgsrc");
    let db = Some("mig_pgsrc");
    for s in [
        "CREATE TABLE authors (id SERIAL PRIMARY KEY, name TEXT NOT NULL, bio VARCHAR(200), active BOOLEAN NOT NULL DEFAULT TRUE, born DATE, joined TIMESTAMPTZ NOT NULL DEFAULT now(), score NUMERIC(8,3), weight DOUBLE PRECISION, data JSONB, avatar BYTEA)",
        "CREATE TABLE books (id INTEGER GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, author_id INTEGER NOT NULL REFERENCES authors(id) ON DELETE CASCADE, title VARCHAR(150) NOT NULL, price NUMERIC(10,2) CHECK (price >= 0), published DATE)",
        "CREATE INDEX books_by_title ON books (title)",
        "CREATE UNIQUE INDEX authors_name ON authors (bio)",
        "CREATE SEQUENCE invoice_no START 1000",
        "SELECT nextval('invoice_no')",
        "INSERT INTO authors (name, bio, active, born, joined, score, weight, data, avatar) VALUES ('Ana', 'short', TRUE, '1980-05-06', '2026-01-02 03:04:05+02', 1.500, 72.25, '{\"b\": 1, \"a\": [1, 2]}', '\\x0001ff'), ('Ben', NULL, FALSE, NULL, '2026-02-03 00:00:00+00', NULL, NULL, NULL, NULL), ('Çağ ✓', 'ünï', TRUE, '1999-12-31', '2026-03-04 23:59:59.5+00', -2.25, 0.1, '[]', NULL)",
        "INSERT INTO books (author_id, title, price, published) VALUES (1, 'One', 10.00, '2020-01-01'), (1, 'Two', 0, NULL), (3, 'Drei 日本', 99.99, '2024-02-29')",
        "CREATE VIEW cheap_books AS SELECT b.id, b.title, a.name FROM books b JOIN authors a ON a.id = b.author_id WHERE b.price < 50",
        "CREATE FUNCTION add_one(x integer) RETURNS integer LANGUAGE sql AS $$ SELECT x + 1 $$",
        "CREATE FUNCTION touch() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.title := trim(NEW.title); RETURN NEW; END $$",
        "CREATE TRIGGER books_touch BEFORE INSERT ON books FOR EACH ROW EXECUTE FUNCTION touch()",
    ] {
        exec("mig-pg", db, s);
    }
    try_exec("mig-my", None, "DROP DATABASE IF EXISTS mig_from_pg");
    let cancel = AtomicBool::new(false);
    let cfg = MigrationCfg { source: pg_place("mig_pgsrc"), target: my_place("mig_from_pg"), new_database: true, ..Default::default() };
    let rep = run::migrate(&cfg, false, &cancel, &mut log).expect("migrate");
    show(&rep);
    assert!(rep.ok, "{:?}", rep.error);
    assert!(rep.verify.iter().all(|v| v.equal), "verification");
    assert_eq!(status_of(&rep, "sequence", "invoice_no").map(|i| i.status), Some(Status::NotConverted));
    assert_eq!(status_of(&rep, "trigger", "books_touch").map(|i| i.status), Some(Status::NotConverted));
    assert!(matches!(status_of(&rep, "view", "cheap_books").map(|i| i.status), Some(Status::Created | Status::Notes)));
    assert!(matches!(status_of(&rep, "index", "books_by_title").map(|i| i.status), Some(Status::Created | Status::Notes)));
    let m = Some("mig_from_pg");
    assert_eq!(one("mig-my", m, "SELECT count(*) FROM cheap_books"), "2");
    assert_eq!(one("mig-my", m, "SELECT name FROM authors WHERE id = 3"), "Çağ ✓");
    assert_eq!(one("mig-my", m, "SELECT title FROM books WHERE id = 3"), "Drei 日本");
    assert_eq!(one("mig-my", m, "SELECT HEX(avatar) FROM authors WHERE id = 1"), "0001FF");
    assert_eq!(one("mig-my", m, "SELECT active FROM authors WHERE id = 2"), "0");
    assert_eq!(one("mig-my", m, "SELECT joined FROM authors WHERE id = 1"), "2026-01-02 01:04:05.000000");
    assert_eq!(one("mig-my", m, "SELECT joined FROM authors WHERE id = 3"), "2026-03-04 23:59:59.500000", "the fraction of a second is kept");
    assert_eq!(one("mig-my", m, "SELECT count(*) FROM information_schema.REFERENTIAL_CONSTRAINTS WHERE CONSTRAINT_SCHEMA = 'mig_from_pg'"), "1");
    exec("mig-my", m, "INSERT INTO books (author_id, title) VALUES (2, 'New')");
    assert_eq!(one("mig-my", m, "SELECT max(id) FROM books"), "4");
    // into an existing, non-empty target: backup taken, clash refused, then replaced and rolled back
    let again = MigrationCfg { new_database: false, ..cfg.clone() };
    let r = run::migrate(&again, false, &cancel, &mut log).expect("report");
    assert!(!r.ok && r.error.as_deref().unwrap_or("").contains("same name"), "{:?}", r.error);
    assert!(r.journal.backup.is_none() && r.journal.created.is_empty(), "nothing written, not even a backup");
    let replace = MigrationCfg { replace_existing: true, objects: Objects { views: false, ..Objects::default() }, ..again.clone() };
    exec("mig-my", m, "CREATE TABLE keep_me (x INT)");
    exec("mig-my", m, "DROP VIEW cheap_books");
    let r2 = run::migrate(&replace, false, &cancel, &mut log).expect("replace");
    show(&r2);
    assert!(r2.ok, "{:?}", r2.error);
    assert_eq!(r2.journal.replaced.len(), 2);
    assert_eq!(one("mig-my", m, "SELECT count(*) FROM books"), "3");
    run::rollback(&r2.id, true, &mut |s| eprintln!("  {s}")).expect("rollback from the backup");
    assert_eq!(one("mig-my", m, "SELECT count(*) FROM books"), "4", "the state before the replace (with the row added)");
    assert_eq!(one("mig-my", m, "SELECT count(*) FROM keep_me"), "0");
    for id in [&rep.id, &r.id, &r2.id] {
        run::delete_report(id);
    }
    let _ = run::drop_database("mig-my", "mig_from_pg");
}

#[test]
#[ignore]
fn sql_live_migration_sqlite_to_postgres_and_catch_up() {
    if !setup_servers() {
        return;
    }
    let file = std::env::temp_dir().join("nx-mig-src.db");
    let _ = crate::os::fs::remove_file(&file);
    connect("mig-lite", Kind::Sqlite, 0, "", &file.to_string_lossy());
    for s in [
        "PRAGMA foreign_keys = ON",
        "CREATE TABLE teams (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL UNIQUE, founded DATE, budget NUMERIC(12,2))",
        "CREATE TABLE players (id INTEGER PRIMARY KEY AUTOINCREMENT, team_id INTEGER REFERENCES teams(id) ON DELETE SET NULL, name VARCHAR(60) NOT NULL, active BOOLEAN NOT NULL DEFAULT 1, height REAL, updated_at DATETIME NOT NULL DEFAULT CURRENT_TIMESTAMP)",
        "CREATE INDEX players_by_team ON players (team_id, name)",
        "CREATE TABLE audit (id INTEGER PRIMARY KEY, msg TEXT)",
        "INSERT INTO teams (name, founded, budget) VALUES ('Reds', '1901-04-05', 1000000.50), ('Blues ✓', NULL, NULL)",
        "INSERT INTO players (team_id, name, active, height, updated_at) VALUES (1, 'Zoë', 1, 1.82, '2026-01-01 10:00:00'), (1, 'Ödön', 0, NULL, '2026-01-01 10:00:00'), (NULL, 'Free', 1, 1.7, '2026-01-01 10:00:00')",
        "CREATE VIEW active_players AS SELECT p.name, t.name AS team FROM players p LEFT JOIN teams t ON t.id = p.team_id WHERE p.active = 1",
        "CREATE TRIGGER players_audit AFTER INSERT ON players BEGIN INSERT INTO audit (msg) VALUES ('new ' || NEW.name); END",
    ] {
        exec("mig-lite", None, s);
    }
    fresh_pg_db("mig_lite");
    let cancel = AtomicBool::new(false);
    let cfg = MigrationCfg {
        source: Place { conn: "mig-lite".into(), db: None, schema: None },
        target: pg_place("mig_lite"),
        new_database: true,
        catchup: vec![CatchUp { table: "players".into(), column: "updated_at".into() }],
        ..Default::default()
    };
    let rep = run::migrate(&cfg, false, &cancel, &mut log).expect("migrate");
    show(&rep);
    assert!(rep.ok, "{:?}", rep.error);
    assert!(rep.verify.iter().all(|v| v.equal), "verification");
    assert!(matches!(status_of(&rep, "view", "active_players").map(|i| i.status), Some(Status::Created | Status::Notes)));
    assert_eq!(status_of(&rep, "trigger", "players_audit").map(|i| i.status), Some(Status::NotConverted));
    let db = Some("mig_lite");
    assert_eq!(one("mig-pg", db, "SELECT count(*) FROM active_players"), "2");
    assert_eq!(one("mig-pg", db, "SELECT name FROM teams WHERE id = 2"), "Blues ✓");
    assert_eq!(one("mig-pg", db, "SELECT count(*) FROM pg_constraint WHERE contype = 'f'"), "1");

    // minimal downtime: new rows (by key) and changed rows (by updated_at)
    exec("mig-lite", None, "INSERT INTO teams (name) VALUES ('Greens')");
    exec("mig-lite", None, "UPDATE players SET name = 'Zoë B.', updated_at = '2026-06-01 09:00:00' WHERE id = 1");
    exec("mig-lite", None, "INSERT INTO players (team_id, name, updated_at) VALUES (3, 'Neu', '2026-06-01 09:30:00')");
    let lag = catchup::lag(&cfg, &cancel).unwrap();
    eprintln!("{lag:?}");
    assert_eq!(lag.iter().find(|l| l.table == "teams").unwrap().lag, 1);
    assert_eq!(lag.iter().find(|l| l.table == "players").unwrap().lag, 2);
    let after = catchup::catch_up(&cfg, &cancel, &mut log).unwrap();
    eprintln!("{after:?}");
    assert!(after.iter().all(|l| l.lag == 0 && l.error.is_none()), "{after:?}");
    assert_eq!(one("mig-pg", db, "SELECT name FROM players WHERE id = 1"), "Zoë B.");
    assert_eq!(one("mig-pg", db, "SELECT count(*) FROM players"), "4");
    // the cutover: nothing left, every table equal (SQLite cannot be made read-only)
    assert!(catchup::cutover(&cfg, true, &cancel, &mut log).is_err());
    exec("mig-lite", None, "INSERT INTO audit (id, msg) VALUES (100, 'late')");
    let cut = catchup::cutover(&cfg, false, &cancel, &mut log).unwrap();
    eprintln!("{}", cut.message);
    assert!(cut.ready, "{}", cut.message);
    exec("mig-pg", db, "INSERT INTO players (name) VALUES ('After')");
    assert_eq!(one("mig-pg", db, "SELECT max(id) FROM players"), "5");
    catchup::clear_marks(&cfg);
    run::rollback(&rep.id, false, &mut |_| {}).unwrap();
    run::delete_report(&rep.id);
    manager::disconnect("mig-lite");
    let _ = crate::os::fs::remove_file(&file);
}

#[test]
#[ignore]
fn sql_live_migration_mysql_to_sqlite_dry_run_and_rollback() {
    if !setup_servers() {
        return;
    }
    for s in MY_SCHEMA {
        exec("mig-my", None, s);
    }
    let file = std::env::temp_dir().join("nx-mig-target.db");
    let _ = crate::os::fs::remove_file(&file);
    connect("mig-lite2", Kind::Sqlite, 0, "", &file.to_string_lossy());
    exec("mig-lite2", None, "CREATE TABLE existing (x INTEGER)");
    let cancel = AtomicBool::new(false);
    let cfg = MigrationCfg { source: my_place("mig_src"), target: Place { conn: "mig-lite2".into(), db: None, schema: None }, ..Default::default() };
    let dry = run::migrate(&cfg, true, &cancel, &mut log).unwrap();
    show(&dry);
    assert!(dry.ok, "{:?}", dry.error);
    assert!(dry.dry_place.contains("SQLite file"));
    assert_eq!(one("mig-lite2", None, "SELECT count(*) FROM sqlite_master WHERE type = 'table'"), "1", "the dry run wrote nothing here");
    let rep = run::migrate(&cfg, false, &cancel, &mut log).unwrap();
    show(&rep);
    assert!(rep.ok, "{:?}", rep.error);
    assert!(rep.journal.backup.is_some());
    assert_eq!(status_of(&rep, "foreign key", "fk_orders_customer").map(|i| i.status), Some(Status::Notes));
    assert_eq!(status_of(&rep, "check", "balance_ok").map(|i| i.status), Some(Status::NotConverted));
    assert!(rep.verify.iter().all(|v| v.equal));
    assert_eq!(one("mig-lite2", None, "SELECT count(*) FROM v_paid"), "2");
    run::rollback(&rep.id, false, &mut |s| eprintln!("  {s}")).unwrap();
    assert_eq!(one("mig-lite2", None, "SELECT group_concat(name) FROM sqlite_master WHERE type IN ('table', 'view', 'index', 'trigger') AND name NOT LIKE 'sqlite_%'"), "existing");
    run::delete_report(&rep.id);
    run::delete_report(&dry.id);
    manager::disconnect("mig-lite2");
    let _ = crate::os::fs::remove_file(&file);
}

/// SQL Server (container nxtest-mig-mssql on 127.0.0.1:51433, sa / NX_MIG_MS_PASSWORD): MySQL -> SQL Server and
/// back to PostgreSQL. Skipped when NX_MIG_MS_PORT is not set.
#[test]
#[ignore]
fn sql_live_migration_mysql_to_mssql() {
    if !setup_servers() {
        return;
    }
    let Some(ms_port) = std::env::var("NX_MIG_MS_PORT").ok().and_then(|p| p.parse::<u16>().ok()) else { return };
    manager::disconnect("mig-ms");
    let rec = ConnRec { id: "mig-ms".into(), kind: Some(Kind::Mssql), name: "mig-ms".into(), host: "127.0.0.1".into(), port: Some(ms_port), user: "sa".into(), database: "master".into(), ssl: "off".into(), auto_reconnect: true, ..Default::default() };
    let pw = std::env::var("NX_MIG_MS_PASSWORD").unwrap_or_else(|_| "Nx_test_Pass1".into());
    manager::connect(&rec, &manager::Opening { password: pw, ..Default::default() }).unwrap_or_else(|e| panic!("connect mssql: {}", e.message));
    for s in MY_SCHEMA {
        exec("mig-my", None, s);
    }
    let _ = run::drop_database("mig-ms", "mig_ms");
    let cancel = AtomicBool::new(false);
    let ms = Place { conn: "mig-ms".into(), db: Some("mig_ms".into()), schema: Some("dbo".into()) };
    let cfg = MigrationCfg { source: my_place("mig_src"), target: ms.clone(), new_database: true, ..Default::default() };
    let dry = run::migrate(&cfg, true, &cancel, &mut log).expect("dry run");
    show(&dry);
    assert!(dry.ok, "{:?}", dry.error);
    assert!(!manager::databases("mig-ms").unwrap().iter().any(|d| d.name.starts_with("nx_dryrun_")));
    let rep = run::migrate(&cfg, false, &cancel, &mut log).expect("migrate");
    show(&rep);
    assert!(rep.ok, "{:?}", rep.error);
    assert!(rep.verify.iter().all(|v| v.equal), "verification");
    assert!(matches!(status_of(&rep, "view", "v_paid").map(|i| i.status), Some(Status::Created | Status::Notes)));
    assert!(matches!(status_of(&rep, "foreign key", "fk_orders_customer").map(|i| i.status), Some(Status::Created)));
    let db = Some("mig_ms");
    assert_eq!(one("mig-ms", db, "SELECT name FROM customers WHERE id = 3"), "Cé ünï ✓");
    assert_eq!(one("mig-ms", db, "SELECT COUNT(*) FROM v_paid"), "2");
    exec("mig-ms", db, "INSERT INTO customers (name) VALUES ('Dee')");
    assert_eq!(one("mig-ms", db, "SELECT MAX(id) FROM customers"), "4", "the identity goes on after the copied ids");
    exec("mig-ms", db, "DELETE FROM customers WHERE id = 4");
    // and from SQL Server on to PostgreSQL
    fresh_pg_db("mig_from_ms");
    let back = MigrationCfg { source: ms.clone(), target: pg_place("mig_from_ms"), new_database: true, ..Default::default() };
    let r2 = run::migrate(&back, false, &cancel, &mut log).expect("mssql -> pg");
    show(&r2);
    assert!(r2.ok, "{:?}", r2.error);
    assert!(r2.verify.iter().all(|v| v.equal), "verification");
    assert_eq!(one("mig-pg", Some("mig_from_ms"), "SELECT note FROM customers WHERE id = 3"), "日本語 🙂");
    run::rollback(&r2.id, false, &mut |_| {}).unwrap();
    run::rollback(&rep.id, false, &mut |_| {}).unwrap();
    assert!(!manager::databases("mig-ms").unwrap().iter().any(|d| d.name == "mig_ms"));
    for id in [&dry.id, &rep.id, &r2.id] {
        run::delete_report(id);
    }
    manager::disconnect("mig-ms");
}
