//! Minimal downtime: after the full copy, the rows the source got since are carried over in catch-up runs until
//! the lag is small, then a cutover makes a last run, verifies, and tells the user to switch the application
//! (optionally making the source read-only first, where the engine allows it).
//!
//! A table is caught up by its key (rows with a key above the highest key on the target: new rows of tables
//! with growing ids) or by a column that holds the time of the last change ("updated_at"): rows changed since
//! the mark of the last run are inserted or updated. The mark is the source's highest value of that column read
//! before the run's rows, so a change made while a run reads is taken by the next one. Deleted rows are not seen
//! by either way: the verification at the cutover shows them.
use super::super::client::{Client, Ev};
use super::super::copy::{self, Place, TableMap};
use super::super::dialect::{dialect, Dialect};
use super::plan::{self, TablePlan};
use super::run::MEv;
use super::verify::{self, TableCheck, VerifyCfg};
use super::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

/// The lag of one table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Lag {
    pub table: String,
    pub target: String,
    /// "key" or the change column
    pub mode: String,
    /// rows written by the last run
    pub copied: u64,
    /// rows the target is behind (new by key / changed since the mark)
    pub lag: u64,
    /// the mark: the highest key on the target / the time of the last run
    pub mark: String,
    pub error: Option<String>,
}

impl Lag {
    pub fn to_json(&self) -> J {
        json!({ "table": self.table, "target": self.target, "mode": self.mode, "copied": self.copied, "lag": self.lag, "mark": self.mark, "error": self.error })
    }
}

// ---------- the marks ----------

fn state_key(cfg: &MigrationCfg) -> String {
    let p = |p: &Place| format!("{}|{}|{}", p.conn, p.db.as_deref().unwrap_or(""), p.schema.as_deref().unwrap_or(""));
    format!("{}>{}", p(&cfg.source), p(&cfg.target))
}

fn state_file(cfg: &MigrationCfg) -> std::path::PathBuf {
    dir().join(format!("catchup-{:08x}.json", super::super::transfer::crc32(0, state_key(cfg).as_bytes())))
}

fn load_marks(cfg: &MigrationCfg) -> HashMap<String, (String, Value)> {
    let Ok(t) = crate::os::fs::read_to_string(state_file(cfg)) else { return HashMap::new() };
    let Ok(v) = serde_json::from_str::<J>(&t) else { return HashMap::new() };
    if v["key"].as_str() != Some(state_key(cfg).as_str()) {
        return HashMap::new();
    }
    v["tables"].as_object().map(|m| m.iter().map(|(k, x)| (k.clone(), (x["column"].as_str().unwrap_or("").to_string(), copy::json_value(&x["mark"])))).collect()).unwrap_or_default()
}

fn save_marks(cfg: &MigrationCfg, marks: &HashMap<String, (String, Value)>) {
    let tables: serde_json::Map<String, J> = marks.iter().map(|(k, (c, v))| (k.clone(), json!({ "column": c, "mark": copy::value_json(v) }))).collect();
    let _ = crate::os::fs::write(state_file(cfg), json!({ "key": state_key(cfg), "at": records::now_iso(), "tables": tables }).to_string());
}

/// Forgets the marks of a migration (a new full copy starts over).
pub fn clear_marks(cfg: &MigrationCfg) {
    let _ = crate::os::fs::remove_file(state_file(cfg));
}

fn max_of(c: &Client, d: &dyn Dialect, place: &Place, table: &str, col: &str) -> Res<Value> {
    let r = c.exec(&format!("SELECT MAX({}) FROM {}", d.q(col), d.name(&place.ctx(table))?), &[])?;
    Ok(r.rows.first().and_then(|r| r.first()).cloned().unwrap_or(Value::Null))
}

