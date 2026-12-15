//! What is synced, as items with a key, a group and a value (JSON):
//! - `s/<key>`: a setting
//! - `c/<collection>/<id>`: a document of the store (an agent, a server, a note...)
//! - `f/<path>`: a file of the data folder (notes/, sql/, plugins/, recordings/, account-use.json), `{ "b64": ... }`
//! - `p/<path>`: a file of the CLI accounts' profile folders (their logins), `{ "b64": ... }`
//! - `h/<table>/<machine>`: the history rows (flow runs, SQL history, note versions) one machine holds; history is
//!   only ever added to, so these items never conflict: each machine uploads its own and adds the others' rows
//!
//! In the bundle, saved passwords and other secrets ("nx1:..." of crate::secrets, readable on this machine only) are
//! plain text marked with `PLAIN`: the whole item is sealed with the sync key, and the receiving machine encrypts
//! them again with its own key. The hash of an item is taken of that form, so it is the same on every machine.
//!
//! What belongs to one machine is never synced: the sync's own config, window layout, the Guard's limits (they
//! depend on the RAM), folders opened in Files / Code / Tools, VMs, scheduled SQL tasks, the logs of runs.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::config::{Config, Group, Missing};
use base64::Engine;
use crate::os::db::{params, Db as Connection};
use rusqlite::OptionalExtension;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const PLAIN: &str = "nxsync-plain:";
const SECRET: &str = "nx1:";
/// files bigger than this stay out (and are counted)
const MAX_FILE: u64 = 64 * 1024 * 1024;
/// the profile folders of the accounts hold logins and settings: small files only
const MAX_PROFILE_FILE: u64 = 1024 * 1024;

/// Settings that belong to this machine.
const LOCAL_SETTINGS: &[&str] = &[
    "nativeLayout",
    "nativeFiles",
    "nativeLinuxHost",
    "vmsHost",
    "codeFolder",
    "codeFolders",
    "toolsFolder",
    "toolsFolders",
    "gitRepos",
    "nativeGuard",
    "helpWelcomeDone",
    "publishFlow",
    "apiOpenTabs",
    "nativeMonTree",
    "nativeMonRange",
    "nativeSvcFilter",
    "nativeSvcScope",
    "nativeKeysTab",
    "devtoysTool",
    "debugProject",
    "debugRecent",
    "debugLogSources",
    "native.k8s",
];
/// Settings that hold logins and tokens: with the connections.
const CONN_SETTINGS: &[&str] = &["accessCfAccount", "accessCfToken", "accessCfZone", "github"];
/// Collections that belong to this machine, or are logs of runs.
const LOCAL_COLLECTIONS: &[&str] = &["taskRuns", "vps_runs", "apiHistory", "sqlTaskRuns", "sqlTasks", "guard_events", "vms", "konsole", "onlyHere", "debugProjects"];
const CONN_COLLECTIONS: &[&str] =
    &["servers", "databases", "httpRequests", "apiCollections", "apiEnvironments", "envVault", "access_conns", "access_pcs", "access_tunnels", "access_vpn"];
const NOTES_COLLECTIONS: &[&str] = &["notes", "todos", "sqlQueries", "timeLog"];
/// Folders of the data folder and their group (recordings only when switched on).
const FOLDERS: &[(&str, Group)] = &[("notes", Group::Notes), ("sql", Group::Notes), ("plugins", Group::Core), ("recordings", Group::Notes)];
/// Folders of the accounts' profiles that are caches, logs and session transcripts, not logins.
const PROFILE_SKIP: &[&str] = &["projects", "sessions", "archived_sessions", "log", "logs", "tmp", "cache", "Cache", "storage", "shell-snapshots", "statsig", "todos", "file-history", "ide", "debug", "telemetry"];
const HISTORY_TABLES: &[&str] = &["runs", "sql_history", "note_versions"];

pub struct Item {
    pub group: Group,
    pub value: Value,
    pub hash: String,
}

fn setting_local(k: &str) -> bool {
    k.starts_with("sync") || LOCAL_SETTINGS.contains(&k)
}

