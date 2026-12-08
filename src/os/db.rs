//! SQLite files of the machine, for the shared code: `crate::os::db::Db` in place of rusqlite::Connection for the
//! modules that keep a database of their own (notes' versions, Publish runs, the monitor's history...).
//!
//! On the desktop a Db is a rusqlite Connection. In the Android app a file of the server is used on the server: each
//! statement is sent (`db.exec` / `db.query` of src/server/os_api.rs) and its rows come back as SQLite values, so the
//! closures written for rusqlite (`|r| Ok((r.get(0)?, r.get(1)?))`) read them unchanged.
use base64::Engine;
use rusqlite::types::{FromSql, ToSqlOutput, Value, ValueRef};
use rusqlite::{OpenFlags, ToSql};
use serde_json::{json, Value as J};
use std::path::{Path, PathBuf};

pub use rusqlite::{params, Error, Result};

fn b64() -> base64::engine::GeneralPurpose {
    base64::engine::general_purpose::STANDARD
}

pub enum Db {
    Local(rusqlite::Connection),
    Remote { path: PathBuf, read_only: bool, last_rowid: std::cell::Cell<i64> },
}

/// A row as SQLite gave it, with the names of its columns.
pub struct Row(Vec<Value>, std::sync::Arc<Vec<String>>);

/// A column by its index or its name (as rusqlite's RowIndex).
pub trait Col {
    fn index(&self, names: &[String]) -> Result<usize>;
}

impl Col for usize {
    fn index(&self, _: &[String]) -> Result<usize> {
        Ok(*self)
    }
}

impl Col for &str {
    fn index(&self, names: &[String]) -> Result<usize> {
        names.iter().position(|n| n.eq_ignore_ascii_case(self)).ok_or_else(|| Error::InvalidColumnName(self.to_string()))
    }
}

impl Row {
    pub fn get<T: FromSql>(&self, col: impl Col) -> Result<T> {
        let i = col.index(&self.1)?;
        let v = self.0.get(i).ok_or(Error::InvalidColumnIndex(i))?;
        T::column_result(ValueRef::from(v)).map_err(|e| Error::FromSqlConversionFailure(i, rusqlite::types::Type::Null, Box::new(e)))
    }
}

fn remote_err(e: String) -> Error {
    Error::SqliteFailure(rusqlite::ffi::Error::new(1), Some(e))
}

/// A parameter as JSON: null, integer, real, text, or {"b": base64} for a blob.
fn param_json(p: &dyn ToSql) -> Result<J> {
    let v = match p.to_sql()? {
        ToSqlOutput::Borrowed(r) => Value::try_from(r).unwrap_or(Value::Null),
        ToSqlOutput::Owned(v) => v,
        _ => Value::Null,
    };
    Ok(value_json(&v))
}

pub fn value_json(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Integer(i) => json!(i),
        Value::Real(f) => json!(f),
        Value::Text(t) => json!(t),
        Value::Blob(b) => json!({ "b": b64().encode(b) }),
    }
}

pub fn json_value(j: &J) -> Value {
    match j {
        J::Null => Value::Null,
        J::Bool(b) => Value::Integer(*b as i64),
        J::Number(n) => n.as_i64().map(Value::Integer).unwrap_or_else(|| Value::Real(n.as_f64().unwrap_or(0.0))),
        J::String(s) => Value::Text(s.clone()),
        J::Object(o) => Value::Blob(o.get("b").and_then(|b| b.as_str()).and_then(|b| b64().decode(b).ok()).unwrap_or_default()),
        J::Array(_) => Value::Null,
    }
}

impl Db {
    fn remote_path(path: &Path) -> bool {
        !super::fs::remote::is_local(path)
    }

    pub fn open<P: AsRef<Path>>(path: P) -> Result<Db> {
        let path = path.as_ref();
        if Self::remote_path(path) {
            return Ok(Db::Remote { path: path.to_path_buf(), read_only: false, last_rowid: Default::default() });
        }
        rusqlite::Connection::open(path).map(Db::Local)
    }

    pub fn open_with_flags<P: AsRef<Path>>(path: P, flags: OpenFlags) -> Result<Db> {
        let path = path.as_ref();
        if Self::remote_path(path) {
            let read_only = flags.contains(OpenFlags::SQLITE_OPEN_READ_ONLY);
            return Ok(Db::Remote { path: path.to_path_buf(), read_only, last_rowid: Default::default() });
        }
        rusqlite::Connection::open_with_flags(path, flags).map(Db::Local)
    }

    pub fn open_in_memory() -> Result<Db> {
        rusqlite::Connection::open_in_memory().map(Db::Local)
    }

