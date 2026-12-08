//! Backup and restore of the SQL menu as jobs with a live log (legacy/server/sql/dump.js).
//!   MySQL / MariaDB: mysqldump (mariadb-dump) and mysql (mariadb)
//!   PostgreSQL:      pg_dump, and psql (plain SQL) or pg_restore (custom format)
//!   SQLite:          VACUUM INTO (a database copy) or an SQL script written here; no tools needed
//! The tools run on this machine, or on the SSH server the connection tunnels through. Passwords travel in the
//! environment (local) or on stdin (SSH), never on a command line.
//!
//! Phase 2 adds the built-in engine (native.rs: a dump through our own clients for every engine with a driver,
//! restore.rs: a streaming restore), compression and encryption (stream.rs, crypt.rs), remote destinations (an SSH
//! server over SFTP, S3-compatible storage), safe restores (preview, a new database by default, chosen tables,
//! SHA-256 checksums) and the backups that saved tasks run (`run_backup`, `apply_retention`).
#[allow(unused_imports)]
use crate::os::NxPath;
pub mod crypt;
pub mod native;
pub mod restore;
pub mod s3;
pub mod sftp;
pub mod stream;
pub mod web;
#[cfg(test)]
mod livetest;

use super::client::Ev;
use super::manager::{self, Live};
use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use crate::os::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

const LOG_LIMIT: usize = 300 * 1024;
const KEEP_JOBS: usize = 30;

#[derive(Debug, Clone, Default)]
pub struct Job {
    pub id: String,
    pub conn_id: String,
    pub conn_name: String,
    /// backup | restore
    pub action: String,
    pub db: String,
    /// local | server
    pub where_: String,
    pub file: String,
    /// running | done | error | cancelled
    pub state: String,
    pub log: String,
    pub error: Option<String>,
    pub size: Option<u64>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    cancelled: Arc<AtomicBool>,
    /// 0..1 when known
    pub progress: Option<f32>,
    /// what a finished backup wrote (paths, or names at the remote destination)
    pub outputs: Vec<String>,
    /// the saved task that runs it
    pub task: Option<String>,
}

fn jobs() -> &'static Mutex<Vec<Job>> {
    static J: OnceLock<Mutex<Vec<Job>>> = OnceLock::new();
    J.get_or_init(|| Mutex::new(Vec::new()))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The jobs, oldest first (with the end of their log).
pub fn list() -> Vec<Job> {
    lock(jobs()).clone()
}

pub fn cancel(job: &str) {
    if let Some(j) = lock(jobs()).iter().find(|j| j.id == job && j.state == "running") {
        j.cancelled.store(true, Ordering::SeqCst);
    }
    manager::notify();
}

/// Forgets the finished jobs.
pub fn clear() {
    lock(jobs()).retain(|j| j.state == "running");
    manager::notify();
}

type Tee = Arc<dyn Fn(&str) + Send + Sync>;

fn tees() -> &'static Mutex<std::collections::HashMap<String, Tee>> {
    static T: OnceLock<Mutex<std::collections::HashMap<String, Tee>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

/// Also hands every line of a job's log to `f` (the log file of a saved task).
pub fn tee(job: &str, f: impl Fn(&str) + Send + Sync + 'static) {
    lock(tees()).insert(job.to_string(), Arc::new(f));
}

fn print(id: &str, text: &str) {
    let t = lock(tees()).get(id).cloned();
    if let Some(t) = t {
        t(text);
    }
    if let Some(j) = lock(jobs()).iter_mut().find(|j| j.id == id) {
        j.log.push_str(text);
        if j.log.len() > LOG_LIMIT {
            let mut cut = j.log.len() - LOG_LIMIT;
            while !j.log.is_char_boundary(cut) {
                cut += 1;
            }
            j.log.drain(..cut);
        }
    }
    manager::notify();
}

fn names(kind: Kind) -> Vec<(&'static str, Vec<&'static str>)> {
    match kind.family() {
        Kind::Mysql => vec![("dump", vec!["mysqldump", "mariadb-dump"]), ("restore", vec!["mysql", "mariadb"])],
        Kind::Postgres => vec![("dump", vec!["pg_dump"]), ("restore", vec!["psql"]), ("restoreCustom", vec!["pg_restore"])],
        _ => Vec::new(),
    }
}

pub fn find_local(name: &str) -> Option<String> {
    std::env::var_os("PATH").and_then(|p| crate::os::first_file(&std::env::split_paths(&p).map(|d| d.join(name)).collect::<Vec<_>>(), false)).map(|f| f.to_string_lossy().into_owned())
}

/// Which tools exist where.
#[derive(Debug, Clone, Default)]
pub struct Tools {
    /// SQLite: nothing to find
    pub built_in: bool,
    /// role -> "mysqldump / mariadb-dump"
    pub names: Vec<(String, String)>,
    pub local: Vec<(String, Option<String>)>,
    /// None: no SSH server to run them on
    pub server: Option<Vec<(String, Option<String>)>>,
    pub server_name: Option<String>,
}

impl Tools {
    pub fn get(list: &[(String, Option<String>)], role: &str) -> Option<String> {
        list.iter().find(|(r, _)| r == role).and_then(|(_, p)| p.clone())
    }
    pub fn name(&self, role: &str) -> String {
        self.names.iter().find(|(r, _)| r == role).map(|(_, n)| n.clone()).unwrap_or_default()
    }
}

/// shell single quotes
fn shq(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

pub fn tools(id: &str) -> Res<Tools> {
    let live = manager::live(id)?;
    let set = names(live.kind);
    if set.is_empty() {
        return Ok(Tools { built_in: true, ..Default::default() });
    }
    let local = set.iter().map(|(role, list)| (role.to_string(), list.iter().find_map(|n| find_local(n)))).collect();
    let mut server = None;
    if let Some(t) = &live.tunnel {
        let all: Vec<&str> = set.iter().flat_map(|(_, l)| l.iter().copied()).collect();
        let mut out = String::new();
        let cmd = format!("for t in {}; do p=$(command -v \"$t\" 2>/dev/null) && echo \"$t=$p\"; done; true", all.join(" "));
        let _ = tunnel::exec(&t.server, &cmd, "", &AtomicBool::new(false), &mut |s| out.push_str(s));
        let found: Vec<(String, String)> = out.lines().filter_map(|l| l.trim().split_once('=').map(|(a, b)| (a.to_string(), b.to_string()))).collect();
        server = Some(set.iter().map(|(role, list)| (role.to_string(), list.iter().find_map(|n| found.iter().find(|(f, _)| f == n).map(|(_, p)| p.clone())))).collect());
    }
    Ok(Tools { built_in: false, names: set.iter().map(|(r, l)| (r.to_string(), l.join(" / "))).collect(), local, server, server_name: live.tunnel.as_ref().map(|t| t.server_name.clone()) })
}

#[derive(Debug, Clone, Default)]
pub struct DumpReq {
    pub action: String,
    pub db: String,
    pub where_: String,
    pub file: String,
    /// plain | custom (PostgreSQL), db | sql (SQLite)
    pub format: String,
    pub schema_only: bool,
    pub data_only: bool,
    pub overwrite: bool,
}

/// Starts a backup or a restore. An existing backup file gives a 409 with `exists` in the message's status 412.
pub fn start(id: &str, req: &DumpReq) -> Res<String> {
    let live = manager::live(id)?;
    if req.action != "backup" && req.action != "restore" {
        return Err(SqlError::bad("Unknown action."));
    }
    if live.kind == Kind::Mssql {
        return Err(SqlError::new(501, client::MSSQL_MISSING));
    }
    if req.action == "restore" && live.read_only() {
        return Err(SqlError::new(403, "Restoring is not possible: the connection is read-only."));
    }
    let target = req.file.trim().to_string();
    if target.is_empty() {
        return Err(SqlError::bad("Choose a file."));
    }
    let on_server = req.where_ == "server";
    if on_server && live.tunnel.is_none() {
        return Err(SqlError::bad("This connection has no SSH server to run the tools on."));
    }
    if live.kind == Kind::Sqlite || !on_server {
        let p = Path::new(&target);
        if !p.is_absolute() {
            return Err(SqlError::bad("The file must be an absolute path on this machine."));
        }
        if req.action == "restore" && !p.nx_exists() {
            return Err(SqlError::bad(format!("{target} does not exist.")));
        }
        if req.action == "backup" && !p.parent().is_some_and(|d| d.nx_exists()) {
            return Err(SqlError::bad(format!("The folder {} does not exist.", p.parent().map(|d| d.display().to_string()).unwrap_or_default())));
        }
        if req.action == "backup" && p.nx_exists() && !req.overwrite {
            return Err(SqlError::new(412, format!("{target} already exists.")));
        }
    } else if !target.starts_with('/') {
        return Err(SqlError::bad("The file must be an absolute path on the server, e.g. /var/backups/shop.sql"));
    }
    let db = if live.kind == Kind::Sqlite { String::new() } else if req.db.is_empty() { live.default_db.clone() } else { req.db.clone() };
    if live.kind != Kind::Sqlite && db.is_empty() {
        return Err(SqlError::bad("Choose a database."));
    }
    let job = Job {
        id: records::uuid(),
        conn_id: id.to_string(),
        conn_name: lock(&live.name).clone(),
        action: req.action.clone(),
        db: db.clone(),
        where_: if live.kind == Kind::Sqlite { "local".into() } else if on_server { "server".into() } else { "local".into() },
        file: target.clone(),
        state: "running".into(),
        started_at: records::now_ms(),
        cancelled: Arc::new(AtomicBool::new(false)),
        ..Default::default()
    };
    let job_id = job.id.clone();
    {
        let mut all = lock(jobs());
        all.push(job.clone());
        let finished: Vec<String> = all.iter().filter(|j| j.state != "running").map(|j| j.id.clone()).collect();
        if finished.len() > KEEP_JOBS {
            let drop: Vec<String> = finished[..finished.len() - KEEP_JOBS].to_vec();
            all.retain(|j| !drop.contains(&j.id));
        }
    }
    manager::notify();
    let req = req.clone();
    std::thread::spawn(move || {
        let run = match live.kind {
            Kind::Mysql | Kind::Tidb => mysql(&live, &job, &req),
            Kind::Postgres | Kind::Cockroach => postgres(&live, &job, &req),
            Kind::Sqlite => sqlite(&live, &job, &req),
            Kind::Mssql => Err(SqlError::new(501, client::MSSQL_MISSING)),
            k => Err(client::missing(k)),
        };
        let cancelled = job.cancelled.load(Ordering::SeqCst);
        let what = if job.action == "backup" { "Backup" } else { "Restore" };
        match &run {
            Ok(()) => print(&job.id, &format!("\n{what} finished.\n")),
            Err(e) => {
                print(&job.id, &format!("\n{}\n", if cancelled { "Cancelled.".to_string() } else { format!("Failed: {}", e.message) }));
                // a half-written dump must not look like a backup
                if job.action == "backup" && job.where_ == "local" {
                    let _ = crate::os::fs::remove_file(&job.file);
                }
            }
        }
        if let Some(j) = lock(jobs()).iter_mut().find(|j| j.id == job.id) {
            j.state = match (&run, cancelled) {
                (Ok(()), _) => "done".into(),
                (Err(_), true) => "cancelled".into(),
                _ => "error".into(),
            };
            j.error = run.as_ref().err().filter(|_| !cancelled).map(|e| e.message.clone());
            j.ended_at = Some(records::now_ms());
            if j.action == "backup" && j.where_ == "local" && run.is_ok() {
                j.size = crate::os::fs::metadata(&j.file).ok().map(|m| m.len());
            }
        }
        manager::notify();
    });
    Ok(job_id)
}

/// ": <what the tool said last>"
fn last_line(text: &str) -> String {
    text.trim().lines().rev().find(|l| !l.trim().is_empty()).map(|l| format!(": {}", l.trim().chars().take(300).collect::<String>())).unwrap_or_else(|| ".".into())
}

fn base(p: &str) -> String {
    Path::new(p).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| p.to_string())
}