fn collection_group(c: &str) -> Option<Group> {
    if LOCAL_COLLECTIONS.contains(&c) || c.starts_with("local") {
        return None;
    }
    if c == "accounts" {
        return Some(Group::Accounts);
    }
    if NOTES_COLLECTIONS.contains(&c) {
        return Some(Group::Notes);
    }
    let lower = c.to_ascii_lowercase();
    if CONN_COLLECTIONS.contains(&c) || ["server", "conn", "database", "redis", "mongo", "vault", "secret", "token", "tunnel", "vpn"].iter().any(|w| lower.contains(w)) {
        return Some(Group::Conn);
    }
    Some(Group::Core)
}

/// The group of a key, None for what is never synced. (Settings holding a secret go with the connections: the
/// caller knows the value, see `setting_group`.)
pub fn group_of(key: &str) -> Option<Group> {
    let (kind, rest) = key.split_once('/')?;
    match kind {
        "s" => (!setting_local(rest)).then(|| if CONN_SETTINGS.contains(&rest) { Group::Conn } else { Group::Core }),
        "c" => collection_group(rest.split_once('/')?.0),
        "f" => {
            if rest == "account-use.json" {
                return Some(Group::Accounts);
            }
            let top = rest.split('/').next()?;
            FOLDERS.iter().find(|f| f.0 == top).map(|f| f.1)
        }
        "p" => Some(Group::Accounts),
        "h" => Some(Group::Notes),
        _ => None,
    }
}

fn setting_group(key: &str, value: &Value) -> Group {
    if CONN_SETTINGS.contains(&key) || has_secret(value) {
        Group::Conn
    } else {
        Group::Core
    }
}

/// Whether the group of `key` is synced with this config (recordings have their own switch).
pub fn wanted(cfg: &Config, key: &str, group: Group) -> bool {
    if key.starts_with("f/recordings/") && !cfg.groups.recordings {
        return false;
    }
    cfg.groups.on(group)
}

// ---------- values ----------

/// JSON with the keys of every object sorted: the same text for the same value on every machine.
pub fn canonical(v: &Value) -> String {
    fn put(v: &Value, out: &mut String) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                out.push('{');
                for (i, k) in keys.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push_str(&Value::String((*k).clone()).to_string());
                    out.push(':');
                    put(&m[*k], out);
                }
                out.push('}');
            }
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    put(x, out);
                }
                out.push(']');
            }
            other => out.push_str(&other.to_string()),
        }
    }
    let mut s = String::new();
    put(v, &mut s);
    s
}

pub fn sha_hex(data: &[u8]) -> String {
    let d = Sha256::digest(data);
    d.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn hash(v: &Value) -> String {
    sha_hex(canonical(v).as_bytes())
}

/// The bundle's (random-looking) file name of a key.
pub fn file_of(key: &str) -> String {
    format!("items/{}.nxs", &sha_hex(key.as_bytes())[..32])
}

fn has_secret(v: &Value) -> bool {
    match v {
        Value::String(s) => s.starts_with(SECRET),
        Value::Array(a) => a.iter().any(has_secret),
        Value::Object(m) => m.iter().any(|(k, x)| ((k == "passwordEnc" || k == "bodyEnc") && x.as_str().is_some_and(|s| !s.is_empty())) || has_secret(x)),
        _ => false,
    }
}

/// Secrets of this machine → plain text for the (sealed) bundle. Counts the ones that cannot be read here.
pub fn to_bundle(v: &mut Value, unreadable: &mut usize) {
    match v {
        Value::Array(a) => a.iter_mut().for_each(|x| to_bundle(x, unreadable)),
        Value::Object(m) => {
            for (k, x) in m.iter_mut() {
                let named = k == "passwordEnc" || k == "bodyEnc";
                match x {
                    Value::String(s) if s.starts_with(SECRET) || (named && !s.is_empty() && !s.starts_with(PLAIN)) => match crate::secrets::unprotect(s) {
                        Ok(plain) => *s = format!("{PLAIN}{plain}"),
                        Err(_) => *unreadable += 1,
                    },
                    _ => to_bundle(x, unreadable),
                }
            }
        }
        Value::String(s) if s.starts_with(SECRET) => match crate::secrets::unprotect(s) {
            Ok(plain) => *s = format!("{PLAIN}{plain}"),
            Err(_) => *unreadable += 1,
        },
        _ => {}
    }
}

/// The bundle's plain secrets → encrypted for this machine.
pub fn from_bundle(v: &mut Value) -> Result<(), String> {
    match v {
        Value::Array(a) => {
            for x in a {
                from_bundle(x)?;
            }
        }
        Value::Object(m) => {
            for x in m.values_mut() {
                from_bundle(x)?;
            }
        }
        Value::String(s) => {
            if let Some(plain) = s.strip_prefix(PLAIN) {
                *s = crate::secrets::protect(plain)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// A copy with the secrets replaced by dots (for the previews of conflicts).
pub fn masked(v: &Value) -> Value {
    match v {
        Value::Array(a) => Value::Array(a.iter().map(masked).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), masked(x))).collect()),
        Value::String(s) if s.starts_with(PLAIN) || s.starts_with(SECRET) => json!("••••••"),
        other => other.clone(),
    }
}

// ---------- reading this machine ----------

pub fn open_db() -> Result<Connection, String> {
    let dir = crate::store::machine_data_dir();
    let _ = crate::os::fs::create_dir_all(&dir);
    let db = Connection::open(dir.join("neximus.db")).map_err(|e| format!("The data cannot be opened: {e}"))?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(5));
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
         CREATE TABLE IF NOT EXISTS items (seq INTEGER PRIMARY KEY AUTOINCREMENT, collection TEXT NOT NULL, id TEXT NOT NULL, data TEXT NOT NULL, UNIQUE (collection, id));",
    )
    .map_err(|e| e.to_string())?;
    Ok(db)
}

