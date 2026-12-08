//! Live checks of the whole-database generator against throwaway servers and SQLite files. Ignored unless asked for:
//! start MariaDB on 127.0.0.1:53346 and PostgreSQL on 127.0.0.1:55472 (user nx / password nx, database shop),
//! then NX_T_GEN_LIVE=1 NEXIMUS_DATA=<a test copy>/state.json cargo test sql_gen_live -- --ignored --test-threads=1
use super::*;
use crate::views::code::codecore::ai as provider;
use crate::views::sql::sqlcore::records::ConnRec;
use std::io::{Read, Write};

pub(crate) fn connect(id: &str, kind: Kind, port: u16, db: &str, file: &str) {
    let rec = ConnRec { id: id.into(), kind: Some(kind), name: id.into(), host: "127.0.0.1".into(), port: Some(port), user: "nx".into(), database: db.into(), file: file.into(), ssl: "off".into(), create_if_missing: true, auto_reconnect: true, ..Default::default() };
    manager::connect(&rec, &manager::Opening { password: "nx".into(), ..Default::default() }).unwrap_or_else(|e| panic!("connect {id}: {}", e.message));
}

pub(crate) fn q(id: &str, db: Option<&str>, sql: &str) -> String {
    let (_, c) = manager::main(id, db).unwrap();
    c.exec(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}")).text(0, 0)
}

pub(crate) fn exec(id: &str, db: Option<&str>, sql: &str) {
    let (_, c) = manager::main(id, db).unwrap();
    c.exec(sql, &[]).unwrap_or_else(|e| panic!("{sql}: {e}"));
}

/// A fake Ollama that answers every request with rows "AI <column> <request>-<row>" for the columns asked.
fn fake_ollama() -> String {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for (k, conn) in l.incoming().enumerate() {
            let Ok(mut c) = conn else { continue };
            let mut buf = vec![0u8; 65536];
            let mut req = Vec::new();
            loop {
                let n = c.read(&mut buf).unwrap_or(0);
                req.extend_from_slice(&buf[..n]);
                let t = String::from_utf8_lossy(&req).to_string();
                if let Some(i) = t.find("\r\n\r\n") {
                    let len: usize = t.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0))).unwrap_or(0);
                    if req.len() >= i + 4 + len {
                        break;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            let t = String::from_utf8_lossy(&req).to_string();
            let body: J = serde_json::from_str(&t[t.find("\r\n\r\n").unwrap() + 4..]).unwrap_or(J::Null);
            let user = body["messages"][1]["content"].as_str().unwrap_or("").to_string();
            assert!(!user.contains("Existing rows"), "no rows of the database are sent unless allowed");
            let n: usize = user.lines().find_map(|l| l.strip_prefix("Rows to write: ")).and_then(|x| x.parse().ok()).unwrap_or(1);
            let cols: Vec<String> = user.lines().filter_map(|l| l.strip_prefix("- ")).filter_map(|l| l.split(" (").next()).map(String::from).collect();
            let rows: Vec<J> = (0..n).map(|i| J::Object(cols.iter().map(|c| (c.clone(), json!(format!("AI {c} {k}-{i}")))).collect())).collect();
            let out = json!({ "message": { "role": "assistant", "content": json!({ "rows": rows }).to_string() }, "done": true }).to_string();
            let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}", out.len());
        }
    });
    format!("http://127.0.0.1:{port}")
}

