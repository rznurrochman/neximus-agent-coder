//! The data of Neximus: the same SQLite file as the Electron app (legacy/server/db.ts), so agents, notes, todos and
//! settings carry over. Collections are JSON documents in `items (collection, id, data)`; settings are key/value.
use rusqlite::{params, Connection, OpenFlags};
use serde::Deserialize;
use std::path::PathBuf;

/// The folder of the data (neximus.db, the accounts' profiles, logs): the folder of $NEXIMUS_DATA when it is set,
/// else ~/.local/share/neximus ($XDG_DATA_HOME); on Windows %LOCALAPPDATA%\neximus.
pub fn data_dir() -> PathBuf {
    if let Ok(file) = std::env::var("NEXIMUS_DATA") {
        if let Some(dir) = PathBuf::from(file).parent() {
            return dir.to_path_buf();
        }
    }
    #[cfg(windows)]
    return crate::os::win::data_dir();
    #[cfg(not(windows))]
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share")).join("neximus")
}

/// The folder of the configuration kept apart from the data (the key of the saved passwords): ~/.config/neximus
/// ($XDG_CONFIG_HOME); on Windows %APPDATA%\neximus.
pub fn config_dir() -> PathBuf {
    #[cfg(windows)]
    return crate::os::win::config_dir();
    #[cfg(not(windows))]
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("neximus")
}

/// The data folder of the machine: this one's on the desktop, the paired server's in the Android app (where the
/// databases of Notes, Publish, the Proxy, the SQL history... are; the store itself is a local replica).
pub fn machine_data_dir() -> PathBuf {
    if let Some(dir) = crate::os::link::get().and_then(|l| l.info().ok()).and_then(|i| i["dataDir"].as_str().map(PathBuf::from)) {
        return dir;
    }
    data_dir()
}

/// The user's home: $HOME; on Windows %USERPROFILE%.
pub fn home() -> PathBuf {
    #[cfg(windows)]
    return crate::os::win::home();
    #[cfg(not(windows))]
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("/"))
}

pub struct Store {
    db: Connection,
    /// counts the writes made through this store (see `change_stamp`)
    writes: std::cell::Cell<u64>,
}

/// Called (at most once in ten seconds) when a change could not be written to the database: the disk is full, or
/// another Neximus process held the file for longer than the wait. Set by the app to show a message.
static ON_WRITE_ERROR: std::sync::OnceLock<fn(String)> = std::sync::OnceLock::new();

pub fn on_write_error(f: fn(String)) {
    let _ = ON_WRITE_ERROR.set(f);
}

/// A failed write is said, not dropped: the change shows in the window (from memory) and would be gone at the next
/// start without a word.
fn write_failed(what: &str, e: &rusqlite::Error) {
    static LAST: std::sync::Mutex<Option<std::time::Instant>> = std::sync::Mutex::new(None);
    eprintln!("neximus: could not save {what}: {e}");
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if last.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(10)) {
        return;
    }
    *last = Some(std::time::Instant::now());
    if let Some(f) = ON_WRITE_ERROR.get() {
        f(format!("Not saved ({what}): {e}. Is the disk full, or is another Neximus working on the data?"));
    }
}

