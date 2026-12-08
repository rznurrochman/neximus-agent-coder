//! Round trips against real databases (ignored by default; the shared test servers of the SQL phase 2):
//!   cargo test sql_backup_live -- --ignored --test-threads=1
//! It makes bk_* databases, dumps them, restores into new bk_* databases, compares the rows, drops everything.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::*;
use crate::os::process::Command;

const OUT: &str = "/tmp/nx-ports/sql-testsrv/bk/out";

fn sh(program: &str, args: &[&str], input: &str) -> String {
    let mut c = Command::new(program).args(args).env("MYSQL_PWD", "nx").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("spawn");
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let o = c.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{program} failed: {err}");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn psql(db: &str, sql: &str) -> String {
    sh("psql", &["-h", "127.0.0.1", "-p", "55432", "-U", "nx", "-d", db, "-v", "ON_ERROR_STOP=1", "-Atq"], sql)
}

fn maria(db: &str, sql: &str) -> String {
    let mut args = vec!["-h", "127.0.0.1", "-P", "53306", "-unx", "--protocol=TCP", "-N", "-B"];
    if !db.is_empty() {
        args.push(db);
    }
    sh("mariadb", &args, sql)
}

fn connect(kind: Kind, db: &str, file: &str) -> String {
    let rec = records::ConnRec {
        id: format!("bk-live-{}-{}", kind.as_str(), records::uuid()),
        kind: Some(kind),
        name: format!("bk {}", kind.as_str()),
        file: file.into(),
        host: "127.0.0.1".into(),
        port: Some(if kind == Kind::Postgres { 55432 } else { 53306 }),
        user: "nx".into(),
        database: db.into(),
        ssl: "off".into(),
        save_password: true,
        ..Default::default()
    };
    let password = if kind == Kind::Mysql { "nx" } else { "" };
    manager::connect(&rec, &manager::Opening { password: password.into(), ..Default::default() }).expect("connect");
    rec.id
}

fn backup(conn: &str, opts: &BackupOpts) -> Vec<String> {
    let job = register_job(conn, "backup", &opts.db, "test", None);
    let r = run_backup(conn, opts, &job);
    finish_job(&job, &r);
    let log = super::job(&job.id).map(|j| j.log).unwrap_or_default();
    eprintln!("--- backup log\n{log}");
    r.unwrap_or_else(|e| panic!("backup failed: {}\n{log}", e.message))
}

fn restore(conn: &str, req: &RestoreReq) -> String {
    let job = register_job(conn, "restore", &req.target_db, "test", None);
    let r = run_restore(conn, req, &job).map(|_| Vec::new());
    finish_job(&job, &r);
    let log = super::job(&job.id).map(|j| j.log).unwrap_or_default();
    eprintln!("--- restore log\n{log}");
    if let Err(e) = r {
        panic!("restore failed: {}\n{log}", e.message);
    }
    log
}

fn local(dir: &str) -> Dest {
    Dest { kind: "local".into(), dir: dir.into(), ..Default::default() }
}