/// Whether a mysql / mysqldump program is MariaDB's (its TLS options have other names than MySQL's).
fn is_mariadb_tool(exe: &str) -> bool {
    static SEEN: Mutex<Option<HashMap<String, bool>>> = Mutex::new(None);
    if let Some(known) = lock(&SEEN).get_or_insert_with(HashMap::new).get(exe) {
        return *known;
    }
    let out = Command::new(exe).arg("--version").stdin(Stdio::null()).output();
    let maria = out.map(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("mariadb")).unwrap_or(false);
    lock(&SEEN).get_or_insert_with(HashMap::new).insert(exe.to_string(), maria);
    maria
}

/// The TLS settings of the connection for a tool run on this machine: (arguments put first, environment).
///
/// A connection that checks the server's certificate ("verify", with a CA file) must not send its password and the
/// whole dump over a link nobody checked, which "PGSSLMODE=require" (and no option at all for mysqldump) did. Through
/// an SSH tunnel the tool talks to 127.0.0.1, so the chain is checked and the host name is not.
fn tool_tls(live: &Live, exe: &str) -> (Vec<String>, Vec<(String, String)>) {
    let cfg = &live.cfg;
    if cfg.ssl.is_empty() || cfg.ssl == "off" {
        return (Vec::new(), Vec::new());
    }
    let checked = cfg.ssl == "verify" && !cfg.ca_file.is_empty();
    let tunneled = live.tunnel.is_some();
    let client_cert = !cfg.cert_file.is_empty() && !cfg.key_file.is_empty();
    match live.kind.family() {
        Kind::Postgres => {
            let mut env: Vec<(String, String)> = Vec::new();
            if checked {
                env.push(("PGSSLMODE".into(), if tunneled { "verify-ca" } else { "verify-full" }.into()));
                env.push(("PGSSLROOTCERT".into(), cfg.ca_file.clone()));
            } else {
                env.push(("PGSSLMODE".into(), "require".into()));
            }
            if client_cert {
                env.push(("PGSSLCERT".into(), cfg.cert_file.clone()));
                env.push(("PGSSLKEY".into(), cfg.key_file.clone()));
            }
            (Vec::new(), env)
        }
        Kind::Mysql => {
            let mut args: Vec<String> = Vec::new();
            if is_mariadb_tool(exe) {
                args.push("--ssl".into());
                if checked && !tunneled {
                    args.push("--ssl-verify-server-cert".into());
                }
            } else {
                args.push(format!("--ssl-mode={}", if !checked { "REQUIRED" } else if tunneled { "VERIFY_CA" } else { "VERIFY_IDENTITY" }));
            }
            if checked {
                args.push(format!("--ssl-ca={}", cfg.ca_file));
            }
            if client_cert {
                args.push(format!("--ssl-cert={}", cfg.cert_file));
                args.push(format!("--ssl-key={}", cfg.key_file));
            }
            (args, Vec::new())
        }
        _ => (Vec::new(), Vec::new()),
    }
}

/// Runs a tool: locally with the password in `password_var`, or on the SSH server with the password on stdin.
fn tool(live: &Live, job: &Job, roles: &[&str], args: &[String], env: &[(String, String)], password_var: &str, stdin_file: Option<&str>, stdout_file: Option<&str>) -> Res<()> {
    let label = if live.kind.family() == Kind::Mysql { "MySQL / MariaDB" } else { "PostgreSQL" };
    let list: Vec<&str> = names(live.kind).into_iter().filter(|(r, _)| roles.contains(r)).flat_map(|(_, l)| l).collect();
    let redirs = format!("{}{}", stdin_file.map(|f| format!(" < {f}")).unwrap_or_default(), stdout_file.map(|f| format!(" > {f}")).unwrap_or_default());
    if job.where_ == "local" {
        let exe = list.iter().find_map(|n| find_local(n)).ok_or_else(|| SqlError::bad(format!("{} was not found on this machine. Install the {label} client tools (and put them on PATH){}.", list.join(" / "), if live.tunnel.is_some() { ", or run it on the SSH server instead" } else { "" })))?;
        print(&job.id, &format!("$ {} {}{redirs}\n", base(&exe), args.join(" ")));
        let mut cmd = Command::new(&exe);
        // the TLS settings of the connection, as the built-in client applies them (see tool_tls)
        let (tls_args, tls_env) = tool_tls(live, &exe);
        cmd.args(&tls_args).args(args).env(password_var, &live.cfg.password).stdout(Stdio::piped()).stderr(Stdio::piped()).stdin(if stdin_file.is_some() { Stdio::piped() } else { Stdio::null() });
        for (k, v) in env.iter().chain(tls_env.iter()) {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| SqlError::bad(format!("Could not start {}: {e}", base(&exe))))?;
        if let Some(f) = stdin_file {
            let mut input = crate::os::fs::File::open(f).map_err(|e| SqlError::bad(format!("Cannot read {f}: {e}")))?;
            let mut stdin = child.stdin.take();
            std::thread::spawn(move || {
                if let Some(s) = stdin.as_mut() {
                    let _ = std::io::copy(&mut input, s);
                }
            });
        }
        let tail = Arc::new(Mutex::new(String::new()));
        let mut readers = Vec::new();
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)].into_iter().flatten() {
            let (id, tail) = (job.id.clone(), tail.clone());
            readers.push(std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    print(&id, &format!("{line}\n"));
                    let mut t = lock(&tail);
                    t.push_str(&line);
                    t.push('\n');
                    if t.len() > 2000 {
                        let cut = t.len() - 2000;
                        let cut = (cut..t.len()).find(|i| t.is_char_boundary(*i)).unwrap_or(t.len());
                        t.drain(..cut);
                    }
                }
            }));
        }
        let status = loop {
            if job.cancelled.load(Ordering::SeqCst) {
                let _ = child.kill();
            }
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
                Err(e) => return Err(SqlError::bad(e.to_string())),
            }
        };
        for r in readers {
            let _ = r.join();
        }
        if job.cancelled.load(Ordering::SeqCst) {
            return Err(SqlError::new(499, "Cancelled."));
        }
        if !status.success() {
            return Err(SqlError::bad(format!("{} ended with exit code {}{}", base(&exe), status.code().unwrap_or(-1), last_line(&lock(&tail)))));
        }
        return Ok(());
    }
    let t = live.tunnel.as_ref().ok_or_else(|| SqlError::bad("This connection has no SSH server to run the tools on."))?;
    let mut found = String::new();
    tunnel::exec(&t.server, &format!("for t in {}; do command -v \"$t\" 2>/dev/null && break; done; true", list.join(" ")), "", &AtomicBool::new(false), &mut |s| found.push_str(s))?;
    let exe = found.lines().next().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).ok_or_else(|| SqlError::bad(format!("{} was not found on {}. Install the {label} client tools there.", list.join(" / "), t.server_name)))?;
    let vars: String = env.iter().map(|(k, v)| format!("{k}={} ", shq(v))).collect();
    let command = format!("{vars}{} {}{}{}", shq(&exe), args.iter().map(|a| shq(a)).collect::<Vec<_>>().join(" "), stdin_file.map(|f| format!(" < {}", shq(f))).unwrap_or_default(), stdout_file.map(|f| format!(" > {}", shq(f))).unwrap_or_default());
    print(&job.id, &format!("{} $ {} {}{redirs}\n", t.server_name, base(&exe), args.join(" ")));
    let script = format!("IFS= read -r {password_var}; export {password_var}; {command}");
    let mut tail = String::new();
    let id = job.id.clone();
    let code = tunnel::exec(&t.server, &format!("sh -c {}", shq(&script)), &format!("{}\n", live.cfg.password), &job.cancelled, &mut |s| {
        print(&id, s);
        tail.push_str(s);
        if tail.len() > 4000 {
            tail = tail.chars().rev().take(2000).collect::<Vec<_>>().into_iter().rev().collect();
        }
    })?;
    if code != 0 {
        return Err(SqlError::bad(format!("{} ended with exit code {code}{}", base(&exe), last_line(&tail))));
    }
    Ok(())
}

/// host and port as the tool sees them: the tunnel's local end here, the database's own address on the server
fn endpoint(live: &Live, job: &Job) -> (String, u16) {
    match (&live.remote, job.where_.as_str()) {
        (Some(r), "server") => r.clone(),
        _ => (live.cfg.host.clone(), live.cfg.port),
    }
}

fn mysql(live: &Live, job: &Job, req: &DumpReq) -> Res<()> {
    let (host, port) = endpoint(live, job);
    let mut conn: Vec<String> = vec!["--host".into(), host, "--port".into(), port.to_string(), "--user".into(), live.cfg.user.clone(), "--protocol=TCP".into()];
    if job.action == "backup" {
        conn.extend(["--single-transaction", "--routines", "--triggers"].iter().map(|s| s.to_string()));
        if req.schema_only {
            conn.push("--no-data".into());
        }
        if req.data_only {
            conn.push("--no-create-info".into());
        }
        if job.where_ == "local" {
            conn.push(format!("--result-file={}", job.file));
            conn.push(job.db.clone());
            tool(live, job, &["dump"], &conn, &[], "MYSQL_PWD", None, None)
        } else {
            conn.push(job.db.clone());
            tool(live, job, &["dump"], &conn, &[], "MYSQL_PWD", None, Some(&job.file))
        }
    } else {
        conn.push(job.db.clone());
        tool(live, job, &["restore"], &conn, &[], "MYSQL_PWD", Some(&job.file), None)
    }
}

fn postgres(live: &Live, job: &Job, req: &DumpReq) -> Res<()> {
    let (host, port) = endpoint(live, job);
    let mut conn: Vec<String> = vec!["--host".into(), host, "--port".into(), port.to_string(), "--username".into(), live.cfg.user.clone(), "--dbname".into(), job.db.clone(), "--no-password".into()];
    let env: Vec<(String, String)> = if live.cfg.ssl != "off" && !live.cfg.ssl.is_empty() { vec![("PGSSLMODE".into(), "require".into())] } else { Vec::new() };
    if job.action == "backup" {
        conn.extend(["--file".to_string(), job.file.clone()]);
        if req.format == "custom" {
            conn.push("--format=custom".into());
        }
        if req.schema_only {
            conn.push("--schema-only".into());
        }
        if req.data_only {
            conn.push("--data-only".into());
        }
        conn.push("--verbose".into());
        return tool(live, job, &["dump"], &conn, &env, "PGPASSWORD", None, None);
    }
    // pg_dump's custom format starts with "PGDMP"; anything else is taken for an SQL script
    let custom = if job.where_ == "local" {
        let mut b = [0u8; 5];
        crate::os::fs::File::open(&job.file).and_then(|mut f| f.read_exact(&mut b)).is_ok() && &b == b"PGDMP"
    } else {
        let mut out = String::new();
        let t = live.tunnel.as_ref().ok_or_else(|| SqlError::bad("No SSH server."))?;
        tunnel::exec(&t.server, &format!("head -c 5 {} 2>/dev/null", shq(&job.file)), "", &AtomicBool::new(false), &mut |s| out.push_str(s))?;
        out == "PGDMP"
    };
    print(&job.id, if custom { "The file is a pg_dump custom-format archive: restoring with pg_restore.\n" } else { "The file is taken for an SQL script: restoring with psql.\n" });
    if custom {
        let mut args = conn.clone();
        args.extend(["--no-owner".to_string(), "--verbose".to_string(), job.file.clone()]);
        tool(live, job, &["restoreCustom"], &args, &env, "PGPASSWORD", None, None).map_err(|e| {
            // pg_restore goes on after an error (often a setting a newer pg_dump wrote that this server doesn't know)
            if e.message.contains("errors ignored on restore") {
                SqlError::bad(format!("{}. Everything else was restored; the log shows which statements failed.", e.message))
            } else {
                e
            }
        })
    } else {
        let mut args = conn.clone();
        args.extend(["--set".to_string(), "ON_ERROR_STOP=1".to_string(), "--file".to_string(), job.file.clone()]);
        tool(live, job, &["restore"], &args, &env, "PGPASSWORD", None, None)
    }
}

