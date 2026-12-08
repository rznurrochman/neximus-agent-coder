//! What the SQL menu keeps: saved connections (the "databases" collection, same JSON as the Electron app), the
//! query history (the sql_history table of the Neximus database), saved scripts (.sql files in sql/scripts of the
//! data folder) and the remembered ER layouts (sql/er/<connection>.json).
#[allow(unused_imports)]
use crate::os::NxPath;
use super::*;
use crate::os::db::{params, Db as Connection};
use rusqlite::OpenFlags;
use serde_json::{json, Value as J};
use std::path::{Path, PathBuf};

pub const ENVS: [&str; 3] = ["dev", "test", "prod"];
pub const SSL_MODES: [&str; 3] = ["off", "require", "verify"];

/// A saved connection.
#[derive(Debug, Clone, Default)]
pub struct ConnRec {
    pub id: String,
    pub kind: Option<Kind>,
    pub kind_text: String,
    pub name: String,
    pub color: String,
    /// dev | test | prod
    pub env: String,
    pub read_only: bool,
    pub created_at: String,
    pub file: String,
    pub host: String,
    pub port: Option<u16>,
    pub user: String,
    pub database: String,
    /// off | require | verify
    pub ssl: String,
    /// TLS files (PEM): the certificate authority to trust, a client certificate and its key ("" for none)
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub ssh_server_id: String,
    /// a second saved SSH server the tunnel goes through first ("" for none)
    pub ssh_jump_server_id: String,
    pub save_password: bool,
    pub password_enc: String,
    /// the folder of the navigator, "a/b" for nested folders ("" for none)
    pub folder: String,
    /// a lost connection is opened again on its next use
    pub auto_reconnect: bool,
    /// file engines: a missing file is created on connect
    pub create_if_missing: bool,
    /// the document as it was read, so fields this app does not know stay
    pub raw: J,
}

impl ConnRec {
    pub fn from_json(v: &J) -> ConnRec {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        ConnRec {
            id: s("id"),
            kind: Kind::parse(&s("kind")),
            kind_text: s("kind"),
            name: s("name"),
            color: s("color"),
            env: s("env"),
            read_only: v["readOnly"].as_bool().unwrap_or(false),
            created_at: s("createdAt"),
            file: s("file"),
            host: s("host"),
            port: v["port"].as_u64().map(|p| p as u16).or_else(|| v["port"].as_str().and_then(|p| p.parse().ok())),
            user: s("user"),
            database: s("database"),
            ssl: s("ssl"),
            ca_file: s("sslCa"),
            cert_file: s("sslCert"),
            key_file: s("sslKey"),
            ssh_server_id: s("sshServerId"),
            ssh_jump_server_id: s("sshJumpServerId"),
            folder: normalize_folder(&s("folder")),
            auto_reconnect: v["autoReconnect"].as_bool().unwrap_or(true),
            create_if_missing: v["createIfMissing"].as_bool().unwrap_or(true),
            save_password: v["savePassword"].as_bool().unwrap_or(true),
            password_enc: s("passwordEnc"),
            raw: v.clone(),
        }
    }

    pub fn to_json(&self) -> J {
        let mut out = if self.raw.is_object() { self.raw.clone() } else { json!({}) };
        let fields = json!({
            "id": self.id, "kind": self.kind.map(|k| k.as_str()).unwrap_or(&self.kind_text), "color": self.color, "env": self.env,
            "readOnly": self.read_only, "createdAt": self.created_at, "name": self.name, "file": self.file, "host": self.host,
            "port": self.port, "user": self.user, "database": self.database, "ssl": self.ssl, "sslCa": self.ca_file, "sslCert": self.cert_file, "sslKey": self.key_file, "sshServerId": self.ssh_server_id,
            "savePassword": self.save_password, "passwordEnc": self.password_enc, "sshJumpServerId": self.ssh_jump_server_id, "folder": self.folder,
            "autoReconnect": self.auto_reconnect, "createIfMissing": self.create_if_missing,
        });
        if let (Some(o), Some(f)) = (out.as_object_mut(), fields.as_object()) {
            for (k, v) in f {
                o.insert(k.clone(), v.clone());
            }
        }
        out
    }

    pub fn kind(&self) -> Kind {
        self.kind.unwrap_or(Kind::Mysql)
    }

    pub fn has_password(&self) -> bool {
        !self.password_enc.is_empty()
    }

    /// prod | test | dev, as shown on tags
    pub fn is_prod(&self) -> bool {
        self.env == "prod"
    }
}