/// Before the full copy: the source's highest value of every change column (the first catch-up takes the rows
/// changed from then on).
pub fn start_marks(cfg: &MigrationCfg, tables: &[TablePlan], log: &mut dyn FnMut(&str)) {
    let Ok(live) = manager::live(&cfg.source.conn) else { return };
    let d = live.dialect();
    let Ok(c) = manager::temp(&cfg.source.conn, cfg.source.db.as_deref()) else { return };
    let mut marks = HashMap::new();
    for t in tables {
        let col = cfg.catchup_column(&t.map.source);
        if col.is_empty() {
            continue;
        }
        match max_of(&c, d, &cfg.source, &t.map.source, &col) {
            Ok(v) => {
                log(&format!("Catch-up mark of {}: {} = {}", t.map.source, col, v.full_text()));
                marks.insert(t.map.source.clone(), (col, v));
            }
            Err(e) => log(&format!("The catch-up mark of {} could not be read: {}", t.map.source, e.message)),
        }
    }
    c.close();
    save_marks(cfg, &marks);
}

// ---------- one table ----------

struct Side<'a> {
    c: &'a Client,
    d: &'static dyn Dialect,
    kind: Kind,
    place: &'a Place,
}

/// The table of the migration as a plan entry (structure of the source, columns mapped for the target).
fn table_plans(cfg: &MigrationCfg, src: &Side, to: Kind) -> Res<Vec<TablePlan>> {
    let maps: Vec<TableMap> = if cfg.tables.is_empty() {
        manager::objects(&cfg.source.conn, &cfg.source.base())?.tables.unwrap_or_default().into_iter().map(|t| TableMap { source: t.name.clone(), target: t.name, columns: Vec::new() }).collect()
    } else {
        cfg.tables.clone()
    };
    let mut out = Vec::new();
    for m in maps {
        let info = copy::table_info(src.c, src.d, &src.place.ctx(&m.source))?;
        let columns = copy::merge_columns(&m.columns, plan::keep_fractions(src.kind, to, copy::default_columns(src.kind, to, &info)));
        out.push(TablePlan { info, map: TableMap { columns, ..m }, ..Default::default() });
    }
    // parents first: a new row may point at a new row of another table
    let index: HashMap<&str, usize> = out.iter().enumerate().map(|(i, t)| (t.map.source.as_str(), i)).collect();
    let deps: Vec<Vec<usize>> = out.iter().map(|t| t.info.foreign_keys.iter().filter_map(|f| index.get(f.ref_table.as_str()).copied()).collect()).collect();
    let order = copy::topo_order(&deps);
    let mut slots: Vec<Option<TablePlan>> = out.into_iter().map(Some).collect();
    Ok(order.into_iter().filter_map(|i| slots[i].take()).collect())
}

/// The highest key on the target (None: the table is empty).
fn target_max_key(tgt: &Side, t: &TablePlan, key_t: &[String]) -> Res<Option<Vec<Value>>> {
    let tname = tgt.d.name(&tgt.place.ctx(&t.map.target))?;
    let list = key_t.iter().map(|k| tgt.d.q(k)).collect::<Vec<_>>().join(", ");
    let order = key_t.iter().map(|k| format!("{} DESC", tgt.d.q(k))).collect::<Vec<_>>().join(", ");
    let sql = tgt.d.page(&format!("SELECT {list} FROM {tname}"), &order, 1, 0);
    let r = tgt.c.exec(&sql, &[])?;
    Ok(r.rows.into_iter().next())
}

/// The WHERE of the rows a run takes, and the mark the run leaves (column mode).
fn window(src: &Side, tgt: &Side, t: &TablePlan, col: &str, marks: &HashMap<String, (String, Value)>, key: &[String], key_t: &[String]) -> Res<(String, String, Option<Value>)> {
    if col.is_empty() {
        let last = target_max_key(tgt, t, key_t)?;
        let shown = last.as_ref().map(|l| l.iter().map(|v| v.full_text()).collect::<Vec<_>>().join(", ")).unwrap_or_else(|| "(empty)".into());
        return Ok((last.map(|l| copy::after_key(src.d, key, &l)).unwrap_or_default(), shown, None));
    }
    let next = max_of(src.c, src.d, src.place, &t.map.source, col)?;
    let mark = match marks.get(&t.map.source).filter(|(c, _)| c == col) {
        Some((_, v)) => v.clone(),
        // no mark yet: what the target has
        None => match plan::col_target(&t.map, col) {
            Some(tc) => max_of(tgt.c, tgt.d, tgt.place, &t.map.target, &tc)?,
            None => Value::Null,
        },
    };
    let w = if mark.is_null() { String::new() } else { format!("{} >= {}", src.d.q(col), src.d.lit(&mark)) };
    Ok((w, mark.full_text(), Some(next)))
}