    fn request(&self, op: &str, sql: &str, params: &[&dyn ToSql]) -> Result<J> {
        let Db::Remote { path, read_only, .. } = self else { unreachable!() };
        let ps: Vec<J> = params.iter().map(|p| param_json(*p)).collect::<Result<_>>()?;
        let link = super::link::get().ok_or_else(|| remote_err("no server".into()))?;
        link.request(json!({ "op": op, "path": path.to_string_lossy(), "sql": sql, "params": ps, "readOnly": read_only })).map_err(remote_err)
    }

    pub fn execute(&self, sql: &str, params: &[&dyn ToSql]) -> Result<usize> {
        match self {
            Db::Local(c) => c.execute(sql, params),
            Db::Remote { last_rowid, .. } => {
                let r = self.request("db.exec", sql, params)?;
                last_rowid.set(r["lastRowid"].as_i64().unwrap_or(0));
                Ok(r["changes"].as_u64().unwrap_or(0) as usize)
            }
        }
    }

    pub fn execute_batch(&self, sql: &str) -> Result<()> {
        match self {
            Db::Local(c) => c.execute_batch(sql),
            Db::Remote { .. } => self.request("db.batch", sql, &[]).map(|_| ()),
        }
    }

    pub fn last_insert_rowid(&self) -> i64 {
        match self {
            Db::Local(c) => c.last_insert_rowid(),
            Db::Remote { last_rowid, .. } => last_rowid.get(),
        }
    }

    pub fn busy_timeout(&self, d: std::time::Duration) -> Result<()> {
        match self {
            Db::Local(c) => c.busy_timeout(d),
            Db::Remote { .. } => Ok(()),
        }
    }

    pub fn pragma_update<V: ToSql>(&self, schema: Option<&str>, name: &str, value: V) -> Result<()> {
        match self {
            Db::Local(c) => c.pragma_update(schema, name, value),
            Db::Remote { .. } => {
                let v = param_json(&value)?;
                let lit = match &v {
                    J::String(s) => format!("'{}'", s.replace('\'', "''")),
                    other => other.to_string(),
                };
                self.execute_batch(&format!("PRAGMA {name} = {lit}"))
            }
        }
    }

    /// The rows of a query, each through `f`.
    pub fn query_map<T, F>(&self, sql: &str, params: &[&dyn ToSql], mut f: F) -> Result<std::vec::IntoIter<Result<T>>>
    where
        F: FnMut(&Row) -> Result<T>,
    {
        match self {
            Db::Local(c) => {
                let mut st = c.prepare(sql)?;
                let n = st.column_count();
                let names = std::sync::Arc::new(st.column_names().into_iter().map(String::from).collect::<Vec<_>>());
                let rows = st.query_map(params, |r| (0..n).map(|i| r.get::<_, Value>(i)).collect::<Result<Vec<Value>>>())?;
                Ok(rows.map(|r| r.and_then(|vals| f(&Row(vals, names.clone())))).collect::<Vec<_>>().into_iter())
            }
            Db::Remote { .. } => {
                let r = self.request("db.query", sql, params)?;
                let names = std::sync::Arc::new(r["cols"].as_array().map(|a| a.iter().map(|c| c.as_str().unwrap_or("").to_string()).collect::<Vec<_>>()).unwrap_or_default());
                let rows = r["rows"].as_array().cloned().unwrap_or_default();
                Ok(rows.iter().map(|row| f(&Row(row.as_array().map(|a| a.iter().map(json_value).collect()).unwrap_or_default(), names.clone()))).collect::<Vec<_>>().into_iter())
            }
        }
    }

    pub fn query_row<T, F>(&self, sql: &str, params: &[&dyn ToSql], f: F) -> Result<T>
    where
        F: FnOnce(&Row) -> Result<T>,
    {
        let mut f = Some(f);
        let mut out = None;
        let rows = self.query_map(sql, params, |r| {
            if out.is_none() {
                if let Some(f) = f.take() {
                    out = Some(f(r));
                }
            }
            Ok(())
        })?;
        drop(rows);
        out.unwrap_or(Err(Error::QueryReturnedNoRows))
    }

    /// rusqlite's prepare, for code written as `let mut st = db.prepare(sql)?; st.query_map(params, f)`.
    pub fn prepare<'a>(&'a self, sql: &str) -> Result<Stmt<'a>> {
        Ok(Stmt { db: self, sql: sql.to_string() })
    }

    /// For a module that really needs rusqlite (a file on this device).
    pub fn local(&self) -> Option<&rusqlite::Connection> {
        match self {
            Db::Local(c) => Some(c),
            Db::Remote { .. } => None,
        }
    }
}