fn sqlite(live: &Live, job: &Job, req: &DumpReq) -> Res<()> {
    let d = live.dialect();
    let id = &job.conn_id;
    if job.action == "backup" {
        let _ = crate::os::fs::remove_file(&job.file);
        let c = manager::temp(id, None)?;
        let result = (|| -> Res<()> {
            if req.format == "sql" {
                print(&job.id, &format!("Writing an SQL script of {}\n", live.cfg.file));
                let mut out = std::io::BufWriter::new(crate::os::fs::File::create(&job.file).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", job.file)))?);
                let io = |e: std::io::Error| SqlError::bad(e.to_string());
                out.write_all(b"PRAGMA foreign_keys=OFF;\nBEGIN TRANSACTION;\n").map_err(io)?;
                let objects = c.exec("SELECT type, name, sql FROM sqlite_master WHERE sql IS NOT NULL AND name NOT LIKE 'sqlite_%' ORDER BY CASE type WHEN 'table' THEN 0 WHEN 'index' THEN 1 WHEN 'view' THEN 2 ELSE 3 END, name", &[])?;
                for i in 0..objects.rows.len() {
                    let (kind, name, sql) = (objects.text(i, 0), objects.text(i, 1), objects.text(i, 2));
                    if kind != "table" {
                        continue;
                    }
                    if job.cancelled.load(Ordering::SeqCst) {
                        return Err(SqlError::new(499, "Cancelled."));
                    }
                    if !req.data_only {
                        out.write_all(format!("{sql};\n").as_bytes()).map_err(io)?;
                    }
                    if req.schema_only {
                        continue;
                    }
                    let mut reader = c.run(&format!("SELECT * FROM {}", d.q(&name)), true)?;
                    let mut head = String::new();
                    let mut rows = 0;
                    loop {
                        match reader.read(1000)? {
                            Ev::Columns(cols) => head = format!("INSERT INTO {} ({}) VALUES (", d.q(&name), cols.iter().map(|c| d.q(&c.name)).collect::<Vec<_>>().join(", ")),
                            Ev::Rows(rs) => {
                                rows += rs.len();
                                let mut s = String::new();
                                for r in rs {
                                    let vals: Vec<String> = r.iter().map(|v| if let Value::Bin { bytes, .. } = v { format!("X'{}'", hex(bytes)) } else { d.lit(v) }).collect();
                                    s.push_str(&format!("{head}{});\n", vals.join(", ")));
                                }
                                out.write_all(s.as_bytes()).map_err(io)?;
                            }
                            Ev::End { .. } => {}
                            Ev::Done => break,
                        }
                    }
                    print(&job.id, &format!("{kind} {name}: {rows} rows\n"));
                }
                if !req.data_only {
                    for i in 0..objects.rows.len() {
                        if objects.text(i, 0) != "table" {
                            out.write_all(format!("{};\n", objects.text(i, 2)).as_bytes()).map_err(io)?;
                        }
                    }
                }
                out.write_all(b"COMMIT;\n").map_err(io)?;
                out.flush().map_err(io)?;
            } else {
                print(&job.id, &format!("VACUUM INTO {}\n", job.file));
                c.exec(&format!("VACUUM INTO {}", d.str_lit(&job.file)), &[])?;
            }
            Ok(())
        })();
        c.close();
        return result;
    }
    let mut magic = [0u8; 16];
    let n = crate::os::fs::File::open(&job.file).and_then(|mut f| f.read(&mut magic)).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", job.file)))?;
    if n >= 15 && &magic[..15] == b"SQLite format 3" {
        // a database file replaces the current one; the old file stays next to it
        let file = live.cfg.file.clone();
        let keep = format!("{file}.before-restore-{}", records::stamp().replace('-', ""));
        print(&job.id, &format!("The file is an SQLite database: it replaces {file}.\nThe current database is kept as {keep}\n"));
        manager::disconnect(id);
        std::thread::sleep(std::time::Duration::from_millis(300));
        if Path::new(&file).nx_exists() {
            crate::os::fs::copy(&file, &keep).map_err(|e| SqlError::bad(format!("Cannot keep {file}: {e}")))?;
        }
        for suffix in ["-wal", "-shm"] {
            let _ = crate::os::fs::remove_file(PathBuf::from(format!("{file}{suffix}")));
        }
        crate::os::fs::copy(&job.file, &file).map_err(|e| SqlError::bad(format!("Cannot copy {}: {e}", job.file)))?;
        print(&job.id, "Connect again to see the restored database.\n");
        return Ok(());
    }
    print(&job.id, &format!("Running the SQL script {}\n", job.file));
    let text = crate::os::fs::read_to_string(&job.file).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", job.file)))?;
    let statements = split::split_sql(&text, "sqlite", false);
    let c = manager::temp(id, None)?;
    let total = statements.len();
    for (i, s) in statements.iter().enumerate() {
        if job.cancelled.load(Ordering::SeqCst) {
            let _ = c.exec("ROLLBACK", &[]);
            c.close();
            return Err(SqlError::new(499, "Cancelled."));
        }
        if let Err(e) = c.exec(&s.sql, &[]) {
            let _ = c.exec("ROLLBACK", &[]);
            c.close();
            return Err(SqlError::bad(format!("Statement {} of {total} failed: {}\n{}", i + 1, e.message, s.sql.chars().take(300).collect::<String>())));
        }
        if (i + 1) % 2000 == 0 {
            print(&job.id, &format!("{} / {total} statements\n", i + 1));
        }
    }
    c.close();
    print(&job.id, &format!("{total} statements\n"));
    Ok(())
}

// =====================================================================================================
// Phase 2: backups with the built-in engine or the tools, compressed, encrypted, sent to a destination, and
// restores with a preview, a checksum check, a new database by default and chosen tables.
// =====================================================================================================

use native::{DumpOpts, Dumper, Parts};
use serde_json::{json, Value as J};
use stream::Out;

/// Where a backup goes (and where a restore reads from).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Dest {
    /// local | sftp | s3
    pub kind: String,
    /// local: the folder; remote: the local folder that keeps a copy (keep_local), else a staging folder is used
    pub dir: String,
    /// sftp: the saved server and the folder on it
    pub server_id: String,
    pub remote_dir: String,
    pub s3: s3::S3,
    /// remote: keep the local copy too
    pub keep_local: bool,
}

impl Dest {
    pub fn to_json(&self) -> J {
        json!({ "kind": self.kind, "dir": self.dir, "serverId": self.server_id, "remoteDir": self.remote_dir, "s3": self.s3.to_json(), "keepLocal": self.keep_local })
    }
    pub fn from_json(v: &J) -> Dest {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        Dest { kind: if s("kind").is_empty() { "local".into() } else { s("kind") }, dir: s("dir"), server_id: s("serverId"), remote_dir: s("remoteDir"), s3: s3::S3::from_json(&v["s3"]), keep_local: v["keepLocal"].as_bool().unwrap_or(false) }
    }
    /// For the screens: "/home/me/backups", "sftp: web1:/var/backups", "s3: bucket/prefix".
    pub fn label(&self) -> String {
        match self.kind.as_str() {
            "sftp" => {
                let name = super::tasks::store_items("servers").into_iter().find(|s| s["id"].as_str() == Some(&self.server_id)).and_then(|s| s["name"].as_str().map(String::from)).unwrap_or_else(|| "?".into());
                format!("SFTP {name}:{}", if self.remote_dir.is_empty() { "~" } else { &self.remote_dir })
            }
            "s3" => format!("S3 {}/{}", self.s3.bucket, self.s3.prefix.trim_matches('/')),
            _ => self.dir.clone(),
        }
    }
}

/// Everything a backup is made with (also the config of a saved backup task).
#[derive(Debug, Clone, PartialEq)]
pub struct BackupOpts {
    pub db: String,
    /// native | tool
    pub engine: String,
    /// both | schema | data
    pub content: String,
    pub tables: Vec<String>,
    pub schemas: Vec<String>,
    /// none | gzip | zstd
    pub compression: String,
    /// file | folder | tar
    pub layout: String,
    /// tools, PostgreSQL: plain | custom | directory
    pub pg_format: String,
    /// pg_dump / pg_restore --jobs (directory format)
    pub jobs: u32,
    /// tools: local | server (on the SSH server of the tunnel; the file stays there)
    pub where_: String,
    /// "" = not encrypted
    pub passphrase: String,
    pub dest: Dest,
    /// the start of the file names ("" = the database's name)
    pub name: String,
    pub batch_rows: usize,
}

impl Default for BackupOpts {
    fn default() -> Self {
        BackupOpts {
            db: String::new(),
            engine: "native".into(),
            content: "both".into(),
            tables: Vec::new(),
            schemas: Vec::new(),
            compression: "gzip".into(),
            layout: "file".into(),
            pg_format: "plain".into(),
            jobs: 2,
            where_: "local".into(),
            passphrase: String::new(),
            dest: Dest { kind: "local".into(), dir: crate::store::home().join("backups").to_string_lossy().into_owned(), ..Default::default() },
            name: String::new(),
            batch_rows: 500,
        }
    }
}

impl BackupOpts {
    /// JSON for a saved task (the passphrase and the S3 secret encrypted with crate::secrets).
    pub fn to_json(&self) -> J {
        let pass = if self.passphrase.is_empty() { String::new() } else { crate::secrets::protect(&self.passphrase).unwrap_or_default() };
        json!({
            "db": self.db, "engine": self.engine, "content": self.content, "tables": self.tables, "schemas": self.schemas,
            "compression": self.compression, "layout": self.layout, "pgFormat": self.pg_format, "jobs": self.jobs, "where": self.where_,
            "passphraseEnc": pass, "dest": self.dest.to_json(), "name": self.name, "batchRows": self.batch_rows,
        })
    }
    pub fn from_json(v: &J) -> BackupOpts {
        let d = BackupOpts::default();
        let s = |k: &str, def: &str| v[k].as_str().filter(|x| !x.is_empty()).unwrap_or(def).to_string();
        let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        let enc = s("passphraseEnc", "");
        BackupOpts {
            db: s("db", ""),
            engine: s("engine", &d.engine),
            content: s("content", &d.content),
            tables: list("tables"),
            schemas: list("schemas"),
            compression: s("compression", "none"),
            layout: s("layout", &d.layout),
            pg_format: s("pgFormat", &d.pg_format),
            jobs: v["jobs"].as_u64().map(|n| n as u32).unwrap_or(d.jobs),
            where_: s("where", &d.where_),
            passphrase: if enc.is_empty() { String::new() } else { crate::secrets::unprotect(&enc).unwrap_or_default() },
            dest: if v["dest"].is_object() { Dest::from_json(&v["dest"]) } else { d.dest },
            name: s("name", ""),
            batch_rows: v["batchRows"].as_u64().map(|n| n as usize).filter(|n| *n > 0).unwrap_or(d.batch_rows),
        }
    }
    /// The start of the file names: [A-Za-z0-9._-] only.
    pub fn prefix(&self, db: &str, conn_name: &str) -> String {
        let raw = if !self.name.trim().is_empty() { self.name.trim() } else if !db.is_empty() { db } else { conn_name };
        let s: String = raw.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '_' { c } else { '-' }).collect();
        let s = s.trim_matches(['-', '.']).to_string();
        if s.is_empty() { "backup".into() } else { s }
    }
    /// The name of what a backup writes, from its base name (prefix-stamp).
    pub fn output_name(&self, base: &str) -> String {
        let enc = if self.passphrase.is_empty() { "" } else { ".enc" };
        let ext = stream::ext_of(&self.compression);
        if self.engine == "tool" {
            return match self.pg_format.as_str() {
                "custom" => format!("{base}.dump{enc}"),
                "directory" => format!("{base}.dir"),
                _ => format!("{base}.sql{ext}{enc}"),
            };
        }
        match self.layout.as_str() {
            "folder" => base.to_string(),
            "tar" => format!("{base}.tar{ext}{enc}"),
            _ => format!("{base}.sql{ext}{enc}"),
        }
    }
}