fn count(side: &Side, table: &str, where_: &str) -> Res<u64> {
    let r = side.c.exec(&common::count_sql(side.d, &side.place.ctx(table), where_)?, &[])?;
    Ok(r.text(0, 0).parse().unwrap_or(0))
}

/// Writes rows into the target: an upsert by key where the engine has one, else delete-then-insert by key, in one
/// transaction per batch.
fn write_rows(tgt: &Side, tname: &str, cols: &[(String, String)], key: &[String], rows: &[Vec<Value>], identity: bool) -> Res<()> {
    let d = tgt.d;
    let params = |rows: &[Vec<Value>]| -> Vec<Value> { rows.iter().flat_map(|r| r.iter().cloned().zip(cols).map(|(v, (_, t))| copy::coerce(v, t, tgt.kind))).collect() };
    let upsert = copy::upsert_clause(d, &cols.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>(), key).is_some() && !key.is_empty();
    let per = copy::rows_per_insert(tgt.kind, cols.len(), rows.len().max(1));
    let tx = tgt.kind != Kind::Clickhouse;
    let run = || -> Res<()> {
        if tx {
            tgt.c.exec(d.begin(), &[])?;
        }
        if identity && tgt.kind == Kind::Mssql {
            tgt.c.exec(&format!("SET IDENTITY_INSERT {tname} ON"), &[])?;
        }
        if !upsert && !key.is_empty() {
            let at: Vec<usize> = key.iter().filter_map(|k| cols.iter().position(|(n, _)| n == k)).collect();
            let cond = key.iter().enumerate().map(|(i, k)| format!("{} = {}", d.q(k), copy::placeholder(d, i + 1, &cols[at[i]].1))).collect::<Vec<_>>().join(" AND ");
            let del = format!("DELETE FROM {tname} WHERE {cond}");
            for r in rows {
                let ps: Vec<Value> = at.iter().map(|&i| copy::coerce(r[i].clone(), &cols[i].1, tgt.kind)).collect();
                tgt.c.exec(&del, &ps)?;
            }
        }
        for chunk in rows.chunks(per.max(1)) {
            let sql = copy::insert_sql(d, tname, cols, chunk.len(), if upsert { Some(key) } else { None }).ok_or_else(|| SqlError::bad("No insert could be written."))?;
            tgt.c.exec(&sql, &params(chunk))?;
        }
        if identity && tgt.kind == Kind::Mssql {
            tgt.c.exec(&format!("SET IDENTITY_INSERT {tname} OFF"), &[])?;
        }
        if tx {
            tgt.c.exec(d.commit(), &[])?;
        }
        Ok(())
    };
    let r = run();
    if r.is_err() && tx {
        let _ = tgt.c.exec(d.rollback(), &[]);
    }
    r
}