impl Store {
    pub fn open() -> rusqlite::Result<Store> {
        let dir = data_dir();
        let _ = std::fs::create_dir_all(&dir);
        let db = Connection::open_with_flags(dir.join("neximus.db"), OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE)?;
        db.busy_timeout(std::time::Duration::from_secs(3))?;
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS items (seq INTEGER PRIMARY KEY AUTOINCREMENT, collection TEXT NOT NULL, id TEXT NOT NULL, data TEXT NOT NULL, UNIQUE (collection, id));",
        )?;
        Ok(Store { db, writes: std::cell::Cell::new(0) })
    }

    /// A value that is another one after any change of the database: by this store (its own count of writes) or by
    /// another connection or process (SQLite's data_version). Costs next to nothing, so a view that looks every second
    /// for changes made elsewhere can ask this first, and read and parse its documents only when it moved.
    pub fn change_stamp(&self) -> (u64, i64) {
        (self.writes.get(), self.db.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0)).unwrap_or(0))
    }

    /// The documents of a collection, in the order they were added.
    pub fn list<T: for<'de> Deserialize<'de>>(&self, collection: &str) -> Vec<T> {
        let mut stmt = match self.db.prepare("SELECT data FROM items WHERE collection = ?1 ORDER BY seq") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = stmt.query_map(params![collection], |r| r.get::<_, String>(0));
        rows.map(|rows| rows.filter_map(Result::ok).filter_map(|json| serde_json::from_str(&json).ok()).collect()).unwrap_or_default()
    }

    /// A setting as the Electron app saves it (a JSON value).
    pub fn setting(&self, key: &str) -> Option<serde_json::Value> {
        self.db
            .query_row("SELECT value FROM settings WHERE key = ?1", params![key], |r| r.get::<_, String>(0))
            .ok()
            .and_then(|v| serde_json::from_str(&v).ok())
    }

    /// The raw JSON documents of a collection.
    pub fn items(&self, collection: &str) -> Vec<serde_json::Value> {
        self.list::<serde_json::Value>(collection)
    }

    /// Adds or replaces a document (keeps its place when it exists).
    pub fn put(&self, collection: &str, id: &str, data: &serde_json::Value) {
        self.writes.set(self.writes.get() + 1);
        crate::os::replica::forward(serde_json::json!({ "op": "store.put", "collection": collection, "id": id, "data": data }));
        if let Err(e) = self.db.execute(
            "INSERT INTO items (collection, id, data) VALUES (?1, ?2, ?3) ON CONFLICT (collection, id) DO UPDATE SET data = excluded.data",
            params![collection, id, data.to_string()],
        ) {
            write_failed(collection, &e);
        }
    }

    pub fn delete(&self, collection: &str, id: &str) {
        self.writes.set(self.writes.get() + 1);
        crate::os::replica::forward(serde_json::json!({ "op": "store.delete", "collection": collection, "id": id }));
        if let Err(e) = self.db.execute("DELETE FROM items WHERE collection = ?1 AND id = ?2", params![collection, id]) {
            write_failed(collection, &e);
        }
    }

    /// Everything: (settings {key: value}, items [[collection, id, data]] in their order). For the replica of the
    /// Android app (src/server/os_api.rs, src/os/replica.rs).
    pub fn dump(&self) -> (serde_json::Map<String, serde_json::Value>, Vec<serde_json::Value>) {
        let mut settings = serde_json::Map::new();
        if let Ok(mut stmt) = self.db.prepare("SELECT key, value FROM settings") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
                for (k, v) in rows.flatten() {
                    settings.insert(k, serde_json::from_str(&v).unwrap_or(serde_json::Value::Null));
                }
            }
        }
        let mut items = Vec::new();
        if let Ok(mut stmt) = self.db.prepare("SELECT collection, id, data FROM items ORDER BY seq") {
            if let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))) {
                for (c, id, d) in rows.flatten() {
                    items.push(serde_json::json!([c, id, serde_json::from_str::<serde_json::Value>(&d).unwrap_or(serde_json::Value::Null)]));
                }
            }
        }
        (settings, items)
    }

    /// Replaces everything with a dump (the Android app's replica): one transaction, so a view never sees half.
    pub fn load_dump(&self, settings: &serde_json::Map<String, serde_json::Value>, items: &[serde_json::Value]) -> rusqlite::Result<()> {
        self.db.execute_batch("BEGIN IMMEDIATE; DELETE FROM settings; DELETE FROM items;")?;
        let r = (|| {
            for (k, v) in settings {
                self.db.execute("INSERT INTO settings (key, value) VALUES (?1, ?2)", params![k, v.to_string()])?;
            }
            for it in items {
                self.db.execute(
                    "INSERT OR REPLACE INTO items (collection, id, data) VALUES (?1, ?2, ?3)",
                    params![it[0].as_str().unwrap_or(""), it[1].as_str().unwrap_or(""), it[2].to_string()],
                )?;
            }
            Ok(())
        })();
        self.db.execute_batch(if r.is_ok() { "COMMIT" } else { "ROLLBACK" })?;
        r
    }

    pub fn set_setting(&self, key: &str, value: &serde_json::Value) {
        self.writes.set(self.writes.get() + 1);
        crate::os::replica::forward(serde_json::json!({ "op": "store.set", "key": key, "value": value }));
        if let Err(e) = self.db.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value.to_string()],
        ) {
            write_failed(&format!("the setting {key}"), &e);
        }
    }
}