/// What the connection dialog sends.
#[derive(Debug, Clone)]
pub struct ConnInput {
    pub kind: String,
    pub name: String,
    pub color: String,
    pub host: String,
    pub port: String,
    pub user: String,
    /// a new password (empty: keep the saved one)
    pub password: String,
    pub save_password: bool,
    pub database: String,
    pub ssl: String,
    pub ca_file: String,
    pub cert_file: String,
    pub key_file: String,
    pub ssh_server_id: String,
    pub ssh_jump_server_id: String,
    pub file: String,
    pub env: String,
    pub read_only: bool,
    pub folder: String,
    pub auto_reconnect: bool,
    pub create_if_missing: bool,
}

impl Default for ConnInput {
    fn default() -> Self {
        ConnInput {
            kind: String::new(),
            name: String::new(),
            color: String::new(),
            host: String::new(),
            port: String::new(),
            user: String::new(),
            password: String::new(),
            save_password: false,
            database: String::new(),
            ssl: String::new(),
            ca_file: String::new(),
            cert_file: String::new(),
            key_file: String::new(),
            ssh_server_id: String::new(),
            ssh_jump_server_id: String::new(),
            file: String::new(),
            env: String::new(),
            read_only: false,
            folder: String::new(),
            auto_reconnect: true,
            create_if_missing: true,
        }
    }
}

fn text(v: &str, max: usize) -> String {
    v.trim().chars().take(max).collect()
}

fn valid_host(h: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || "_.:%[]\\".contains(c);
    h.chars().next().is_some_and(ok) && h.chars().all(|c| ok(c) || c == '-')
}

fn hex_color(c: &str) -> bool {
    c.len() == 7 && c.starts_with('#') && c[1..].chars().all(|x| x.is_ascii_hexdigit())
}

