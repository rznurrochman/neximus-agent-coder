//! Backup and restore of everything Neximus saves, in the .nxbackup format of the Electron app
//! (legacy/server/backup.ts), so backups move between the two apps both ways.
//!
//! A backup is one gzipped JSON document: { format: "neximus-backup", version: 2, createdAt, from, secrets, state,
//! runs, sqlHistory, noteVersions, files }. `state` is the settings and the collections; `files` the data folders
//! `sql/` and `notes/` (base64). Saved passwords (fields `passwordEnc`, `bodyEnc`) are encrypted for this account on
//! this machine: with a passphrase they are decrypted and sealed again with a key made from it (scrypt N=2^15, r=8,
//! p=1; AES-256-GCM, "nxb1:"), without one they are left out. Any other saved secret (a string "nx1:..." under any
//! key: the Tools vault, tokens, generated passwords) is handled the same way.
//!
//! Every collection of the store is saved, not only the ones the Electron app knew (COLLECTIONS): the menus of the
//! native app (snippets, the Tools vault, saved HTTP requests, VPS templates...) are in the backup too, and a
//! restore of an older backup leaves the collections it does not hold as they are. The folders `plugins/` and,
//! with the history, `recordings/` are saved next to `sql/` and `notes/`.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::crypto::{backup_key, random, seal, unseal, SEALED};
use base64::Engine;
use crate::os::db::{params, Db as Connection};
use rusqlite::OptionalExtension;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use crate::os::process::{Command, Stdio};

const FORMAT: &str = "neximus-backup";
const VERSION: i64 = 2;
const FOLDERS: &[&str] = &["sql", "notes", "plugins", "recordings"];
const ALWAYS: &[&str] = &["notes", "plugins"];
/// The folders a "replace" restore always empties first (as the Electron app did); the others only when the backup
/// holds files of them, so an older backup does not wipe the plugins or recordings.
const REPLACED: &[&str] = &["sql", "notes"];
/// Prefix of a value encrypted by crate::secrets.
const SECRET: &str = "nx1:";
const LEGACY_RUNS: &str = "runs";
const MAX_FILE: u64 = 64 * 1024 * 1024;
const MAX_BACKUP: usize = 512 * 1024 * 1024;
const CHECK: &str = "neximus";

pub const COLLECTIONS: &[&str] = &["agents", "servers", "flows", "databases", "todos", "notes", "konsole", "konsoleProfiles", "accounts"];

/// How each collection is named in the texts of the page (legacy/public/js/backup.js LABELS).
pub const LABELS: &[(&str, &str)] = &[
    ("agents", "agent"),
    ("servers", "server"),
    ("flows", "flow"),
    ("databases", "SQL connection"),
    ("todos", "todo"),
    ("notes", "note"),
    ("konsole", "Konsole tab"),
    ("konsoleProfiles", "Konsole favorite"),
    ("accounts", "CLI account"),
    ("envVault", "vault value"),
    ("httpRequests", "saved HTTP request"),
    ("snippets", "snippet"),
    ("vps_templates", "VPS template"),
    ("timeLog", "time entry"),
    ("apiCollections", "API collection"),
    ("apiEnvironments", "API environment"),
];

/// Collections that are state of a run or a log rather than something made by hand: saved, but not counted.
const UNCOUNTED: &[&str] = &["taskRuns", "vps_runs", "apiHistory"];

pub fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// "12 agents, 9 servers, ..." for the collections the Electron app knew, then only the other ones that are not
/// empty, then "N other items" for collections without a label.
pub fn counts_text(counts: &[(String, usize)]) -> String {
    let n = |k: &str| counts.iter().find(|c| c.0 == k).map(|c| c.1).unwrap_or(0);
    let mut parts: Vec<String> = LABELS.iter().filter(|(k, _)| COLLECTIONS.contains(k) || n(k) > 0).map(|(k, w)| plural(n(k), w)).collect();
    let other: usize = counts.iter().filter(|c| !LABELS.iter().any(|l| l.0 == c.0) && !UNCOUNTED.contains(&c.0.as_str())).map(|c| c.1).sum();
    if other > 0 {
        parts.push(plural(other, "other item"));
    }
    parts.join(", ")
}

/// Every collection in the store, the known ones first.
fn collections(db: &Connection) -> Vec<String> {
    let mut list: Vec<String> = COLLECTIONS.iter().map(|c| c.to_string()).collect();
    if let Ok(mut st) = db.prepare("SELECT DISTINCT collection FROM items ORDER BY collection") {
        if let Ok(rows) = st.query_map(&[], |r| r.get::<String>(0)) {
            for c in rows.flatten() {
                if c != "settings" && !list.contains(&c) {
                    list.push(c);
                }
            }
        }
    }
    list
}

fn data_dir() -> PathBuf {
    crate::store::machine_data_dir()
}

fn db_file() -> PathBuf {
    data_dir().join("neximus.db")
}

fn open() -> Result<Connection, String> {
    let db = Connection::open(db_file()).map_err(|e| format!("The data cannot be opened: {e}"))?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(5));
    Ok(db)
}

fn has_table(db: &Connection, name: &str) -> bool {
    db.query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1", &[&name], |_| Ok(())).optional().ok().flatten().is_some()
}