/// YYYYMMDD-HHMMSS in local time, `ms` milliseconds since 1970.
pub fn stamp_of(ms: i64) -> String {
    let local = ms + records::local_offset() * 1000;
    let (y, m, d) = super::drv_postgres::civil(local.div_euclid(86_400_000));
    let rest = local.rem_euclid(86_400_000);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}{:02}", rest / 3_600_000, rest % 3_600_000 / 60_000, rest % 60_000 / 1000)
}

/// Where remote backups are put together before they are sent (and downloads before a restore).
pub fn staging_dir() -> PathBuf {
    let d = records::sql_dir().join("staging");
    let _ = crate::os::fs::create_dir_all(&d);
    d
}

fn set_progress(id: &str, f: f32) {
    if let Some(j) = lock(jobs()).iter_mut().find(|j| j.id == id) {
        j.progress = Some(f.clamp(0.0, 1.0));
    }
    manager::notify();
}

/// A new running job in the list.
pub fn register_job(conn_id: &str, action: &str, db: &str, file: &str, task: Option<String>) -> Job {
    let job = Job {
        id: records::uuid(),
        conn_id: conn_id.to_string(),
        conn_name: manager::live(conn_id).map(|l| lock(&l.name).clone()).unwrap_or_default(),
        action: action.into(),
        db: db.into(),
        where_: "local".into(),
        file: file.into(),
        state: "running".into(),
        started_at: records::now_ms(),
        cancelled: Arc::new(AtomicBool::new(false)),
        task,
        ..Default::default()
    };
    {
        let mut all = lock(jobs());
        all.push(job.clone());
        let finished: Vec<String> = all.iter().filter(|j| j.state != "running").map(|j| j.id.clone()).collect();
        if finished.len() > KEEP_JOBS {
            let drop: Vec<String> = finished[..finished.len() - KEEP_JOBS].to_vec();
            all.retain(|j| !drop.contains(&j.id));
        }
    }
    manager::notify();
    job
}

/// Marks a job done / failed / cancelled.
pub fn finish_job(job: &Job, result: &Res<Vec<String>>) {
    let cancelled = job.cancelled.load(Ordering::SeqCst);
    let what = if job.action == "backup" { "Backup" } else { "Restore" };
    match result {
        Ok(_) => print(&job.id, &format!("\n{what} finished.\n")),
        Err(e) => print(&job.id, &format!("\n{}\n", if cancelled { "Cancelled.".to_string() } else { format!("Failed: {}", e.message) })),
    }
    if let Some(j) = lock(jobs()).iter_mut().find(|j| j.id == job.id) {
        j.state = match (result, cancelled) {
            (Ok(_), _) => "done".into(),
            (Err(_), true) => "cancelled".into(),
            _ => "error".into(),
        };
        j.error = result.as_ref().err().filter(|_| !cancelled).map(|e| e.message.clone());
        j.ended_at = Some(records::now_ms());
        if let Ok(out) = result {
            j.outputs = out.clone();
            j.progress = Some(1.0);
            if let Some(first) = out.first() {
                j.size = crate::os::fs::metadata(first).ok().filter(|m| m.nx_is_file()).map(|m| m.len());
            }
        }
    }
    lock(tees()).remove(&job.id);
    manager::notify();
}

/// The job as it is now (its log, state, cancel flag).
pub fn job(id: &str) -> Option<Job> {
    lock(jobs()).iter().find(|j| j.id == id).cloned()
}

// ---------- output parts ----------

struct OneFile {
    out: Option<Box<dyn Out>>,
    res: Arc<Mutex<Option<stream::Written>>>,
}

impl Parts for OneFile {
    fn next(&mut self, _name: &str) -> Res<()> {
        Ok(())
    }
    fn w(&mut self) -> &mut dyn Write {
        self.out.as_mut().map(|o| o.as_mut() as &mut dyn Write).expect("open")
    }
    fn finish(&mut self) -> Res<Option<String>> {
        if let Some(mut o) = self.out.take() {
            o.finish().map_err(|e| SqlError::bad(format!("Cannot finish the backup: {e}")))?;
        }
        Ok(Some(stream::written(&self.res).sha256))
    }
}

/// One file per part in a folder, each compressed and encrypted on its own, with SHA256SUMS.
struct Folder {
    dir: PathBuf,
    compression: String,
    passphrase: String,
    cur: Option<(Box<dyn Out>, Arc<Mutex<Option<stream::Written>>>)>,
    sums: Vec<(String, String)>,
}

impl Folder {
    fn close(&mut self) -> Res<()> {
        if let Some((mut o, res)) = self.cur.take() {
            o.finish().map_err(|e| SqlError::bad(format!("Cannot finish the backup: {e}")))?;
            let w = stream::written(&res);
            let name = w.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            self.sums.push((w.sha256, name));
        }
        Ok(())
    }
}

impl Parts for Folder {
    fn next(&mut self, name: &str) -> Res<()> {
        self.close()?;
        let file = self.dir.join(format!("{name}{}{}", stream::ext_of(&self.compression), if self.passphrase.is_empty() { "" } else { ".enc" }));
        let (o, r) = stream::create(&file, &self.compression, &self.passphrase).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", file.display())))?;
        self.cur = Some((o, r));
        Ok(())
    }
    fn w(&mut self) -> &mut dyn Write {
        self.cur.as_mut().map(|(o, _)| o.as_mut() as &mut dyn Write).expect("open")
    }
    fn finish(&mut self) -> Res<Option<String>> {
        self.close()?;
        let text: String = self.sums.iter().map(|(h, n)| format!("{h}  {n}\n")).collect();
        crate::os::fs::write(self.dir.join(stream::SUMS), text).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", stream::SUMS)))?;
        Ok(None)
    }
}

/// Parts go to plain temporary files that are appended to one tar stream (compressed / encrypted as a whole).
struct TarParts {
    out: Option<Box<dyn Out>>,
    res: Arc<Mutex<Option<stream::Written>>>,
    tmp: PathBuf,
    cur: Option<(std::io::BufWriter<crate::os::fs::File>, String)>,
}

impl TarParts {
    fn close(&mut self) -> Res<()> {
        if let Some((mut f, name)) = self.cur.take() {
            f.flush().map_err(|e| SqlError::bad(e.to_string()))?;
            drop(f);
            let out = self.out.as_mut().expect("open");
            stream::tar_append(out.as_mut(), &name, &self.tmp).map_err(|e| SqlError::bad(format!("Cannot write the archive: {e}")))?;
            let _ = crate::os::fs::remove_file(&self.tmp);
        }
        Ok(())
    }
}

impl Parts for TarParts {
    fn next(&mut self, name: &str) -> Res<()> {
        self.close()?;
        let f = crate::os::fs::File::create(&self.tmp).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", self.tmp.display())))?;
        self.cur = Some((std::io::BufWriter::with_capacity(256 * 1024, f), name.to_string()));
        Ok(())
    }
    fn w(&mut self) -> &mut dyn Write {
        self.cur.as_mut().map(|(f, _)| f as &mut dyn Write).expect("open")
    }
    fn finish(&mut self) -> Res<Option<String>> {
        self.close()?;
        if let Some(mut o) = self.out.take() {
            stream::tar_end(o.as_mut()).map_err(|e| SqlError::bad(e.to_string()))?;
            o.finish().map_err(|e| SqlError::bad(format!("Cannot finish the backup: {e}")))?;
        }
        Ok(Some(stream::written(&self.res).sha256))
    }
}

impl Drop for TarParts {
    fn drop(&mut self) {
        let _ = crate::os::fs::remove_file(&self.tmp);
    }
}

fn remove_any(p: &Path) {
    if p.nx_is_dir() {
        let _ = crate::os::fs::remove_dir_all(p);
    } else {
        let _ = crate::os::fs::remove_file(p);
        let _ = crate::os::fs::remove_file(stream::checksum_path(p));
    }
}

// ---------- backup ----------

/// Starts a backup on a thread; returns the job id.
pub fn start_backup(conn_id: &str, opts: &BackupOpts) -> Res<String> {
    let live = manager::live(conn_id)?;
    check_backup(&live, opts)?;
    let job = register_job(conn_id, "backup", &opts.db, &opts.dest.label(), None);
    let (id, opts, j) = (conn_id.to_string(), opts.clone(), job.clone());
    std::thread::spawn(move || {
        let r = run_backup(&id, &opts, &j);
        finish_job(&j, &r);
    });
    Ok(job.id)
}

fn check_backup(live: &Live, opts: &BackupOpts) -> Res<()> {
    let kind = live.kind;
    if opts.engine == "tool" {
        if !matches!(kind.family(), Kind::Mysql | Kind::Postgres) {
            return Err(SqlError::bad(format!("There are no dump tools for {}: use the built-in engine.", kind.label())));
        }
    } else if !native::supported(kind) {
        return Err(SqlError::new(501, format!("The built-in engine is not available for {}.", kind.label())));
    }
    if opts.compression == "zstd" && stream::zstd_program().is_none() {
        return Err(SqlError::bad("zstd is not installed: choose gzip or no compression."));
    }
    match opts.dest.kind.as_str() {
        "local" => {
            if !Path::new(opts.dest.dir.trim()).is_absolute() {
                return Err(SqlError::bad("The backup folder must be an absolute path on this machine."));
            }
        }
        "sftp" if opts.dest.server_id.is_empty() => return Err(SqlError::bad("Choose the SSH server to send the backup to.")),
        "s3" if opts.dest.s3.bucket.trim().is_empty() => return Err(SqlError::bad("S3 needs a bucket.")),
        "sftp" | "s3" => {}
        _ => return Err(SqlError::bad("Choose where the backup goes.")),
    }
    if opts.engine == "tool" && opts.pg_format == "directory" && opts.dest.kind != "local" {
        return Err(SqlError::bad("pg_dump's directory format can only be written to a folder on this machine."));
    }
    if opts.engine == "tool" && opts.where_ == "server" && (opts.dest.kind != "local" || !opts.passphrase.is_empty() || opts.compression != "none") {
        return Err(SqlError::bad("When the tools run on the SSH server the file stays there: no compression, encryption or remote destination."));
    }
    Ok(())
}