/// Checks and cleans what the dialog sent (normalizeConnection). servers: the saved SSH servers.
pub fn normalize(input: &ConnInput, existing: Option<&ConnRec>, servers: &[J]) -> Res<ConnRec> {
    let kind = Kind::parse(&input.kind).ok_or_else(|| SqlError::bad("Choose a database type."))?;
    let mut rec = existing.cloned().unwrap_or_default();
    if rec.id.is_empty() {
        rec.id = uuid();
        rec.created_at = now_iso();
    }
    rec.kind = Some(kind);
    rec.kind_text = kind.as_str().into();
    rec.color = if hex_color(&input.color) { input.color.to_lowercase() } else { kind.default_color().into() };
    rec.env = if ENVS.contains(&input.env.as_str()) { input.env.clone() } else { "dev".into() };
    rec.read_only = input.read_only;
    rec.folder = normalize_folder(&input.folder);
    rec.auto_reconnect = input.auto_reconnect;
    rec.create_if_missing = input.create_if_missing;
    if kind.is_file() {
        let file = text(&input.file, 1000);
        let file = file.strip_prefix('"').and_then(|f| f.strip_suffix('"')).map(String::from).unwrap_or(file);
        if file.is_empty() {
            return Err(SqlError::bad(format!("Choose the {} database file.", kind.label())));
        }
        let path = Path::new(&file);
        if kind == Kind::Duckdb && file == ":memory:" {
            // an in-memory DuckDB: nothing on disk to check
            rec.name = Some(text(&input.name, 40)).filter(|n| !n.is_empty()).unwrap_or_else(|| "DuckDB (memory)".into());
            rec.file = file;
            rec.host.clear();
            rec.port = None;
            rec.user.clear();
            rec.database.clear();
            rec.ssl = "off".into();
            rec.ssh_server_id.clear();
            rec.ssh_jump_server_id.clear();
            rec.save_password = false;
            rec.password_enc.clear();
            return Ok(rec);
        }
        if !path.is_absolute() {
            return Err(SqlError::bad("The database file must be an absolute path."));
        }
        if path.nx_is_dir() {
            return Err(SqlError::bad(format!("{file} is a folder, not a database file.")));
        }
        let parent = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        if !parent.nx_exists() {
            return Err(SqlError::bad(format!("The folder {} does not exist.", parent.display())));
        }
        if !input.create_if_missing && !path.nx_exists() {
            return Err(SqlError::bad(format!("{file} does not exist (tick \"Create the file if it is missing\" to start a new database).")));
        }
        let base = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        rec.name = Some(text(&input.name, 40)).filter(|n| !n.is_empty()).unwrap_or(base);
        rec.file = file;
        rec.host.clear();
        rec.port = None;
        rec.user.clear();
        rec.database.clear();
        rec.ssl = "off".into();
        rec.ssh_server_id.clear();
        rec.ssh_jump_server_id.clear();
        rec.save_password = false;
        rec.password_enc.clear();
        return Ok(rec);
    }
    if kind == Kind::Libsql {
        // a URL instead of host and port, an auth token instead of the password
        let url = libsql_url(&input.host)?;
        let name = text(&input.name, 40);
        rec.name = if name.is_empty() { url_host(&url).chars().take(40).collect() } else { name };
        rec.file.clear();
        rec.host = url;
        rec.port = None;
        rec.user.clear();
        rec.database.clear();
        rec.ssl = "off".into();
        rec.ca_file.clear();
        rec.cert_file.clear();
        rec.key_file.clear();
        rec.ssh_server_id.clear();
        rec.ssh_jump_server_id.clear();
        rec.save_password = input.save_password;
        if !input.save_password {
            rec.password_enc.clear();
        }
        return Ok(rec);
    }
    let host = text(&input.host, 255);
    if host.is_empty() {
        return Err(SqlError::bad("Host is required."));
    }
    if !valid_host(&host) {
        return Err(SqlError::bad("Host must be a hostname or an IP address."));
    }
    let port_text = text(&input.port, 10);
    let port = if port_text.is_empty() {
        None
    } else {
        match port_text.parse::<u32>() {
            Ok(p) if (1..=65535).contains(&p) => Some(p as u16),
            _ => return Err(SqlError::bad("Port must be a number from 1 to 65535.")),
        }
    };
    let ssh = text(&input.ssh_server_id, 80);
    if !ssh.is_empty() {
        let server = servers.iter().find(|s| s["id"].as_str() == Some(ssh.as_str())).ok_or_else(|| SqlError::bad("The SSH server of the tunnel no longer exists."))?;
        let protocol = server["protocol"].as_str().unwrap_or("ssh");
        if protocol != "ssh" {
            return Err(SqlError::bad(format!("{} is an FTP server; a tunnel needs SSH.", server["name"].as_str().unwrap_or(""))));
        }
    }
    let jump = if ssh.is_empty() { String::new() } else { text(&input.ssh_jump_server_id, 80) };
    if !jump.is_empty() {
        if jump == ssh {
            return Err(SqlError::bad("The jump server must be another SSH server than the one of the tunnel."));
        }
        let server = servers.iter().find(|s| s["id"].as_str() == Some(jump.as_str())).ok_or_else(|| SqlError::bad("The jump server of the tunnel no longer exists."))?;
        if server["protocol"].as_str().unwrap_or("ssh") != "ssh" {
            return Err(SqlError::bad(format!("{} is an FTP server; a jump server needs SSH.", server["name"].as_str().unwrap_or(""))));
        }
    }
    let user = text(&input.user, 128);
    let name = text(&input.name, 40);
    rec.name = if name.is_empty() { format!("{}{host}", if user.is_empty() { String::new() } else { format!("{user}@") }).chars().take(40).collect() } else { name };
    rec.file.clear();
    rec.host = host;
    rec.port = port;
    rec.user = user;
    rec.database = text(&input.database, 128);
    rec.ssl = if SSL_MODES.contains(&input.ssl.as_str()) { input.ssl.clone() } else { "off".into() };
    rec.ca_file = text(&input.ca_file, 1000);
    rec.cert_file = text(&input.cert_file, 1000);
    rec.key_file = text(&input.key_file, 1000);
    rec.ssh_server_id = ssh;
    rec.ssh_jump_server_id = jump;
    rec.save_password = input.save_password;
    if !input.save_password {
        rec.password_enc.clear();
    }
    Ok(rec)
}

/// A libSQL / Turso address: libsql://, https://, http://, wss:// or ws:// with a host, an optional port and nothing
/// after it. Returned cleaned (scheme in lower case, no trailing slash).
pub fn libsql_url(input: &str) -> Res<String> {
    let url = input.trim();
    let bad = || SqlError::bad("Type the database URL, e.g. libsql://mydb-myorg.turso.io or http://127.0.0.1:8080.");
    if url.is_empty() {
        return Err(bad());
    }
    let (scheme, rest) = url.split_once("://").ok_or_else(bad)?;
    let scheme = scheme.to_ascii_lowercase();
    if !["libsql", "https", "http", "wss", "ws"].contains(&scheme.as_str()) {
        return Err(SqlError::bad(format!("{scheme}:// is not a libSQL address: use libsql://, https:// or http://.")));
    }
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#', '@', ' ']) {
        return Err(SqlError::bad("The URL has only a host and a port (the auth token goes in its own field)."));
    }
    let (host, port) = if let Some(end) = rest.strip_prefix('[').and_then(|r| r.find(']')) {
        let (h, tail) = rest.split_at(end + 2);
        (h, tail.strip_prefix(':'))
    } else {
        match rest.split_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (rest, None),
        }
    };
    let ipv6 = host.starts_with('[') && host.ends_with(']') && host[1..host.len() - 1].chars().all(|c| c.is_ascii_hexdigit() || c == ':');
    let host_ok = ipv6 || (!host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_') && !host.starts_with(['-', '.']));
    if !host_ok {
        return Err(SqlError::bad(format!("\"{host}\" is not a host name.")));
    }
    if let Some(p) = port {
        if !matches!(p.parse::<u32>(), Ok(n) if (1..=65535).contains(&n)) {
            return Err(SqlError::bad("Port must be a number from 1 to 65535."));
        }
    }
    Ok(format!("{scheme}://{rest}"))
}