#[test]
#[ignore]
fn sql_backup_live_sqlite() {
    let _ = crate::os::fs::create_dir_all(OUT);
    let src = "/tmp/nx-bk-src.db";
    let _ = crate::os::fs::remove_file(src);
    let db = rusqlite::Connection::open(src).unwrap();
    db.execute_batch(
        "CREATE TABLE customers (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT NOT NULL, data BLOB, meta TEXT, born DATE, score REAL);
         CREATE TABLE orders (id INTEGER PRIMARY KEY, customer_id INTEGER REFERENCES customers(id), total NUMERIC, at DATETIME, note TEXT);
         CREATE INDEX orders_c ON orders (customer_id);
         CREATE TABLE audit (n INTEGER, what TEXT);
         CREATE VIEW v1 AS SELECT * FROM orders WHERE total > 10;
         CREATE VIEW v0 AS SELECT count(*) AS n FROM v1;
         CREATE TRIGGER t_audit AFTER INSERT ON orders BEGIN INSERT INTO audit VALUES (NEW.id, 'order'); END;
         INSERT INTO customers (name, data, meta, born, score) VALUES ('Ann ''quote''', x'00ff10', '{\"a\": [1, 2]}', '1990-01-02', 1.5), ('Bob; semi', NULL, NULL, NULL, -0.25), ('Ünïcode 漢字', x'', 'line\nbreak', '2000-12-31', 1e300);
         INSERT INTO orders (customer_id, total, at, note) VALUES (1, 150.5, '2026-01-02 03:04:05', 'x'), (2, 20, NULL, 'a;b'), (3, 7, NULL, NULL);
         DELETE FROM customers WHERE id = 99;",
    )
    .unwrap();
    let rows: i64 = db.query_row("SELECT count(*) FROM audit", [], |r| r.get(0)).unwrap();
    assert_eq!(rows, 3);
    drop(db);
    let conn = connect(Kind::Sqlite, "", src);
    for (layout, compression, pass) in [("file", "gzip", "pw"), ("folder", "none", ""), ("tar", "zstd", "")] {
        let opts = BackupOpts { layout: layout.into(), compression: compression.into(), passphrase: pass.into(), dest: local(OUT), name: format!("bk-sqlite-{layout}"), ..Default::default() };
        let out = backup(&conn, &opts);
        let path = out[0].clone();
        let (pv, sum, layers) = super::preview(&Source { kind: "local".into(), path: path.clone(), ..Default::default() }, pass).unwrap();
        eprintln!("preview: {layers}\n{}", restore::describe(&pv));
        assert_eq!(sum, Some(true));
        assert!(pv.native && pv.complete);
        assert_eq!(pv.tables.iter().find(|(k, _)| k == "customers").and_then(|t| t.1), Some(3));
        let dst = format!("/tmp/nx-bk-dst-{layout}.db");
        let _ = crate::os::fs::remove_file(&dst);
        restore(&conn, &RestoreReq { source: Source { kind: "local".into(), path: path.clone(), ..Default::default() }, engine: "auto".into(), target: "new".into(), target_db: dst.clone(), transaction: true, passphrase: pass.into(), ..Default::default() });
        let a = rusqlite::Connection::open(src).unwrap();
        let b = rusqlite::Connection::open(&dst).unwrap();
        for q in ["SELECT group_concat(id || '|' || name || '|' || hex(data) || '|' || quote(meta) || '|' || quote(born) || '|' || quote(score), ';') FROM (SELECT * FROM customers ORDER BY id)", "SELECT group_concat(id || '|' || customer_id || '|' || quote(total) || '|' || quote(at) || '|' || quote(note), ';') FROM (SELECT * FROM orders ORDER BY id)", "SELECT count(*) FROM audit", "SELECT n FROM v0", "SELECT seq FROM sqlite_sequence WHERE name = 'customers'", "SELECT count(*) FROM sqlite_master WHERE type = 'trigger'"] {
            let x: Option<String> = a.query_row(q, [], |r| r.get::<_, rusqlite::types::Value>(0)).map(|v| format!("{v:?}")).ok();
            let y: Option<String> = b.query_row(q, [], |r| r.get::<_, rusqlite::types::Value>(0)).map(|v| format!("{v:?}")).ok();
            assert_eq!(x, y, "{layout}: {q}");
        }
        // selected tables only
        let dst2 = format!("/tmp/nx-bk-dst-{layout}-part.db");
        let _ = crate::os::fs::remove_file(&dst2);
        let log = restore(&conn, &RestoreReq { source: Source { kind: "local".into(), path: path.clone(), ..Default::default() }, engine: "auto".into(), target: "new".into(), target_db: dst2.clone(), tables: vec!["customers".into()], passphrase: pass.into(), ..Default::default() });
        let c = rusqlite::Connection::open(&dst2).unwrap();
        let n: i64 = c.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "{log}");
        let _ = crate::os::fs::remove_file(&dst);
        let _ = crate::os::fs::remove_file(&dst2);
        remove_any(Path::new(&path));
    }
    // a damaged backup is refused
    let opts = BackupOpts { compression: "none".into(), dest: local(OUT), name: "bk-sqlite-bad".into(), ..Default::default() };
    let path = backup(&conn, &opts)[0].clone();
    let mut text = crate::os::fs::read_to_string(&path).unwrap();
    text.push_str("-- changed\n");
    crate::os::fs::write(&path, text).unwrap();
    let job = register_job(&conn, "restore", "", "test", None);
    let r = run_restore(&conn, &RestoreReq { source: Source { kind: "local".into(), path: path.clone(), ..Default::default() }, engine: "auto".into(), target: "new".into(), target_db: "/tmp/nx-bk-never.db".into(), ..Default::default() }, &job);
    assert!(r.unwrap_err().message.contains("checksum"));
    assert!(!Path::new("/tmp/nx-bk-never.db").nx_exists());
    remove_any(Path::new(&path));
    // retention
    let mut names = Vec::new();
    for i in 0..4 {
        let n = format!("bk-ret-2026010{}-000000.sql", i + 1);
        crate::os::fs::write(Path::new(OUT).join(&n), "x").unwrap();
        crate::os::fs::write(Path::new(OUT).join(format!("{n}.sha256")), "x").unwrap();
        names.push(n);
    }
    let gone = apply_retention(&local(OUT), "bk-ret", Some(2), None, &mut |s| eprint!("{s}")).unwrap();
    assert_eq!(gone.len(), 2);
    assert!(!Path::new(OUT).join(&names[0]).nx_exists() && !Path::new(OUT).join(format!("{}.sha256", names[0])).nx_exists());
    assert!(Path::new(OUT).join(&names[3]).nx_exists());
    for n in &names {
        remove_any(&Path::new(OUT).join(n));
    }
    manager::disconnect(&conn);
    let _ = crate::os::fs::remove_file(src);
}

