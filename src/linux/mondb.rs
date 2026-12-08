//! Monitor menu history: its own SQLite file, monitor.db next to neximus.db, with the schema of
//! legacy/server/monitor-db.js so both apps read and write it. Rows come every 10 s per monitored machine; rows older
//! than an hour are folded into 1-minute averages, and those are kept for the retention.
use super::collect::{downsample, Row, HISTORY_FIELDS};
use parking_lot::Mutex;
use crate::os::db::{params, Db as Connection};
use std::sync::OnceLock;

const RAW: i64 = 0;
const MINUTE: i64 = 1;
const RAW_KEEP_MS: i64 = 3600 * 1000;

static DB: OnceLock<Mutex<Option<Connection>>> = OnceLock::new();

pub fn path() -> std::path::PathBuf {
    crate::store::machine_data_dir().join("monitor.db")
}

pub fn open(file: &std::path::Path) -> rusqlite::Result<Connection> {
    if let Some(dir) = file.parent() {
        let _ = crate::os::fs::create_dir_all(dir);
    }
    let db = Connection::open(file)?;
    db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;")?;
    let cols = HISTORY_FIELDS.iter().map(|f| format!("{f} REAL")).collect::<Vec<_>>().join(", ");
    db.execute_batch(&format!(
        "CREATE TABLE IF NOT EXISTS samples (
            host TEXT NOT NULL, res INTEGER NOT NULL, at INTEGER NOT NULL,
            {cols},
            PRIMARY KEY (host, res, at)
          ) WITHOUT ROWID;
          CREATE TABLE IF NOT EXISTS events (id INTEGER PRIMARY KEY AUTOINCREMENT, at INTEGER NOT NULL, data TEXT NOT NULL);"
    ))?;
    Ok(db)
}