/// The host of a URL (for a default name).
pub fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    rest.split(':').next().unwrap_or(rest).to_string()
}

// ---------- folders of the navigator ----------

/// "  a / b//c " -> "a/b/c": trimmed parts, no empty ones, at most 8 levels and 120 characters.
pub fn normalize_folder(folder: &str) -> String {
    let parts: Vec<String> = folder.split('/').map(|p| p.trim().chars().take(40).collect::<String>()).filter(|p| !p.is_empty()).take(8).collect();
    parts.join("/").chars().take(120).collect()
}

/// The folder a folder is in ("" at the top).
pub fn folder_parent(path: &str) -> &str {
    path.rsplit_once('/').map(|(p, _)| p).unwrap_or("")
}

/// The last part of a folder path (what the tree shows).
pub fn folder_name(path: &str) -> &str {
    path.rsplit_once('/').map(|(_, n)| n).unwrap_or(path)
}

/// Is `path` the folder `top` or inside it?
pub fn in_folder(path: &str, top: &str) -> bool {
    !top.is_empty() && (path == top || path.starts_with(&format!("{top}/")))
}

/// Every folder there is: the ones connections are in, the saved empty ones and all their parents, sorted.
pub fn all_folders(conn_folders: &[String], saved: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for f in conn_folders.iter().chain(saved) {
        let f = normalize_folder(f);
        let mut path = f.as_str();
        while !path.is_empty() {
            if !out.iter().any(|o| o == path) {
                out.push(path.to_string());
            }
            path = folder_parent(path);
        }
    }
    out.sort_by_key(|a| a.to_lowercase());
    out
}

/// The folders right inside `parent` ("" for the top), from a list made by all_folders.
pub fn sub_folders<'a>(all: &'a [String], parent: &str) -> Vec<&'a String> {
    all.iter().filter(|f| folder_parent(f) == parent).collect()
}

/// How many connections are in a folder and the folders inside it.
pub fn folder_count(conn_folders: &[String], path: &str) -> usize {
    conn_folders.iter().filter(|f| in_folder(f, path)).count()
}

/// The folder of a connection after the folder `from` was renamed (or moved) to `to`: None when it is not inside.
pub fn renamed_folder(folder: &str, from: &str, to: &str) -> Option<String> {
    if !in_folder(folder, from) {
        return None;
    }
    Some(normalize_folder(&format!("{to}{}", &folder[from.len()..])))
}

fn folders_file() -> PathBuf {
    sql_dir().join("folders.json")
}

/// The folders made with "New folder…" (they show while empty).
pub fn saved_folders() -> Vec<String> {
    crate::os::fs::read_to_string(folders_file()).ok().and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok()).unwrap_or_default()
}

pub fn save_folders(list: &[String]) {
    let mut clean: Vec<String> = list.iter().map(|f| normalize_folder(f)).filter(|f| !f.is_empty()).collect();
    clean.sort();
    clean.dedup();
    let _ = crate::os::fs::create_dir_all(sql_dir());
    let _ = crate::os::fs::write(folders_file(), J::from(clean).to_string());
}

/// A new password replaces the saved one (encrypted); none keeps it.
pub fn set_password(rec: &mut ConnRec, password: &str) -> Res<()> {
    if !rec.save_password || rec.kind().is_file() {
        rec.password_enc.clear();
        return Ok(());
    }
    if password.is_empty() {
        return Ok(());
    }
    if password.len() > 1000 {
        return Err(SqlError::bad("Password is too long."));
    }
    rec.password_enc = crate::secrets::protect(password).map_err(|e| SqlError::new(500, e))?;
    Ok(())
}

pub fn uuid() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut b);
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h = hex(&b);
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// 2026-01-02T03:04:05.678Z
pub fn now_iso() -> String {
    iso(now_ms())
}