const PG_SCHEMA: &str = r#"
CREATE TYPE mood AS ENUM ('sad', 'ok', 'happy');
CREATE DOMAIN posint AS integer CHECK (VALUE > 0);
CREATE SEQUENCE invoice_no START 1000;
SELECT nextval('invoice_no'); SELECT nextval('invoice_no');
CREATE SCHEMA extra;
CREATE TABLE customers (id serial PRIMARY KEY, name text NOT NULL UNIQUE, mood mood DEFAULT 'ok', photo bytea, tags text[], scores int[], meta jsonb, born date, seen timestamptz, ratio double precision, price numeric(20,6), vip boolean, qty posint, invoice int DEFAULT nextval('invoice_no'), CHECK (length(name) > 0));
COMMENT ON TABLE customers IS 'people who buy';
COMMENT ON COLUMN customers.name IS 'their name';
CREATE TABLE orders (id bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY, customer_id int REFERENCES customers(id) ON DELETE CASCADE, parent_id bigint REFERENCES orders(id), total numeric(10,2), doubled numeric GENERATED ALWAYS AS (total * 2) STORED, at timestamp);
CREATE INDEX orders_by_customer ON orders (customer_id, at DESC);
CREATE TABLE extra.notes (id int PRIMARY KEY, order_id bigint REFERENCES public.orders(id), body text);
CREATE TABLE audit (n bigint, what text);
CREATE FUNCTION audit_fn() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN INSERT INTO public.audit VALUES (NEW.id, 'order; with semicolon'); RETURN NEW; END; $$;
CREATE TRIGGER orders_audit AFTER INSERT ON orders FOR EACH ROW EXECUTE FUNCTION audit_fn();
CREATE FUNCTION total_of(c int) RETURNS numeric LANGUAGE sql AS $$ SELECT sum(total) FROM public.orders WHERE customer_id = c $$;
CREATE VIEW big_orders AS SELECT * FROM orders WHERE total > 10;
CREATE VIEW big_count AS SELECT count(*) AS n, total_of(1) AS t1 FROM big_orders;
CREATE MATERIALIZED VIEW per_customer AS SELECT customer_id, count(*) AS n FROM orders GROUP BY customer_id;
INSERT INTO customers (name, mood, photo, tags, scores, meta, born, seen, ratio, price, vip, qty) VALUES
 ('Ann ''q''', 'happy', '\x00ff10', '{"a b",c,NULL}', '{1,2,3}', '{"k": [1, "two", null], "s": "x\"y"}', '1990-01-02', '2026-01-02 03:04:05.123456+02', 'NaN', 12345678901234.123456, true, 3),
 ('Bob; semi', 'sad', NULL, '{}', NULL, NULL, NULL, NULL, '-Infinity', 0, false, 1),
 ('Ünïcode 漢字', NULL, '\x', NULL, '{{1,2},{3,4}}', '[]', '0044-03-15', 'infinity', 1e300, -1.5, NULL, 2);
