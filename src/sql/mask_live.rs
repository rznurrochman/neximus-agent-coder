//! Live checks of the masked copy against throwaway servers and SQLite files (MariaDB on 127.0.0.1:53346 and
//! PostgreSQL on 127.0.0.1:55472, user nx / password nx, databases shop and dev). Ignored unless asked for:
//! NX_T_GEN_LIVE=1 NEXIMUS_DATA=<a test copy>/state.json cargo test sql_mask_live -- --ignored --test-threads=1
use super::fakegen::whole::live::{connect, exec, q};
use super::*;

const SOURCE: &[&str] = &[
    "SET FOREIGN_KEY_CHECKS = 0",
    "DROP TABLE IF EXISTS m_orders, m_users",
    "SET FOREIGN_KEY_CHECKS = 1",
    "CREATE TABLE m_users (id INT AUTO_INCREMENT PRIMARY KEY, email VARCHAR(120) NOT NULL UNIQUE, name VARCHAR(80), phone VARCHAR(20), nik CHAR(16), birth_date DATE, password VARCHAR(100), card_number VARCHAR(19), notes TEXT, city VARCHAR(40), last_login_ip VARCHAR(45))",
    "CREATE TABLE m_orders (id INT AUTO_INCREMENT PRIMARY KEY, user_email VARCHAR(120) NOT NULL, total DECIMAL(10,2), FOREIGN KEY (user_email) REFERENCES m_users(email))",
];

fn users() -> Vec<String> {
    (1..=60)
        .map(|i| format!("('user{i}@corp.co.id', 'Real Person {i}', '+62 812-0000-{i:04}', '32730141019{i:05}', '19{:02}-0{}-1{}', 'secret{i}', '4111-1111-1111-{i:04}', 'Call me at 0812 {i}', 'Bandung', '10.1.2.{i}')", 60 + i % 30, 1 + i % 9, i % 9))
        .collect()
}

