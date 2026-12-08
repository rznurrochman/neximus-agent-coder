//! Continuous sync: every N minutes the new and changed rows of the source go to the target.
//!
//! Per table, how new rows are found:
//! - "key": a growing key (auto increment): rows whose key is greater than the last one copied;
//! - "updated": an updated-at column: rows whose value is at least the last one copied (the rows of that very moment
//!   are read again, so none committed later in the same second is missed; they are compared and skipped).
//! The mark of each table is kept in <data>/sql/sync/<pair>/continuous.json, moved only after the batch was written
//! on the target. Without a mark the target's own greatest value is the start (an empty target gets every row).
//! Rows are read in batches of `batch` (several per run); a key that exists on the target is updated, else
//! inserted. Deletes are not copied.
//!
//! The background job (`start` / `stop`, listed in the Background tasks menu by src/tasks/sources/sqlsync.rs) runs a
//! saved task of kind "sync" (mode continuous) on a thread of the app: each run goes through tasks::run_and_record
//! (the task's log file, its last run) and then sleeps for the interval. Jobs switched on come back after a restart
//! of the app (`resume`).
use super::*;
use crate::views::sql::sqlcore::tasks;
use std::sync::{Arc, Mutex, OnceLock};

const MAX_BATCHES: usize = 20;

fn state_file(cfg: &SyncCfg) -> std::path::PathBuf {
    twoway::pair_dir(cfg).join("continuous.json")
}

fn load_state(cfg: &SyncCfg) -> J {
    crate::os::fs::read_to_string(state_file(cfg)).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}))
}

fn save_state(cfg: &SyncCfg, v: &J) -> Res<()> {
    let f = state_file(cfg);
    if let Some(d) = f.parent() {
        crate::os::fs::create_dir_all(d).map_err(|e| SqlError::bad(format!("Cannot make {}: {e}", d.display())))?;
    }
    crate::os::fs::write(&f, serde_json::to_string_pretty(v).unwrap_or_default()).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", f.display())))
}

/// The column that finds new rows, its index in the mapped columns, and the comparison.
fn detect_col(rule: &TableRule, m: &Mapped) -> Res<(usize, &'static str)> {
    if rule.detect == "updated" {
        let at = m.updated.ok_or_else(|| SqlError::bad(format!("{}: choose the updated-at column to find changed rows.", m.source)))?;
        return Ok((at, ">="));
    }
    if m.key.len() != 1 {
        return Err(SqlError::bad(format!("{} has a key of several columns: find its new rows by an updated-at column.", m.source)));
    }
    Ok((m.key[0], ">"))
}

/// Order of two values of the detecting column (numbers by value, else canonical text).
pub fn cmp_mark(a: &Value, b: &Value) -> std::cmp::Ordering {
    twoway::newer(a, b)
}

fn mark_key(m: &Mapped) -> String {
    format!("{}>{}", m.source, m.target)
}

/// The SELECT of the next batch.
fn batch_sql(sd: &dyn Dialect, sctx: &Ctx, m: &Mapped, col: usize, op: &str, mark: Option<&Value>, batch: u64) -> Res<String> {
    let c = &m.cols[col];
    let mut conds = Vec::new();
    if !m.src_where.is_empty() {
        conds.push(format!("({})", m.src_where));
    }
    if let Some(v) = mark {
        conds.push(format!("{} {op} {}", sd.q(&c.src), sd.lit(&copy::coerce(v.clone(), &c.src_type, sd.kind()))));
    }
    let base = select_sql(sd, sctx, &m.src_names(), &conds.join(" AND "), &[])?;
    let mut order = vec![sd.q(&c.src)];
    if col != m.key[0] || m.key.len() > 1 {
        order.extend(m.key.iter().map(|&i| sd.q(&m.cols[i].src)));
    }
    Ok(sd.page(&base, &order.join(", "), batch as usize, 0))
}

