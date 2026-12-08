//! Saved tasks (backup, compare, transfer) and their schedules: the "sqlTasks" collection of the Neximus store,
//! the result of their last runs ("sqlTaskRuns"), systemd --user timers that run `neximus --sql-job <id>`
//! (tasks/systemd.rs), the headless runner with its log file (<data dir>/sql/jobs/<id>.log), retention and the
//! desktop notification on failure.
//!
//! The store is opened here (crate::store::Store), not through crate::app: the headless `--sql-job` mode has no
//! app, and runs happen on worker threads. It is the same SQLite file, so the screens see the same data.
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod systemd;

use super::dump::{self, BackupOpts};
use super::manager::{self, Opening};
use super::records::{self, ConnRec};
use super::*;
use serde_json::{json, Value as J};
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

pub const COLLECTION: &str = "sqlTasks";
pub const RUNS: &str = "sqlTaskRuns";

/// A saved task. `config` is what the screen of its kind saved (connection, objects, options, destination).
#[derive(Debug, Clone, Default)]
pub struct Task {
    pub id: String,
    /// backup | compare | transfer | sync
    pub kind: String,
    pub name: String,
    pub conn_id: String,
    pub config: J,
    /// a systemd OnCalendar expression ("" = not scheduled)
    pub schedule: String,
    /// retention of what the task writes (backups): keep the last N / the last N days (None = keep all)
    pub keep_last: Option<u32>,
    pub keep_days: Option<u32>,
}

impl Task {
    pub fn from_json(v: &J) -> Task {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Task { id: s("id"), kind: s("kind"), name: s("name"), conn_id: s("connId"), config: v["config"].clone(), schedule: s("schedule"), keep_last: v["keepLast"].as_u64().map(|n| n as u32), keep_days: v["keepDays"].as_u64().map(|n| n as u32) }
    }
    pub fn to_json(&self) -> J {
        json!({ "id": self.id, "kind": self.kind, "name": self.name, "connId": self.conn_id, "config": self.config, "schedule": self.schedule, "keepLast": self.keep_last, "keepDays": self.keep_days })
    }
}

/// What runs a task of one kind (headless or from a worker thread); it writes its log through `log`.
pub type Runner = fn(&Task, &AtomicBool, &mut dyn FnMut(&str)) -> Res<()>;

// ---------- the store, on any thread ----------

fn store() -> &'static Mutex<Option<crate::store::Store>> {
    static S: OnceLock<Mutex<Option<crate::store::Store>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(None))
}

fn with_store<T>(f: impl FnOnce(&crate::store::Store) -> T, fallback: T) -> T {
    let mut g = store().lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        *g = crate::store::Store::open().ok();
    }
    match g.as_ref() {
        Some(s) => f(s),
        None => fallback,
    }
}

/// The documents of a collection of the Neximus store (works without the app, on any thread).
pub fn store_items(collection: &str) -> Vec<J> {
    with_store(|s| s.items(collection), Vec::new())
}

pub fn store_put(collection: &str, id: &str, doc: &J) {
    with_store(|s| s.put(collection, id, doc), ())
}

pub fn store_delete(collection: &str, id: &str) {
    with_store(|s| s.delete(collection, id), ())
}

// ---------- tasks ----------

/// The saved tasks (of one kind).
pub fn list(kind: Option<&str>) -> Vec<Task> {
    store_items(COLLECTION).iter().map(Task::from_json).filter(|t| kind.is_none_or(|k| t.kind == k)).collect()
}

pub fn get(id: &str) -> Option<Task> {
    list(None).into_iter().find(|t| t.id == id)
}

/// Saves a task (a new id when it has none).
pub fn save(task: &Task) -> Res<()> {
    if task.name.trim().is_empty() {
        return Err(SqlError::bad("Give the task a name."));
    }
    if !matches!(task.kind.as_str(), "backup" | "compare" | "transfer" | "sync" | "migration" | "generate" | "mask") {
        return Err(SqlError::bad("Unknown kind of task."));
    }
    let mut t = task.clone();
    if t.id.is_empty() {
        t.id = records::uuid();
    }
    store_put(COLLECTION, &t.id, &t.to_json());
    Ok(())
}

/// Saves a new task and returns its id.
pub fn create(task: &Task) -> Res<String> {
    let mut t = task.clone();
    t.id = records::uuid();
    save(&t)?;
    Ok(t.id)
}

pub fn delete(id: &str) -> Res<()> {
    delete_with(&systemd::Units::user(), id)
}