pub fn iso(ms: i64) -> String {
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let (y, m, d) = super::drv_postgres::civil(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rest / 3_600_000, rest % 3_600_000 / 60_000, rest % 60_000 / 1000, rest % 1000)
}

/// The local time of a moment: offset of the local zone in seconds (from `date +%z`, cached).
pub fn local_offset() -> i64 {
    use std::sync::OnceLock;
    static OFF: OnceLock<i64> = OnceLock::new();
    *OFF.get_or_init(|| {
        let out = crate::os::process::Command::new("date").arg("+%z").output().ok();
        let s = out.map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
        if s.len() == 5 {
            let sign = if s.starts_with('-') { -1 } else { 1 };
            let h: i64 = s[1..3].parse().unwrap_or(0);
            let m: i64 = s[3..5].parse().unwrap_or(0);
            sign * (h * 3600 + m * 60)
        } else {
            0
        }
    })
}

/// "HH:MM:SS" today, "YYYY-MM-DD HH:MM:SS" before (the `when` of the legacy page).
pub fn when(ms: i64) -> String {
    let local = ms + local_offset() * 1000;
    let today = (now_ms() + local_offset() * 1000).div_euclid(86_400_000);
    let day = local.div_euclid(86_400_000);
    let rest = local.rem_euclid(86_400_000);
    let time = format!("{:02}:{:02}:{:02}", rest / 3_600_000, rest % 3_600_000 / 60_000, rest % 60_000 / 1000);
    if day == today {
        time
    } else {
        let (y, m, d) = super::drv_postgres::civil(day);
        format!("{y:04}-{m:02}-{d:02} {time}")
    }
}

/// 20260102-0304 in local time (file names).
pub fn stamp() -> String {
    let local = now_ms() + local_offset() * 1000;
    let (y, m, d) = super::drv_postgres::civil(local.div_euclid(86_400_000));
    let rest = local.rem_euclid(86_400_000);
    format!("{y:04}{m:02}{d:02}-{:02}{:02}", rest / 3_600_000, rest % 3_600_000 / 60_000)
}

// ---------- the query history ----------

const HISTORY_LIMIT: i64 = 500;
const MAX_SQL: usize = 20_000;

fn db_file() -> PathBuf {
    crate::store::machine_data_dir().join("neximus.db")
}

pub fn history_db() -> Res<Connection> {
    let db = Connection::open_with_flags(db_file(), OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE).map_err(|e| SqlError::new(500, format!("The query history cannot be opened: {e}")))?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(3));
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS sql_history (id INTEGER PRIMARY KEY AUTOINCREMENT, connection_id TEXT NOT NULL, at INTEGER NOT NULL, sql TEXT NOT NULL, data TEXT NOT NULL);
         CREATE INDEX IF NOT EXISTS sql_history_by_connection ON sql_history (connection_id, id DESC);",
    )
    .map_err(|e| SqlError::new(500, e.to_string()))?;
    Ok(db)
}

/// One line of the history.
#[derive(Debug, Clone, Default)]
pub struct HistoryEntry {
    pub id: i64,
    pub sql: String,
    pub at: i64,
    pub ms: i64,
    pub ok: bool,
    pub db: String,
    pub rows: Option<i64>,
    pub affected: Option<i64>,
    pub error: Option<String>,
}

/// Remembers a statement that ran (any thread).
pub fn history_add(conn_id: &str, entry: &HistoryEntry) {
    let sql = if entry.sql.len() > MAX_SQL {
        let cut: String = entry.sql.chars().take(MAX_SQL).collect();
        format!("{cut}\n-- (cut: the statement was {} characters long)", entry.sql.chars().count())
    } else {
        entry.sql.clone()
    };
    let at = if entry.at > 0 { entry.at } else { now_ms() };
    let mut data = json!({ "sql": sql, "ms": entry.ms, "ok": entry.ok, "db": entry.db, "at": at });
    if let Some(r) = entry.rows {
        data["rows"] = json!(r);
    }
    data["affected"] = entry.affected.map(|a| json!(a)).unwrap_or(J::Null);
    if let Some(e) = &entry.error {
        data["error"] = json!(e);
    }
    let Ok(db) = history_db() else { return };
    let _ = db.execute("INSERT INTO sql_history (connection_id, at, sql, data) VALUES (?1, ?2, ?3, ?4)", params![conn_id, at, sql, data.to_string()]);
    let _ = db.execute("DELETE FROM sql_history WHERE connection_id = ?1 AND id NOT IN (SELECT id FROM sql_history WHERE connection_id = ?1 ORDER BY id DESC LIMIT ?2)", params![conn_id, HISTORY_LIMIT]);
}