/// A statement of a Db (prepared again for each use: these are small and seldom).
pub struct Stmt<'a> {
    db: &'a Db,
    sql: String,
}

impl Stmt<'_> {
    pub fn query_map<T, F>(&mut self, params: &[&dyn ToSql], f: F) -> Result<std::vec::IntoIter<Result<T>>>
    where
        F: FnMut(&Row) -> Result<T>,
    {
        self.db.query_map(&self.sql, params, f)
    }
    pub fn execute(&mut self, params: &[&dyn ToSql]) -> Result<usize> {
        self.db.execute(&self.sql, params)
    }
}

// ---------- the server's side ----------

/// The open databases of the server's side, by path (one connection each, used one statement at a time).
fn open_dbs() -> &'static parking_lot::Mutex<std::collections::HashMap<String, std::sync::Arc<parking_lot::Mutex<rusqlite::Connection>>>> {
    static D: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<String, std::sync::Arc<parking_lot::Mutex<rusqlite::Connection>>>>> = std::sync::OnceLock::new();
    D.get_or_init(Default::default)
}

/// `db.exec`, `db.batch`, `db.query` of the phone.
pub fn serve(op: &str, req: &J) -> std::result::Result<J, String> {
    let path = req["path"].as_str().unwrap_or("");
    if !path.starts_with('/') {
        return Err("not an absolute path".into());
    }
    let conn = {
        let mut m = open_dbs().lock();
        match m.get(path) {
            Some(c) => c.clone(),
            None => {
                let flags = if req["readOnly"].as_bool() == Some(true) { OpenFlags::SQLITE_OPEN_READ_ONLY } else { OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE };
                let c = rusqlite::Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| e.to_string())?;
                let _ = c.busy_timeout(std::time::Duration::from_secs(5));
                let c = std::sync::Arc::new(parking_lot::Mutex::new(c));
                m.insert(path.to_string(), c.clone());
                c
            }
        }
    };
    let c = conn.lock();
    let sql = req["sql"].as_str().unwrap_or("");
    let params: Vec<Value> = req["params"].as_array().map(|a| a.iter().map(json_value).collect()).unwrap_or_default();
    let refs: Vec<&dyn ToSql> = params.iter().map(|v| v as &dyn ToSql).collect();
    match op {
        "db.batch" => c.execute_batch(sql).map(|_| J::Null).map_err(|e| e.to_string()),
        "db.exec" => {
            let n = c.execute(sql, refs.as_slice()).map_err(|e| e.to_string())?;
            Ok(json!({ "changes": n, "lastRowid": c.last_insert_rowid() }))
        }
        "db.query" => {
            let mut st = c.prepare(sql).map_err(|e| e.to_string())?;
            let n = st.column_count();
            let cols: Vec<String> = st.column_names().into_iter().map(String::from).collect();
            let rows = st
                .query_map(refs.as_slice(), |r| (0..n).map(|i| r.get::<_, Value>(i).map(|v| value_json(&v))).collect::<Result<Vec<J>>>())
                .map_err(|e| e.to_string())?;
            Ok(json!({ "cols": cols, "rows": J::Array(rows.filter_map(|r| r.ok()).map(J::Array).collect()) }))
        }
        _ => Err(format!("unknown {op}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_served_statements_read_alike() {
        let dir = std::env::temp_dir().join(format!("nx-osdb-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file = dir.join("t.db");
        let db = Db::open(&file).unwrap();
        db.execute_batch("CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, data BLOB, n REAL)").unwrap();
        db.execute("INSERT INTO t (name, data, n) VALUES (?1, ?2, ?3)", params!["a", vec![1u8, 2], 1.5]).unwrap();
        assert_eq!(db.last_insert_rowid(), 1);
        let rows: Vec<(i64, String)> = db.query_map("SELECT id, name FROM t", &[], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(rows, vec![(1, "a".to_string())]);
        // what the phone gets from the server's side, read the same way
        let req = json!({ "path": file.to_string_lossy(), "sql": "SELECT name, data, n FROM t WHERE id = ?1", "params": [1] });
        let served = serve("db.query", &req).unwrap();
        let names = std::sync::Arc::new(vec!["name".to_string(), "data".to_string(), "n".to_string()]);
        let row = Row(served["rows"][0].as_array().unwrap().iter().map(json_value).collect(), names);
        assert_eq!(row.get::<String>("name").unwrap(), "a");
        assert_eq!((row.get::<String>(0).unwrap(), row.get::<Vec<u8>>(1).unwrap(), row.get::<f64>(2).unwrap()), ("a".into(), vec![1, 2], 1.5));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