/// Deletes a task, its schedule, its runs and its log.
pub fn delete_with(units: &systemd::Units, id: &str) -> Res<()> {
    systemd::remove(units, id)?;
    store_delete(COLLECTION, id);
    store_delete(RUNS, id);
    let _ = crate::os::fs::remove_file(log_file(id));
    Ok(())
}

/// Turns the timer of a task on (with its schedule) or off.
pub fn schedule(task: &Task, on: bool) -> Res<()> {
    let u = systemd::Units::user();
    if on {
        systemd::check_calendar(&task.schedule).map_err(SqlError::bad)?;
        systemd::install(&u, task)
    } else {
        systemd::remove(&u, &task.id)
    }
}

pub fn scheduled(id: &str) -> bool {
    systemd::installed(&systemd::Units::user(), id)
}

/// The last run of a task: { at, ok, message, ms, outputs }.
pub fn last_run(id: &str) -> Option<J> {
    store_items(RUNS).into_iter().find(|r| r["id"].as_str() == Some(id))
}

fn remember_run(id: &str, ok: bool, message: &str, ms: i64, outputs: &[String]) {
    store_put(RUNS, id, &json!({ "id": id, "at": records::now_ms(), "ok": ok, "message": message, "ms": ms, "outputs": outputs }));
}

pub fn log_file(id: &str) -> std::path::PathBuf {
    records::sql_dir().join("jobs").join(format!("{}.log", id.replace(['/', '\\', '.'], "_")))
}

/// Appends to a task's log file (keeps the last ~2 MB).
pub fn append_log(id: &str, text: &str) {
    let p = log_file(id);
    if let Some(d) = p.parent() {
        let _ = crate::os::fs::create_dir_all(d);
    }
    if crate::os::fs::metadata(&p).map(|m| m.len() > 4 * 1024 * 1024).unwrap_or(false) {
        if let Ok(old) = crate::os::fs::read(&p) {
            let keep = &old[old.len() - 2 * 1024 * 1024..];
            let _ = crate::os::fs::write(&p, keep);
        }
    }
    if let Ok(mut f) = crate::os::fs::OpenOptions::new().create(true).append(true).open(&p) {
        let _ = f.write_all(text.as_bytes());
    }
}

// ---------- running ----------

/// What runs a kind of task.
pub fn runner(kind: &str) -> Option<Runner> {
    match kind {
        "backup" => Some(run_backup_task),
        "compare" => Some(super::diff::run_task),
        "transfer" => Some(super::copy::run_task),
        "sync" => Some(super::sync::run_task),
        "migration" => Some(super::migration::run_task),
        "generate" => Some(super::fakegen::whole::run_task),
        "mask" => Some(super::mask::run_task),
        _ => None,
    }
}

/// Runs a task now.
pub fn run(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let f = runner(&task.kind).ok_or_else(|| SqlError::new(501, format!("Running {} tasks is not built into this version yet.", task.kind)))?;
    f(task, cancel, log)
}

static OUTPUTS: Mutex<std::collections::BTreeMap<String, Vec<String>>> = Mutex::new(std::collections::BTreeMap::new());

/// Runs a task now and remembers how it went (the log file too). For the screens: call it on a thread.
pub fn run_and_record(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let started = records::now_ms();
    let id = task.id.clone();
    append_log(&id, &format!("\n=== {} · {} ({}) ===\n", records::now_iso(), task.name, task.kind));
    let mut both = |s: &str| {
        append_log(&id, s);
        log(s);
    };
    let r = run(task, cancel, &mut both);
    let ms = records::now_ms() - started;
    let outputs = OUTPUTS.lock().unwrap_or_else(|e| e.into_inner()).remove(&id).unwrap_or_default();
    match &r {
        Ok(()) => {
            append_log(&id, &format!("=== finished in {} s ===\n", ms / 1000));
            remember_run(&id, true, "", ms, &outputs);
        }
        Err(e) => {
            append_log(&id, &format!("=== FAILED: {} ===\n", e.message));
            remember_run(&id, false, &e.message, ms, &outputs);
        }
    }
    r
}