/// The target's greatest value of the detecting column (the start without a mark).
fn target_max(tgt: &Client, td: &dyn Dialect, tctx: &Ctx, m: &Mapped, col: usize) -> Res<Option<Value>> {
    let r = tgt.exec(&format!("SELECT MAX({}) FROM {}", td.q(&m.cols[col].tgt), td.name(tctx)?), &[])?;
    Ok(r.rows.first().and_then(|row| row.first()).cloned().filter(|v| !v.is_null()))
}

struct Table<'a> {
    rule: &'a TableRule,
    m: Mapped,
    col: usize,
    op: &'static str,
    mark: Option<Value>,
}

fn prepare<'a>(cfg: &SyncCfg, rule: &'a TableRule, src: &Client, sd: &dyn Dialect, tgt: &Client, td: &dyn Dialect, sk: Kind, tk: Kind, state: &J) -> Res<Table<'a>> {
    let si = copy::table_info(src, sd, &cfg.source.ctx(&rule.source))?;
    let tctx = cfg.target.ctx(rule.target_name());
    let ti = copy::table_info(tgt, td, &tctx).map_err(|e| SqlError::bad(format!("The target has no table {} ({}): create it first (a one-way sync of the structure).", rule.target_name(), e.message)))?;
    let m = resolve(rule, &si, Some(&ti), sk, tk)?;
    let (col, op) = detect_col(rule, &m)?;
    let saved = &state[mark_key(&m)];
    let mark = if saved["sig"].as_str() == Some(m.signature().as_str()) && saved["detect"].as_str() == Some(rule.detect.as_str()) && !saved["mark"].is_null() {
        Some(copy::json_value(&saved["mark"]))
    } else {
        target_max(tgt, td, &tctx, &m, col)?
    };
    Ok(Table { rule, m, col, op, mark })
}