/// Newest first.
pub fn history_list(conn_id: &str) -> Vec<HistoryEntry> {
    let Ok(db) = history_db() else { return Vec::new() };
    let rows = db.query_map("SELECT id, data FROM sql_history WHERE connection_id = ?1 ORDER BY id DESC LIMIT ?2", params![conn_id, HISTORY_LIMIT], |r| Ok((r.get::<i64>(0)?, r.get::<String>(1)?)));
    let Ok(rows) = rows else { return Vec::new() };
    rows.filter_map(Result::ok)
        .map(|(id, data)| {
            let d: J = serde_json::from_str(&data).unwrap_or(J::Null);
            HistoryEntry {
                id,
                sql: d["sql"].as_str().unwrap_or("").to_string(),
                at: d["at"].as_i64().unwrap_or(0),
                ms: d["ms"].as_i64().unwrap_or(0),
                ok: d["ok"].as_bool().unwrap_or(true),
                db: d["db"].as_str().unwrap_or("").to_string(),
                rows: d["rows"].as_i64(),
                affected: d["affected"].as_i64(),
                error: d["error"].as_str().map(String::from),
            }
        })
        .collect()
}

pub fn history_clear(conn_id: &str) {
    if let Ok(db) = history_db() {
        let _ = db.execute("DELETE FROM sql_history WHERE connection_id = ?1", params![conn_id]);
    }
}

// ---------- saved scripts ----------

pub fn sql_dir() -> PathBuf {
    crate::store::data_dir().join("sql")
}

fn scripts_dir() -> PathBuf {
    sql_dir().join("scripts")
}

fn script_file(name: &str) -> Res<PathBuf> {
    let trimmed = name.trim();
    let clean = trimmed.strip_suffix(".sql").or_else(|| trimmed.strip_suffix(".SQL")).unwrap_or(trimmed);
    if clean.is_empty() || clean.chars().count() > 100 || clean.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|', '\0']) || clean.chars().all(|c| c == '.') {
        return Err(SqlError::bad("A script name cannot be empty or contain \\ / : * ? \" < > |"));
    }
    Ok(scripts_dir().join(format!("{clean}.sql")))
}

fn stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct ScriptInfo {
    pub name: String,
    pub size: u64,
    pub mtime: i64,
}

pub fn scripts() -> Vec<ScriptInfo> {
    let Ok(rd) = crate::os::fs::read_dir(scripts_dir()) else { return Vec::new() };
    let mut out: Vec<ScriptInfo> = rd
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x.eq_ignore_ascii_case("sql")))
        .filter_map(|e| {
            let m = e.metadata().ok()?;
            m.nx_is_file().then(|| ScriptInfo {
                name: stem(&e.path()),
                size: m.len(),
                mtime: m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_millis() as i64).unwrap_or(0),
            })
        })
        .collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

pub fn read_script(name: &str) -> Res<(String, String)> {
    let file = script_file(name)?;
    let text = crate::os::fs::read_to_string(&file).map_err(|_| SqlError::new(404, "That script no longer exists."))?;
    Ok((stem(&file), text))
}

pub fn write_script(name: &str, content: &str, create: bool) -> Res<String> {
    let file = script_file(name)?;
    crate::os::fs::create_dir_all(scripts_dir()).map_err(|e| SqlError::new(500, e.to_string()))?;
    if create && file.nx_exists() {
        return Err(SqlError::new(409, format!("A script named \"{}\" already exists.", stem(&file))));
    }
    crate::os::fs::write(&file, content).map_err(|e| SqlError::new(500, e.to_string()))?;
    Ok(stem(&file))
}

pub fn rename_script(from: &str, to: &str) -> Res<String> {
    let a = script_file(from)?;
    let b = script_file(to)?;
    if b.nx_exists() {
        return Err(SqlError::new(409, format!("A script named \"{}\" already exists.", stem(&b))));
    }
    crate::os::fs::rename(&a, &b).map_err(|_| SqlError::new(404, "That script no longer exists."))?;
    Ok(stem(&b))
}

pub fn delete_script(name: &str) -> Res<()> {
    let _ = crate::os::fs::remove_file(script_file(name)?);
    Ok(())
}

// ---------- ER layouts ----------

fn layout_file(id: &str) -> PathBuf {
    sql_dir().join("er").join(format!("{}.json", id.replace(['/', '\\'], "_")))
}

/// The remembered layout of a database / schema: { tables: { name: { x, y } }, view: { x, y, k } }.
pub fn er_layout(id: &str, scope: &str) -> Option<J> {
    let all: J = crate::os::fs::read_to_string(layout_file(id)).ok().and_then(|t| serde_json::from_str(&t).ok())?;
    all.get(scope).cloned().filter(|v| v.is_object())
}