INSERT INTO orders (customer_id, parent_id, total, at) VALUES (1, NULL, 150.5, '2026-01-02 03:04:05'), (2, 1, 20, NULL), (3, 2, 7.25, '1999-12-31 23:59:59');
INSERT INTO extra.notes VALUES (1, 1, 'line
break'), (2, 3, E'tab\there');
REFRESH MATERIALIZED VIEW per_customer;
"#;

const PG_COMPARE: &str = "SELECT md5(string_agg(c::text, ';' ORDER BY id)) FROM customers c;
SELECT md5(string_agg(o::text, ';' ORDER BY id)) FROM orders o;
SELECT md5(string_agg(n::text, ';' ORDER BY id)) FROM extra.notes n;
SELECT count(*) FROM audit;
SELECT n, t1 FROM big_count;
SELECT string_agg(customer_id || ':' || n, ',' ORDER BY customer_id) FROM per_customer;
SELECT last_value FROM invoice_no;
SELECT last_value FROM public.orders_id_seq;
SELECT obj_description('customers'::regclass);
SELECT count(*) FROM pg_constraint WHERE contype = 'f';
SELECT count(*) FROM pg_trigger WHERE NOT tgisinternal;";

#[test]
#[ignore]
fn sql_backup_live_postgres() {
    let _ = crate::os::fs::create_dir_all(OUT);
    for d in ["bk_src", "bk_dst_native", "bk_dst_part", "bk_dst_tool"] {
        psql("postgres", &format!("DROP DATABASE IF EXISTS {d} WITH (FORCE)"));
    }
    psql("postgres", "CREATE DATABASE bk_src");
    psql("bk_src", PG_SCHEMA);
    let want = psql("bk_src", PG_COMPARE);
    let conn = connect(Kind::Postgres, "bk_src", "");
    // built-in engine, one gzip file, encrypted
    let opts = BackupOpts { db: "bk_src".into(), compression: "gzip".into(), passphrase: "s3cret".into(), dest: local(OUT), name: "bk-pg".into(), batch_rows: 2, ..Default::default() };
    let path = backup(&conn, &opts)[0].clone();
    let src = Source { kind: "local".into(), path: path.clone(), ..Default::default() };
    let (pv, sum, _) = super::preview(&src, "s3cret").unwrap();
    eprintln!("{}", restore::describe(&pv));
    assert_eq!(sum, Some(true));
    assert!(pv.complete);
    restore(&conn, &RestoreReq { source: src.clone(), engine: "auto".into(), target: "new".into(), target_db: "bk_dst_native".into(), transaction: true, passphrase: "s3cret".into(), ..Default::default() });
    let got = psql("bk_dst_native", PG_COMPARE);
    assert_eq!(got, want);
    // the restored database works like the original: identity, triggers
    psql("bk_dst_native", "INSERT INTO orders (customer_id, total) VALUES (1, 1)");
    // chosen tables only, into a new database
    restore(&conn, &RestoreReq { source: src.clone(), engine: "auto".into(), target: "new".into(), target_db: "bk_dst_part".into(), tables: vec!["public.customers".into()], passphrase: "s3cret".into(), ..Default::default() });
    assert_eq!(psql("bk_dst_part", "SELECT string_agg(table_schema || '.' || table_name, ',' ORDER BY 1) FROM information_schema.tables WHERE table_schema IN ('public', 'extra')").trim(), "public.customers");
    // a wrong passphrase stops before anything runs
    let job = register_job(&conn, "restore", "", "test", None);
    let e = run_restore(&conn, &RestoreReq { source: src.clone(), engine: "auto".into(), target: "existing".into(), target_db: "bk_dst_part".into(), confirm: "bk_dst_part".into(), passphrase: "wrong".into(), ..Default::default() }, &job).unwrap_err();
    assert!(e.message.contains("passphrase"), "{}", e.message);
    remove_any(Path::new(&path));
    // the tools: pg_dump custom, restored with pg_restore
    if find_local("pg_dump").is_some() && find_local("pg_restore").is_some() {
        let opts = BackupOpts { db: "bk_src".into(), engine: "tool".into(), pg_format: "custom".into(), compression: "none".into(), dest: local(OUT), name: "bk-pgtool".into(), ..Default::default() };
        let path = backup(&conn, &opts)[0].clone();
        let src = Source { kind: "local".into(), path: path.clone(), ..Default::default() };
        let (pv, _, _) = super::preview(&src, "").unwrap();
        assert!(pv.tables.iter().any(|(t, _)| t == "public.customers"), "{:?}", pv.tables);
        restore(&conn, &RestoreReq { source: src, engine: "auto".into(), target: "new".into(), target_db: "bk_dst_tool".into(), ..Default::default() });
        assert_eq!(psql("bk_dst_tool", PG_COMPARE), want);
        remove_any(Path::new(&path));
    }
    manager::disconnect(&conn);
    for d in ["bk_src", "bk_dst_native", "bk_dst_part", "bk_dst_tool"] {
        psql("postgres", &format!("DROP DATABASE IF EXISTS {d} WITH (FORCE)"));
    }
}

const MY_SCHEMA: &str = r#"
CREATE TABLE customers (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(100) NOT NULL, photo BLOB, code BINARY(4), meta JSON, born DATE, seen DATETIME(6), at TIMESTAMP NULL, price DECIMAL(20,6), ratio DOUBLE, flags BIT(8), kind ENUM('a','b'), up INT GENERATED ALWAYS AS (id * 2) VIRTUAL, note TEXT) ENGINE=InnoDB;
CREATE TABLE orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT, parent_id INT, total DECIMAL(10,2), CONSTRAINT fk_c FOREIGN KEY (customer_id) REFERENCES customers (id) ON DELETE CASCADE, CONSTRAINT fk_p FOREIGN KEY (parent_id) REFERENCES orders (id)) ENGINE=InnoDB;
CREATE TABLE audit (n INT, what VARCHAR(50));
CREATE TRIGGER orders_audit AFTER INSERT ON orders FOR EACH ROW BEGIN INSERT INTO audit VALUES (NEW.id, 'order; x'); END;
CREATE FUNCTION total_of(c INT) RETURNS DECIMAL(10,2) READS SQL DATA RETURN (SELECT SUM(total) FROM orders WHERE customer_id = c);
CREATE PROCEDURE add_audit(IN w VARCHAR(50)) BEGIN INSERT INTO audit VALUES (0, w); END;
CREATE VIEW big_orders AS SELECT * FROM orders WHERE total > 10;
CREATE VIEW big_count AS SELECT COUNT(*) AS n, total_of(1) AS t1 FROM big_orders;
INSERT INTO customers (name, photo, code, meta, born, seen, at, price, ratio, flags, kind, note) VALUES
 ('Ann ''q'' \\ back', X'00FF10', X'01020304', '{"k": [1, "two", null], "s": "x\\"y"}', '1990-01-02', '2026-01-02 03:04:05.123456', '2026-01-02 03:04:05', 12345678901234.123456, 0.1, b'10100101', 'a', 'line\nbreak'),
 ('Bob; semi', NULL, NULL, NULL, NULL, NULL, NULL, 0, -1e300, b'0', 'b', NULL),
 ('Ünïcode 漢字', X'', X'00000000', '[]', '0001-01-01', NULL, NULL, -1.5, NULL, NULL, NULL, 'tab\there');