/// What the next run would copy (the preview of a continuous sync): the rows past each table's mark.
pub fn plan(cfg: &SyncCfg, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Plan> {
    let (sl, tl) = (manager::live(&cfg.source.conn)?, manager::live(&cfg.target.conn)?);
    let (sd, td) = (sl.dialect(), tl.dialect());
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tgt = manager::temp(&cfg.target.conn, cfg.target.db.as_deref())?;
    let state = load_state(cfg);
    let r = (|| {
        let mut p = Plan::default();
        for rule in rules(cfg, &src)? {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            let mut tp = TablePlan { source: rule.source.clone(), target: rule.target_name().to_string(), ..Default::default() };
            match prepare(cfg, &rule, &src, sd, &tgt, td, sl.kind, tl.kind, &state) {
                Ok(t) => {
                    let c = &t.m.cols[t.col];
                    let mut conds = Vec::new();
                    if !t.m.src_where.is_empty() {
                        conds.push(format!("({})", t.m.src_where));
                    }
                    if let Some(v) = &t.mark {
                        conds.push(format!("{} {} {}", sd.q(&c.src), t.op, sd.lit(&copy::coerce(v.clone(), &c.src_type, sd.kind()))));
                    }
                    let mut sql = format!("SELECT COUNT(*) FROM {}", sd.name(&cfg.source.ctx(&rule.source))?);
                    if !conds.is_empty() {
                        sql.push_str(&format!(" WHERE {}", conds.join(" AND ")));
                    }
                    let n: u64 = src.exec(&sql, &[])?.text(0, 0).parse().unwrap_or(0);
                    tp.counts.insert = n;
                    tp.notes.push(format!("{} {} {}: {n} rows to look at (new ones are inserted, the others updated when they differ).", c.src, t.op, t.mark.as_ref().map(|v| v.cell_text()).unwrap_or_else(|| "(the start)".into())));
                    log(&format!("{} → {}: {n} rows past the mark\n", tp.source, tp.target));
                    tp.mapped = Some(t.m);
                }
                Err(e) => {
                    log(&format!("{}: {}\n", rule.source, e.message));
                    tp.error = Some(e.message);
                }
            }
            p.tables.push(tp);
        }
        p.notes.push("Continuous sync copies new and changed rows; deletes are not copied.".into());
        Ok(p)
    })();
    src.close();
    tgt.close();
    r
}

/// One run: every table's new rows, batch after batch. `task_id` "" for a run that is not a saved task's.
pub fn run_once(cfg: &SyncCfg, task_id: &str, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<Summary> {
    let _ = task_id;
    manager::ensure_writable(&cfg.target.conn, "Syncing")?;
    let (sl, tl) = (manager::live(&cfg.source.conn)?, manager::live(&cfg.target.conn)?);
    let (sd, td) = (sl.dialect(), tl.dialect());
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tgt = manager::temp(&cfg.target.conn, cfg.target.db.as_deref())?;
    let mut state = load_state(cfg);
    let mut sum = Summary::default();
    let r = (|| {
        let mut failed = 0;
        let list = rules(cfg, &src)?;
        for rule in &list {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            match copy_table(cfg, rule, &src, sd, &tgt, td, sl.kind, tl.kind, &mut state, &mut sum, cancel, log) {
                Ok(()) => {}
                Err(e) if e.status == 499 => return Err(e),
                Err(e) => {
                    failed += 1;
                    log(&format!("{}: {}\n", rule.source, e.message));
                    sum.notes.push(format!("{}: {}", rule.source, e.message));
                }
            }
        }
        if failed > 0 && failed == list.len() {
            return Err(SqlError::bad(format!("No table could be synced: {}", sum.notes.join(" · "))));
        }
        Ok(())
    })();
    src.close();
    tgt.close();
    r?;
    log(&format!("{} rows inserted, {} updated{}.\n", sum.counts.insert, sum.counts.update, if sum.notes.is_empty() { String::new() } else { format!(", {}", plural(sum.notes.len(), "problem")) }));
    Ok(sum)
}

#[allow(clippy::too_many_arguments)]
fn copy_table(cfg: &SyncCfg, rule: &TableRule, src: &Client, sd: &dyn Dialect, tgt: &Client, td: &dyn Dialect, sk: Kind, tk: Kind, state: &mut J, sum: &mut Summary, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let mut t = prepare(cfg, rule, src, sd, tgt, td, sk, tk, state)?;
    let sctx = cfg.source.ctx(&rule.source);
    let tctx = cfg.target.ctx(rule.target_name());
    let tgt_types: Vec<&str> = t.m.cols.iter().map(|c| c.tgt_type.as_str()).collect();
    let auto = t.m.cols.iter().find(|c| c.tgt_auto).map(|c| c.tgt.clone());
    let (mut ins, mut upd) = (0u64, 0u64);
    for _ in 0..MAX_BATCHES {
        let sql = batch_sql(sd, &sctx, &t.m, t.col, t.op, t.mark.as_ref(), cfg.batch)?;
        let mut rows = Vec::new();
        stream(src, &sql, cancel, |r| {
            rows.push(r);
            Ok(())
        })?;
        if rows.is_empty() {
            break;
        }
        let keys: Vec<Vec<Value>> = rows.iter().map(|r| t.m.key.iter().map(|&i| r[i].clone()).collect()).collect();
        let there = fetch_by_keys(tgt, td, &tctx, &t.m.tgt_names(), &t.m.key, &tgt_types, &keys, cancel)?;
        let mut diffs = Vec::new();
        let mut top = t.mark.clone();
        for r in &rows {
            let v = &r[t.col];
            if top.as_ref().is_none_or(|m| cmp_mark(v, m) == std::cmp::Ordering::Greater) {
                top = Some(v.clone());
            }
            match there.get(&key_text(r, &t.m.key)) {
                None => diffs.push(RowDiff::Insert(r.clone())),
                Some(old) => {
                    let cells: Vec<(usize, Value, Value)> = r.iter().zip(old).enumerate().filter(|(i, (a, b))| !t.m.key.contains(i) && diff::canon(a) != diff::canon(b)).map(|(i, (a, b))| (i, a.clone(), b.clone())).collect();
                    if !cells.is_empty() {
                        diffs.push(RowDiff::Update { key: t.m.key.iter().map(|&i| r[i].clone()).collect(), cells });
                    }
                }
            }
        }
        let stmts = side_statements(td, &tctx, t.m.to_target(), &t.m.key, &diffs, auto.as_deref())?;
        apply::exec_statements(&cfg.target, &stmts, cancel, log)?;
        for d in &diffs {
            match d {
                RowDiff::Insert(_) => ins += 1,
                _ => upd += 1,
            }
        }
        let stuck = top.is_some() && t.mark.is_some() && top.as_ref().zip(t.mark.as_ref()).is_some_and(|(a, b)| cmp_mark(a, b) == std::cmp::Ordering::Equal);
        t.mark = top;
        state[mark_key(&t.m)] = json!({ "sig": t.m.signature(), "detect": t.rule.detect, "mark": t.mark.as_ref().map(copy::value_json).unwrap_or(J::Null), "at": records::now_ms() });
        save_state(cfg, state)?;
        if (rows.len() as u64) < cfg.batch {
            break;
        }
        if stuck {
            log(&format!("{}: more than {} rows have the same {}: raise the batch size.\n", t.m.source, cfg.batch, t.m.cols[t.col].src));
            break;
        }
    }
    if ins + upd > 0 {
        log(&format!("{} → {}: {ins} inserted, {upd} updated\n", t.m.source, t.m.target));
    }
    sum.counts.insert += ins;
    sum.counts.update += upd;
    Ok(())
}

// ---------- the background job ----------

/// What the Background tasks menu and the screens show of a continuous job.
#[derive(Debug, Clone, Default)]
pub struct BgInfo {
    pub task_id: String,
    pub name: String,
    pub label: String,
    /// the job's thread runs (between runs too)
    pub running: bool,
    /// a run is going on now
    pub busy: bool,
    pub interval_min: u32,
    pub started_at: Option<i64>,
    pub last_at: Option<i64>,
    pub last_ok: bool,
    pub last_rows: u64,
    pub total_rows: u64,
    pub runs: u64,
    pub errors: u64,
    pub last_error: Option<String>,
    pub next_at: Option<i64>,
}

impl BgInfo {
    pub fn to_json(&self) -> J {
        json!({
            "taskId": self.task_id, "name": self.name, "label": self.label, "running": self.running, "busy": self.busy, "intervalMin": self.interval_min,
            "startedAt": self.started_at, "lastAt": self.last_at, "lastOk": self.last_ok, "lastRows": self.last_rows, "totalRows": self.total_rows,
            "runs": self.runs, "errors": self.errors, "lastError": self.last_error, "nextAt": self.next_at,
        })
    }
    /// "last run 10:02 · 35 rows · next 10:07"
    pub fn status(&self) -> String {
        let mut parts = Vec::new();
        if self.busy {
            parts.push("syncing now".to_string());
        }
        match self.last_at {
            Some(at) if self.last_ok => parts.push(format!("last run {} · {} rows", records::when(at), self.last_rows)),
            Some(at) => parts.push(format!("last run {} failed: {}", records::when(at), self.last_error.clone().unwrap_or_default())),
            None if !self.busy => parts.push("not run yet".into()),
            None => {}
        }
        if self.total_rows > 0 {
            parts.push(format!("{} rows in all", self.total_rows));
        }
        if self.errors > 0 {
            parts.push(format!("{} failed run{}", self.errors, if self.errors == 1 { "" } else { "s" }));
        }
        if let (true, Some(n)) = (self.running && !self.busy, self.next_at) {
            parts.push(format!("next {}", records::when(n)));
        }
        if !self.running {
            parts.push("stopped".into());
        }
        parts.join(" · ")
    }
}

struct Job {
    info: Mutex<BgInfo>,
    stop: Arc<AtomicBool>,
}

fn jobs() -> &'static Mutex<Vec<Arc<Job>>> {
    static J: OnceLock<Mutex<Vec<Arc<Job>>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(Vec::new()))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

const ON: &str = "sqlSyncBg";

fn find(id: &str) -> Option<Arc<Job>> {
    lock(jobs()).iter().find(|j| lock(&j.info).task_id == id).cloned()
}

/// Is the background job of this task running?
pub fn running(id: &str) -> bool {
    find(id).is_some_and(|j| lock(&j.info).running)
}

/// The saved continuous tasks with their jobs (running or not).
pub fn list() -> Vec<BgInfo> {
    merge(saved())
}

/// The jobs of this run of the app, as they are now.
pub fn live() -> Vec<BgInfo> {
    lock(jobs()).iter().map(|j| lock(&j.info).clone()).collect()
}

/// The saved continuous tasks (read from the store: callers that ask often keep it a few seconds).
pub fn saved() -> Vec<BgInfo> {
    tasks::list(Some("sync"))
        .into_iter()
        .filter_map(|t| {
            let cfg = SyncCfg::from_json(&t.config);
            (cfg.mode == "continuous").then(|| BgInfo { task_id: t.id.clone(), name: t.name.clone(), label: cfg.label(), interval_min: cfg.interval_min, ..Default::default() })
        })
        .collect()
}

/// The saved tasks with the live jobs over them (a job whose task is gone is left out).
pub fn merge(saved: Vec<BgInfo>) -> Vec<BgInfo> {
    let live = live();
    saved.into_iter().map(|s| live.iter().find(|l| l.task_id == s.task_id).cloned().unwrap_or(s)).collect()
}

pub fn info(id: &str) -> Option<BgInfo> {
    list().into_iter().find(|i| i.task_id == id)
}

/// Starts the background job of a saved continuous task (nothing when it runs already).
pub fn start(id: &str) -> Res<()> {
    let task = tasks::get(id).ok_or_else(|| SqlError::new(404, "That task no longer exists."))?;
    let cfg = SyncCfg::from_json(&task.config);
    if task.kind != "sync" || cfg.mode != "continuous" {
        return Err(SqlError::bad("Only a continuous sync runs in the background."));
    }
    cfg.check()?;
    if running(id) {
        return Ok(());
    }
    let stop = Arc::new(AtomicBool::new(false));
    let job = Arc::new(Job { info: Mutex::new(BgInfo { task_id: id.into(), name: task.name.clone(), label: cfg.label(), running: true, interval_min: cfg.interval_min, started_at: Some(records::now_ms()), ..Default::default() }), stop: stop.clone() });
    {
        let mut all = lock(jobs());
        all.retain(|j| lock(&j.info).task_id != id);
        all.push(job.clone());
    }
    super::super::tasks::store_put(ON, id, &json!({ "id": id, "on": true }));
    let id = id.to_string();
    std::thread::spawn(move || {
        loop {
            if stop.load(Ordering::SeqCst) {
                break;
            }
            let Some(task) = tasks::get(&id) else { break };
            let cfg = SyncCfg::from_json(&task.config);
            {
                let mut i = lock(&job.info);
                i.busy = true;
                i.name = task.name.clone();
                i.interval_min = cfg.interval_min;
                i.label = cfg.label();
            }
            manager::notify();
            let r = tasks::run_and_record(&task, &stop, &mut |_| {});
            {
                let mut i = lock(&job.info);
                i.busy = false;
                i.runs += 1;
                i.last_at = Some(records::now_ms());
                i.last_ok = r.is_ok();
                match &r {
                    Ok(()) => i.last_error = None,
                    Err(e) => {
                        i.errors += 1;
                        i.last_rows = 0;
                        i.last_error = Some(e.message.clone());
                    }
                }
                i.next_at = Some(records::now_ms() + cfg.interval_min as i64 * 60_000);
            }
            manager::notify();
            let until = records::now_ms() + cfg.interval_min as i64 * 60_000;
            while records::now_ms() < until && !stop.load(Ordering::SeqCst) {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }
        let mut i = lock(&job.info);
        i.running = false;
        i.busy = false;
        i.next_at = None;
        drop(i);
        manager::notify();
    });
    Ok(())
}

/// Stops the job (a run going on is stopped between statements; nothing half-written stays: it is rolled back).
pub fn stop(id: &str) {
    if let Some(j) = find(id) {
        j.stop.store(true, Ordering::SeqCst);
    }
    super::super::tasks::store_delete(ON, id);
}

/// The rows of a run, for its job (called by the task's runner).
pub fn remember(id: &str, s: &Summary) {
    if let Some(j) = find(id) {
        let mut i = lock(&j.info);
        i.last_rows = s.counts.insert + s.counts.update;
        i.total_rows += i.last_rows;
    }
}

/// Starts again the jobs that were on when the app last closed (once per process).
pub fn resume() {
    static DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, Ordering::SeqCst) || cfg!(test) {
        return;
    }
    std::thread::spawn(|| {
        for doc in super::super::tasks::store_items(ON) {
            if doc["on"].as_bool() == Some(true) {
                if let Some(id) = doc["id"].as_str() {
                    if start(id).is_err() {
                        super::super::tasks::store_delete(ON, id);
                    }
                }
            }
        }
    });
}

/// The end of a job's log (the task's log file).
pub fn log_tail(id: &str) -> String {
    let t = crate::os::fs::read_to_string(tasks::log_file(id)).unwrap_or_default();
    if t.len() > 60_000 {
        let mut at = t.len() - 60_000;
        while !t.is_char_boundary(at) {
            at += 1;
        }
        t[at..].to_string()
    } else {
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_sync_continuous_batch_sql() {
        let pg = dialect(Kind::Postgres);
        let m = Mapped { source: "t".into(), target: "t".into(), cols: vec![MapCol { src: "id".into(), tgt: "id".into(), src_type: "integer".into(), ..Default::default() }, MapCol { src: "at".into(), tgt: "at".into(), src_type: "timestamp".into(), ..Default::default() }], key: vec![0], updated: Some(1), src_where: "id > 0".into(), ..Default::default() };
        let ctx = Ctx { name: Some("t".into()), ..Default::default() };
        assert_eq!(batch_sql(pg, &ctx, &m, 0, ">", Some(&Value::Int(10)), 500).unwrap(), "SELECT \"id\", \"at\" FROM \"public\".\"t\" WHERE ((id > 0) AND \"id\" > 10) ORDER BY \"id\" LIMIT 500");
        assert_eq!(batch_sql(pg, &ctx, &m, 1, ">=", Some(&Value::Text("2026-01-01 00:00:00".into())), 5).unwrap(), "SELECT \"id\", \"at\" FROM \"public\".\"t\" WHERE ((id > 0) AND \"at\" >= '2026-01-01 00:00:00') ORDER BY \"at\", \"id\" LIMIT 5");
        assert!(batch_sql(pg, &ctx, &m, 0, ">", None, 5).unwrap().contains("WHERE ((id > 0))"));
        let r = TableRule { detect: "key".into(), ..Default::default() };
        assert_eq!(detect_col(&r, &m).unwrap(), (0, ">"));
        let r = TableRule { detect: "updated".into(), ..Default::default() };
        assert_eq!(detect_col(&r, &m).unwrap(), (1, ">="));
        assert!(detect_col(&r, &Mapped { updated: None, ..m.clone() }).is_err());
        assert_eq!(cmp_mark(&Value::Int(9), &Value::Int(10)), std::cmp::Ordering::Less);
        let info = BgInfo { running: true, last_at: Some(records::now_ms()), last_ok: true, last_rows: 3, total_rows: 10, next_at: Some(records::now_ms() + 60_000), ..Default::default() };
        assert!(info.status().contains("3 rows") && info.status().contains("next"));
    }
}