/// Makes a backup (blocking; the job gives its log and its cancel flag). Returns what was written: local paths,
/// or names at the remote destination.
pub fn run_backup(conn_id: &str, opts: &BackupOpts, job: &Job) -> Res<Vec<String>> {
    let live = manager::live(conn_id)?;
    check_backup(&live, opts)?;
    let kind = live.kind;
    let id = job.id.clone();
    let say = |s: &str| print(&id, s);
    let db = if kind.single_db() { String::new() } else if opts.db.is_empty() { live.default_db.clone() } else { opts.db.clone() };
    let conn_name = lock(&live.name).clone();
    let base = format!("{}-{}", opts.prefix(&db, &conn_name), stamp_of(records::now_ms()));
    let name = opts.output_name(&base);
    if opts.engine == "tool" && opts.where_ == "server" {
        let dir = opts.dest.dir.trim().trim_end_matches('/');
        let file = format!("{}/{name}", if dir.is_empty() { "/tmp" } else { dir });
        let j = Job { where_: "server".into(), file: file.clone(), db: db.clone(), ..job.clone() };
        tool_dump(&live, &j, opts, &file)?;
        say(&format!("The backup is on {}: {file}\n", live.tunnel.as_ref().map(|t| t.server_name.clone()).unwrap_or_default()));
        return Ok(vec![file]);
    }
    let remote = opts.dest.kind != "local";
    let dir = if !remote {
        PathBuf::from(opts.dest.dir.trim())
    } else if opts.dest.keep_local && Path::new(opts.dest.dir.trim()).is_absolute() {
        PathBuf::from(opts.dest.dir.trim())
    } else {
        staging_dir()
    };
    crate::os::fs::create_dir_all(&dir).map_err(|e| SqlError::bad(format!("Cannot make the folder {}: {e}", dir.display())))?;
    let target = dir.join(&name);
    if target.nx_exists() {
        return Err(SqlError::new(412, format!("{} already exists.", target.display())));
    }
    say(&format!("{} backup of {} to {}\n", if opts.engine == "tool" { "Tool" } else { "Built-in" }, if db.is_empty() { conn_name.clone() } else { db.clone() }, if remote { format!("{} (through {})", opts.dest.label(), target.display()) } else { target.display().to_string() }));
    let made = if opts.engine == "tool" {
        let j = Job { where_: "local".into(), db: db.clone(), ..job.clone() };
        tool_dump(&live, &j, opts, &target.to_string_lossy())
    } else {
        native_dump(&live, conn_id, &db, opts, job, &target)
    };
    let sha = match made {
        Ok(s) => s,
        Err(e) => {
            // a half-written dump must not look like a backup
            remove_any(&target);
            return Err(e);
        }
    };
    // the checksum next to it (a folder has its SHA256SUMS)
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    if target.nx_is_dir() {
        if !target.join(stream::SUMS).nx_exists() {
            let mut text = String::new();
            let mut names: Vec<String> = crate::os::fs::read_dir(&target).map(|r| r.filter_map(|e| e.ok()).filter(|e| e.path().nx_is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
            names.sort();
            for n in &names {
                text.push_str(&format!("{}  {n}\n", stream::sha256_file(&target.join(n)).map_err(|e| SqlError::bad(e.to_string()))?));
            }
            crate::os::fs::write(target.join(stream::SUMS), text).map_err(|e| SqlError::bad(e.to_string()))?;
        }
        let mut names: Vec<String> = crate::os::fs::read_dir(&target).map(|r| r.filter_map(|e| e.ok()).filter(|e| e.path().nx_is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        names.sort();
        let total: u64 = names.iter().filter_map(|n| crate::os::fs::metadata(target.join(n)).ok()).map(|m| m.len()).sum();
        say(&format!("Wrote {} files, {} bytes, with {}\n", names.len(), total, stream::SUMS));
        files.extend(names.into_iter().map(|n| (format!("{name}/{n}"), target.join(&n))));
    } else {
        let sha = match sha {
            Some(s) if !s.is_empty() => s,
            _ => stream::sha256_file(&target).map_err(|e| SqlError::bad(e.to_string()))?,
        };
        let cs = stream::write_checksum(&target, &sha).map_err(|e| SqlError::bad(format!("Cannot write the checksum: {e}")))?;
        say(&format!("Wrote {} bytes, SHA-256 {sha}\n", crate::os::fs::metadata(&target).map(|m| m.len()).unwrap_or(0)));
        files.push((name.clone(), target.clone()));
        files.push((format!("{name}.sha256"), cs));
    }
    if !remote {
        return Ok(vec![target.to_string_lossy().into_owned()]);
    }
    let sent = send(&opts.dest, &files, job);
    if !opts.dest.keep_local || dir == staging_dir() {
        remove_any(&target);
    }
    sent?;
    Ok(vec![name])
}

/// Sends files to a remote destination.
fn send(dest: &Dest, files: &[(String, PathBuf)], job: &Job) -> Res<()> {
    let id = job.id.clone();
    let total: u64 = files.iter().filter_map(|(_, p)| crate::os::fs::metadata(p).ok()).map(|m| m.len()).sum::<u64>().max(1);
    let mut done = 0u64;
    match dest.kind.as_str() {
        "sftp" => {
            let r = sftp::Remote::open(&dest.server_id, &dest.remote_dir, None)?;
            print(&id, &format!("Sending to {}:{}\n", r.name, r.dir.display()));
            for (name, p) in files {
                let at = r.put(p, name, &job.cancelled, &mut |sent, _| set_progress(&id, 0.9 + 0.1 * (done + sent) as f32 / total as f32))?;
                done += crate::os::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                print(&id, &format!("  {at}\n"));
            }
        }
        "s3" => {
            print(&id, &format!("Sending to S3 bucket {}\n", dest.s3.bucket));
            for (name, p) in files {
                let key = dest.s3.put_file(name, p, &job.cancelled, &mut |sent, _| set_progress(&id, 0.9 + 0.1 * (done + sent) as f32 / total as f32))?;
                done += crate::os::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                print(&id, &format!("  s3://{}/{key}\n", dest.s3.bucket));
            }
        }
        _ => {}
    }
    Ok(())
}

fn native_dump(live: &Live, conn_id: &str, db: &str, opts: &BackupOpts, job: &Job, target: &Path) -> Res<Option<String>> {
    let kind = live.kind;
    let id = job.id.clone();
    let c = manager::temp(conn_id, if db.is_empty() { None } else { Some(db) })?;
    let result = (|| -> Res<Option<String>> {
        let mut log = |s: &str| print(&id, s);
        native::begin_snapshot(&c, kind, &mut log)?;
        let dopts = DumpOpts { content: opts.content.clone(), tables: opts.tables.clone(), schemas: opts.schemas.clone(), batch_rows: opts.batch_rows };
        let ioe = |e: std::io::Error| SqlError::bad(format!("Cannot write {}: {e}", target.display()));
        let mut parts: Box<dyn Parts> = match opts.layout.as_str() {
            "folder" => {
                crate::os::fs::create_dir_all(target).map_err(ioe)?;
                Box::new(Folder { dir: target.to_path_buf(), compression: opts.compression.clone(), passphrase: opts.passphrase.clone(), cur: None, sums: Vec::new() })
            }
            "tar" => {
                let (out, res) = stream::create(target, &opts.compression, &opts.passphrase).map_err(ioe)?;
                Box::new(TarParts { out: Some(out), res, tmp: PathBuf::from(format!("{}.part", target.display())), cur: None })
            }
            _ => {
                let (out, res) = stream::create(target, &opts.compression, &opts.passphrase).map_err(ioe)?;
                Box::new(OneFile { out: Some(out), res })
            }
        };
        let id2 = id.clone();
        let mut progress = |f: f32| set_progress(&id2, if opts.dest.kind == "local" { f } else { f * 0.9 });
        let version = c.version();
        let summary = {
            let mut dumper = Dumper { c: &c, kind, opts: &dopts, cancel: &job.cancelled, log: &mut log, progress: &mut progress };
            dumper.run(live.dialect(), db, &version, parts.as_mut())?
        };
        let sha = parts.finish()?;
        let rows: u64 = summary.tables.iter().map(|(_, r)| r).sum();
        print(&id, &format!("{} table(s), {rows} row(s).\n", summary.tables.len()));
        for n in &summary.notes {
            print(&id, &format!("Note: {n}\n"));
        }
        Ok(sha)
    })();
    let _ = c.exec(if kind.family() == Kind::Mssql { "IF @@TRANCOUNT > 0 ROLLBACK" } else { "ROLLBACK" }, &[]);
    c.close();
    result
}

/// pg_dump / mysqldump, then (when asked) compression and encryption of what they wrote.
fn tool_dump(live: &Live, job: &Job, opts: &BackupOpts, target: &str) -> Res<Option<String>> {
    let fam = live.kind.family();
    let transform = job.where_ == "local" && (!opts.passphrase.is_empty() || (opts.compression != "none" && opts.pg_format == "plain"));
    let out_file = if transform { format!("{target}.tool-tmp") } else { target.to_string() };
    let (host, port) = endpoint(live, job);
    let result = (|| -> Res<()> {
        if fam == Kind::Mysql {
            let mut args: Vec<String> = vec!["--host".into(), host, "--port".into(), port.to_string(), "--user".into(), live.cfg.user.clone(), "--protocol=TCP".into(), "--single-transaction".into(), "--routines".into(), "--triggers".into(), "--hex-blob".into()];
            match opts.content.as_str() {
                "schema" => args.push("--no-data".into()),
                "data" => args.push("--no-create-info".into()),
                _ => {}
            }
            if job.where_ == "local" {
                args.push(format!("--result-file={out_file}"));
            }
            args.push(job.db.clone());
            args.extend(opts.tables.iter().cloned());
            tool(live, job, &["dump"], &args, &[], "MYSQL_PWD", None, if job.where_ == "local" { None } else { Some(&out_file) })
        } else {
            let mut args: Vec<String> = vec!["--host".into(), host, "--port".into(), port.to_string(), "--username".into(), live.cfg.user.clone(), "--dbname".into(), job.db.clone(), "--no-password".into(), "--file".into(), out_file.clone(), "--no-owner".into()];
            match opts.pg_format.as_str() {
                "custom" => args.push("--format=custom".into()),
                "directory" => {
                    args.push("--format=directory".into());
                    args.push(format!("--jobs={}", opts.jobs.clamp(1, 16)));
                }
                _ => {}
            }
            match opts.content.as_str() {
                "schema" => args.push("--schema-only".into()),
                "data" => args.push("--data-only".into()),
                _ => {}
            }
            for s in &opts.schemas {
                args.push(format!("--schema={}", native::qi(Kind::Postgres, s)));
            }
            for t in &opts.tables {
                let (s, n) = t.split_once('.').unwrap_or(("public", t));
                args.push(format!("--table={}.{}", native::qi(Kind::Postgres, s), native::qi(Kind::Postgres, n)));
            }
            args.push("--verbose".into());
            let env: Vec<(String, String)> = if live.cfg.ssl != "off" && !live.cfg.ssl.is_empty() { vec![("PGSSLMODE".into(), "require".into())] } else { Vec::new() };
            tool(live, job, &["dump"], &args, &env, "PGPASSWORD", None, None)
        }
    })();
    if let Err(e) = result {
        remove_any(Path::new(&out_file));
        return Err(e);
    }
    if !transform {
        return Ok(None);
    }
    print(&job.id, &format!("{}{} what the tool wrote…\n", if opts.pg_format == "plain" && opts.compression != "none" { "Compressing" } else { "" }, if opts.passphrase.is_empty() { "" } else if opts.pg_format == "plain" && opts.compression != "none" { " and encrypting" } else { "Encrypting" }));
    let copy = (|| -> std::io::Result<String> {
        let compression = if opts.pg_format == "plain" { opts.compression.as_str() } else { "none" };
        let (mut out, res) = stream::create(Path::new(target), compression, &opts.passphrase)?;
        let mut f = crate::os::fs::File::open(&out_file)?;
        std::io::copy(&mut f, &mut out)?;
        out.finish()?;
        Ok(stream::written(&res).sha256)
    })();
    let _ = crate::os::fs::remove_file(&out_file);
    copy.map(Some).map_err(|e| SqlError::bad(format!("Cannot write {target}: {e}")))
}

// ---------- the destinations: listing, retention, test ----------

/// The entries of a destination: (name, size, is a folder). Folders of S3 are the first part of their keys.
pub fn list_dest(dest: &Dest) -> Res<Vec<(String, u64, bool)>> {
    match dest.kind.as_str() {
        "sftp" => sftp::Remote::open(&dest.server_id, &dest.remote_dir, None)?.list(None),
        "s3" => {
            let mut out: Vec<(String, u64, bool)> = Vec::new();
            for (k, size) in dest.s3.list("")? {
                match k.split_once('/') {
                    Some((dir, _)) => match out.iter_mut().find(|(n, _, d)| n == dir && *d) {
                        Some(e) => e.1 += size,
                        None => out.push((dir.to_string(), size, true)),
                    },
                    None => out.push((k, size, false)),
                }
            }
            Ok(out)
        }
        _ => {
            let dir = Path::new(dest.dir.trim());
            let Ok(rd) = crate::os::fs::read_dir(dir) else { return Ok(Vec::new()) };
            Ok(rd.filter_map(|e| e.ok()).map(|e| {
                let m = e.metadata().ok();
                (e.file_name().to_string_lossy().into_owned(), m.as_ref().map(|m| m.len()).unwrap_or(0), m.map(|m| m.nx_is_dir()).unwrap_or(false))
            }).collect())
        }
    }
}

/// The backups among entries: name -> its stamp when it is `<prefix>-YYYYMMDD-HHMMSS[.ext]` (checksums left out).
pub fn backup_stamp(prefix: &str, name: &str) -> Option<String> {
    if name.ends_with(".sha256") || name.ends_with(".part") || name.ends_with(".tool-tmp") {
        return None;
    }
    let rest = name.strip_prefix(prefix)?.strip_prefix('-')?;
    let stamp = rest.get(..15)?;
    let ok = stamp.chars().enumerate().all(|(i, c)| if i == 8 { c == '-' } else { c.is_ascii_digit() });
    let after = &rest[15..];
    (ok && (after.is_empty() || after.starts_with('.'))).then(|| stamp.to_string())
}

/// Which backups retention removes: everything but the newest `keep_last` and those younger than `keep_days`
/// (a backup kept by either rule stays). `now` is a stamp (YYYYMMDD-HHMMSS).
pub fn retention_victims(prefix: &str, names: &[String], keep_last: Option<u32>, keep_days: Option<u32>, now_ms: i64) -> Vec<String> {
    if keep_last.is_none() && keep_days.is_none() {
        return Vec::new();
    }
    let mut stamped: Vec<(String, String)> = names.iter().filter_map(|n| backup_stamp(prefix, n).map(|s| (s, n.clone()))).collect();
    stamped.sort_by(|a, b| b.0.cmp(&a.0));
    let mut stamps: Vec<String> = stamped.iter().map(|(s, _)| s.clone()).collect();
    stamps.dedup();
    let cutoff = keep_days.map(|d| stamp_of(now_ms - d as i64 * 86_400_000));
    let keep: HashSet<String> = stamps
        .iter()
        .enumerate()
        .filter(|(i, s)| keep_last.is_some_and(|n| (*i as u32) < n) || cutoff.as_ref().is_some_and(|c| s.as_str() >= c.as_str()))
        .map(|(_, s)| s.clone())
        .collect();
    stamped.into_iter().filter(|(s, _)| !keep.contains(s)).map(|(_, n)| n).collect()
}

use std::collections::HashSet;

/// Deletes the old backups of `prefix` at a destination (with their checksum files). Returns what was deleted.
pub fn apply_retention(dest: &Dest, prefix: &str, keep_last: Option<u32>, keep_days: Option<u32>, log: &mut dyn FnMut(&str)) -> Res<Vec<String>> {
    if keep_last.is_none() && keep_days.is_none() {
        return Ok(Vec::new());
    }
    let entries = list_dest(dest)?;
    let names: Vec<String> = entries.iter().map(|(n, _, _)| n.clone()).collect();
    let victims = retention_victims(prefix, &names, keep_last, keep_days, records::now_ms());
    let mut gone = Vec::new();
    for v in victims {
        let is_dir = entries.iter().any(|(n, _, d)| *n == v && *d);
        let checksum = format!("{v}.sha256");
        let r: Res<()> = match dest.kind.as_str() {
            "sftp" => {
                let r = sftp::Remote::open(&dest.server_id, &dest.remote_dir, None)?;
                r.delete(&v).and_then(|_| if names.contains(&checksum) { r.delete(&checksum) } else { Ok(()) })
            }
            "s3" => {
                if is_dir {
                    let keys: Vec<String> = dest.s3.list(&format!("{v}/"))?.into_iter().map(|(k, _)| k).collect();
                    keys.iter().try_for_each(|k| dest.s3.delete(k))
                } else {
                    dest.s3.delete(&v).and_then(|_| if names.contains(&checksum) { dest.s3.delete(&checksum) } else { Ok(()) })
                }
            }
            _ => {
                let p = Path::new(dest.dir.trim()).join(&v);
                remove_any(&p);
                Ok(())
            }
        };
        match r {
            Ok(()) => {
                log(&format!("Retention: deleted {v}\n"));
                gone.push(v);
            }
            Err(e) => log(&format!("Retention: could not delete {v}: {}\n", e.message)),
        }
    }
    Ok(gone)
}

/// Tries a destination: lists it.
pub fn test_dest(dest: &Dest) -> Res<String> {
    match dest.kind.as_str() {
        "sftp" => {
            let r = sftp::Remote::open(&dest.server_id, &dest.remote_dir, None)?;
            let n = r.list(None)?.len();
            Ok(format!("Connected to {}: {} has {n} entries.", r.name, r.dir.display()))
        }
        "s3" => Ok(format!("Connected: the bucket {} has {} object(s) under this prefix.", dest.s3.bucket, dest.s3.test()?)),
        _ => {
            let d = Path::new(dest.dir.trim());
            if !d.is_absolute() {
                return Err(SqlError::bad("The folder must be an absolute path."));
            }
            Ok(if d.nx_is_dir() { format!("{} exists.", d.display()) } else { format!("{} will be created.", d.display()) })
        }
    }
}

/// Remembers the host key of an SSH server that the user trusted.
pub fn trust_host_key(server_id: &str, fingerprint: &str) {
    if let Some(mut s) = super::tasks::store_items("servers").into_iter().find(|s| s["id"].as_str() == Some(server_id)) {
        s["knownHostKey"] = json!(fingerprint);
        super::tasks::store_put("servers", server_id, &s);
    }
}

// ---------- restore ----------

/// Where a restore reads from.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Source {
    /// local | sftp | s3
    pub kind: String,
    /// local: the path of the file or folder; remote: its name in the destination's folder / prefix
    pub path: String,
    pub dest: Dest,
}

#[derive(Debug, Clone, Default)]
pub struct RestoreReq {
    pub source: Source,
    /// auto | native | tool
    pub engine: String,
    /// new | existing | replace
    pub target: String,
    /// the database (SQLite: the file) to restore into
    pub target_db: String,
    /// existing / replace: the name typed again
    pub confirm: String,
    pub tables: Vec<String>,
    pub other_objects: bool,
    pub continue_on_error: bool,
    pub transaction: bool,
    pub passphrase: String,
    /// restore although the checksum does not match
    pub ignore_checksum: bool,
    pub jobs: u32,
}

/// What a local backup is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Script,
    Tar,
    Folder,
    /// pg_dump custom format
    PgCustom,
    /// pg_dump directory format
    PgDir,
}

/// Looks at a local backup (through its encryption and compression).
pub fn shape_of(path: &Path, passphrase: &str) -> Res<(Shape, stream::Layers)> {
    if path.nx_is_dir() {
        return Ok((if path.join("toc.dat").nx_exists() { Shape::PgDir } else { Shape::Folder }, stream::Layers::default()));
    }
    let layers = stream::layers_of(path).map_err(|e| SqlError::bad(format!("Cannot read {}: {e}", path.display())))?;
    if layers.encrypted && passphrase.is_empty() {
        return Ok((Shape::Script, layers));
    }
    let (mut r, layers) = stream::open_file(path, passphrase, Arc::new(std::sync::atomic::AtomicU64::new(0))).map_err(open_err)?;
    let mut head = vec![0u8; 512];
    let mut got = 0;
    while got < head.len() {
        match r.read(&mut head[got..]).map_err(open_err)? {
            0 => break,
            n => got += n,
        }
    }
    let shape = if got >= 5 && &head[..5] == b"PGDMP" {
        Shape::PgCustom
    } else if got >= 262 && &head[257..262] == b"ustar" {
        Shape::Tar
    } else {
        Shape::Script
    };
    Ok((shape, layers))
}

fn open_err(e: std::io::Error) -> SqlError {
    SqlError::new(if e.kind() == std::io::ErrorKind::PermissionDenied { 401 } else { 400 }, e.to_string())
}

/// Brings a remote backup (and its checksum) here; local ones stay where they are.
fn fetch(src: &Source, cancel: &AtomicBool, log: &mut dyn FnMut(&str), progress: &mut dyn FnMut(f32)) -> Res<(PathBuf, bool)> {
    if src.kind == "local" || src.kind.is_empty() {
        let p = PathBuf::from(src.path.trim());
        if !p.is_absolute() || !p.nx_exists() {
            return Err(SqlError::bad(format!("{} does not exist.", src.path)));
        }
        return Ok((p, false));
    }
    let name = src.path.trim().trim_matches('/').to_string();
    if name.is_empty() || name.contains("..") {
        return Err(SqlError::bad("Choose the backup to restore."));
    }
    let local = staging_dir().join(Path::new(&name).file_name().unwrap_or_default());
    remove_any(&local);
    let entries = list_dest(&src.dest)?;
    let is_dir = entries.iter().any(|(n, _, d)| *n == name && *d);
    let has_sum = entries.iter().any(|(n, _, _)| *n == format!("{name}.sha256"));
    log(&format!("Downloading {name} from {}\n", src.dest.label()));
    let mut files: Vec<String> = Vec::new();
    if is_dir {
        crate::os::fs::create_dir_all(&local).map_err(|e| SqlError::bad(e.to_string()))?;
        files = match src.dest.kind.as_str() {
            "sftp" => sftp::Remote::open(&src.dest.server_id, &src.dest.remote_dir, None)?.list(Some(&name))?.into_iter().filter(|(_, _, d)| !d).map(|(n, _, _)| format!("{name}/{n}")).collect(),
            _ => src.dest.s3.list(&format!("{name}/"))?.into_iter().map(|(k, _)| k).collect(),
        };
    } else {
        files.push(name.clone());
        if has_sum {
            files.push(format!("{name}.sha256"));
        }
    }
    let n = files.len().max(1);
    let r = if src.dest.kind == "sftp" { Some(sftp::Remote::open(&src.dest.server_id, &src.dest.remote_dir, None)?) } else { None };
    for (i, f) in files.iter().enumerate() {
        let to = if is_dir { local.join(Path::new(f).file_name().unwrap_or_default()) } else { staging_dir().join(Path::new(f).file_name().unwrap_or_default()) };
        let mut p = |got: u64, total: u64| progress(((i as f32 + if total > 0 { got as f32 / total as f32 } else { 0.0 }) / n as f32) * 0.2);
        match &r {
            Some(r) => r.get(f, &to, cancel, &mut p)?,
            None => src.dest.s3.get_file(f, &to, cancel, &mut p)?,
        };
    }
    Ok((local, true))
}

/// What a backup holds; also whether its checksum matches (None: there is no checksum).
pub fn preview(src: &Source, passphrase: &str) -> Res<(restore::Preview, Option<bool>, String)> {
    let cancel = AtomicBool::new(false);
    let (path, temp) = fetch(src, &cancel, &mut |_| {}, &mut |_| {})?;
    let out = preview_local(&path, passphrase);
    if temp {
        remove_any(&path);
    }
    out
}

fn layers_text(l: &stream::Layers) -> String {
    let mut parts = Vec::new();
    if l.compression != "none" {
        parts.push(format!("{} compressed", l.compression));
    }
    if l.encrypted {
        parts.push("encrypted (AES-256-GCM)".to_string());
    }
    if parts.is_empty() { "plain".into() } else { parts.join(", ") }
}

fn checksum_of(path: &Path) -> Res<Option<bool>> {
    let r = if path.nx_is_dir() { stream::verify_folder(path).map(|o| o.map(|(ok, _)| ok)) } else { stream::verify(path) };
    r.map_err(|e| SqlError::bad(format!("Cannot check the checksum: {e}")))
}

fn preview_local(path: &Path, passphrase: &str) -> Res<(restore::Preview, Option<bool>, String)> {
    let checksum = checksum_of(path)?;
    let (shape, layers) = shape_of(path, passphrase)?;
    let mut pv = restore::Preview::default();
    if layers.encrypted && passphrase.is_empty() {
        pv.source = "encrypted".into();
        return Ok((pv, checksum, "encrypted: type its passphrase to see what it holds".into()));
    }
    match shape {
        Shape::PgCustom | Shape::PgDir => {
            pv.source = "pg_dump custom".into();
            if let Some(exe) = find_local("pg_restore") {
                let plain = if shape == Shape::PgCustom && (layers.encrypted || layers.compression != "none") { Some(materialize(path, passphrase)?) } else { None };
                let arg = plain.clone().unwrap_or_else(|| path.to_path_buf());
                let out = Command::new(exe).arg("-l").arg(&arg).output();
                if let Some(p) = plain {
                    let _ = crate::os::fs::remove_file(p);
                }
                if let Ok(o) = out {
                    for l in String::from_utf8_lossy(&o.stdout).lines() {
                        if l.starts_with(';') {
                            continue;
                        }
                        let w: Vec<&str> = l.split_whitespace().collect();
                        // "123; 1259 16390 TABLE public t nx"
                        if let Some(i) = w.iter().position(|x| *x == "TABLE") {
                            if w.get(i - 1).is_some_and(|x| *x != "DATA") && w.len() > i + 2 {
                                pv.tables.push((format!("{}.{}", w[i + 1], w[i + 2]), None));
                            }
                        } else if let Some(i) = w.iter().position(|x| ["VIEW", "FUNCTION", "PROCEDURE", "TRIGGER", "SEQUENCE"].contains(x)) {
                            if w.len() > i + 2 {
                                pv.objects.push((w[i].to_lowercase(), format!("{}.{}", w[i + 1], w[i + 2])));
                            }
                        }
                    }
                }
            } else {
                pv.notes.push("pg_restore is not installed: the content of the archive cannot be listed.".into());
            }
        }
        _ => each_part(path, shape, passphrase, Arc::new(std::sync::atomic::AtomicU64::new(0)), &mut |_, r| restore::scan(r, &mut pv))?,
    }
    let shape_text = match shape {
        Shape::Folder => ", a file per table (folder)",
        Shape::Tar => ", a file per table (tar)",
        Shape::PgDir => ", pg_dump directory",
        _ => "",
    };
    Ok((pv, checksum, format!("{}{shape_text}", layers_text(&layers))))
}

/// Writes the plain content of a compressed / encrypted file next to the staging files (for the tools).
fn materialize(path: &Path, passphrase: &str) -> Res<PathBuf> {
    let out = staging_dir().join(format!("{}.plain", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()));
    let (mut r, _) = stream::open_file(path, passphrase, Arc::new(std::sync::atomic::AtomicU64::new(0))).map_err(open_err)?;
    let mut f = crate::os::fs::File::create(&out).map_err(|e| SqlError::bad(format!("Cannot write {}: {e}", out.display())))?;
    if let Err(e) = std::io::copy(&mut r, &mut f) {
        let _ = crate::os::fs::remove_file(&out);
        return Err(open_err(e));
    }
    Ok(out)
}

/// Calls `f` with every script of a backup, in order (one file, the files of a folder, the entries of a tar).
fn each_part(path: &Path, shape: Shape, passphrase: &str, count: Arc<std::sync::atomic::AtomicU64>, f: &mut dyn FnMut(&str, &mut dyn Read) -> Res<()>) -> Res<()> {
    match shape {
        Shape::Folder => {
            let mut names: Vec<String> = crate::os::fs::read_dir(path).map_err(|e| SqlError::bad(e.to_string()))?.filter_map(|e| e.ok()).filter(|e| e.path().nx_is_file()).map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n != stream::SUMS && !n.ends_with(".sha256")).collect();
            names.sort();
            for n in names {
                let (mut r, _) = stream::open_file(&path.join(&n), passphrase, count.clone()).map_err(open_err)?;
                f(&n, &mut r)?;
            }
            Ok(())
        }
        Shape::Tar => {
            let (mut r, _) = stream::open_file(path, passphrase, count).map_err(open_err)?;
            stream::tar_each(&mut r, f)
        }
        _ => {
            let (mut r, _) = stream::open_file(path, passphrase, count).map_err(open_err)?;
            f(&path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), &mut r)
        }
    }
}