INSERT INTO orders (customer_id, parent_id, total) VALUES (1, NULL, 150.5), (2, 1, 20), (3, 2, 7.25);
CALL add_audit('proc');
"#;

const MY_COMPARE: &str = "SELECT MD5(GROUP_CONCAT(CONCAT_WS('|', id, name, HEX(photo), HEX(code), meta, born, seen, at, price, ratio, HEX(flags), kind, up, note) ORDER BY id SEPARATOR ';')) FROM customers;
SELECT MD5(GROUP_CONCAT(CONCAT_WS('|', id, customer_id, parent_id, total) ORDER BY id)) FROM orders;
SELECT COUNT(*) FROM audit;
SELECT n, t1 FROM big_count;
SELECT COUNT(*) FROM information_schema.REFERENTIAL_CONSTRAINTS WHERE CONSTRAINT_SCHEMA = DATABASE();
SELECT COUNT(*) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = DATABASE();
SELECT COUNT(*) FROM information_schema.ROUTINES WHERE ROUTINE_SCHEMA = DATABASE();
SELECT AUTO_INCREMENT FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'customers';";

#[test]
#[ignore]
fn sql_backup_live_mariadb() {
    let _ = crate::os::fs::create_dir_all(OUT);
    for d in ["bk_src", "bk_dst_native", "bk_dst_tool", "bk_dst_replace"] {
        maria("", &format!("DROP DATABASE IF EXISTS {d}"));
    }
    maria("", "CREATE DATABASE bk_src");
    sh("mariadb", &["-h", "127.0.0.1", "-P", "53306", "-unx", "--protocol=TCP", "bk_src"], &format!("DELIMITER //\n{}\n//\n", MY_SCHEMA.trim().replace(";\n", "\n//\n")));
    let want = maria("bk_src", MY_COMPARE);
    let conn = connect(Kind::Mysql, "bk_src", "");
    for (layout, compression) in [("file", "zstd"), ("tar", "gzip")] {
        let opts = BackupOpts { db: "bk_src".into(), layout: layout.into(), compression: compression.into(), dest: local(OUT), name: format!("bk-my-{layout}"), ..Default::default() };
        let path = backup(&conn, &opts)[0].clone();
        maria("", "DROP DATABASE IF EXISTS bk_dst_native");
        restore(&conn, &RestoreReq { source: Source { kind: "local".into(), path: path.clone(), ..Default::default() }, engine: "auto".into(), target: "new".into(), target_db: "bk_dst_native".into(), ..Default::default() });
        assert_eq!(maria("bk_dst_native", MY_COMPARE), want, "{layout}");
        let defs = maria("", "SELECT GROUP_CONCAT(VIEW_DEFINITION) FROM information_schema.VIEWS WHERE TABLE_SCHEMA = 'bk_dst_native'");
        assert!(!defs.contains("bk_src") && defs.contains("total_of"), "{defs}");
        let trig = maria("", "SELECT GROUP_CONCAT(DEFINER) FROM information_schema.TRIGGERS WHERE TRIGGER_SCHEMA = 'bk_dst_native'");
        assert!(trig.contains("nx@"), "{trig}");
        remove_any(Path::new(&path));
    }
    // replace an existing database (typed name), from a plain file
    let opts = BackupOpts { db: "bk_src".into(), compression: "none".into(), dest: local(OUT), name: "bk-my-plain".into(), ..Default::default() };
    let path = backup(&conn, &opts)[0].clone();
    maria("", "CREATE DATABASE bk_dst_replace");
    maria("bk_dst_replace", "CREATE TABLE junk (x INT)");
    restore(&conn, &RestoreReq { source: Source { kind: "local".into(), path: path.clone(), ..Default::default() }, engine: "auto".into(), target: "replace".into(), target_db: "bk_dst_replace".into(), confirm: "bk_dst_replace".into(), ..Default::default() });
    assert_eq!(maria("bk_dst_replace", MY_COMPARE), want);
    assert_eq!(maria("bk_dst_replace", "SELECT COUNT(*) FROM information_schema.TABLES WHERE TABLE_SCHEMA = 'bk_dst_replace' AND TABLE_NAME = 'junk'").trim(), "0");
    remove_any(Path::new(&path));
    if find_local("mysqldump").is_some() || find_local("mariadb-dump").is_some() {
        let opts = BackupOpts { db: "bk_src".into(), engine: "tool".into(), compression: "gzip".into(), dest: local(OUT), name: "bk-mytool".into(), ..Default::default() };
        let path = backup(&conn, &opts)[0].clone();
        restore(&conn, &RestoreReq { source: Source { kind: "local".into(), path: path.clone(), ..Default::default() }, engine: "tool".into(), target: "new".into(), target_db: "bk_dst_tool".into(), ..Default::default() });
        let got = maria("bk_dst_tool", MY_COMPARE);
        // mysqldump keeps the definers and the qualifiers; the rows must be the same
        assert_eq!(got.lines().take(3).collect::<Vec<_>>(), want.lines().take(3).collect::<Vec<_>>());
        remove_any(Path::new(&path));
    }
    manager::disconnect(&conn);
    for d in ["bk_src", "bk_dst_native", "bk_dst_tool", "bk_dst_replace"] {
        maria("", &format!("DROP DATABASE IF EXISTS {d}"));
    }
}