fn default_settings() -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("defaultShell".into(), json!(crate::agents::DEFAULT_SHELL));
    m.insert("promptStyle".into(), json!("neximus"));
    m.insert("terminalTheme".into(), json!("auto"));
    m.insert("ohMyPoshConfig".into(), json!(""));
    m
}

/// Everything that is saved: { settings, agents: [...], ... } (legacy Store.snapshot()).
fn snapshot(db: &Connection) -> Value {
    let mut settings = default_settings();
    if let Ok(mut st) = db.prepare("SELECT key, value FROM settings") {
        if let Ok(rows) = st.query_map(&[], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?))) {
            for (k, v) in rows.flatten() {
                settings.insert(k, serde_json::from_str(&v).unwrap_or(Value::Null));
            }
        }
    }
    let mut state = Map::new();
    state.insert("settings".into(), Value::Object(settings));
    for c in collections(db) {
        let mut list = Vec::new();
        if let Ok(mut st) = db.prepare("SELECT data FROM items WHERE collection = ?1 ORDER BY seq") {
            if let Ok(rows) = st.query_map(&[&c], |r| r.get::<String>(0)) {
                list = rows.flatten().filter_map(|t| serde_json::from_str(&t).ok()).collect();
            }
        }
        state.insert(c, Value::Array(list));
    }
    Value::Object(state)
}

fn rows_json(db: &Connection, sql: &str, table: &str, extra: &dyn Fn(&crate::os::db::Row, &mut Value) -> rusqlite::Result<()>) -> Vec<Value> {
    if !has_table(db, table) {
        return vec![];
    }
    let rows = db.query_map(sql, &[], |r| {
        let data: String = r.get("data").unwrap_or_default();
        let mut v: Value = serde_json::from_str(&data).unwrap_or_else(|_| json!({}));
        extra(r, &mut v).map(|_| v)
    });
    rows.map(|r| r.filter_map(Result::ok).collect()).unwrap_or_default()
}

fn all_runs(db: &Connection) -> Vec<Value> {
    rows_json(db, "SELECT data FROM runs ORDER BY flow_id, started_at", "runs", &|_, _| Ok(()))
}

fn all_history(db: &Connection) -> Vec<Value> {
    rows_json(db, "SELECT id, connection_id, data FROM sql_history ORDER BY id", "sql_history", &|r, v| {
        v["id"] = json!(r.get::<i64>("id")?);
        v["connectionId"] = json!(r.get::<String>("connection_id")?);
        Ok(())
    })
}

fn all_note_versions(db: &Connection) -> Vec<Value> {
    rows_json(db, "SELECT id, note_id, data FROM note_versions ORDER BY id", "note_versions", &|r, v| {
        v["id"] = json!(r.get::<i64>("id")?);
        v["noteId"] = json!(r.get::<String>("note_id")?);
        Ok(())
    })
}

/// A value encrypted for this machine (crate::secrets) or sealed with a backup's passphrase.
fn is_secret(s: &str) -> bool {
    s.starts_with(SECRET) || s.starts_with(SEALED)
}