/// Runs `f` with the shared connection (opened the first time). Off the UI thread is fine.
pub fn with<R>(f: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R, String> {
    let cell = DB.get_or_init(|| Mutex::new(None));
    let mut guard = cell.lock();
    if guard.is_none() {
        *guard = Some(open(&path()).map_err(|e| format!("monitor.db: {e}"))?);
    }
    f(guard.as_ref().unwrap()).map_err(|e| format!("monitor.db: {e}"))
}

fn insert(db: &Connection, host: &str, res: i64, row: &Row) -> rusqlite::Result<()> {
    let sql = format!(
        "INSERT OR REPLACE INTO samples (host, res, at, {}) VALUES (?, ?, ?, {})",
        HISTORY_FIELDS.join(", "),
        HISTORY_FIELDS.iter().map(|_| "?").collect::<Vec<_>>().join(", ")
    );
    let mut values: Vec<rusqlite::types::Value> = vec![host.to_string().into(), res.into(), row.at.into()];
    for v in row.v {
        values.push(match v.filter(|x| x.is_finite()) {
            Some(x) => x.into(),
            None => rusqlite::types::Value::Null,
        });
    }
    let refs: Vec<&dyn rusqlite::ToSql> = values.iter().map(|v| v as &dyn rusqlite::ToSql).collect();
    db.execute(&sql, &refs)?;
    Ok(())
}

pub fn add(db: &Connection, host: &str, row: &Row) -> rusqlite::Result<()> {
    insert(db, host, RAW, row)
}

fn read_rows(db: &Connection, sql: &str, p: &[&dyn rusqlite::ToSql]) -> rusqlite::Result<Vec<Row>> {
    let rows = db.query_map(sql, p, |r| {
        let mut v = [None; 11];
        for (i, slot) in v.iter_mut().enumerate() {
            *slot = r.get::<Option<f64>>(i + 1)?;
        }
        Ok(Row { at: r.get(0)?, v })
    })?;
    rows.collect()
}

/// Rows of `host` since `from`, averaged into about `points` buckets. Returns (bucket ms, rows).
pub fn history(db: &Connection, host: &str, from: i64, points: i64, now: i64) -> rusqlite::Result<(i64, Vec<Row>)> {
    let rows = read_rows(db, &format!("SELECT at, {} FROM samples WHERE host = ? AND at >= ? ORDER BY at", HISTORY_FIELDS.join(", ")), params![host, from])?;
    let span = now - from;
    let bucket = ((span as f64 / points as f64 / 10_000.0).round() as i64 * 10_000).max(10_000);
    Ok((bucket, downsample(&rows, bucket)))
}

/// Folds raw rows older than an hour into minutes, and drops what is older than the retention.
pub fn compact(db: &Connection, retention_days: i64, now: i64) -> rusqlite::Result<()> {
    let cutoff = (now - RAW_KEEP_MS).div_euclid(60_000) * 60_000;
    db.execute_batch("BEGIN IMMEDIATE")?;
    let result = (|| -> rusqlite::Result<()> {
        let hosts: Vec<String> = {
            let r = db.query_map("SELECT DISTINCT host FROM samples WHERE res = ? AND at < ?", params![RAW, cutoff], |r| r.get::<String>(0))?;
            r.collect::<rusqlite::Result<_>>()?
        };
        for host in hosts {
            let rows = read_rows(db, &format!("SELECT at, {} FROM samples WHERE host = ? AND res = ? AND at < ?", HISTORY_FIELDS.join(", ")), params![host, RAW, cutoff])?;
            for row in downsample(&rows, 60_000) {
                insert(db, &host, MINUTE, &row)?;
            }
        }
        db.execute("DELETE FROM samples WHERE res = ? AND at < ?", params![RAW, cutoff])?;
        db.execute("DELETE FROM samples WHERE at < ?", params![now - retention_days * 86_400_000])?;
        db.execute("DELETE FROM events WHERE at < ?", params![now - retention_days * 86_400_000])?;
        Ok(())
    })();
    match result {
        Ok(()) => db.execute_batch("COMMIT"),
        Err(e) => {
            let _ = db.execute_batch("ROLLBACK");
            Err(e)
        }
    }
}

/// Saves an alert event (the JSON of legacy: at, kind, host, hostName, ruleId, metric, threshold, forMinutes,
/// value, message). Returns its id.
pub fn add_event(db: &Connection, event: &serde_json::Value) -> rusqlite::Result<i64> {
    db.execute("INSERT INTO events (at, data) VALUES (?, ?)", params![event["at"].as_i64().unwrap_or(0), event.to_string()])?;
    Ok(db.last_insert_rowid())
}

/// The newest events first, each with its id.
pub fn events(db: &Connection, limit: i64) -> rusqlite::Result<Vec<serde_json::Value>> {
    let rows = db.query_map("SELECT id, data FROM events ORDER BY id DESC LIMIT ?", params![limit], |r| Ok((r.get::<i64>(0)?, r.get::<String>(1)?)))?;
    let mut out = Vec::new();
    for row in rows {
        let (id, data) = row?;
        let mut v: serde_json::Value = serde_json::from_str(&data).unwrap_or_else(|_| serde_json::json!({}));
        v["id"] = serde_json::json!(id);
        out.push(v);
    }
    Ok(out)
}

#[allow(dead_code)]
pub fn clear_events(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch("DELETE FROM events")
}

pub fn clear_events_upto(db: &Connection, id: i64) -> rusqlite::Result<()> {
    db.execute("DELETE FROM events WHERE id <= ?", params![id]).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_and_compact() {
        let dir = std::env::temp_dir().join(format!("nx-mondb-{}", std::process::id()));
        let db = open(&dir.join("monitor.db")).unwrap();
        let now = 10 * 3_600_000;
        for i in 0..12 {
            let mut v = [None; 11];
            v[0] = Some(i as f64);
            add(&db, "local", &Row { at: now - 2 * 3_600_000 + i * 10_000, v }).unwrap();
            add(&db, "local", &Row { at: now - 60_000 + i * 1_000, v }).unwrap();
        }
        let (bucket, rows) = history(&db, "local", now - 3 * 3_600_000, 360, now).unwrap();
        assert_eq!(bucket, 30_000);
        assert!(!rows.is_empty());
        compact(&db, 7, now).unwrap();
        let n: i64 = db.query_row("SELECT COUNT(*) FROM samples WHERE res = 0", &[], |r| r.get(0)).unwrap();
        assert_eq!(n, 12);
        let m: i64 = db.query_row("SELECT COUNT(*) FROM samples WHERE res = 1", &[], |r| r.get(0)).unwrap();
        assert_eq!(m, 2);
        let id = add_event(&db, &serde_json::json!({"at": now, "kind": "fire", "message": "x"})).unwrap();
        let ev = events(&db, 10).unwrap();
        assert_eq!(ev[0]["id"], id);
        let _ = crate::os::fs::remove_dir_all(dir);
    }
}
