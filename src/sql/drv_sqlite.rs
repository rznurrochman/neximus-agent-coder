//! SQLite: a file on this machine (rusqlite). A running statement is stopped with sqlite3_interrupt, so a Cancel
//! keeps the connection (SQLite rolls back the transaction of an interrupted INSERT / UPDATE / DELETE).
use super::client::{Canceller, Driver, Push};
use super::*;
use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

pub struct Sqlite {
    conn: Connection,
    version: String,
}

pub fn connect(cfg: &client::Cfg) -> Res<Box<dyn Driver>> {
    if cfg.file.is_empty() {
        return Err(SqlError::bad("Choose the SQLite database file."));
    }
    let flags = if cfg.read_only { OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI } else { OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE | OpenFlags::SQLITE_OPEN_URI };
    let conn = Connection::open_with_flags(&cfg.file, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(|e| SqlError::new(502, format!("Cannot open {}: {e}", cfg.file)))?;
    let _ = conn.busy_timeout(Duration::from_secs(5));
    let _ = conn.execute_batch("PRAGMA foreign_keys = ON");
    let version: String = conn.query_row("SELECT sqlite_version()", [], |r| r.get(0)).map_err(|e| SqlError::new(502, format!("Cannot open {}: {e}", cfg.file)))?;
    Ok(Box::new(Sqlite { conn, version }))
}

fn err(e: rusqlite::Error) -> SqlError {
    let message = match &e {
        rusqlite::Error::SqliteFailure(f, Some(m)) if f.code == rusqlite::ErrorCode::OperationInterrupted => format!("{m} (cancelled)"),
        rusqlite::Error::SqliteFailure(_, Some(m)) => m.clone(),
        other => other.to_string(),
    };
    SqlError::bad(message)
}

const CATS: &[(&str, Cat)] = &[
    ("INTEGER", Cat::Num),
    ("INT", Cat::Num),
    ("REAL", Cat::Num),
    ("NUMERIC", Cat::Num),
    ("FLOAT", Cat::Num),
    ("DOUBLE", Cat::Num),
    ("DECIMAL", Cat::Num),
    ("BLOB", Cat::Bin),
    ("DATE", Cat::Date),
    ("DATETIME", Cat::Date),
    ("TIMESTAMP", Cat::Date),
    ("BOOLEAN", Cat::Num),
    ("JSON", Cat::Json),
];

/// The category of a declared type ("VARCHAR(20)", "INTEGER"...).
pub fn cat_of(decl: &str) -> Cat {
    let upper = decl.to_uppercase();
    let base = upper.split('(').next().unwrap_or("").trim().to_string();
    CATS.iter().find(|(t, _)| *t == base).map(|(_, c)| *c).unwrap_or(if upper.contains("INT") { Cat::Num } else { Cat::Text })
}

/// The columns of a statement with their declared types (read through the C API: this build of rusqlite has no
/// column_decltype feature).
fn columns(conn: &Connection, stmt: &rusqlite::Statement, sql: &str) -> Vec<Col> {
    let names: Vec<String> = stmt.column_names().into_iter().map(String::from).collect();
    let mut types = vec![String::new(); names.len()];
    if !names.is_empty() {
        use rusqlite::ffi;
        if let Ok(text) = std::ffi::CString::new(sql) {
            unsafe {
                let mut raw: *mut ffi::sqlite3_stmt = std::ptr::null_mut();
                if ffi::sqlite3_prepare_v2(conn.handle(), text.as_ptr(), -1, &mut raw, std::ptr::null_mut()) == ffi::SQLITE_OK && !raw.is_null() {
                    let n = ffi::sqlite3_column_count(raw).max(0) as usize;
                    for (i, t) in types.iter_mut().enumerate().take(n) {
                        let p = ffi::sqlite3_column_decltype(raw, i as i32);
                        if !p.is_null() {
                            *t = std::ffi::CStr::from_ptr(p).to_string_lossy().to_uppercase();
                        }
                    }
                }
                ffi::sqlite3_finalize(raw);
            }
        }
    }
    names.into_iter().zip(types).map(|(name, type_)| Col { name, cat: cat_of(&type_), type_, ..Default::default() }).collect()
}

pub fn value_of(v: ValueRef, full: bool) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => Value::Int(i),
        ValueRef::Real(f) => Value::Float(f),
        ValueRef::Text(t) => Value::text(String::from_utf8_lossy(t).into_owned(), full),
        ValueRef::Blob(b) => Value::bin(b.to_vec(), full),
    }
}