fn total_size(path: &Path) -> u64 {
    if path.nx_is_dir() {
        crate::os::fs::read_dir(path).map(|r| r.filter_map(|e| e.ok()).filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
    } else {
        crate::os::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
    }
}

/// Starts a restore on a thread; returns the job id.
pub fn start_restore(conn_id: &str, req: &RestoreReq) -> Res<String> {
    let live = manager::live(conn_id)?;
    check_restore(&live, req)?;
    let job = register_job(conn_id, "restore", &req.target_db, &req.source.path, None);
    let (id, req, j) = (conn_id.to_string(), req.clone(), job.clone());
    std::thread::spawn(move || {
        let r = run_restore(&id, &req, &j).map(|_| Vec::new());
        finish_job(&j, &r);
    });
    Ok(job.id)
}

fn check_restore(live: &Live, req: &RestoreReq) -> Res<()> {
    if live.read_only() {
        return Err(SqlError::new(403, "Restoring is not possible: the connection is read-only."));
    }
    if req.target_db.trim().is_empty() {
        return Err(SqlError::bad(if live.kind.single_db() { "Choose the database file to restore into." } else { "Choose the database to restore into." }));
    }
    match req.target.as_str() {
        "new" => {
            if live.kind.single_db() {
                if live.kind.is_http() {
                    return Err(SqlError::bad("libSQL / Turso: a new database cannot be made from here; restore into the database itself."));
                }
                let p = Path::new(req.target_db.trim());
                if !p.is_absolute() || p.nx_exists() {
                    return Err(SqlError::bad("The new database file must be an absolute path that does not exist yet."));
                }
            } else if live.dialect().create_database_sql("x").is_none() {
                return Err(SqlError::bad(format!("{} cannot create a database from here: restore into an existing one.", live.kind.label())));
            }
        }
        "existing" | "replace" => {
            let shown = if live.kind.single_db() { live.cfg.file.clone() } else { req.target_db.clone() };
            let want = if live.kind.single_db() { Path::new(&shown).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(shown.clone()) } else { shown };
            if req.confirm.trim() != want {
                return Err(SqlError::bad(format!("Type {want} to confirm that it is overwritten.")));
            }
            if req.target == "replace" && !matches!(live.kind.family(), Kind::Mysql | Kind::Postgres | Kind::Sqlite) {
                return Err(SqlError::bad(format!("Replacing the whole database is not available for {}.", live.kind.label())));
            }
        }
        _ => return Err(SqlError::bad("Choose where to restore.")),
    }
    Ok(())
}

/// Restores a backup (blocking).
pub fn run_restore(conn_id: &str, req: &RestoreReq, job: &Job) -> Res<()> {
    let live = manager::live(conn_id)?;
    check_restore(&live, req)?;
    let kind = live.kind;
    let id = job.id.clone();
    let mut log = |s: &str| print(&id, s);
    let id2 = id.clone();
    let mut progress = |f: f32| set_progress(&id2, f);
    let (path, temp) = fetch(&req.source, &job.cancelled, &mut log, &mut progress)?;
    let result = (|| -> Res<()> {
        match checksum_of(&path)? {
            Some(true) => log("Checksum: SHA-256 matches.\n"),
            Some(false) if req.ignore_checksum => log("WARNING: the checksum does NOT match; restoring anyway as asked.\n"),
            Some(false) => return Err(SqlError::bad("The checksum does not match: the backup was changed or damaged. Nothing was restored (tick \"Restore although the checksum does not match\" to go on).")),
            None => log("No checksum file next to the backup: it is not verified.\n"),
        }
        let (shape, layers) = shape_of(&path, &req.passphrase)?;
        if layers.encrypted && req.passphrase.is_empty() {
            return Err(SqlError::new(401, "The backup is encrypted: type its passphrase."));
        }
        let tool = match (req.engine.as_str(), shape) {
            (_, Shape::PgCustom | Shape::PgDir) => true,
            ("tool", _) => true,
            _ => false,
        };
        if tool && kind.family() != Kind::Postgres && matches!(shape, Shape::PgCustom | Shape::PgDir) {
            return Err(SqlError::bad("This is a pg_dump archive: it can only be restored into PostgreSQL."));
        }
        if tool && !matches!(kind.family(), Kind::Mysql | Kind::Postgres) {
            return Err(SqlError::bad(format!("There are no restore tools for {}.", kind.label())));
        }
        if tool && matches!(shape, Shape::Folder | Shape::Tar) {
            return Err(SqlError::bad("A backup with a file per table is restored by the built-in engine."));
        }
        // before the database is dropped: a backup the built-in engine cannot run to its end must not cost the
        // database it was meant to replace
        if !tool && req.target == "replace" && kind.family() != Kind::Sqlite {
            log("Checking the backup before the database is replaced...\n");
            let (pv, _, _) = preview_local(&path, &req.passphrase)?;
            let why = if pv.copy_blocks {
                Some("it is a pg_dump script with COPY blocks, which the built-in engine cannot run (choose the engine \"Tool\": psql)")
            } else if pv.not_utf8 {
                Some("it holds bytes that are not UTF-8 text, which the built-in engine would damage (choose the engine \"Tool\")")
            } else if pv.native && !pv.complete {
                Some("it is cut short: its end marker is missing")
            } else {
                None
            };
            if let Some(why) = why {
                return Err(SqlError::bad(format!("The backup cannot replace the database: {why}. Nothing was dropped.")));
            }
        }
        let target = prepare_target(&live, conn_id, req, &mut log)?;
        if tool {
            tool_restore(&live, job, req, &path, shape, &target)
        } else {
            native_restore(&live, req, job, &path, shape, &target)
        }
    })();
    if temp {
        remove_any(&path);
    }
    if result.is_ok() {
        if req.target == "replace" && kind.family() == Kind::Sqlite {
            print(&id, "Connect again to see the restored database.\n");
        }
        manager::notify();
    }
    result
}

/// Makes the database a restore goes into; returns its name (SQLite: the file).
fn prepare_target(live: &Live, conn_id: &str, req: &RestoreReq, log: &mut dyn FnMut(&str)) -> Res<String> {
    let kind = live.kind;
    let d = live.dialect();
    let name = req.target_db.trim().to_string();
    match (req.target.as_str(), kind.family()) {
        ("new", Kind::Sqlite) => {
            log(&format!("Restoring into the new database file {name}\n"));
            Ok(name)
        }
        ("new", _) => {
            let sql = d.create_database_sql(&name).ok_or_else(|| SqlError::bad("This database cannot create databases."))??;
            let c = manager::temp(conn_id, None)?;
            let r = c.exec(&sql, &[]);
            c.close();
            r?;
            log(&format!("Created the database {name}\n"));
            Ok(name)
        }
        ("replace", Kind::Sqlite) => {
            // restored into a new file first; it replaces the current one when the restore worked
            let tmp = format!("{}.restoring-{}", live.cfg.file, stamp_of(records::now_ms()));
            log(&format!("Restoring into {tmp}; it replaces {} at the end.\n", live.cfg.file));
            Ok(tmp)
        }
        ("replace", fam) => {
            manager::drop_database_clients(conn_id, &name);
            let c = if fam == Kind::Postgres {
                let other = if live.default_db == name { "postgres".to_string() } else { live.default_db.clone() };
                client::open(&client::Cfg { database: Some(other), ..live.cfg.clone() })?
            } else {
                manager::temp(conn_id, None)?
            };
            let q = native::qi(kind, &name);
            let r = (|| -> Res<()> {
                c.exec(&format!("DROP DATABASE IF EXISTS {q}{}", if fam == Kind::Postgres && kind == Kind::Postgres { " WITH (FORCE)" } else { "" }), &[])?;
                c.exec(&d.create_database_sql(&name).ok_or_else(|| SqlError::bad("This database cannot create databases."))??, &[])?;
                Ok(())
            })();
            c.close();
            r?;
            log(&format!("Dropped and created the database {name} again.\n"));
            Ok(name)
        }
        _ => {
            log(&format!("Restoring on top of the existing database {}\n", if kind.single_db() { live.cfg.file.clone() } else { name.clone() }));
            Ok(if kind.single_db() { live.cfg.file.clone() } else { name })
        }
    }
}

fn target_client(live: &Live, target: &str) -> Res<client::Client> {
    if live.kind.family() == Kind::Sqlite && !live.kind.is_http() {
        return client::open(&client::Cfg { kind: Some(Kind::Sqlite), file: target.to_string(), ..Default::default() });
    }
    if live.kind.single_db() {
        return client::open(&client::Cfg { database: None, ..live.cfg.clone() });
    }
    client::open(&client::Cfg { database: Some(target.to_string()), ..live.cfg.clone() })
}

fn native_restore(live: &Live, req: &RestoreReq, job: &Job, path: &Path, shape: Shape, target: &str) -> Res<()> {
    let kind = live.kind;
    let id = job.id.clone();
    let mut log = |s: &str| print(&id, s);
    let c = target_client(live, target)?;
    let ro = restore::RunOpts {
        continue_on_error: req.continue_on_error,
        transaction: req.transaction && live.dialect().ddl_transactional(),
        tables: if req.tables.is_empty() { None } else { Some(req.tables.iter().cloned().collect()) },
        other_objects: req.other_objects,
        elsewhere: req.target == "new" || req.target == "replace",
    };
    if req.transaction && !ro.transaction {
        log(&format!("{} cannot roll back structure changes: the restore runs without one transaction.\n", kind.label()));
    }
    let total = total_size(path).max(1);
    let count = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let watch = count.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let (stop2, id2) = (stop.clone(), id.clone());
    let base = if req.source.kind == "local" || req.source.kind.is_empty() { 0.0 } else { 0.2 };
    let ticker = std::thread::spawn(move || {
        while !stop2.load(Ordering::SeqCst) {
            set_progress(&id2, base + (1.0 - base) * (watch.load(Ordering::Relaxed) as f32 / total as f32).min(0.99));
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    });
    let mut st = restore::RunState::default();
    let run = each_part(path, shape, &req.passphrase, count, &mut |name, r| {
        if shape != Shape::Script {
            log(&format!("— {name}\n"));
        }
        restore::run_script(&c, kind, r, &ro, &mut st, &job.cancelled, &mut log)
    });
    stop.store(true, Ordering::SeqCst);
    let _ = ticker.join();
    let fin = restore::finish(&c, kind, &mut st, run.is_ok(), &mut log);
    c.close();
    log(&format!("{} statement(s) run, {} failed, {} skipped.\n", st.ok, st.failed, st.skipped));
    run?;
    fin?;
    if req.target == "replace" && kind.family() == Kind::Sqlite {
        if st.failed > 0 {
            // the file in use is only replaced by a restore that worked whole
            return Err(SqlError::bad(format!("{} statement(s) failed: the current database file was left as it is. What was restored is in {target}.", st.failed)));
        }
        swap_sqlite(live, target, &mut log)?;
    }
    if st.failed > 0 {
        log(&format!("Finished with {} failed statement(s): see above.\n", st.failed));
    }
    Ok(())
}

/// The restored SQLite file takes the place of the connection's file; the old one is kept next to it.
fn swap_sqlite(live: &Live, restored: &str, log: &mut dyn FnMut(&str)) -> Res<()> {
    let file = live.cfg.file.clone();
    let keep = format!("{file}.before-restore-{}", stamp_of(records::now_ms()));
    manager::disconnect(&live.id);
    std::thread::sleep(std::time::Duration::from_millis(300));
    if Path::new(&file).nx_exists() {
        crate::os::fs::rename(&file, &keep).map_err(|e| SqlError::bad(format!("Cannot keep {file}: {e}")))?;
    }
    for suffix in ["-wal", "-shm"] {
        let _ = crate::os::fs::remove_file(format!("{file}{suffix}"));
    }
    crate::os::fs::rename(restored, &file).map_err(|e| SqlError::bad(format!("Cannot move {restored} to {file}: {e}")))?;
    log(&format!("{file} was replaced; the old file is kept as {keep}\n"));
    Ok(())
}

fn tool_restore(live: &Live, job: &Job, req: &RestoreReq, path: &Path, shape: Shape, target: &str) -> Res<()> {
    let fam = live.kind.family();
    let layers = if path.nx_is_dir() { stream::Layers::default() } else { stream::layers_of(path).map_err(|e| SqlError::bad(e.to_string()))? };
    let plain = if !path.nx_is_dir() && (layers.encrypted || layers.compression != "none") {
        print(&job.id, "Decrypting / decompressing for the tool…\n");
        Some(materialize(path, &req.passphrase)?)
    } else {
        None
    };
    let file = plain.clone().unwrap_or_else(|| path.to_path_buf()).to_string_lossy().into_owned();
    let j = Job { where_: "local".into(), db: target.to_string(), file: file.clone(), ..job.clone() };
    let (host, port) = endpoint(live, &j);
    let result = if fam == Kind::Mysql {
        if !req.tables.is_empty() {
            Err(SqlError::bad("The mysql client restores whole scripts: use the built-in engine to restore chosen tables."))
        } else {
            let mut args: Vec<String> = vec!["--host".into(), host, "--port".into(), port.to_string(), "--user".into(), live.cfg.user.clone(), "--protocol=TCP".into()];
            if req.continue_on_error {
                args.push("--force".into());
            }
            args.push(target.to_string());
            tool(live, &j, &["restore"], &args, &[], "MYSQL_PWD", Some(&file), None)
        }
    } else {
        let env: Vec<(String, String)> = if live.cfg.ssl != "off" && !live.cfg.ssl.is_empty() { vec![("PGSSLMODE".into(), "require".into())] } else { Vec::new() };
        let mut args: Vec<String> = vec!["--host".into(), host, "--port".into(), port.to_string(), "--username".into(), live.cfg.user.clone(), "--dbname".into(), target.to_string(), "--no-password".into()];
        if matches!(shape, Shape::PgCustom | Shape::PgDir) {
            args.extend(["--no-owner".to_string(), "--verbose".to_string()]);
            if req.jobs > 1 && !req.transaction {
                args.push(format!("--jobs={}", req.jobs.min(16)));
            }
            if req.transaction {
                args.push("--single-transaction".into());
            }
            if !req.continue_on_error {
                args.push("--exit-on-error".into());
            }
            for t in &req.tables {
                let (s, n) = t.split_once('.').unwrap_or(("public", t));
                args.push(format!("--schema={s}"));
                args.push(format!("--table={n}"));
            }
            args.push(file.clone());
            tool(live, &j, &["restoreCustom"], &args, &env, "PGPASSWORD", None, None)
        } else if !req.tables.is_empty() {
            Err(SqlError::bad("psql restores whole scripts: use the built-in engine to restore chosen tables."))
        } else {
            if !req.continue_on_error {
                args.extend(["--set".to_string(), "ON_ERROR_STOP=1".to_string()]);
            }
            if req.transaction {
                args.push("--single-transaction".into());
            }
            args.extend(["--file".to_string(), file.clone()]);
            tool(live, &j, &["restore"], &args, &env, "PGPASSWORD", None, None)
        }
    };
    if let Some(p) = plain {
        let _ = crate::os::fs::remove_file(p);
    }
    result
}

#[cfg(test)]
mod phase2_tests {
    use super::*;

    #[test]
    fn sql_backup_names_and_retention() {
        let o = BackupOpts { compression: "zstd".into(), passphrase: "x".into(), ..Default::default() };
        assert_eq!(o.output_name("shop-20261116-010203"), "shop-20261116-010203.sql.zst.enc");
        assert_eq!(BackupOpts { layout: "tar".into(), ..Default::default() }.output_name("b"), "b.tar.gz");
        assert_eq!(BackupOpts { layout: "folder".into(), ..Default::default() }.output_name("b"), "b");
        assert_eq!(BackupOpts { engine: "tool".into(), pg_format: "custom".into(), ..Default::default() }.output_name("b"), "b.dump");
        assert_eq!(BackupOpts { name: "Nightly shop!".into(), ..Default::default() }.prefix("shop", "x"), "Nightly-shop");
        assert_eq!(backup_stamp("shop", "shop-20261116-010203.sql.gz"), Some("20261116-010203".into()));
        assert_eq!(backup_stamp("shop", "shop-20261116-010203.sql.gz.sha256"), None);
        assert_eq!(backup_stamp("shop", "shopping-20261116-010203.sql"), None);
        assert_eq!(backup_stamp("shop", "shop-2026111-010203.sql"), None);
        assert_eq!(backup_stamp("shop", "shop-20261116-010203"), Some("20261116-010203".into()));
        let names: Vec<String> = ["shop-20261110-000000.sql", "shop-20261110-000000.sql.sha256", "shop-20261114-000000.sql", "shop-20261115-000000.sql", "shop-20261116-000000.sql", "other-20200101-000000.sql", "notes.txt"].iter().map(|s| s.to_string()).collect();
        let mut v = retention_victims("shop", &names, Some(2), None, records::now_ms());
        v.sort();
        assert_eq!(v, vec!["shop-20261110-000000.sql".to_string(), "shop-20261114-000000.sql".to_string()]);
        assert!(retention_victims("shop", &names, None, None, 0).is_empty());
        // 2026-11-16 12:00 UTC, keep 3 days: the 14th and later stay, whatever the local zone
        let now = 1_794_830_400_000 - records::local_offset() * 1000;
        let v = retention_victims("shop", &names, None, Some(3), now);
        assert_eq!(v, vec!["shop-20261110-000000.sql".to_string()]);
        let v = retention_victims("shop", &names, Some(1), Some(3), now);
        assert_eq!(v, vec!["shop-20261110-000000.sql".to_string()]);
    }

    #[test]
    fn sql_backup_opts_json_round_trip() {
        let o = BackupOpts { db: "shop".into(), tables: vec!["public.a".into()], compression: "none".into(), dest: Dest { kind: "s3".into(), s3: s3::S3 { bucket: "b".into(), access_key: "AK".into(), ..Default::default() }, ..Default::default() }, ..Default::default() };
        let back = BackupOpts::from_json(&o.to_json());
        assert_eq!(back, o);
    }
}