/// Calls `change` for every saved password at any depth of `node` and stores what it returns.
fn each_secret(node: &mut Value, change: &mut dyn FnMut(&str) -> Result<String, String>) -> Result<(), String> {
    match node {
        Value::Array(a) => {
            for x in a {
                each_secret(x, change)?;
            }
        }
        Value::Object(m) => {
            for (k, v) in m.iter_mut() {
                let secret = k == "passwordEnc" || k == "bodyEnc" || matches!(v, Value::String(s) if is_secret(s));
                if secret {
                    if let Value::String(s) = v {
                        if !s.is_empty() {
                            *s = change(s)?;
                        }
                    }
                } else {
                    each_secret(v, change)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Where `new` has an empty password and `old` (the same item, as it is now) has one, the one of `old` stays.
fn keep_secrets(new: &mut Value, old: &Value) {
    match (new, old) {
        (Value::Object(n), Value::Object(o)) => {
            for (k, v) in n.iter_mut() {
                let Some(was) = o.get(k) else { continue };
                let was_secret = k == "passwordEnc" || k == "bodyEnc" || matches!(was, Value::String(s) if is_secret(s));
                match (&mut *v, was) {
                    (Value::String(now), Value::String(before)) if was_secret => {
                        if now.is_empty() && !before.is_empty() {
                            *now = before.clone();
                        }
                    }
                    _ => keep_secrets(v, was),
                }
            }
        }
        (Value::Array(n), Value::Array(o)) => {
            for (i, v) in n.iter_mut().enumerate() {
                // by id where the elements have one, else by place
                let same = v.get("id").and_then(Value::as_str).and_then(|id| o.iter().find(|x| x.get("id").and_then(Value::as_str) == Some(id))).or_else(|| o.get(i).filter(|x| x.get("id").is_none()));
                if let Some(was) = same {
                    keep_secrets(v, was);
                }
            }
        }
        _ => {}
    }
}

/// Every file under dir, as paths relative to it with "/".
fn walk(dir: &Path, rel: &str) -> Vec<String> {
    let mut out = Vec::new();
    let here = if rel.is_empty() { dir.to_path_buf() } else { dir.join(rel) };
    let Ok(rd) = crate::os::fs::read_dir(&here) else { return out };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let child = if rel.is_empty() { name } else { format!("{rel}/{name}") };
        match e.file_type() {
            Ok(t) if t.nx_is_dir() => out.extend(walk(dir, &child)),
            Ok(t) if t.nx_is_file() => out.push(child),
            _ => {}
        }
    }
    out
}

/// "<folder>/<...>" of a folder that belongs in backups: nothing that could leave the data folder.
fn safe_relative(file: &str, folders: &[&str]) -> Option<Vec<String>> {
    let parts: Vec<String> = file.split('/').map(String::from).collect();
    if parts.len() < 2 || !folders.contains(&parts[0].as_str()) {
        return None;
    }
    if parts.iter().any(|p| p.is_empty() || p == "." || p == ".." || p.contains(['\\', ':', '\0'])) {
        return None;
    }
    Some(parts)
}

fn gzip(data: &[u8], decompress: bool) -> Result<Vec<u8>, String> {
    let mut child = Command::new("gzip")
        .args(if decompress { vec!["-dc"] } else { vec!["-c", "-6"] })
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("gzip could not start (package gzip): {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let input = data.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&input);
    });
    let mut out = Vec::new();
    let mut stdout = child.stdout.take().unwrap();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = stdout.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
        if out.len() > MAX_BACKUP {
            let _ = child.kill();
            return Err("That file is too big to be a Neximus backup.".into());
        }
    }
    let _ = writer.join();
    let mut err = String::new();
    if let Some(mut e) = child.stderr.take() {
        let _ = e.read_to_string(&mut err);
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(err.trim().trim_start_matches("gzip: stdin: ").to_string());
    }
    Ok(out)
}

fn hostname() -> String {
    crate::os::fs::read_to_string("/proc/sys/kernel/hostname").map(|s| s.trim().to_string()).unwrap_or_default()
}

fn count_of(state: &Value) -> Vec<(String, usize)> {
    let mut out: Vec<(String, usize)> = COLLECTIONS.iter().map(|c| (c.to_string(), state.get(*c).and_then(Value::as_array).map(|a| a.len()).unwrap_or(0))).collect();
    if let Some(m) = state.as_object() {
        for (k, v) in m {
            if k != "settings" && !COLLECTIONS.contains(&k.as_str()) {
                if let Some(a) = v.as_array() {
                    out.push((k.clone(), a.len()));
                }
            }
        }
    }
    out
}

/// What a backup would hold.
pub struct Summary {
    pub counts: Vec<(String, usize)>,
    pub passwords: usize,
    pub notes: usize,
}

pub fn summary() -> Result<Summary, String> {
    let db = open()?;
    let mut state = snapshot(&db);
    let mut passwords = 0;
    each_secret(&mut state, &mut |v| {
        passwords += 1;
        Ok(v.to_string())
    })?;
    Ok(Summary {
        counts: count_of(&state),
        passwords,
        notes: walk(&data_dir().join("notes"), "").len(),
    })
}

/// The name the Electron app gives a backup: neximus-backup-2026-11-15-2331.nxbackup (UTC).
pub fn file_name() -> String {
    let iso = crate::agents::chrono_now();
    let stamp = iso[..16].replacen('T', "-", 1).replacen(':', "", 1);
    format!("neximus-backup-{stamp}.nxbackup")
}

/// The backup file (gzipped). `passphrase` empty leaves the saved passwords out; `history` adds the run and query
/// history and the SQL menu's files. Blocks (scrypt, gzip): call it off the UI thread.
/// It is listed in Background tasks while it runs (crate::tasks::adhoc).
pub fn create(passphrase: &str, history: bool) -> Result<Vec<u8>, String> {
    let tracked = crate::tasks::adhoc::track("Neximus backup", "Backup of the Neximus data", "This machine", crate::tasks::OpenTarget::new("settings", "", "", "Settings"), false);
    let r = create_body(passphrase, history);
    tracked.finish(r.as_ref().map(|_| ()).map_err(|e| e.clone()));
    r
}

fn create_body(passphrase: &str, history: bool) -> Result<Vec<u8>, String> {
    if !passphrase.is_empty() && passphrase.chars().count() < 8 {
        return Err("Use a passphrase of at least 8 characters, or leave it empty to back up without passwords.".into());
    }
    let db = open()?;
    let mut state = snapshot(&db);
    let mut secrets = json!({ "mode": if passphrase.is_empty() { "none" } else { "passphrase" }, "count": 0, "unreadable": 0 });
    let key = if passphrase.is_empty() {
        None
    } else {
        let salt = random(16);
        let key = backup_key(passphrase, &salt);
        secrets["salt"] = json!(base64::engine::general_purpose::STANDARD.encode(&salt));
        secrets["check"] = json!(seal(&key, CHECK)?);
        Some(key)
    };
    let mut note_versions = Value::Array(all_note_versions(&db));
    let (mut count, mut unreadable) = (0, 0);
    let mut change = |value: &str| -> Result<String, String> {
        let Ok(plain) = crate::secrets::unprotect(value) else {
            unreadable += 1;
            return Ok(String::new());
        };
        count += 1;
        match &key {
            Some(k) => seal(k, &plain),
            None => Ok(String::new()),
        }
    };
    each_secret(&mut state, &mut change)?;
    each_secret(&mut note_versions, &mut change)?;
    secrets["count"] = json!(count);
    secrets["unreadable"] = json!(unreadable);
    let mut files = Vec::new();
    // a backup that could not be read back is not made: reading stops at MAX_BACKUP, and without this check a backup
    // with many recordings or attachments was written without complaint and refused at the restore
    let too_big = || {
        format!(
            "The backup would be larger than {} MB, which Neximus cannot restore. {}",
            MAX_BACKUP / (1024 * 1024),
            if history { "Make it without the history (recordings), or delete old recordings first." } else { "Delete large note attachments first." }
        )
    };
    let mut encoded = 0usize;
    for folder in FOLDERS.iter().filter(|f| history || ALWAYS.contains(f)) {
        let base = data_dir().join(folder);
        for rel in walk(&base, "") {
            let full = base.join(&rel);
            let Ok(size) = crate::os::fs::metadata(&full).map(|m| m.len()) else { continue };
            if size > MAX_FILE {
                continue;
            }
            // (as base64 in the JSON: four bytes for three, and the path)
            encoded += size as usize / 3 * 4 + rel.len() + 64;
            if encoded > MAX_BACKUP - MAX_BACKUP / 8 {
                return Err(too_big());
            }
            let Ok(bytes) = crate::os::fs::read(&full) else { continue };
            files.push(json!({ "path": format!("{folder}/{rel}"), "data": base64::engine::general_purpose::STANDARD.encode(bytes) }));
        }
    }
    let backup = json!({
        "format": FORMAT,
        "version": VERSION,
        "createdAt": crate::agents::chrono_now(),
        "from": { "platform": "linux", "host": hostname(), "user": crate::sudo::user() },
        "secrets": secrets,
        "state": state,
        "runs": if history { all_runs(&db) } else { vec![] },
        "sqlHistory": if history { all_history(&db) } else { vec![] },
        "noteVersions": note_versions,
        "files": files,
    });
    let text = backup.to_string();
    drop(backup);
    if text.len() > MAX_BACKUP {
        return Err(too_big());
    }
    gzip(text.as_bytes(), false)
}

struct Doc {
    v: Value,
    runs: Vec<Value>,
    files: Vec<(Vec<String>, String)>,
    sql_history: Vec<Value>,
    note_versions: Vec<Value>,
}

fn read(bytes: &[u8]) -> Result<Doc, String> {
    if bytes.is_empty() {
        return Err("That file is empty.".into());
    }
    let text = if bytes.len() > 1 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        gzip(bytes, true).map_err(|e| format!("That file could not be unpacked: {e}"))?
    } else {
        bytes.to_vec()
    };
    let v: Value = serde_json::from_slice(&text).map_err(|_| "That is not a Neximus backup file.".to_string())?;
    if v.get("format").and_then(Value::as_str) != Some(FORMAT) || !v.get("state").is_some_and(Value::is_object) {
        return Err("That is not a Neximus backup file.".into());
    }
    if v.get("version").and_then(Value::as_f64).unwrap_or(0.0) > VERSION as f64 {
        return Err("This backup was made by a newer Neximus. Update Neximus, then restore it.".into());
    }
    let files: Vec<(String, String)> = v
        .get("files")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|f| Some((f.get("path").map(|p| p.as_str().map(String::from).unwrap_or_else(|| p.to_string())).unwrap_or_default(), f.get("data")?.as_str()?.to_string()))).collect())
        .unwrap_or_default();
    let is_run = |r: &Value| r.get("id").is_some_and(Value::is_string) && r.get("flowId").is_some_and(Value::is_string);
    let mut runs: Vec<Value> = v.get("runs").and_then(Value::as_array).map(|a| a.iter().filter(|r| is_run(r)).cloned().collect()).unwrap_or_default();
    // version 1: one file per flow with its runs
    for (path, data) in &files {
        let Some(parts) = safe_relative(path, &[LEGACY_RUNS]) else { continue };
        if parts.len() != 2 || !parts[1].ends_with(".json") {
            continue;
        }
        let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(data) else { continue };
        let Ok(list) = serde_json::from_slice::<Value>(&raw) else { continue };
        for run in list.as_array().into_iter().flatten() {
            let mut r = run.clone();
            if r.get("flowId").is_none_or(Value::is_null) && r.is_object() {
                r["flowId"] = json!(parts[1].trim_end_matches(".json"));
            }
            if is_run(&r) {
                runs.push(r);
            }
        }
    }
    let files = files.into_iter().filter_map(|(p, d)| safe_relative(&p, FOLDERS).map(|parts| (parts, d))).collect();
    let sql_history = v.get("sqlHistory").and_then(Value::as_array).map(|a| a.iter().filter(|h| h.get("connectionId").is_some_and(Value::is_string) && h.get("sql").is_some_and(Value::is_string)).cloned().collect()).unwrap_or_default();
    let note_versions = v.get("noteVersions").and_then(Value::as_array).map(|a| a.iter().filter(|h| h.get("noteId").is_some_and(Value::is_string) && h.get("title").is_some_and(Value::is_string)).cloned().collect()).unwrap_or_default();
    Ok(Doc { v, runs, files, sql_history, note_versions })
}