fn param(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as V;
    match v {
        Value::Null => V::Null,
        Value::Bool(b) => V::Integer(*b as i64),
        Value::Int(i) => V::Integer(*i),
        Value::Float(f) => V::Real(*f),
        Value::Text(s) => V::Text(s.clone()),
        Value::Cut { text, .. } => V::Text(text.clone()),
        Value::Bin { bytes, .. } => V::Blob(bytes.clone()),
    }
}

/// "changes" keeps its old value after statements that change no rows (DDL, PRAGMA)
fn counts(sql: &str) -> bool {
    static R: OnceLock<Regex> = OnceLock::new();
    R.get_or_init(|| Regex::new(r"(?is)^\s*(?:with\b.*?\b)?(insert|update|delete|replace)\b").expect("regex")).is_match(sql)
}

impl Driver for Sqlite {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult> {
        let mut stmt = self.conn.prepare(sql).map_err(err)?;
        let cols = columns(&self.conn, &stmt, sql);
        let ps: Vec<rusqlite::types::Value> = params.iter().map(param).collect();
        if cols.is_empty() {
            let n = stmt.execute(rusqlite::params_from_iter(ps.iter())).map_err(err)?;
            let id = self.conn.last_insert_rowid();
            return Ok(QResult { affected: Some(n as u64), insert_id: (id != 0).then(|| id.to_string()), ..Default::default() });
        }
        let width = cols.len();
        let mut rows = Vec::new();
        let mut q = stmt.query(rusqlite::params_from_iter(ps.iter())).map_err(err)?;
        while let Some(r) = q.next().map_err(err)? {
            rows.push((0..width).map(|i| r.get_ref(i).map(|v| value_of(v, false)).unwrap_or(Value::Null)).collect());
        }
        Ok(QResult { columns: cols, rows, ..Default::default() })
    }

    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        let mut stmt = self.conn.prepare(sql).map_err(err)?;
        let cols = columns(&self.conn, &stmt, sql);
        if cols.is_empty() {
            let n = stmt.raw_execute().map_err(err)?;
            let counted = counts(sql);
            let id = self.conn.last_insert_rowid();
            sink(Push::End { affected: counted.then_some(n as u64), insert_id: (counted && id != 0).then(|| id.to_string()), command: None, info: String::new() });
            return Ok(());
        }
        let width = cols.len();
        if !sink(Push::Columns(cols)) {
            return Ok(());
        }
        let mut q = stmt.raw_query();
        while let Some(r) = q.next().map_err(err)? {
            let row: Vec<Value> = (0..width).map(|i| r.get_ref(i).map(|v| value_of(v, full)).unwrap_or(Value::Null)).collect();
            if !sink(Push::Row(row)) {
                return Ok(());
            }
        }
        sink(Push::End { affected: None, insert_id: None, command: None, info: String::new() });
        Ok(())
    }

    fn in_transaction(&mut self) -> bool {
        !self.conn.is_autocommit()
    }

    fn is_dead(&mut self) -> bool {
        false
    }

    fn version(&self) -> String {
        self.version.clone()
    }

    fn id(&self) -> Option<i64> {
        None
    }

    fn canceller(&self) -> Canceller {
        let handle = Arc::new(self.conn.get_interrupt_handle());
        Arc::new(move || {
            handle.interrupt();
            Ok(())
        })
    }
}