/// Where the accounts' profile folders are (crate::views::settings::local::env::profile_root, but inside the data
/// folder that NEXIMUS_DATA points at, so a test never reaches the real one).
pub fn profile_root() -> PathBuf {
    if let Some(d) = std::env::var_os("NEXIMUS_ACCOUNTS_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    crate::store::machine_data_dir().join("accounts")
}

fn table_exists(db: &Connection, name: &str) -> bool {
    db.query_row("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1", &[&name], |_| Ok(())).optional().ok().flatten().is_some()
}

fn data_json(text: String) -> Value {
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

fn history_rows(db: &Connection, table: &str) -> Vec<Value> {
    if !table_exists(db, table) {
        return vec![];
    }
    let sql = match table {
        "runs" => "SELECT id, flow_id, started_at, state, data FROM runs",
        "sql_history" => "SELECT connection_id, at, sql, data FROM sql_history",
        _ => "SELECT note_id, at, data FROM note_versions",
    };
    let Ok(mut st) = db.prepare(sql) else { return vec![] };
    let rows = st.query_map(&[], |r| {
        Ok(match table {
            "runs" => json!({ "id": r.get::<String>(0)?, "flow": r.get::<String>(1)?, "at": r.get::<i64>(2)?, "state": r.get::<String>(3)?, "data": data_json(r.get(4)?) }),
            "sql_history" => json!({ "conn": r.get::<String>(0)?, "at": r.get::<i64>(1)?, "sql": r.get::<String>(2)?, "data": data_json(r.get(3)?) }),
            _ => json!({ "note": r.get::<String>(0)?, "at": r.get::<i64>(1)?, "data": data_json(r.get(2)?) }),
        })
    });
    let mut out: Vec<Value> = rows.map(|r| r.flatten().collect()).unwrap_or_default();
    out.sort_by_cached_key(canonical);
    out
}

/// Every file under `dir` (relative paths with "/"), following no links, at most `depth` folders down.
fn walk(dir: &Path, rel: &str, depth: usize, skip: &[&str], out: &mut Vec<(String, u64)>) {
    let here = if rel.is_empty() { dir.to_path_buf() } else { dir.join(rel) };
    let Ok(rd) = crate::os::fs::read_dir(&here) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let child = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let Ok(meta) = crate::os::fs::symlink_metadata(e.path()) else { continue };
        if meta.nx_is_dir() {
            if depth > 0 && !skip.contains(&name.as_str()) {
                walk(dir, &child, depth - 1, skip, out);
            }
        } else if meta.nx_is_file() {
            out.push((child, meta.len()));
        }
    }
}

fn file_value(path: &Path) -> Option<Value> {
    let bytes = crate::os::fs::read(path).ok()?;
    Some(json!({ "b64": base64::engine::general_purpose::STANDARD.encode(bytes) }))
}

/// What was left out of a collect.
#[derive(Default, Debug)]
pub struct Skipped {
    pub unreadable_secrets: usize,
    pub big_files: usize,
}

/// This machine's items of the groups `cfg` syncs (all groups with `all`: for the counts of the Sync tab).
pub fn collect(db: &Connection, cfg: &Config, all: bool) -> (BTreeMap<String, Item>, Skipped) {
    let mut out = BTreeMap::new();
    let mut skipped = Skipped::default();
    let want = |key: &str, g: Group| all || wanted(cfg, key, g);
    let add = |out: &mut BTreeMap<String, Item>, key: String, group: Group, value: Value| {
        let hash = hash(&value);
        out.insert(key, Item { group, value, hash });
    };
    // settings
    if let Ok(mut st) = db.prepare("SELECT key, value FROM settings") {
        let rows: Vec<(String, String)> = st.query_map(&[], |r| Ok((r.get(0)?, r.get(1)?))).map(|r| r.flatten().collect()).unwrap_or_default();
        for (k, text) in rows {
            if setting_local(&k) {
                continue;
            }
            let mut v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let g = setting_group(&k, &v);
            let key = format!("s/{k}");
            if want(&key, g) {
                to_bundle(&mut v, &mut skipped.unreadable_secrets);
                add(&mut out, key, g, v);
            }
        }
    }
    // collections
    if let Ok(mut st) = db.prepare("SELECT collection, id, data FROM items ORDER BY seq") {
        let rows: Vec<(String, String, String)> = st.query_map(&[], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).map(|r| r.flatten().collect()).unwrap_or_default();
        for (c, id, text) in rows {
            let Some(g) = collection_group(&c) else { continue };
            if c.contains('/') || id.is_empty() {
                continue;
            }
            let key = format!("c/{c}/{id}");
            if !want(&key, g) {
                continue;
            }
            let Ok(mut v) = serde_json::from_str::<Value>(&text) else { continue };
            if c == "agents" {
                if let Some(folder) = v.get("folder").and_then(Value::as_str).map(String::from) {
                    v["folder"] = json!(cfg.bundle_path(&folder));
                }
            }
            to_bundle(&mut v, &mut skipped.unreadable_secrets);
            add(&mut out, key, g, v);
        }
    }
    // files of the data folder
    let data = crate::store::machine_data_dir();
    for (folder, g) in FOLDERS {
        let probe = format!("f/{folder}/x");
        if (*folder == "recordings" && !cfg.groups.recordings) || !want(&probe, *g) {
            continue;
        }
        let mut files = Vec::new();
        walk(&data.join(folder), "", 8, &[], &mut files);
        for (rel, size) in files {
            if size > MAX_FILE {
                skipped.big_files += 1;
                continue;
            }
            if let Some(v) = file_value(&data.join(folder).join(&rel)) {
                add(&mut out, format!("f/{folder}/{rel}"), *g, v);
            }
        }
    }
    if want("f/account-use.json", Group::Accounts) {
        if let Some(v) = file_value(&data.join("account-use.json")) {
            add(&mut out, "f/account-use.json".into(), Group::Accounts, v);
        }
    }
    // the accounts' profile folders
    if want("p/x", Group::Accounts) {
        let root = profile_root();
        let mut files = Vec::new();
        walk(&root, "", 4, PROFILE_SKIP, &mut files);
        for (rel, size) in files {
            if size > MAX_PROFILE_FILE {
                skipped.big_files += 1;
                continue;
            }
            if let Some(v) = file_value(&root.join(&rel)) {
                add(&mut out, format!("p/{rel}"), Group::Accounts, v);
            }
        }
    }
    // history: this machine's rows (its own and those it got from the others)
    if want("h/x", Group::Notes) {
        for t in HISTORY_TABLES {
            let mut rows = history_rows(db, t);
            if rows.is_empty() {
                continue;
            }
            let mut v = json!({ "rows": Value::Array(std::mem::take(&mut rows)) });
            to_bundle(&mut v, &mut skipped.unreadable_secrets);
            add(&mut out, format!("h/{t}/{}", cfg.machine_id), Group::Notes, v);
        }
    }
    (out, skipped)
}

// ---------- writing this machine ----------

/// What applying items changed (the UI refreshes the menus that show them).
#[derive(Default, Debug)]
pub struct Applied {
    pub agents: bool,
    pub settings: bool,
    pub gone_agents: Vec<String>,
    pub missing: Vec<Missing>,
    pub history_rows: usize,
}

/// A path under `root` from "a/b/c", refusing anything that could leave it.
fn safe_path(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let parts: Vec<&str> = rel.split('/').collect();
    if parts.is_empty() || parts.iter().any(|p| p.is_empty() || *p == "." || *p == ".." || p.contains(['\\', '\0'])) {
        return Err(format!("Refused a file outside the data folder: {rel}"));
    }
    let mut p = root.to_path_buf();
    for part in parts {
        p.push(part);
    }
    Ok(p)
}

fn write_file(path: &Path, v: &Value, private: bool) -> Result<(), String> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(v.get("b64").and_then(Value::as_str).unwrap_or("")).map_err(|_| "A damaged file in the bundle.".to_string())?;
    if let Some(dir) = path.parent() {
        use crate::os::posix::fs::DirBuilderExt;
        crate::os::fs::DirBuilder::new().recursive(true).mode(if private { 0o700 } else { 0o755 }).create(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    // a link there (an account layer pointing into the CLI's own folder) is replaced by the file, never followed
    if crate::os::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
        let _ = crate::os::fs::remove_file(path);
    }
    let tmp = path.with_extension("nxsync-tmp");
    {
        use std::io::Write;
        use crate::os::posix::fs::OpenOptionsExt;
        let mut f = crate::os::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(if private { 0o600 } else { 0o644 }).open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    crate::os::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

fn ensure_history(db: &Connection) -> Result<(), String> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS runs (id TEXT PRIMARY KEY, flow_id TEXT NOT NULL, started_at INTEGER NOT NULL, state TEXT NOT NULL DEFAULT '', data TEXT NOT NULL) WITHOUT ROWID;
         CREATE INDEX IF NOT EXISTS runs_by_flow ON runs (flow_id, started_at DESC);
         CREATE TABLE IF NOT EXISTS sql_history (id INTEGER PRIMARY KEY AUTOINCREMENT, connection_id TEXT NOT NULL, at INTEGER NOT NULL, sql TEXT NOT NULL, data TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS sql_history_by_connection ON sql_history (connection_id, id DESC);
         CREATE TABLE IF NOT EXISTS note_versions (id INTEGER PRIMARY KEY AUTOINCREMENT, note_id TEXT NOT NULL, at INTEGER NOT NULL, data TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS note_versions_by_note ON note_versions (note_id, id DESC);",
    )
    .map_err(|e| e.to_string())
}

fn text_of(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Adds the rows of another machine that this one does not have.
fn add_history(db: &Connection, table: &str, rows: &[Value]) -> Result<usize, String> {
    ensure_history(db)?;
    let s = |r: &Value, k: &str| r.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let n = |r: &Value, k: &str| r.get(k).and_then(Value::as_i64).unwrap_or(0);
    let mut added = 0;
    for r in rows {
        let data = text_of(r.get("data").unwrap_or(&Value::Null));
        let changed = match table {
            "runs" => db.execute("INSERT OR IGNORE INTO runs (id, flow_id, started_at, state, data) VALUES (?1, ?2, ?3, ?4, ?5)", params![s(r, "id"), s(r, "flow"), n(r, "at"), s(r, "state"), data]),
            "sql_history" => db.execute(
                "INSERT INTO sql_history (connection_id, at, sql, data) SELECT ?1, ?2, ?3, ?4 WHERE NOT EXISTS (SELECT 1 FROM sql_history WHERE connection_id = ?1 AND at = ?2 AND sql = ?3)",
                params![s(r, "conn"), n(r, "at"), s(r, "sql"), data],
            ),
            "note_versions" => db.execute(
                "INSERT INTO note_versions (note_id, at, data) SELECT ?1, ?2, ?3 WHERE NOT EXISTS (SELECT 1 FROM note_versions WHERE note_id = ?1 AND at = ?2 AND data = ?3)",
                params![s(r, "note"), n(r, "at"), data],
            ),
            _ => Ok(0),
        }
        .map_err(|e| e.to_string())?;
        added += changed;
    }
    Ok(added)
}

/// Writes one item of the bundle into this machine's data. `value` is in the bundle's form (plain secrets).
pub fn apply(db: &Connection, cfg: &Config, key: &str, value: &Value, out: &mut Applied) -> Result<(), String> {
    let mut v = value.clone();
    from_bundle(&mut v)?;
    let (kind, rest) = key.split_once('/').ok_or("bad key")?;
    match kind {
        "s" => {
            db.execute("INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value", params![rest, v.to_string()]).map_err(|e| e.to_string())?;
            out.settings = true;
        }
        "c" => {
            let (c, id) = rest.split_once('/').ok_or("bad key")?;
            if c == "agents" {
                if let Some(folder) = v.get("folder").and_then(Value::as_str).map(String::from) {
                    let here = cfg.local_path(&folder);
                    if !here.is_empty() && !Path::new(&here).nx_is_dir() {
                        out.missing.push(Missing { agent_id: id.to_string(), name: v.get("name").and_then(Value::as_str).unwrap_or(id).to_string(), path: folder.clone() });
                    }
                    v["folder"] = json!(here);
                }
                out.agents = true;
            }
            db.execute(
                "INSERT INTO items (collection, id, data) VALUES (?1, ?2, ?3) ON CONFLICT (collection, id) DO UPDATE SET data = excluded.data",
                params![c, id, v.to_string()],
            )
            .map_err(|e| e.to_string())?;
        }
        "f" => write_file(&safe_path(&crate::store::machine_data_dir(), rest)?, &v, false)?,
        "p" => write_file(&safe_path(&profile_root(), rest)?, &v, true)?,
        "h" => {
            let table = rest.split('/').next().unwrap_or("");
            if HISTORY_TABLES.contains(&table) {
                let rows = v.get("rows").and_then(Value::as_array).cloned().unwrap_or_default();
                out.history_rows += add_history(db, table, &rows)?;
            }
        }
        _ => return Err(format!("Unknown item {key}")),
    }
    Ok(())
}

/// Deletes an item from this machine (deleted on the other side).
pub fn remove(db: &Connection, key: &str, out: &mut Applied) -> Result<(), String> {
    let (kind, rest) = key.split_once('/').ok_or("bad key")?;
    match kind {
        "s" => {
            db.execute("DELETE FROM settings WHERE key = ?1", &[&rest]).map_err(|e| e.to_string())?;
            out.settings = true;
        }
        "c" => {
            let (c, id) = rest.split_once('/').ok_or("bad key")?;
            db.execute("DELETE FROM items WHERE collection = ?1 AND id = ?2", params![c, id]).map_err(|e| e.to_string())?;
            if c == "agents" {
                out.agents = true;
                out.gone_agents.push(id.to_string());
            }
        }
        "f" => {
            let _ = crate::os::fs::remove_file(safe_path(&crate::store::machine_data_dir(), rest)?);
        }
        "p" => {
            let _ = crate::os::fs::remove_file(safe_path(&profile_root(), rest)?);
        }
        // history is only added to
        _ => {}
    }
    Ok(())
}

/// "Keep both": the bundle's version of a collection item comes in as a copy with a new id. Returns the copy's key
/// and value (bundle form), to upload with this run.
pub fn apply_copy(db: &Connection, cfg: &Config, key: &str, value: &Value, from: &str, out: &mut Applied) -> Result<(String, Value), String> {
    let rest = key.strip_prefix("c/").ok_or("Only items of collections can be kept twice.")?;
    let (c, id) = rest.split_once('/').ok_or("bad key")?;
    let new_id = format!("{id}-{}", crate::views::settings::local::crypto::hex(&crate::views::settings::local::crypto::random(3)));
    let mut v = value.clone();
    v["id"] = json!(new_id);
    for field in ["name", "title"] {
        if let Some(n) = v.get(field).and_then(Value::as_str).map(String::from) {
            v[field] = json!(format!("{n} (from {from})"));
            break;
        }
    }
    let new_key = format!("c/{c}/{new_id}");
    apply(db, cfg, &new_key, &v, out)?;
    // the copy as this machine now has it, in bundle form (an agent's folder mapped back)
    let mut bundle = v.clone();
    if c == "agents" {
        if let Some(folder) = bundle.get("folder").and_then(Value::as_str).map(String::from) {
            bundle["folder"] = json!(cfg.bundle_path(&cfg.local_path(&folder)));
        }
    }
    Ok((new_key, bundle))
}

// ---------- texts ----------

fn collection_word(c: &str) -> String {
    crate::views::settings::local::backup::LABELS.iter().find(|l| l.0 == c).map(|l| l.1.to_string()).unwrap_or_else(|| c.to_string())
}

/// "Agent “OCR AI CORE”", "Setting “terminalTheme”", "File notes/a.md".
pub fn label(key: &str, value: Option<&Value>) -> String {
    let Some((kind, rest)) = key.split_once('/') else { return key.to_string() };
    match kind {
        "s" => format!("Setting “{rest}”"),
        "c" => {
            let (c, id) = rest.split_once('/').unwrap_or((rest, ""));
            let name = value
                .and_then(|v| ["name", "title", "label", "host"].iter().find_map(|f| v.get(*f).and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from)))
                .unwrap_or_else(|| id.to_string());
            let mut word = collection_word(c);
            if let Some(f) = word.get(..1) {
                word = f.to_uppercase() + &word[1..];
            }
            format!("{word} “{name}”")
        }
        "f" => format!("File {rest}"),
        "p" => format!("Account file {rest}"),
        "h" => {
            let (t, m) = rest.split_once('/').unwrap_or((rest, ""));
            format!("History {t} of {m}")
        }
        _ => key.to_string(),
    }
}

/// A short text of a value for the side-by-side view of a conflict, secrets masked.
pub fn preview(key: &str, value: Option<&Value>) -> String {
    let Some(v) = value else { return String::new() };
    if key.starts_with("f/") || key.starts_with("p/") {
        let bytes = base64::engine::general_purpose::STANDARD.decode(v.get("b64").and_then(Value::as_str).unwrap_or("")).unwrap_or_default();
        let mut t = format!("{} bytes", bytes.len());
        if let Ok(text) = std::str::from_utf8(&bytes) {
            if !key.starts_with("p/") {
                t.push_str("\n");
                t.push_str(&text.chars().take(600).collect::<String>());
            }
        }
        return t;
    }
    let text = serde_json::to_string_pretty(&masked(v)).unwrap_or_default();
    let mut short: String = text.chars().take(1500).collect();
    if short.len() < text.len() {
        short.push('…');
    }
    short
}

/// The previews of both sides of a conflict: of two objects (an agent, a server...) only the fields that differ.
pub fn previews(key: &str, local: Option<&Value>, remote: Option<&Value>) -> (String, String) {
    if let (Some(Value::Object(l)), Some(Value::Object(r))) = (local, remote) {
        if !key.starts_with("f/") && !key.starts_with("p/") {
            let keys: std::collections::BTreeSet<&String> = l.keys().chain(r.keys()).filter(|k| l.get(*k) != r.get(*k)).collect();
            if !keys.is_empty() {
                let pick = |m: &serde_json::Map<String, Value>| Value::Object(keys.iter().map(|k| ((*k).clone(), m.get(*k).cloned().unwrap_or_else(|| json!("(none)")))).collect());
                return (preview(key, Some(&pick(l))), preview(key, Some(&pick(r))));
            }
        }
    }
    (preview(key, local), preview(key, remote))
}

/// The number of items per group (for the Sync tab), and the size of the recordings.
pub fn counts(db: &Connection, cfg: &Config) -> (BTreeMap<Group, usize>, u64) {
    let (items, _) = collect(db, &Config { groups: super::config::Groups { recordings: false, ..Default::default() }, ..cfg.clone() }, true);
    let mut by: BTreeMap<Group, usize> = BTreeMap::new();
    for it in items.values() {
        *by.entry(it.group).or_default() += 1;
    }
    let mut files = Vec::new();
    walk(&crate::store::machine_data_dir().join("recordings"), "", 8, &[], &mut files);
    (by, files.iter().map(|f| f.1).sum())
}

/// Settings of a map (for tests).
#[cfg(test)]
pub fn settings_map(db: &Connection) -> serde_json::Map<String, Value> {
    let mut m = serde_json::Map::new();
    let mut st = db.prepare("SELECT key, value FROM settings").unwrap();
    for (k, v) in st.query_map(&[], |r| Ok((r.get::<String>(0)?, r.get::<String>(1)?))).unwrap().flatten() {
        m.insert(k, serde_json::from_str(&v).unwrap_or(Value::Null));
    }
    m
}
