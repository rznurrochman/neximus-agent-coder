//! File databases (SQLite, DuckDB) for the Android app: the file is the server's, so the connection lives there.
//!
//! The phone's `Remote` driver sends each call over the server link (`/ws/os`, op "sqlfile.*"); the server keeps the
//! real driver (drv_sqlite / drv_duckdb) in a session until it is closed or unused for 30 minutes. A run's events come
//! back together (the grid's run stops after MAX_ROWS rows unless it is `full`).
use super::client::{Canceller, Cfg, Driver, Push};
use super::{Cat, Col, Kind, QResult, Res, SqlError, Value};
use serde_json::{json, Value as J};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Rows a non-full run sends back at most (the grid shows the first ones).
const MAX_ROWS: usize = 20_000;
const IDLE: Duration = Duration::from_secs(30 * 60);

// ---------- JSON forms ----------

fn val(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => json!({ "b": b }),
        Value::Int(i) => json!({ "i": i }),
        Value::Float(f) => json!({ "f": f }),
        Value::Text(s) => json!({ "t": s }),
        Value::Bin { bytes, size } => json!({ "x": hex(bytes), "n": size }),
        Value::Cut { text, size } => json!({ "c": text, "n": size }),
    }
}

fn unval(j: &J) -> Value {
    let n = || j["n"].as_u64().unwrap_or(0) as usize;
    if let Some(b) = j["b"].as_bool() {
        Value::Bool(b)
    } else if let Some(i) = j["i"].as_i64() {
        Value::Int(i)
    } else if let Some(f) = j.get("f").and_then(|f| f.as_f64()) {
        Value::Float(f)
    } else if let Some(t) = j["t"].as_str() {
        Value::Text(t.to_string())
    } else if let Some(x) = j["x"].as_str() {
        Value::Bin { bytes: unhex(x), size: n() }
    } else if let Some(c) = j["c"].as_str() {
        Value::Cut { text: c.to_string(), size: n() }
    } else {
        Value::Null
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).filter_map(|i| u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()).collect()
}

fn cat_of(s: &str) -> Cat {
    match s {
        "num" => Cat::Num,
        "date" => Cat::Date,
        "json" => Cat::Json,
        "bin" => Cat::Bin,
        "bool" => Cat::Bool,
        _ => Cat::Text,
    }
}

fn col(c: &Col) -> J {
    json!({ "name": c.name, "type": c.type_, "cat": c.cat.as_str(), "schema": c.schema, "table": c.table, "column": c.column, "oid": c.table_oid, "att": c.attnum })
}

fn uncol(j: &J) -> Col {
    let o = |k: &str| j[k].as_str().map(String::from);
    Col {
        name: o("name").unwrap_or_default(),
        type_: o("type").unwrap_or_default(),
        cat: cat_of(j["cat"].as_str().unwrap_or("")),
        schema: o("schema"),
        table: o("table"),
        column: o("column"),
        table_oid: j["oid"].as_u64().map(|v| v as u32),
        attnum: j["att"].as_i64().map(|v| v as i16),
    }
}

fn row(r: &[Value]) -> J {
    J::Array(r.iter().map(val).collect())
}

fn unrow(j: &J) -> Vec<Value> {
    j.as_array().map(|a| a.iter().map(unval).collect()).unwrap_or_default()
}

fn qres(q: &QResult) -> J {
    json!({ "cols": q.columns.iter().map(col).collect::<Vec<_>>(), "rows": q.rows.iter().map(|r| row(r)).collect::<Vec<_>>(), "affected": q.affected, "insert": q.insert_id, "command": q.command })
}

fn unqres(j: &J) -> QResult {
    QResult {
        columns: j["cols"].as_array().map(|a| a.iter().map(uncol).collect()).unwrap_or_default(),
        rows: j["rows"].as_array().map(|a| a.iter().map(unrow).collect()).unwrap_or_default(),
        affected: j["affected"].as_u64(),
        insert_id: j["insert"].as_str().map(String::from),
        command: j["command"].as_str().map(String::from),
    }
}

fn push(p: &Push) -> J {
    match p {
        Push::Columns(c) => json!({ "cols": c.iter().map(col).collect::<Vec<_>>() }),
        Push::Row(r) => json!({ "row": row(r) }),
        Push::End { affected, insert_id, command, info } => json!({ "end": { "affected": affected, "insert": insert_id, "command": command, "info": info } }),
        Push::Notice(n) => json!({ "notice": n }),
    }
}

fn unpush(j: &J) -> Option<Push> {
    if let Some(c) = j.get("cols") {
        Some(Push::Columns(c.as_array().map(|a| a.iter().map(uncol).collect()).unwrap_or_default()))
    } else if let Some(r) = j.get("row") {
        Some(Push::Row(unrow(r)))
    } else if let Some(e) = j.get("end") {
        Some(Push::End { affected: e["affected"].as_u64(), insert_id: e["insert"].as_str().map(String::from), command: e["command"].as_str().map(String::from), info: e["info"].as_str().unwrap_or("").to_string() })
    } else {
        j.get("notice").and_then(|n| n.as_str()).map(|n| Push::Notice(n.to_string()))
    }
}