/// The headless `--sql-job` path: a saved SQLite connection and backup task in the store (of NEXIMUS_DATA),
/// run twice by run_job_cli with "keep the last 1", then everything removed again.
#[test]
#[ignore]
fn sql_backup_live_job_cli() {
    assert!(std::env::var("NEXIMUS_DATA").is_ok_and(|d| d.contains("nx-ports")), "run with NEXIMUS_DATA set to the copy's testdata");
    let src = "/tmp/nx-bk-job.db";
    let _ = crate::os::fs::remove_file(src);
    rusqlite::Connection::open(src).unwrap().execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, v TEXT); INSERT INTO t (v) VALUES ('a'), ('b');").unwrap();
    let rec = records::normalize(&records::ConnInput { kind: "sqlite".into(), file: src.into(), name: "bk job".into(), ..Default::default() }, None, &[]).unwrap();
    super::super::tasks::store_put("databases", &rec.id, &rec.to_json());
    let dir = format!("{OUT}/job");
    let _ = crate::os::fs::remove_dir_all(&dir);
    let opts = BackupOpts { compression: "gzip".into(), dest: local(&dir), name: "bk-job".into(), ..Default::default() };
    let task = super::super::tasks::Task { kind: "backup".into(), name: "bk job".into(), conn_id: rec.id.clone(), config: opts.to_json(), keep_last: Some(1), ..Default::default() };
    let id = super::super::tasks::create(&task).unwrap();
    assert_eq!(super::super::tasks::run_job_cli(&id), 0);
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(super::super::tasks::run_job_cli(&id), 0);
    let files: Vec<String> = crate::os::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(files.len(), 2, "{files:?}"); // one backup and its .sha256
    let log = crate::os::fs::read_to_string(super::super::tasks::log_file(&id)).unwrap();
    assert!(log.contains("Retention: deleted bk-job-"), "{log}");
    assert_eq!(super::super::tasks::last_run(&id).unwrap()["ok"], true);
    assert_eq!(super::super::tasks::run_job_cli("no-such-task"), 2);
    let units = super::super::tasks::systemd::Units { dir: std::path::PathBuf::from(&dir).join("units"), run: Box::new(|_| Ok(String::new())) };
    super::super::tasks::delete_with(&units, &id).unwrap();
    assert!(super::super::tasks::get(&id).is_none() && !super::super::tasks::log_file(&id).nx_exists());
    super::super::tasks::store_delete("databases", &rec.id);
    let _ = crate::os::fs::remove_file(super::super::tasks::log_file("no-such-task"));
    let _ = crate::os::fs::remove_dir_all(&dir);
    let _ = crate::os::fs::remove_file(src);
}