fn ddl(kind: Kind) -> Vec<&'static str> {
    match kind {
        Kind::Mysql => vec![
            "SET FOREIGN_KEY_CHECKS = 0",
            "DROP TABLE IF EXISTS g_ship, g_items, g_products, g_orders, g_emp, g_dept, g_cust",
            "SET FOREIGN_KEY_CHECKS = 1",
            "CREATE TABLE g_cust (id INT AUTO_INCREMENT PRIMARY KEY, first_name VARCHAR(40) NOT NULL, last_name VARCHAR(40), email VARCHAR(120) NOT NULL UNIQUE, nik CHAR(16), no_hp VARCHAR(20), kota VARCHAR(60), tanggal_lahir DATE, jenis_kelamin VARCHAR(12))",
            "CREATE TABLE g_dept (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(60) NOT NULL, head_id INT NULL)",
            "CREATE TABLE g_emp (id INT AUTO_INCREMENT PRIMARY KEY, dept_id INT NOT NULL, manager_id INT NULL, nama VARCHAR(80), FOREIGN KEY (dept_id) REFERENCES g_dept(id), FOREIGN KEY (manager_id) REFERENCES g_emp(id))",
            "ALTER TABLE g_dept ADD CONSTRAINT fk_g_head FOREIGN KEY (head_id) REFERENCES g_emp(id)",
            "CREATE TABLE g_orders (id INT AUTO_INCREMENT PRIMARY KEY, customer_id INT NOT NULL, total DECIMAL(10,2), note TEXT, FOREIGN KEY (customer_id) REFERENCES g_cust(id))",
            "CREATE TABLE g_products (id INT AUTO_INCREMENT PRIMARY KEY, name VARCHAR(80) NOT NULL, description TEXT, price DECIMAL(10,2))",
            "CREATE TABLE g_items (order_id INT NOT NULL, line INT NOT NULL, product_id INT NOT NULL, qty INT, PRIMARY KEY (order_id, line), FOREIGN KEY (order_id) REFERENCES g_orders(id), FOREIGN KEY (product_id) REFERENCES g_products(id))",
            "CREATE TABLE g_ship (id INT AUTO_INCREMENT PRIMARY KEY, order_id INT NOT NULL, line INT NOT NULL, FOREIGN KEY (order_id, line) REFERENCES g_items(order_id, line))",
        ],
        Kind::Postgres => vec![
            "DROP TABLE IF EXISTS g_ship, g_items, g_products, g_orders, g_emp, g_dept, g_cust CASCADE",
            "CREATE TABLE g_cust (id serial PRIMARY KEY, first_name varchar(40) NOT NULL, last_name varchar(40), email varchar(120) NOT NULL UNIQUE, nik char(16), no_hp varchar(20), kota varchar(60), tanggal_lahir date, jenis_kelamin varchar(12))",
            "CREATE TABLE g_dept (id serial PRIMARY KEY, name varchar(60) NOT NULL, head_id int NULL)",
            "CREATE TABLE g_emp (id integer GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, dept_id int NOT NULL REFERENCES g_dept(id), manager_id int NULL REFERENCES g_emp(id), nama varchar(80))",
            "ALTER TABLE g_dept ADD CONSTRAINT fk_g_head FOREIGN KEY (head_id) REFERENCES g_emp(id)",
            "CREATE TABLE g_orders (id serial PRIMARY KEY, customer_id int NOT NULL REFERENCES g_cust(id), total numeric(10,2), note text)",
            "CREATE TABLE g_products (id serial PRIMARY KEY, name varchar(80) NOT NULL, description text, price numeric(10,2))",
            "CREATE TABLE g_items (order_id int NOT NULL REFERENCES g_orders(id), line int NOT NULL, product_id int NOT NULL REFERENCES g_products(id), qty int, PRIMARY KEY (order_id, line))",
            "CREATE TABLE g_ship (id serial PRIMARY KEY, order_id int NOT NULL, line int NOT NULL, FOREIGN KEY (order_id, line) REFERENCES g_items(order_id, line))",
        ],
        _ => vec![
            "PRAGMA foreign_keys = ON",
            "CREATE TABLE g_cust (id INTEGER PRIMARY KEY AUTOINCREMENT, first_name VARCHAR(40) NOT NULL, last_name VARCHAR(40), email VARCHAR(120) NOT NULL UNIQUE, nik CHAR(16), no_hp VARCHAR(20), kota VARCHAR(60), tanggal_lahir DATE, jenis_kelamin VARCHAR(12))",
            "CREATE TABLE g_dept (id INTEGER PRIMARY KEY AUTOINCREMENT, name VARCHAR(60) NOT NULL, head_id INTEGER NULL REFERENCES g_emp(id))",
            "CREATE TABLE g_emp (id INTEGER PRIMARY KEY AUTOINCREMENT, dept_id INTEGER NOT NULL REFERENCES g_dept(id), manager_id INTEGER NULL REFERENCES g_emp(id), nama VARCHAR(80))",
            "CREATE TABLE g_orders (id INTEGER PRIMARY KEY AUTOINCREMENT, customer_id INTEGER NOT NULL REFERENCES g_cust(id), total DECIMAL(10,2), note TEXT)",
            "CREATE TABLE g_products (id INTEGER PRIMARY KEY AUTOINCREMENT, name VARCHAR(80) NOT NULL, description TEXT, price DECIMAL(10,2))",
            "CREATE TABLE g_items (order_id INTEGER NOT NULL REFERENCES g_orders(id), line INTEGER NOT NULL, product_id INTEGER NOT NULL REFERENCES g_products(id), qty INTEGER, PRIMARY KEY (order_id, line))",
            "CREATE TABLE g_ship (id INTEGER PRIMARY KEY AUTOINCREMENT, order_id INTEGER NOT NULL, line INTEGER NOT NULL, FOREIGN KEY (order_id, line) REFERENCES g_items(order_id, line))",
            "CREATE TABLE g_a (id INTEGER PRIMARY KEY, b_id INTEGER NOT NULL REFERENCES g_b(id))",
            "CREATE TABLE g_b (id INTEGER PRIMARY KEY, a_id INTEGER NOT NULL REFERENCES g_a(id))",
        ],
    }
}