fn err_json(e: &SqlError) -> String {
    json!({ "status": e.status, "message": e.message, "position": e.position, "line": e.line }).to_string()
}

fn unerr(text: &str) -> SqlError {
    match serde_json::from_str::<J>(text) {
        Ok(j) if j["message"].is_string() => {
            let mut e = SqlError::new(j["status"].as_u64().unwrap_or(500) as u16, j["message"].as_str().unwrap_or(""));
            e.position = j["position"].as_u64().map(|v| v as usize);
            e.line = j["line"].as_u64().map(|v| v as usize);
            e
        }
        _ => SqlError::new(502, text.to_string()),
    }
}

// ---------- the server's side ----------

struct Session {
    driver: Box<dyn Driver>,
    used: Instant,
}

type Sessions = Mutex<HashMap<u64, (Arc<Mutex<Session>>, Canceller)>>;

fn sessions() -> &'static Sessions {
    static S: std::sync::OnceLock<Sessions> = std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

fn session(id: u64) -> Result<(Arc<Mutex<Session>>, Canceller), String> {
    sessions().lock().unwrap().get(&id).cloned().ok_or_else(|| err_json(&SqlError::new(410, "The connection on the server was closed: connect again.")))
}

/// Sessions nobody used for IDLE go (a phone that went away without closing them); a busy one is left alone.
fn sweep() {
    let mut all = sessions().lock().unwrap();
    all.retain(|_, (s, _)| s.try_lock().map(|s| s.used.elapsed() < IDLE).unwrap_or(true));
}

/// An "sqlfile.*" request of the phone (server/os_api.rs).
pub fn serve(op: &str, req: &J) -> Result<J, String> {
    let id = req["session"].as_u64().unwrap_or(0);
    match op {
        "sqlfile.open" => {
            sweep();
            let kind = Kind::parse(req["kind"].as_str().unwrap_or("")).filter(|k| k.is_file()).ok_or("not a file database")?;
            let cfg = Cfg { kind: Some(kind), file: req["file"].as_str().unwrap_or("").to_string(), database: req["database"].as_str().map(String::from), read_only: req["readOnly"].as_bool().unwrap_or(false), ..Default::default() };
            let driver = match kind {
                Kind::Duckdb => super::drv_duckdb::connect(&cfg),
                _ => super::drv_sqlite::connect(&cfg),
            }
            .map_err(|e| err_json(&e))?;
            static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let info = json!({ "session": id, "version": driver.version(), "id": driver.id() });
            let canceller = driver.canceller();
            sessions().lock().unwrap().insert(id, (Arc::new(Mutex::new(Session { driver, used: Instant::now() })), canceller));
            Ok(info)
        }
        "sqlfile.close" => {
            sessions().lock().unwrap().remove(&id);
            Ok(J::Null)
        }
        "sqlfile.cancel" => {
            let (_, cancel) = session(id)?;
            cancel().map_err(|e| err_json(&e))?;
            Ok(J::Null)
        }
        "sqlfile.exec" | "sqlfile.run" | "sqlfile.state" => {
            let (s, _) = session(id)?;
            let mut s = s.lock().unwrap();
            s.used = Instant::now();
            let sql = req["sql"].as_str().unwrap_or("");
            let mut out = match op {
                "sqlfile.exec" => {
                    let params: Vec<Value> = req["params"].as_array().map(|a| a.iter().map(unval).collect()).unwrap_or_default();
                    json!({ "result": qres(&s.driver.exec(sql, &params).map_err(|e| err_json(&e))?) })
                }
                "sqlfile.run" => {
                    let full = req["full"].as_bool().unwrap_or(false);
                    let mut events = Vec::new();
                    let mut rows = 0usize;
                    let r = s.driver.run(sql, full, &mut |p| {
                        if matches!(p, Push::Row(_)) {
                            rows += 1;
                        }
                        events.push(push(&p));
                        full || rows < MAX_ROWS
                    });
                    json!({ "events": events, "error": r.err().map(|e| err_json(&e)) })
                }
                _ => json!({}),
            };
            out["tx"] = json!(s.driver.in_transaction());
            out["dead"] = json!(s.driver.is_dead());
            out["notices"] = json!(s.driver.take_notices());
            Ok(out)
        }
        other => Err(format!("unknown request: {other}")),
    }
}

// ---------- the phone's side ----------

/// A file database the server holds open.
pub struct Remote {
    link: Arc<crate::os::link::Link>,
    session: u64,
    version: String,
    id: Option<i64>,
    tx: bool,
    dead: bool,
    notices: Vec<String>,
}

/// Whether `cfg` is a file database that lives on the server (the Android app).
pub fn wanted(cfg: &Cfg) -> bool {
    crate::os::remote() && cfg.kind().is_file()
}