/// One catch-up run of one table: the rows since the mark, written into the target. Returns rows written, the
/// new mark (column mode).
fn catch_table(src: &Side, tgt: &Side, t: &TablePlan, col: &str, marks: &HashMap<String, (String, Value)>, batch: usize, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<(u64, Option<Value>, String)> {
    let key = t.info.key().ok_or_else(|| SqlError::bad(format!("{} has no primary key or unique key: it cannot be caught up (copy it again, or give it a key).", t.map.source)))?;
    let cols: Vec<&copy::ColMap> = t.map.columns.iter().filter(|c| c.include).collect();
    let key_t: Vec<String> = key.iter().filter_map(|k| plan::col_target(&t.map, k)).collect();
    if key_t.len() != key.len() {
        return Err(SqlError::bad(format!("{}: a key column is not copied.", t.map.source)));
    }
    if !col.is_empty() && !t.info.columns.iter().any(|c| c.name == col) {
        return Err(SqlError::bad(format!("{} has no column {col}.", t.map.source)));
    }
    let (where_, shown, next) = window(src, tgt, t, col, marks, &key, &key_t)?;
    let sname = src.d.name(&src.place.ctx(&t.map.source))?;
    let tname = tgt.d.name(&tgt.place.ctx(&t.map.target))?;
    let mut sql = format!("SELECT {} FROM {sname}", cols.iter().map(|c| src.d.q(&c.source)).collect::<Vec<_>>().join(", "));
    if !where_.is_empty() {
        sql.push_str(&format!(" WHERE {where_}"));
    }
    sql.push_str(&format!(" ORDER BY {}", key.iter().map(|k| src.d.q(k)).collect::<Vec<_>>().join(", ")));
    let tcols: Vec<(String, String)> = cols.iter().map(|c| (c.target.clone(), c.type_.clone())).collect();
    let identity = t.info.columns.iter().any(|c| c.auto_increment);
    let mut reader = src.c.run(&sql, true)?;
    let mut buf: Vec<Vec<Value>> = Vec::new();
    let mut written = 0u64;
    loop {
        if cancel.load(Ordering::SeqCst) {
            reader.close();
            return Err(SqlError::new(499, "Stopped."));
        }
        let done = match reader.read(batch)? {
            Ev::Rows(rows) => {
                buf.extend(rows);
                false
            }
            Ev::Done => true,
            _ => false,
        };
        if buf.len() >= batch || (done && !buf.is_empty()) {
            write_rows(tgt, &tname, &tcols, &key_t, &buf, identity)?;
            written += buf.len() as u64;
            buf.clear();
        }
        if done {
            break;
        }
    }
    if written > 0 {
        log(&format!("{}: {written} rows caught up ({} {shown}).", t.map.source, if col.is_empty() { "after key" } else { "changed since" }));
    }
    Ok((written, next, shown))
}

/// How far behind each table is, without copying.
pub fn lag(cfg: &MigrationCfg, cancel: &AtomicBool) -> Res<Vec<Lag>> {
    with_sides(cfg, |src, tgt| {
        let marks = load_marks(cfg);
        let mut out = Vec::new();
        for t in table_plans(cfg, src, tgt.kind)? {
            if cancel.load(Ordering::SeqCst) {
                break;
            }
            out.push(lag_of(src, tgt, &t, &cfg.catchup_column(&t.map.source), &marks, 0));
        }
        Ok(out)
    })
}

fn lag_of(src: &Side, tgt: &Side, t: &TablePlan, col: &str, marks: &HashMap<String, (String, Value)>, copied: u64) -> Lag {
    let mut l = Lag { table: t.map.source.clone(), target: t.map.target.clone(), mode: if col.is_empty() { "key".into() } else { col.to_string() }, copied, ..Default::default() };
    let r = (|| -> Res<(u64, String)> {
        let key = t.info.key().ok_or_else(|| SqlError::bad("no key"))?;
        let key_t: Vec<String> = key.iter().filter_map(|k| plan::col_target(&t.map, k)).collect();
        if col.is_empty() {
            let (w, shown, _) = window(src, tgt, t, col, marks, &key, &key_t)?;
            return Ok((count(src, &t.map.source, &w)?, shown));
        }
        let mark = marks.get(&t.map.source).filter(|(c, _)| c == col).map(|(_, v)| v.clone());
        let Some(mark) = mark.filter(|m| !m.is_null()) else { return Ok((count(src, &t.map.source, "")?, "(none)".into())) };
        // strictly newer than the mark: rows changed after the last run
        Ok((count(src, &t.map.source, &format!("{} > {}", src.d.q(col), src.d.lit(&mark)))?, mark.full_text()))
    })();
    match r {
        Ok((n, m)) => {
            l.lag = n;
            l.mark = m;
        }
        Err(e) => l.error = Some(e.message),
    }
    l
}

fn with_sides<T>(cfg: &MigrationCfg, f: impl FnOnce(&Side, &Side) -> Res<T>) -> Res<T> {
    let sl = manager::live(&cfg.source.conn)?;
    let tl = manager::live(&cfg.target.conn)?;
    let sc = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tc = match manager::temp(&cfg.target.conn, cfg.target.db.as_deref()) {
        Ok(c) => c,
        Err(e) => {
            sc.close();
            return Err(e);
        }
    };
    let r = f(&Side { c: &sc, d: dialect(sl.kind), kind: sl.kind, place: &cfg.source }, &Side { c: &tc, d: dialect(tl.kind), kind: tl.kind, place: &cfg.target });
    sc.close();
    tc.close();
    r
}

/// One catch-up run over every table; returns the lag after it.
pub fn catch_up(cfg: &MigrationCfg, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<Vec<Lag>> {
    manager::live(&cfg.target.conn)?.ensure_writable("Catching up")?;
    with_sides(cfg, |src, tgt| {
        let mut marks = load_marks(cfg);
        let tables = table_plans(cfg, src, tgt.kind)?;
        let mut out = Vec::new();
        let n = tables.len().max(1);
        for (i, t) in tables.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            ev(MEv::Phase(format!("Catching up {}", t.map.source), i as f32 / n as f32));
            let col = cfg.catchup_column(&t.map.source);
            match catch_table(src, tgt, t, &col, &marks, cfg.batch.max(1), cancel, &mut |s| ev(MEv::Log(s.to_string()))) {
                Ok((copied, next, _)) => {
                    if let Some(next) = next.filter(|v| !v.is_null()) {
                        marks.insert(t.map.source.clone(), (col.clone(), next));
                        save_marks(cfg, &marks);
                    }
                    out.push(lag_of(src, tgt, t, &col, &marks, copied));
                }
                Err(e) if e.status == 499 => return Err(e),
                Err(e) => {
                    ev(MEv::Log(format!("{}: {}", t.map.source, e.message)));
                    out.push(Lag { table: t.map.source.clone(), target: t.map.target.clone(), mode: if col.is_empty() { "key".into() } else { col.clone() }, error: Some(e.message), ..Default::default() });
                }
            }
        }
        for it in super::run::advance_identities(tgt.c, tgt.kind, tgt.place, &tables) {
            if it.status == Status::Failed {
                ev(MEv::Log(format!("{}: {}", it.label(), it.error)));
            }
        }
        ev(MEv::Phase("Caught up".into(), 1.0));
        Ok(out)
    })
}

/// Catch-up runs until the whole lag is at most `max_lag` rows (or `rounds` runs, or Stop), `pause` seconds apart.
pub fn catch_up_until(cfg: &MigrationCfg, max_lag: u64, rounds: u32, pause: u64, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<Vec<Lag>> {
    let mut last = Vec::new();
    for round in 1..=rounds.max(1) {
        last = catch_up(cfg, cancel, ev)?;
        let total: u64 = last.iter().map(|l| l.lag).sum();
        ev(MEv::Log(format!("Catch-up run {round}: lag {total} rows.")));
        if total <= max_lag || last.iter().all(|l| l.error.is_some()) {
            break;
        }
        for _ in 0..pause * 10 {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    Ok(last)
}

// ---------- the cutover ----------

/// The outcome of a cutover.
#[derive(Debug, Clone, Default)]
pub struct Cutover {
    pub lag: Vec<Lag>,
    pub verify: Vec<TableCheck>,
    /// what made the source read-only, and the statement that undoes it
    pub read_only: Option<String>,
    pub undo: Option<String>,
    pub ready: bool,
    pub message: String,
}

impl Cutover {
    pub fn to_json(&self) -> J {
        json!({ "lag": self.lag.iter().map(Lag::to_json).collect::<Vec<_>>(), "verify": self.verify.iter().map(TableCheck::to_json).collect::<Vec<_>>(), "readOnly": self.read_only, "undo": self.undo, "ready": self.ready, "message": self.message })
    }
}

/// The statements that make the source read-only, and undo it; None where the engine has no such switch.
pub fn read_only_sql(kind: Kind, db: &str) -> Option<(Vec<String>, String, String)> {
    let d = dialect(kind);
    match kind.family() {
        Kind::Postgres => Some((vec![format!("ALTER DATABASE {} SET default_transaction_read_only = on", d.q(db))], format!("ALTER DATABASE {} SET default_transaction_read_only = off", d.q(db)), "new sessions of the database are read-only (sessions open now are not: restart the application)".into())),
        Kind::Mysql => Some((vec!["SET GLOBAL read_only = ON".into()], "SET GLOBAL read_only = OFF".into(), "the WHOLE server is read-only for users without SUPER / CONNECTION_ADMIN".into())),
        Kind::Mssql => Some((vec![format!("ALTER DATABASE {} SET READ_ONLY WITH ROLLBACK IMMEDIATE", d.q(db))], format!("ALTER DATABASE {} SET READ_WRITE WITH ROLLBACK IMMEDIATE", d.q(db)), "open transactions of the database were rolled back".into())),
        _ => None,
    }
}

/// The cutover: (the source read-only, when asked and possible), a last catch-up until nothing is left,
/// identities moved on, the verification, and what to do now.
pub fn cutover(cfg: &MigrationCfg, read_only: bool, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<Cutover> {
    let mut out = Cutover::default();
    let sl = manager::live(&cfg.source.conn)?;
    if read_only {
        let db = cfg.source.db.clone().unwrap_or_else(|| sl.default_db.clone());
        let Some((sqls, undo, what)) = read_only_sql(sl.kind, &db) else {
            return Err(SqlError::bad(format!("{} cannot be made read-only from here: stop the writes of your application yourself, then cut over without this option.", sl.kind.label())));
        };
        let other = if sl.kind.family() == Kind::Mssql { Some("master") } else { cfg.source.db.as_deref() };
        let c = manager::temp(&cfg.source.conn, other)?;
        let r = sqls.iter().try_for_each(|s| {
            ev(MEv::Log(format!("{s};")));
            c.exec(s, &[]).map(|_| ())
        });
        c.close();
        r.map_err(|e| SqlError::new(e.status, format!("The source could not be made read-only: {} (nothing else was done)", e.message)))?;
        out.read_only = Some(what);
        out.undo = Some(undo);
    }
    ev(MEv::Phase("Last catch-up".into(), 0.1));
    out.lag = catch_up_until(cfg, 0, 3, 1, cancel, ev)?;
    ev(MEv::Phase("Verifying".into(), 0.6));
    out.verify = verify::verify(&VerifyCfg::of_migration(cfg), cancel, &mut |s| ev(MEv::Phase(s.to_string(), 0.8)))?;
    let lag: u64 = out.lag.iter().map(|l| l.lag).sum();
    let bad: Vec<&TableCheck> = out.verify.iter().filter(|c| !c.equal).collect();
    let errors = out.lag.iter().filter(|l| l.error.is_some()).count();
    out.ready = lag == 0 && bad.is_empty() && errors == 0;
    out.message = if out.ready {
        format!("The target is in step with the source ({} tables verified equal). Switch your application to {} now{}.", out.verify.len(), place_label(&cfg.target), if out.read_only.is_some() { ", then keep or undo the read-only source" } else { "; stop its writes to the source first if they still run" })
    } else {
        let mut why = Vec::new();
        if lag > 0 {
            why.push(format!("{lag} rows are still behind"));
        }
        if errors > 0 {
            why.push(format!("{errors} tables could not be caught up"));
        }
        if !bad.is_empty() {
            why.push(format!("{} tables differ ({})", bad.len(), bad.iter().map(|c| c.table.as_str()).collect::<Vec<_>>().join(", ")));
        }
        format!("Not ready to switch: {}. Deleted rows of the source are not caught up: copy those tables again, or fix them, then cut over again.", why.join("; "))
    };
    ev(MEv::Log(out.message.clone()));
    ev(MEv::Phase("Cutover checked".into(), 1.0));
    Ok(out)
}