pub fn save_er_layout(id: &str, scope: &str, layout: Option<J>) {
    let file = layout_file(id);
    let mut all: J = crate::os::fs::read_to_string(&file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    if let Some(o) = all.as_object_mut() {
        match layout {
            Some(l) => {
                o.insert(scope.to_string(), l);
            }
            None => {
                o.remove(scope);
            }
        }
    }
    if let Some(dir) = file.parent() {
        let _ = crate::os::fs::create_dir_all(dir);
    }
    let _ = crate::os::fs::write(file, all.to_string());
}

// ---------- editor tabs that come back ----------

fn tabs_file() -> PathBuf {
    sql_dir().join("native-tabs.json")
}

pub fn load_tabs() -> J {
    crate::os::fs::read_to_string(tabs_file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(J::Null)
}

pub fn save_tabs(v: &J) {
    let _ = crate::os::fs::create_dir_all(sql_dir());
    let _ = crate::os::fs::write(tabs_file(), v.to_string());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_connections() {
        let input = ConnInput { kind: "postgres".into(), host: " db.example.com ".into(), port: "5433".into(), user: "me".into(), env: "prod".into(), ssl: "nope".into(), save_password: true, ..Default::default() };
        let rec = normalize(&input, None, &[]).unwrap();
        assert_eq!((rec.host.as_str(), rec.port, rec.name.as_str(), rec.env.as_str(), rec.ssl.as_str(), rec.color.as_str()), ("db.example.com", Some(5433), "me@db.example.com", "prod", "off", "#818cf8"));
        assert!(normalize(&ConnInput { kind: "x".into(), ..Default::default() }, None, &[]).is_err());
        assert!(normalize(&ConnInput { kind: "mysql".into(), host: "a b".into(), ..Default::default() }, None, &[]).is_err());
        assert!(normalize(&ConnInput { kind: "mysql".into(), host: "h".into(), port: "70000".into(), ..Default::default() }, None, &[]).is_err());
        assert!(normalize(&ConnInput { kind: "mysql".into(), host: "h".into(), ssh_server_id: "gone".into(), ..Default::default() }, None, &[]).is_err());
        let lite = normalize(&ConnInput { kind: "sqlite".into(), file: "/tmp/x.db".into(), ..Default::default() }, None, &[]).unwrap();
        assert_eq!((lite.name.as_str(), lite.save_password), ("x.db", false));
        assert!(normalize(&ConnInput { kind: "sqlite".into(), file: "rel.db".into(), ..Default::default() }, None, &[]).is_err());
        // unknown fields of the saved document are kept
        let mut kept = rec.clone();
        kept.raw = json!({"extra": 1});
        assert_eq!(kept.to_json()["extra"], json!(1));
    }

    #[test]
    fn sql_normalize_every_kind() {
        let base = |k: &str| ConnInput { kind: k.into(), host: "db.example.com".into(), user: "me".into(), ..Default::default() };
        for k in Kind::ALL {
            let input = match k {
                Kind::Sqlite | Kind::Duckdb => ConnInput { kind: k.as_str().into(), file: "/tmp/nx-sql-normalize.db".into(), ..Default::default() },
                Kind::Libsql => ConnInput { kind: "libsql".into(), host: "libsql://db-org.turso.io".into(), save_password: true, ..Default::default() },
                _ => base(k.as_str()),
            };
            let rec = normalize(&input, None, &[]).unwrap_or_else(|e| panic!("{k:?}: {}", e.message));
            assert_eq!(rec.kind, Some(k));
            assert_eq!(rec.color, k.default_color());
            assert!(rec.auto_reconnect);
            // the document reads back the same
            let back = ConnRec::from_json(&rec.to_json());
            assert_eq!((back.kind, back.host.clone(), back.file.clone(), back.port), (rec.kind, rec.host.clone(), rec.file.clone(), rec.port));
        }
        let lib = normalize(&ConnInput { kind: "libsql".into(), host: " http://127.0.0.1:8080/ ".into(), port: "99".into(), user: "x".into(), ssh_server_id: "s".into(), ..Default::default() }, None, &[]).unwrap();
        assert_eq!((lib.host.as_str(), lib.port, lib.user.as_str(), lib.ssh_server_id.as_str(), lib.name.as_str()), ("http://127.0.0.1:8080", None, "", "", "127.0.0.1"));
        assert!(normalize(&ConnInput { kind: "libsql".into(), host: "db-org.turso.io".into(), ..Default::default() }, None, &[]).is_err());
        // a missing file only when it may be created
        let missing = ConnInput { kind: "duckdb".into(), file: "/tmp/nx-sql-missing-file-xyz.duckdb".into(), create_if_missing: false, ..Default::default() };
        assert!(normalize(&missing, None, &[]).is_err());
        assert!(normalize(&ConnInput { create_if_missing: true, ..missing }, None, &[]).is_ok());
        // jump servers: another SSH server, only with a tunnel
        let servers = vec![json!({"id": "a", "name": "A"}), json!({"id": "b", "name": "B"}), json!({"id": "f", "name": "F", "protocol": "ftp"})];
        let tun = |s: &str, j: &str| ConnInput { ssh_server_id: s.into(), ssh_jump_server_id: j.into(), ..base("postgres") };
        assert_eq!(normalize(&tun("a", "b"), None, &servers).unwrap().ssh_jump_server_id, "b");
        assert!(normalize(&tun("a", "a"), None, &servers).is_err());
        assert!(normalize(&tun("a", "f"), None, &servers).is_err());
        assert!(normalize(&tun("a", "gone"), None, &servers).is_err());
        assert_eq!(normalize(&tun("", "b"), None, &servers).unwrap().ssh_jump_server_id, "");
        let f = normalize(&ConnInput { folder: " Work / EU//db ".into(), ..base("mysql") }, None, &[]).unwrap();
        assert_eq!(f.folder, "Work/EU/db");
        assert_eq!(f.to_json()["folder"], json!("Work/EU/db"));
        // documents of the Electron app (no new fields) keep working
        let old = ConnRec::from_json(&json!({"id": "x", "kind": "mysql", "name": "m", "host": "h"}));
        assert!(old.auto_reconnect && old.create_if_missing && old.folder.is_empty());
    }

    #[test]
    fn sql_libsql_urls() {
        assert_eq!(libsql_url("libsql://db-org.turso.io").unwrap(), "libsql://db-org.turso.io");
        assert_eq!(libsql_url(" HTTPS://db-org.turso.io/ ").unwrap(), "https://db-org.turso.io");
        assert_eq!(libsql_url("http://127.0.0.1:8080").unwrap(), "http://127.0.0.1:8080");
        assert_eq!(libsql_url("ws://[::1]:8080").unwrap(), "ws://[::1]:8080");
        for bad in ["", "db-org.turso.io", "ftp://x", "http://", "http://a b", "http://h:0", "http://h:99999", "libsql://h/path", "libsql://h?authToken=x", "http://user@h", "http://-h"] {
            assert!(libsql_url(bad).is_err(), "{bad}");
        }
        assert_eq!(url_host("libsql://db-org.turso.io"), "db-org.turso.io");
    }

    #[test]
    fn sql_folder_grouping() {
        assert_eq!(normalize_folder("  a / b//c "), "a/b/c");
        assert_eq!(normalize_folder("///"), "");
        let conns = vec!["Work/EU".to_string(), "Work/EU".into(), "Work".into(), "".into(), "Home".into()];
        let all = all_folders(&conns, &["Work/US".to_string(), "Lab/x/y".into()]);
        assert_eq!(all, vec!["Home", "Lab", "Lab/x", "Lab/x/y", "Work", "Work/EU", "Work/US"]);
        let top: Vec<&String> = sub_folders(&all, "");
        assert_eq!(top, vec!["Home", "Lab", "Work"]);
        assert_eq!(sub_folders(&all, "Work"), vec!["Work/EU", "Work/US"]);
        assert_eq!((folder_count(&conns, "Work"), folder_count(&conns, "Work/EU"), folder_count(&conns, "Lab")), (3, 2, 0));
        assert!(in_folder("Work/EU", "Work") && !in_folder("Workshop", "Work") && !in_folder("x", ""));
        assert_eq!((folder_parent("a/b/c"), folder_name("a/b/c"), folder_parent("a")), ("a/b", "c", ""));
        assert_eq!(renamed_folder("Work/EU", "Work", "Jobs").as_deref(), Some("Jobs/EU"));
        assert_eq!(renamed_folder("Work", "Work", "").as_deref(), Some(""));
        assert_eq!(renamed_folder("Work/EU", "Work", "Home").as_deref(), Some("Home/EU"));
        assert_eq!(renamed_folder("Workshop", "Work", "X"), None);
    }

    #[test]
    fn script_names() {
        assert!(script_file("a/b").is_err());
        assert!(script_file("..").is_err());
        assert!(script_file("report.sql").unwrap().ends_with("report.sql"));
    }

    #[test]
    fn iso_dates() {
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
    }
}