pub fn connect(cfg: &Cfg) -> Res<Box<dyn Driver>> {
    let link = crate::os::link::get().ok_or_else(|| SqlError::new(503, "Not connected to the server."))?;
    let r = link
        .request(json!({ "op": "sqlfile.open", "kind": cfg.kind().as_str(), "file": cfg.file, "database": cfg.database, "readOnly": cfg.read_only }))
        .map_err(|e| unerr(&e))?;
    Ok(Box::new(Remote {
        link,
        session: r["session"].as_u64().unwrap_or(0),
        version: r["version"].as_str().unwrap_or("").to_string(),
        id: r["id"].as_i64(),
        tx: false,
        dead: false,
        notices: Vec::new(),
    }))
}

impl Remote {
    fn call(&mut self, mut req: J) -> Res<J> {
        req["session"] = json!(self.session);
        match self.link.request(req) {
            Ok(r) => {
                self.tx = r["tx"].as_bool().unwrap_or(self.tx);
                self.dead = r["dead"].as_bool().unwrap_or(false);
                if let Some(n) = r["notices"].as_array() {
                    self.notices.extend(n.iter().filter_map(|n| n.as_str().map(String::from)));
                }
                Ok(r)
            }
            Err(e) => {
                let e = unerr(&e);
                if e.status == 410 || e.status == 502 {
                    self.dead = true;
                }
                Err(e)
            }
        }
    }
}

impl Driver for Remote {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult> {
        let r = self.call(json!({ "op": "sqlfile.exec", "sql": sql, "params": params.iter().map(val).collect::<Vec<_>>() }))?;
        Ok(unqres(&r["result"]))
    }
    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        let r = self.call(json!({ "op": "sqlfile.run", "sql": sql, "full": full }))?;
        for e in r["events"].as_array().into_iter().flatten() {
            if let Some(p) = unpush(e) {
                if !sink(p) {
                    break;
                }
            }
        }
        match r["error"].as_str() {
            Some(e) => Err(unerr(e)),
            None => Ok(()),
        }
    }
    fn in_transaction(&mut self) -> bool {
        self.tx
    }
    fn is_dead(&mut self) -> bool {
        self.dead
    }
    fn version(&self) -> String {
        self.version.clone()
    }
    fn id(&self) -> Option<i64> {
        self.id
    }
    fn canceller(&self) -> Canceller {
        let (link, session) = (self.link.clone(), self.session);
        Arc::new(move || link.request(json!({ "op": "sqlfile.cancel", "session": session })).map(|_| ()).map_err(|e| unerr(&e)))
    }
    fn take_notices(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notices)
    }
}

impl Drop for Remote {
    fn drop(&mut self) {
        let _ = self.link.request(json!({ "op": "sqlfile.close", "session": self.session }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_results_round_trip() {
        let vals = vec![Value::Null, Value::Bool(true), Value::Int(-3), Value::Float(1.5), Value::Text("é".into()), Value::Bin { bytes: vec![0, 255, 7], size: 9 }, Value::Cut { text: "ab".into(), size: 40 }];
        assert_eq!(unrow(&row(&vals)), vals);
        let q = QResult { columns: vec![Col { name: "a".into(), type_: "INTEGER".into(), cat: Cat::Num, ..Default::default() }], rows: vec![vec![Value::Int(1)]], affected: Some(2), insert_id: Some("5".into()), command: None };
        let back = unqres(&qres(&q));
        assert_eq!(back.columns[0].name, "a");
        assert_eq!(back.columns[0].cat, Cat::Num);
        assert_eq!(back.rows, q.rows);
        assert_eq!(back.affected, Some(2));
        let e = unerr(&err_json(&SqlError::bad("no such table: x")));
        assert_eq!(e.message, "no such table: x");
    }

    #[test]
    fn server_sessions_run_sqlite() {
        let dir = std::env::temp_dir().join(format!("nx-sqlfile-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("t.db");
        let open = serve("sqlfile.open", &json!({ "kind": "sqlite", "file": file.to_string_lossy() })).unwrap();
        let id = open["session"].as_u64().unwrap();
        serve("sqlfile.exec", &json!({ "session": id, "sql": "CREATE TABLE t(a INTEGER, b TEXT)" })).unwrap();
        serve("sqlfile.exec", &json!({ "session": id, "sql": "INSERT INTO t VALUES (?, ?)", "params": [{ "i": 7 }, { "t": "x" }] })).unwrap();
        let r = serve("sqlfile.run", &json!({ "session": id, "sql": "SELECT a, b FROM t" })).unwrap();
        let pushes: Vec<Push> = r["events"].as_array().unwrap().iter().filter_map(unpush).collect();
        assert!(pushes.iter().any(|p| matches!(p, Push::Row(r) if r == &vec![Value::Int(7), Value::Text("x".into())])));
        serve("sqlfile.close", &json!({ "session": id })).unwrap();
        assert!(serve("sqlfile.exec", &json!({ "session": id, "sql": "SELECT 1" })).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