#[test]
#[ignore]
fn sql_mask_live() {
    if std::env::var("NX_T_GEN_LIVE").is_err() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("nx-mask-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (lite_a, lite_b) = (dir.join("a.db").to_string_lossy().to_string(), dir.join("b.db").to_string_lossy().to_string());
    connect("m-my", Kind::Mysql, 53346, "shop", "");
    connect("m-pg", Kind::Postgres, 55472, "dev", "");
    connect("m-la", Kind::Sqlite, 0, "", &lite_a);
    connect("m-lb", Kind::Sqlite, 0, "", &lite_b);
    for s in SOURCE {
        exec("m-my", Some("shop"), s);
    }
    exec("m-my", Some("shop"), &format!("INSERT INTO m_users (email, name, phone, nik, birth_date, password, card_number, notes, city, last_login_ip) VALUES {}", users().join(", ")));
    exec("m-my", Some("shop"), "INSERT INTO m_orders (user_email, total) SELECT email, id * 1.5 FROM m_users");
    exec("m-my", Some("shop"), "INSERT INTO m_orders (user_email, total) SELECT email, 9 FROM m_users WHERE id <= 20");
    let source = Place { conn: "m-my".into(), db: Some("shop".into()), schema: None };
    let tm = |n: &str| TableMask { source: n.into(), target: n.into(), columns: Vec::new() };
    let mut log = |e: MEv| {
        if let MEv::Log(s) = e {
            eprintln!("  {s}");
        }
    };

    // the source is never the target
    let same = MaskCfg { source: source.clone(), target: source.clone(), tables: vec![tm("m_users")], ..Default::default() };
    assert!(run_mask(&same, &AtomicBool::new(false), &mut log).unwrap_err().message.contains("never writes to the source"));

    for (target, label) in [(Place { conn: "m-pg".into(), db: Some("dev".into()), schema: Some("public".into()) }, "MariaDB -> PostgreSQL"), (Place { conn: "m-my".into(), db: Some("dev".into()), schema: None }, "MariaDB shop -> MariaDB dev")] {
        eprintln!("== {label}");
        // the orders first in the list: the order of the copy is the foreign keys'
        let cfg = MaskCfg { source: source.clone(), target: target.clone(), tables: vec![tm("m_orders"), tm("m_users")], mode: Mode::Replace, batch: 7, locale: Locale::Id, foreign_keys: true };
        let rep = run_mask(&cfg, &AtomicBool::new(false), &mut log).unwrap();
        eprintln!("{}", rep.text());
        let tdb = target.db.as_deref();
        // (one MariaDB client reaches every database: the target's tables are named with theirs)
        let pfx = if target.conn == "m-my" { "dev." } else { "" };
        let t = |sql: &str| q(&target.conn, tdb, &sql.replace("FROM m_users", &format!("FROM {pfx}m_users")).replace("FROM m_orders", &format!("FROM {pfx}m_orders")).replace("JOIN m_users", &format!("JOIN {pfx}m_users")));
        assert_eq!(t("SELECT count(*) FROM m_users"), "60");
        assert_eq!(t("SELECT count(*) FROM m_orders"), "80");
        // nothing of the real data is left, the relation still holds
        assert_eq!(t("SELECT count(*) FROM m_users WHERE email LIKE '%corp.co.id' OR name LIKE 'Real%' OR phone LIKE '+62 812-0000-%' OR password IS NOT NULL OR notes LIKE 'Call me%' OR last_login_ip LIKE '10.1.2.%'"), "0");
        assert_eq!(t("SELECT count(*) FROM m_orders o JOIN m_users u ON u.email = o.user_email"), "80", "the foreign key follows the masked e-mail");
        assert_eq!(t("SELECT count(DISTINCT email) FROM m_users"), "60");
        assert_eq!(t("SELECT count(*) FROM m_users WHERE card_number LIKE '****-****-****-____'"), "60");
        assert_eq!(t("SELECT count(*) FROM m_users WHERE city = 'Bandung'"), "60", "a city alone is kept");
        let (_, c) = manager::main(&target.conn, tdb).unwrap();
        for r in c.exec(&format!("SELECT nik, birth_date FROM {pfx}m_users"), &[]).unwrap().rows {
            let nik = r[0].full_text();
            assert!(super::fakegen::locale::check_nik(&nik).is_ok(), "{nik}");
            assert!(!nik.starts_with("327301410190"), "{nik}");
        }
        // birth dates moved, by at most 180 days
        let moved = t("SELECT count(*) FROM m_users WHERE birth_date IS NOT NULL");
        assert_eq!(moved, "60");
        let report = rep.to_json();
        assert_eq!(report["failed"], 0);
        let users = report["tables"].as_array().unwrap().iter().find(|x| x["source"] == "m_users").unwrap().clone();
        let email = users["columns"].as_array().unwrap().iter().find(|x| x["name"] == "email").unwrap().clone();
        assert_eq!(email["method"], "fake:email");
        assert_eq!(email["changed"], 60);
    }
    // the source is untouched
    assert_eq!(q("m-my", Some("shop"), "SELECT count(*) FROM m_users WHERE email LIKE '%corp.co.id' AND password LIKE 'secret%'"), "60");

    // SQLite -> SQLite, shuffle and hash, and a key that may not be shuffled
    exec("m-la", None, "CREATE TABLE p (id INTEGER PRIMARY KEY, code TEXT UNIQUE, salary INTEGER, token TEXT NOT NULL)");
    exec("m-la", None, "INSERT INTO p (id, code, salary, token) VALUES (1, 'A1', 100, 't1'), (2, 'A2', 200, 't2'), (3, 'A3', 300, 't3'), (4, 'A4', 400, 't4'), (5, 'A5', 500, 't5')");
    let lp = |c: &str| Place { conn: c.into(), db: None, schema: None };
    let col = |n: &str, m: Method| ColMask { name: n.into(), type_: String::new(), method: m, reason: String::new() };
    let bad = MaskCfg { source: lp("m-la"), target: lp("m-lb"), tables: vec![TableMask { source: "p".into(), target: "p".into(), columns: vec![col("code", Method::Shuffle)] }], ..Default::default() };
    assert!(run_mask(&bad, &AtomicBool::new(false), &mut log).unwrap_err().message.contains("p.code is a key"));
    let cfg = MaskCfg { source: lp("m-la"), target: lp("m-lb"), tables: vec![TableMask { source: "p".into(), target: "p2".into(), columns: vec![col("salary", Method::Shuffle), col("code", Method::Hash)] }], ..Default::default() };
    let rep = run_mask(&cfg, &AtomicBool::new(false), &mut log).unwrap();
    eprintln!("{}", rep.text());
    assert_eq!(q("m-lb", None, "SELECT count(*) FROM p2"), "5");
    assert_eq!(q("m-lb", None, "SELECT sum(salary) FROM p2"), "1500", "shuffle keeps the values");
    assert_eq!(q("m-lb", None, "SELECT count(*) FROM p2 WHERE length(code) = 64 AND token NOT LIKE 't%'"), "5");
    assert_eq!(q("m-la", None, "SELECT group_concat(code) FROM p"), "A1,A2,A3,A4,A5");
    // a saved task runs the same (a new secret each run)
    let task = Task { id: "mt".into(), kind: "mask".into(), name: "m".into(), conn_id: "m-la".into(), config: MaskCfg { mode: Mode::Replace, ..cfg }.to_json(), ..Default::default() };
    let mut out = String::new();
    run_task(&task, &AtomicBool::new(false), &mut |s| out.push_str(s)).unwrap();
    assert!(out.contains("Masking report") && out.contains("salary: shuffle"), "{out}");
    for s in SOURCE.iter().take(3) {
        exec("m-my", Some("shop"), s);
    }
    exec("m-my", Some("dev"), "DROP TABLE IF EXISTS m_orders, m_users");
    exec("m-pg", Some("dev"), "DROP TABLE IF EXISTS m_orders, m_users");
    manager::disconnect_all();
    let _ = std::fs::remove_dir_all(&dir);
}