#[test]
#[ignore]
fn sql_gen_live_whole() {
    if std::env::var("NX_T_GEN_LIVE").is_err() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("nx-gen-live-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = dir.join("gen.db").to_string_lossy().to_string();
    connect("g-my", Kind::Mysql, 53346, "shop", "");
    connect("g-pg", Kind::Postgres, 55472, "shop", "");
    connect("g-lite", Kind::Sqlite, 0, "", &lite);
    let url = fake_ollama();
    for (id, kind, place) in [
        ("g-lite", Kind::Sqlite, Place { conn: "g-lite".into(), db: None, schema: None }),
        ("g-my", Kind::Mysql, Place { conn: "g-my".into(), db: Some("shop".into()), schema: None }),
        ("g-pg", Kind::Postgres, Place { conn: "g-pg".into(), db: Some("shop".into()), schema: Some("public".into()) }),
    ] {
        eprintln!("== {id}");
        let db = place.db.as_deref();
        for s in ddl(kind) {
            exec(id, db, s);
        }
        let names = ["g_ship", "g_items", "g_products", "g_orders", "g_emp", "g_dept", "g_cust"];
        let mut tables: Vec<TableCfg> = names.iter().map(|n| TableCfg { name: n.to_string(), ..Default::default() }).collect();
        // the products' text by the (fake) AI, the customers' e-mail from their names
        tables[2].ai = true;
        tables[2].rules = vec![ColRule { name: "name".into(), ai: true, ..Default::default() }];
        tables[6].rules = vec![ColRule { name: "email".into(), kind: "template".into(), params: "{first_name|lower|slug}.{last_name|lower|slug}@example.com".into(), unique: true, ..Default::default() }];
        tables[3].rows = Some(40);
        let cfg = GenCfg { place: place.clone(), tables, rows: 30, locale: Locale::Id, seed: 5, batch: 16, ai: true, ai_opts: AiOpts { per_request: 10, max_requests: 2, samples: false }, stop_on_error: false };
        let s = provider::Settings { provider: provider::Provider::Ollama, ollama_url: url.clone(), ollama_model: "fake".into(), ..Default::default() };
        let mut log = |e: GEv| {
            if let GEv::Log(s) = e {
                eprintln!("  {s}");
            }
        };
        let sum = run_generate(&cfg, Some((s, None)), &AtomicBool::new(false), &mut log).unwrap();
        eprintln!("{}", sum.text());
        assert_eq!(sum.failed(), 0, "{}", sum.text());
        let pos = |n: &str| sum.order.iter().position(|x| x == n).unwrap();
        assert!(pos("g_cust") < pos("g_orders") && pos("g_orders") < pos("g_items") && pos("g_items") < pos("g_ship") && pos("g_dept") < pos("g_emp"));
        assert_eq!(sum.deferred.len(), 2, "{:?}", sum.deferred);
        assert_eq!(sum.ai_requests, 2);
        let n = |sql: &str| q(id, db, sql);
        assert_eq!(n("SELECT count(*) FROM g_orders o JOIN g_cust c ON c.id = o.customer_id"), "40");
        assert_eq!(n("SELECT count(*) FROM g_items i JOIN g_orders o ON o.id = i.order_id JOIN g_products p ON p.id = i.product_id"), "30");
        assert_eq!(n("SELECT count(*) FROM g_ship s JOIN g_items i ON i.order_id = s.order_id AND i.line = s.line"), "30", "a foreign key of two columns takes whole tuples");
        assert_eq!(n("SELECT count(*) FROM g_emp e JOIN g_dept d ON d.id = e.dept_id"), "30");
        // the second pass: departments got heads, employees a tree of managers
        assert_eq!(n("SELECT count(*) FROM g_dept d JOIN g_emp e ON e.id = d.head_id"), "30");
        let managed: u64 = n("SELECT count(*) FROM g_emp e JOIN g_emp m ON m.id = e.manager_id").parse().unwrap();
        assert!(managed >= 20, "{managed}");
        assert_eq!(n("SELECT count(*) FROM g_emp WHERE manager_id >= id"), "0", "each points to an earlier row");
        // the AI wrote every product's name (20 rows, then reused) and description
        assert_eq!(n("SELECT count(*) FROM g_products WHERE name LIKE 'AI name %' AND description LIKE 'AI description %'"), "30");
        // Indonesian people whose e-mail, NIK and gender agree
        let (_, c) = manager::main(id, db).unwrap();
        let rows = c.exec("SELECT first_name, email, nik, jenis_kelamin, no_hp, kota FROM g_cust", &[]).unwrap().rows;
        assert_eq!(rows.len(), 30);
        let mut emails = HashSet::new();
        for r in &rows {
            let t: Vec<String> = r.iter().map(|v| v.full_text()).collect();
            assert!(emails.insert(t[1].clone()));
            assert!(t[1].starts_with(&rules::ascii(&t[0]).to_lowercase().replace(' ', "-")), "{t:?}");
            if !t[2].is_empty() {
                let (_, female) = super::super::locale::check_nik(&t[2]).unwrap_or_else(|e| panic!("{}: {e}", t[2]));
                if !t[3].is_empty() {
                    assert_eq!(female, t[3] == "Perempuan", "{t:?}");
                }
            }
            assert!(t[4].is_empty() || t[4].starts_with("+62 8") || t[4].starts_with("08"), "{t:?}");
        }
        if kind == Kind::Sqlite {
            // a cycle of NOT NULL foreign keys is reported, not attempted
            let cfg = GenCfg { tables: vec![TableCfg { name: "g_a".into(), ..Default::default() }, TableCfg { name: "g_b".into(), ..Default::default() }], ai: false, ..cfg.clone() };
            let sum = run_generate(&cfg, None, &AtomicBool::new(false), &mut |_| {}).unwrap();
            assert_eq!(sum.blocked.len(), 2);
            assert!(sum.tables.iter().all(|t| t.skipped && t.inserted == 0));
            // the task runner takes the same job (no AI: the provider of Settings is not asked here)
            let task = Task { id: "t".into(), kind: "generate".into(), name: "g".into(), conn_id: id.into(), config: GenCfg { tables: vec![TableCfg { name: "g_products".into(), rows: Some(5), ..Default::default() }], ai: false, ..cfg }.to_json(), ..Default::default() };
            let mut out = String::new();
            run_task(&task, &AtomicBool::new(false), &mut |s| out.push_str(s)).unwrap();
            assert!(out.contains("g_products: ok, 5 of 5 rows"), "{out}");
            assert_eq!(n("SELECT count(*) FROM g_products"), "35");
        } else {
            for s in ddl(kind).iter().take(if kind == Kind::Mysql { 3 } else { 1 }) {
                exec(id, db, s);
            }
        }
    }
    manager::disconnect_all();
    let _ = std::fs::remove_dir_all(&dir);
}