/// A collection name from a backup file: letters, digits, "_" and "-" only, not too long.
fn valid_collection(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn secrets_of(v: &Value) -> Value {
    v.get("secrets").filter(|s| s.is_object()).cloned().unwrap_or_else(|| json!({ "mode": "none", "count": 0 }))
}

fn num(v: &Value, k: &str) -> usize {
    v.get(k).and_then(Value::as_f64).unwrap_or(0.0) as usize
}

/// What is inside a backup file, without changing anything.
pub struct Info {
    pub created_at: Option<String>,
    pub from_user: String,
    pub from_host: String,
    pub from_platform: String,
    pub counts: Vec<(String, usize)>,
    pub passwords: usize,
    pub needs_passphrase: bool,
    pub runs: usize,
    pub sql: usize,
    pub notes: usize,
    pub other_system: bool,
}

pub fn inspect(bytes: &[u8]) -> Result<Info, String> {
    let d = read(bytes)?;
    let secrets = secrets_of(&d.v);
    let sealed = secrets.get("mode").and_then(Value::as_str) == Some("passphrase");
    let from = d.v.get("from").cloned().unwrap_or_else(|| json!({}));
    let s = |k: &str| from.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let platform = s("platform");
    let flows: HashSet<String> = d.runs.iter().filter_map(|r| r.get("flowId").and_then(Value::as_str).map(String::from)).collect();
    Ok(Info {
        created_at: d.v.get("createdAt").and_then(Value::as_str).map(String::from),
        from_user: s("user"),
        from_host: s("host"),
        other_system: !platform.is_empty() && platform != "linux",
        from_platform: platform,
        counts: count_of(&d.v["state"]),
        passwords: if sealed { num(&secrets, "count") } else { 0 },
        needs_passphrase: sealed && num(&secrets, "count") > 0,
        runs: flows.len(),
        sql: d.files.iter().filter(|f| f.0[0] == "sql").count(),
        notes: d.files.iter().filter(|f| f.0[0] == "notes").count(),
    })
}

pub struct Restored {
    pub passwords: usize,
    pub passwords_skipped: usize,
    pub previous: Option<String>,
    pub files: usize,
    /// collection -> number of items now
    pub counts: Vec<(String, usize)>,
    /// ids of agents and Konsole tabs that are no longer saved (their programs should stop)
    pub gone_agents: Vec<String>,
    pub gone_tabs: Vec<String>,
    /// the settings as they are now
    pub settings: Value,
}

fn ensure_tables(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS items (seq INTEGER PRIMARY KEY AUTOINCREMENT, collection TEXT NOT NULL, id TEXT NOT NULL, data TEXT NOT NULL, UNIQUE (collection, id));
         CREATE TABLE IF NOT EXISTS runs (id TEXT PRIMARY KEY, flow_id TEXT NOT NULL, started_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT '', data TEXT NOT NULL) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS runs_by_flow ON runs (flow_id, started_at DESC);
         CREATE TABLE IF NOT EXISTS sql_history (id INTEGER PRIMARY KEY AUTOINCREMENT, connection_id TEXT NOT NULL, at INTEGER NOT NULL, sql TEXT NOT NULL, data TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS sql_history_by_connection ON sql_history (connection_id, id DESC);
         CREATE TABLE IF NOT EXISTS note_versions (id INTEGER PRIMARY KEY AUTOINCREMENT, note_id TEXT NOT NULL, at INTEGER NOT NULL, data TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS note_versions_by_note ON note_versions (note_id, id DESC);",
    )
}

fn ids(v: &Value, c: &str) -> Vec<String> {
    v.get(c).and_then(Value::as_array).map(|a| a.iter().filter_map(|x| x.get("id").and_then(Value::as_str).map(String::from)).collect()).unwrap_or_default()
}

/// Puts a backup back. `replace`: what is saved now becomes exactly the backup; else (merge) the backup's items are
/// added and replace the ones with the same id. Blocks: call it off the UI thread.
/// It is listed in Background tasks while it runs (crate::tasks::adhoc).
pub fn restore(bytes: &[u8], replace: bool, passphrase: &str) -> Result<Restored, String> {
    let tracked = crate::tasks::adhoc::track("Neximus restore", if replace { "Restore (replace everything)" } else { "Restore (merge)" }, "This machine", crate::tasks::OpenTarget::new("settings", "", "", "Settings"), false);
    let r = restore_body(bytes, replace, passphrase);
    tracked.finish(r.as_ref().map(|_| ()).map_err(|e| e.clone()));
    r
}

fn restore_body(bytes: &[u8], replace: bool, passphrase: &str) -> Result<Restored, String> {
    let mut d = read(bytes)?;
    let secrets = secrets_of(&d.v);
    let key = if secrets.get("mode").and_then(Value::as_str) == Some("passphrase") && !passphrase.is_empty() {
        let salt = base64::engine::general_purpose::STANDARD.decode(secrets.get("salt").and_then(Value::as_str).unwrap_or("")).unwrap_or_default();
        let key = backup_key(passphrase, &salt);
        if unseal(&key, secrets.get("check").and_then(Value::as_str).unwrap_or("")).ok().as_deref() != Some(CHECK) {
            return Err("Wrong passphrase for this backup.".into());
        }
        Some(key)
    } else {
        None
    };
    let (mut passwords, mut skipped) = (0, 0);
    let mut change = |value: &str| -> Result<String, String> {
        let Some(k) = key.as_ref().filter(|_| value.starts_with(SEALED)) else {
            skipped += 1;
            return Ok(String::new());
        };
        passwords += 1;
        let plain = unseal(k, value).map_err(|e| format!("A password of the backup could not be decrypted: {e}"))?;
        crate::secrets::protect(&plain)
    };
    let mut incoming = d.v["state"].take();
    each_secret(&mut incoming, &mut change)?;
    let mut versions = Value::Array(std::mem::take(&mut d.note_versions));
    each_secret(&mut versions, &mut change)?;

    // a shell that is not installed here falls back to the default
    let installed = super::clis::detect_shells();
    if let Some(agents) = incoming.get_mut("agents").and_then(Value::as_array_mut) {
        for a in agents.iter_mut().filter(|a| a.is_object()) {
            let shell = a.get("shell").and_then(Value::as_str).unwrap_or("").to_string();
            if !shell.is_empty() && shell != "default" && !installed.contains_key(shell.as_str()) {
                a["shell"] = json!("default");
            }
        }
    }
    if let Some(settings) = incoming.get_mut("settings").and_then(Value::as_object_mut) {
        let shell = settings.get("defaultShell").and_then(Value::as_str).unwrap_or("").to_string();
        if !installed.contains_key(shell.as_str()) {
            if replace {
                let first = if installed.contains_key("bash") { "bash".to_string() } else { installed.keys().next().map(|k| k.to_string()).unwrap_or_else(|| "bash".into()) };
                settings.insert("defaultShell".into(), json!(first));
            } else {
                settings.remove("defaultShell");
            }
        }
    }

    let mut db = open()?;
    ensure_tables(&db).map_err(|e| e.to_string())?;
    let before = snapshot(&db);
    let mut settings = if replace { Map::new() } else { before["settings"].as_object().cloned().unwrap_or_default() };
    if let Some(inc) = incoming.get("settings").and_then(Value::as_object) {
        for (k, v) in inc {
            settings.insert(k.clone(), v.clone());
        }
    }
    let mut next: Vec<(String, Vec<Value>)> = Vec::new();
    // the collections the Electron app knew always (a replace empties them), the others when the backup holds them
    let mut names: Vec<String> = COLLECTIONS.iter().map(|c| c.to_string()).collect();
    if let Some(m) = incoming.as_object() {
        for (k, v) in m {
            if k != "settings" && v.is_array() && !names.contains(k) && valid_collection(k) {
                names.push(k.clone());
            }
        }
    }
    for c in &names {
        let c = c.as_str();
        let items: Vec<Value> = incoming.get(c).and_then(Value::as_array).map(|a| a.iter().filter(|x| x.get("id").is_some_and(Value::is_string)).cloned().collect()).unwrap_or_default();
        if replace {
            next.push((c.to_string(), items));
        } else {
            let new_ids: HashSet<&str> = items.iter().filter_map(|x| x["id"].as_str()).collect();
            let old_items: Vec<Value> = before[c].as_array().cloned().unwrap_or_default();
            // an item that is here already keeps its saved passwords where the backup brings none (a backup made
            // or restored without a passphrase carries no passwords: merging it must not wipe the ones in use)
            let mut items = items.clone();
            for it in items.iter_mut() {
                if let Some(old) = old_items.iter().find(|o| o.get("id").and_then(Value::as_str) == it["id"].as_str()) {
                    keep_secrets(it, old);
                }
            }
            let mut list: Vec<Value> = old_items.into_iter().filter(|x| !x.get("id").and_then(Value::as_str).is_some_and(|id| new_ids.contains(id))).collect();
            list.extend(items.iter().cloned());
            next.push((c.to_string(), list));
        }
    }

    // a copy of what was there, in case this restore was a mistake
    let stamp = crate::agents::chrono_now().replace([':', '.'], "-");
    let previous = format!("{}.before-restore-{stamp}", db_file().display());
    let previous = db.execute("VACUUM INTO ?1", &[&previous]).ok().map(|_| previous);

    if replace {
        let held: HashSet<&str> = d.files.iter().filter_map(|(parts, _)| parts.first().map(String::as_str)).collect();
        for f in FOLDERS.iter().filter(|f| REPLACED.contains(f) || held.contains(**f)) {
            let _ = crate::os::fs::remove_dir_all(data_dir().join(f));
        }
    }
    for (parts, data) in &d.files {
        let mut target = data_dir();
        for p in parts {
            target.push(p);
        }
        if let Some(dir) = target.parent() {
            let _ = crate::os::fs::create_dir_all(dir);
        }
        let bytes = base64::engine::general_purpose::STANDARD.decode(data).unwrap_or_default();
        crate::os::fs::write(&target, bytes).map_err(|e| format!("{}: {e}", target.display()))?;
    }

    // (one transaction, as the statements below go one by one to the database)
    db.execute_batch("BEGIN IMMEDIATE").map_err(|e| e.to_string())?;
    let tx = &db;
    let written = (|| -> Result<(), String> {
    {
        let run = |sql: &str| tx.execute_batch(sql).map_err(|e| e.to_string());
        if replace {
            run("DELETE FROM runs; DELETE FROM sql_history; DELETE FROM note_versions;")?;
        }
        for r in &d.runs {
            tx.execute(
                "INSERT INTO runs (id, flow_id, started_at, state, data) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (id) DO UPDATE SET flow_id = excluded.flow_id, started_at = excluded.started_at, state = excluded.state, data = excluded.data",
                params![r["id"].as_str().unwrap_or(""), r["flowId"].as_str().unwrap_or(""), r.get("startedAt").and_then(Value::as_f64).unwrap_or(0.0) as i64, r.get("state").and_then(Value::as_str).unwrap_or(""), r.to_string()],
            )
            .map_err(|e| e.to_string())?;
        }
        let existing = |sql: &str| -> HashSet<String> {
            let mut set = HashSet::new();
            if let Ok(mut st) = tx.prepare(sql) {
                if let Ok(rows) = st.query_map(&[], |r| r.get::<String>(0)) {
                    set.extend(rows.flatten());
                }
            }
            set
        };
        let filled = if replace { HashSet::new() } else { existing("SELECT DISTINCT connection_id FROM sql_history") };
        for h in &d.sql_history {
            let conn = h["connectionId"].as_str().unwrap_or("").to_string();
            if filled.contains(&conn) {
                continue;
            }
            let mut entry = h.clone();
            if let Some(m) = entry.as_object_mut() {
                m.remove("id");
                m.remove("connectionId");
            }
            let at = entry.get("at").and_then(Value::as_f64).filter(|v| *v > 0.0).map(|v| v as i64).unwrap_or_else(super::time::now_ms);
            entry["at"] = json!(at);
            tx.execute("INSERT INTO sql_history (connection_id, at, sql, data) VALUES (?1, ?2, ?3, ?4)", params![conn, at, entry["sql"].as_str().unwrap_or(""), entry.to_string()]).map_err(|e| e.to_string())?;
        }
        let kept = if replace { HashSet::new() } else { existing("SELECT DISTINCT note_id FROM note_versions") };
        for v in versions.as_array().into_iter().flatten() {
            let note = v["noteId"].as_str().unwrap_or("").to_string();
            if kept.contains(&note) {
                continue;
            }
            let mut entry = v.clone();
            if let Some(m) = entry.as_object_mut() {
                m.remove("id");
                m.remove("noteId");
            }
            let at = entry.get("at").and_then(Value::as_f64).filter(|v| *v > 0.0).map(|v| v as i64).unwrap_or_else(super::time::now_ms);
            entry["at"] = json!(at);
            tx.execute("INSERT INTO note_versions (note_id, at, data) VALUES (?1, ?2, ?3)", params![note, at, entry.to_string()]).map_err(|e| e.to_string())?;
        }
        // the store: settings (with the defaults) and every collection
        run("DELETE FROM settings")?;
        let mut all = default_settings();
        for (k, v) in &settings {
            all.insert(k.clone(), v.clone());
        }
        for (k, v) in &all {
            tx.execute("INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value", params![k, v.to_string()]).map_err(|e| e.to_string())?;
        }
        for (c, items) in &next {
            tx.execute("DELETE FROM items WHERE collection = ?1", &[&c]).map_err(|e| e.to_string())?;
            for item in items {
                tx.execute(
                    "INSERT INTO items (collection, id, data) VALUES (?1, ?2, ?3) ON CONFLICT (collection, id) DO UPDATE SET data = excluded.data",
                    params![c, item["id"].as_str().unwrap_or(""), item.to_string()],
                )
                .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(())
    })();
    if let Err(e) = written {
        let _ = db.execute_batch("ROLLBACK");
        return Err(e);
    }
    db.execute_batch("COMMIT").map_err(|e| e.to_string())?;
    let after = snapshot(&db);
    let gone = |c: &str| -> Vec<String> {
        let now: HashSet<String> = ids(&after, c).into_iter().collect();
        ids(&before, c).into_iter().filter(|id| !now.contains(id)).collect()
    };
    Ok(Restored {
        passwords,
        passwords_skipped: skipped,
        previous,
        files: d.files.len(),
        counts: count_of(&after),
        gone_agents: gone("agents"),
        gone_tabs: gone("konsole"),
        settings: after["settings"].clone(),
    })
}

#[cfg(test)]
mod interop {
    /// NX_IN: a backup of the Electron app to restore (replace) into NEXIMUS_DATA's folder; NX_OUT: where to write a
    /// backup made here afterwards.
    #[test]
    #[ignore]
    fn round_trip() {
        let input = std::env::var("NX_IN").unwrap();
        let bytes = crate::os::fs::read(&input).unwrap();
        let info = super::inspect(&bytes).unwrap();
        println!("inspect: {:?} passwords {} needs {} runs {} notes {}", info.counts, info.passwords, info.needs_passphrase, info.runs, info.notes);
        assert_eq!(super::restore(&bytes, true, "wrong passphrase").err().as_deref(), Some("Wrong passphrase for this backup."));
        let r = super::restore(&bytes, true, "correct horse").unwrap();
        println!("restored {} skipped {} files {} gone {:?}", r.passwords, r.passwords_skipped, r.files, r.gone_agents);
        let store = crate::store::Store::open().unwrap();
        for s in store.items("servers") {
            let pw = s["passwordEnc"].as_str().map(|p| crate::secrets::unprotect(p).unwrap()).unwrap_or_default();
            println!("server {} {} -> {pw}", s["id"], s["name"]);
            assert_eq!(pw, "hunter2 ü");
        }
        println!("agents {:?}", store.items("agents").iter().map(|a| a["shell"].clone()).collect::<Vec<_>>());
        println!("settings theme {:?} shell {:?}", store.setting("terminalTheme"), store.setting("defaultShell"));
        let out = super::create("native pass 1", true).unwrap();
        crate::os::fs::write(std::env::var("NX_OUT").unwrap(), out).unwrap();
        let merge = super::restore(&bytes, false, "").unwrap();
        println!("merge without passphrase: skipped {}", merge.passwords_skipped);
    }
}

#[cfg(test)]
mod all_collections {
    /// Every collection, secrets under any key, and the plugins/recordings folders go through a backup and back.
    /// Uses its own data folder and key (NEXIMUS_DATA / NEXIMUS_KEY_FILE), so run it alone:
    /// `cargo test all_collections -- --ignored --test-threads=1`
    #[test]
    #[ignore]
    fn round_trip() {
        use serde_json::json;
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-backup-test-{}", std::process::id()));
        let _ = crate::os::fs::remove_dir_all(&dir);
        crate::os::fs::create_dir_all(dir.join("plugins/hello")).unwrap();
        crate::os::fs::create_dir_all(dir.join("recordings")).unwrap();
        crate::os::fs::write(dir.join("plugins/hello/plugin.json"), br#"{"name":"hello"}"#).unwrap();
        crate::os::fs::write(dir.join("recordings/r1.cast"), b"cast").unwrap();
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        std::env::set_var("NEXIMUS_KEY_FILE", dir.join("secret.key"));
        let store = crate::store::Store::open().unwrap();
        let vault = crate::secrets::protect("s3cret").unwrap();
        store.put("agents", "a1", &json!({"id": "a1", "name": "Agent"}));
        store.put("envVault", "v1", &json!({"id": "v1", "key": "API_KEY", "value": vault}));
        store.put("snippets", "s1", &json!({"id": "s1", "title": "Hi", "body": "echo hi"}));
        store.put("vps_templates", "t1", &json!({"id": "t1", "secrets": {"db": crate::secrets::protect("dbpw").unwrap()}}));
        drop(store);

        // with a passphrase: every secret is sealed for the backup, nothing of this machine's key is left in it
        let bytes = super::create("long passphrase", true).unwrap();
        let text = String::from_utf8(super::gzip(&bytes, true).unwrap()).unwrap();
        assert!(!text.contains("nx1:"), "a machine-encrypted value is in the backup");
        assert!(text.contains("nxb1:"));
        let info = super::inspect(&bytes).unwrap();
        let n = |k: &str| info.counts.iter().find(|c| c.0 == k).map(|c| c.1).unwrap_or(0);
        assert_eq!((n("agents"), n("envVault"), n("snippets"), n("vps_templates")), (1, 1, 1, 1));
        assert!(super::counts_text(&info.counts).contains("1 vault value"));

        // a replace restore into an emptied folder brings back items, secrets and files
        crate::os::fs::remove_dir_all(dir.join("plugins")).unwrap();
        crate::os::fs::remove_dir_all(dir.join("recordings")).unwrap();
        let store = crate::store::Store::open().unwrap();
        store.put("snippets", "gone", &json!({"id": "gone"}));
        store.put("onlyHere", "x", &json!({"id": "x"}));
        drop(store);
        let r = super::restore(&bytes, true, "long passphrase").unwrap();
        assert_eq!(r.passwords, 2);
        let store = crate::store::Store::open().unwrap();
        let v = store.items("envVault");
        assert_eq!(crate::secrets::unprotect(v[0]["value"].as_str().unwrap()).unwrap(), "s3cret");
        let t = store.items("vps_templates");
        assert_eq!(crate::secrets::unprotect(t[0]["secrets"]["db"].as_str().unwrap()).unwrap(), "dbpw");
        assert_eq!(store.items("snippets").len(), 1, "replace keeps only the backup's snippets");
        assert_eq!(store.items("onlyHere").len(), 1, "a collection the backup does not hold is left alone");
        assert!(dir.join("plugins/hello/plugin.json").exists());
        assert!(dir.join("recordings/r1.cast").exists());

        // without a passphrase the secrets are left out, the rest is kept
        let plain = super::create("", false).unwrap();
        let text = String::from_utf8(super::gzip(&plain, true).unwrap()).unwrap();
        assert!(!text.contains("nx1:") && !text.contains("s3cret"));
        assert!(!text.contains("recordings/r1.cast"), "recordings only with the history");
        assert!(text.contains("plugins/hello/plugin.json"));
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod merge_keeps_passwords {
    use super::*;

    #[test]
    fn an_empty_password_of_the_backup_does_not_wipe_the_one_in_use() {
        let old = json!({"id": "s1", "name": "old", "passwordEnc": "nx1:abc", "token": "nx1:tok", "note": "kept?", "hops": [{"id": "h1", "passwordEnc": "nx1:hop"}]});
        let mut new = json!({"id": "s1", "name": "new", "passwordEnc": "", "token": "", "note": "", "hops": [{"id": "h1", "passwordEnc": ""}, {"id": "h2", "passwordEnc": ""}]});
        keep_secrets(&mut new, &old);
        assert_eq!(new["passwordEnc"], "nx1:abc");
        assert_eq!(new["token"], "nx1:tok");
        assert_eq!(new["hops"][0]["passwordEnc"], "nx1:hop");
        assert_eq!(new["hops"][1]["passwordEnc"], "");
        // what is not a password comes from the backup, empty or not
        assert_eq!((new["name"].as_str(), new["note"].as_str()), (Some("new"), Some("")));
        // a password the backup does bring wins
        let mut with = json!({"id": "s1", "passwordEnc": "nx1:fresh"});
        keep_secrets(&mut with, &old);
        assert_eq!(with["passwordEnc"], "nx1:fresh");
    }
}