/// Connects a saved connection without asking anything (the saved password, the saved SSH server). True when it
/// was connected here (and should be disconnected afterwards).
pub fn connect_saved(conn_id: &str) -> Res<bool> {
    if manager::is_connected(conn_id) {
        return Ok(false);
    }
    let doc = store_items("databases").into_iter().find(|d| d["id"].as_str() == Some(conn_id)).ok_or_else(|| SqlError::bad("The connection of this task no longer exists."))?;
    let rec = ConnRec::from_json(&doc);
    let mut password = String::new();
    if !rec.kind().is_file() {
        if !rec.save_password && !rec.kind().is_http() {
            return Err(SqlError::new(401, format!("{} does not save its password, so a task cannot connect on its own. Edit the connection and save the password.", rec.name)));
        }
        if rec.has_password() {
            password = crate::secrets::unprotect(&rec.password_enc).map_err(|_| SqlError::new(401, format!("The saved password of {} could not be decrypted.", rec.name)))?;
        }
    }
    let server = if !rec.ssh_server_id.is_empty() && !rec.kind().is_file() {
        let mut s = dump::sftp::server(&rec.ssh_server_id)?;
        if !rec.ssh_jump_server_id.is_empty() {
            s.jump = Some(Box::new(dump::sftp::server(&rec.ssh_jump_server_id)?));
        }
        Some(s)
    } else {
        None
    };
    manager::connect(&rec, &Opening { password, server, trust: Vec::new() }).map_err(|e| if e.host_key.is_some() { SqlError::new(409, format!("{} Connect once from the SQL menu to trust the SSH host key.", e.message)) } else { e })?;
    Ok(true)
}

/// The backup kind: runs the backup on a thread of its own (its job shows in the backup screens), forwards its
/// log, then applies the retention.
fn run_backup_task(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let opts = BackupOpts::from_json(&task.config);
    let ours = connect_saved(&task.conn_id)?;
    let result = (|| -> Res<()> {
        let live = manager::live(&task.conn_id)?;
        let db = if live.kind.single_db() { String::new() } else if opts.db.is_empty() { live.default_db.clone() } else { opts.db.clone() };
        let conn_name = live.name.lock().map(|n| n.clone()).unwrap_or_default();
        let prefix = opts.prefix(&db, &conn_name);
        let job = dump::register_job(&task.conn_id, "backup", &db, &opts.dest.label(), Some(task.id.clone()));
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        dump::tee(&job.id, move |s| {
            let _ = tx.send(s.to_string());
        });
        let (conn, o, j) = (task.conn_id.clone(), opts.clone(), job.clone());
        let worker = std::thread::spawn(move || {
            let r = dump::run_backup(&conn, &o, &j);
            dump::finish_job(&j, &r);
            r
        });
        // the log as it comes, and Stop
        loop {
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(line) => log(&line),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if cancel.load(Ordering::SeqCst) {
                        dump::cancel(&job.id);
                    }
                    if worker.is_finished() {
                        while let Ok(line) = rx.try_recv() {
                            log(&line);
                        }
                        break;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        let outputs = worker.join().map_err(|_| SqlError::new(500, "The backup thread failed."))??;
        OUTPUTS.lock().unwrap_or_else(|e| e.into_inner()).insert(task.id.clone(), outputs);
        if task.keep_last.is_some() || task.keep_days.is_some() {
            dump::apply_retention(&opts.dest, &prefix, task.keep_last, task.keep_days, log)?;
        }
        Ok(())
    })();
    if ours {
        manager::disconnect(&task.conn_id);
    }
    result
}

fn notify(title: &str, body: &str) {
    if !cfg!(test) && dump::find_local("notify-send").is_some() {
        let _ = crate::os::process::Command::new("notify-send").args(["-a", "Neximus", "-u", "critical", title, body]).status();
    }
}

/// The headless `neximus --sql-job <id>` mode: runs the task, logs, applies retention, notifies on failure.
/// Returns the process exit code.
pub fn run_job_cli(id: &str) -> i32 {
    let Some(task) = get(id) else {
        let msg = format!("neximus --sql-job: there is no saved task {id}");
        eprintln!("{msg}");
        append_log(id, &format!("{} {msg}\n", records::now_iso()));
        notify("Neximus SQL task", &msg);
        return 2;
    };
    let cancel = AtomicBool::new(false);
    let r = run_and_record(&task, &cancel, &mut |s| eprint!("{s}"));
    manager::disconnect_all();
    match r {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("neximus --sql-job: {} failed: {}", task.name, e.message);
            notify(&format!("SQL task failed: {}", task.name), &format!("{}\nLog: {}", e.message, log_file(id).display()));
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_tasks_json_round_trip() {
        let t = Task { id: "x".into(), kind: "backup".into(), name: "n".into(), conn_id: "c".into(), config: json!({"db": "shop"}), schedule: "hourly".into(), keep_last: Some(3), keep_days: None };
        let b = Task::from_json(&t.to_json());
        assert_eq!((b.id, b.kind, b.name, b.conn_id, b.schedule, b.keep_last, b.keep_days), ("x".into(), "backup".into(), "n".into(), "c".into(), "hourly".into(), Some(3), None));
        assert_eq!(b.config["db"], "shop");
        assert!(runner("backup").is_some());
        assert!(runner("nope").is_none());
    }
}
