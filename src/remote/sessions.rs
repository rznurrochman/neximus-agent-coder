//! Files sessions (legacy/server/files.js FileSessions): one open connection per saved server, used by the Files menu
//! to browse, and opened again (a new SFTP channel, or a new FTP login) for each transfer. A session nobody used for
//! 20 minutes closes, unless it is transferring.
use super::fs::{self, RemoteFs};
use super::server;
use super::ssh::{self, ConnectError, Login};
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

const IDLE_MS: i64 = 20 * 60 * 1000;

pub struct FileSession {
    pub server: Value,
    pub home: String,
    browse: Mutex<Box<dyn RemoteFs>>,
    conn: Option<Arc<ssh::Conn>>,
    password: String,
    last_used: AtomicI64,
}

impl FileSession {
    pub fn protocol(&self) -> &str {
        server::protocol(&self.server)
    }

    /// A connection of its own, for a transfer.
    pub fn open(&self) -> Result<Box<dyn RemoteFs>, String> {
        match &self.conn {
            Some(c) => Ok(Box::new(fs::SftpFs::new(c.sftp()?))),
            None => fs::open_ftp(&self.server, &self.password),
        }
    }

    /// The SSH connection of the session (None for FTP).
    pub fn ssh(&self) -> Option<Arc<ssh::Conn>> {
        self.conn.clone()
    }

    /// The saved password ("" when there is none).
    pub fn password(&self) -> &str {
        &self.password
    }

    /// One more SSH connection to the same server (a transfer's own, so it can stream and use every core). The host
    /// key the user trusted for the session is trusted again.
    pub fn connect_more(&self) -> Result<ssh::Conn, String> {
        let c = self.conn.as_ref().ok_or("Not an SSH server.")?;
        ssh::connect(&self.server, &Login { password: self.password.clone(), trust: c.trusted.clone(), key_only: None }).map_err(|e| e.to_string())
    }

    pub fn touch(&self) {
        self.last_used.store(fs::now_ms(), Ordering::Relaxed);
    }
}

fn sessions() -> &'static Mutex<HashMap<String, Arc<FileSession>>> {
    static S: OnceLock<Mutex<HashMap<String, Arc<FileSession>>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

static CHANGES: AtomicU64 = AtomicU64::new(0);

/// Grows each time a session opens or closes (the menus redraw when it changed).
pub fn generation() -> u64 {
    CHANGES.load(Ordering::Relaxed)
}

fn changed() {
    CHANGES.fetch_add(1, Ordering::Relaxed);
}

pub fn get(id: &str) -> Option<Arc<FileSession>> {
    sessions().lock().get(id).cloned()
}

/// The open sessions: (server id, its saved server). Background tasks lists them.
pub fn list() -> Vec<(String, Value)> {
    let mut v: Vec<(String, Value)> = sessions().lock().iter().map(|(id, s)| (id.clone(), s.server.clone())).collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

pub fn is_connected(id: &str) -> bool {
    sessions().lock().contains_key(id)
}

pub fn connected_count() -> usize {
    sessions().lock().len()
}

/// Opens the Files session of a saved server (blocking). `trust`: a host key the user has just confirmed. Returns the
/// start folder and a host key to save with the server.
pub fn connect(v: &Value, trust: Option<String>) -> Result<(String, Option<String>), ConnectError> {
    let id = server::id(v);
    if let Some(s) = get(&id) {
        return Ok((s.home.clone(), None));
    }
    let password = if server::has_password(v) { server::reveal_password(v).map_err(ConnectError::Failed)? } else { String::new() };
    let (mut browse, conn, trusted): (Box<dyn RemoteFs>, Option<Arc<ssh::Conn>>, Option<String>) = if server::is_ssh(v) {
        let c = ssh::connect(v, &Login { password: password.clone(), trust, key_only: None })?;
        let trusted = c.trusted.clone();
        let sftp = c.sftp().map_err(ConnectError::Failed)?;
        (Box::new(fs::SftpFs::new(sftp)), Some(Arc::new(c)), trusted)
    } else {
        let f = fs::open_ftp(v, &password).map_err(|e| if e.starts_with("Login failed") { ConnectError::Auth { message: e, trusted: None } } else { ConnectError::Failed(e) })?;
        (f, None, None)
    };
    let start = server::s(v, "remotePath");
    let home = if start.is_empty() { browse.home().ok().filter(|h| h.starts_with('/')).unwrap_or_else(|| "/".into()) } else { start.to_string() };
    let session = Arc::new(FileSession { server: v.clone(), home: home.clone(), browse: Mutex::new(browse), conn, password, last_used: AtomicI64::new(fs::now_ms()) });
    sessions().lock().insert(id, session);
    changed();
    Ok((home, trusted))
}

/// Closes a session (its transfers are cancelled by the caller first).
pub fn disconnect(id: &str) {
    if sessions().lock().remove(id).is_some() {
        changed();
    }
}

pub fn close_all() {
    sessions().lock().clear();
    changed();
}

/// Runs `f` on the browsing connection of a session (blocking). An FTP connection the server dropped is opened again
/// (and `f` tried once more); an SSH connection that is gone closes the session.
pub fn with<R>(id: &str, f: impl Fn(&mut dyn RemoteFs) -> Result<R, String>) -> Result<R, String> {
    let s = get(id).ok_or("Not connected. Click Connect first.")?;
    s.touch();
    let mut b = s.browse.lock();
    if b.closed() {
        *b = fs::open_ftp(&s.server, &s.password)?;
    }
    let r = f(&mut **b);
    if r.is_ok() {
        return r;
    }
    if b.closed() {
        *b = fs::open_ftp(&s.server, &s.password)?;
        return f(&mut **b);
    }
    if let Some(c) = &s.conn {
        if c.session.keepalive_send().is_err() {
            drop(b);
            disconnect(id);
            return Err(format!("The connection to {} was closed. Connect again.", server::name(&s.server)));
        }
    }
    r
}

/// Keeps the SSH connections of the sessions open through firewalls and NAT (and finds the ones that are gone).
pub fn keepalive() {
    let list: Vec<(String, Arc<FileSession>)> = sessions().lock().iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    if list.is_empty() {
        return;
    }
    // one round at a time: a session that hangs (a dead link) must not leave one more waiting thread every 15 s
    static RUNNING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if RUNNING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        for (id, s) in list {
            if let Some(c) = &s.conn {
                if c.session.keepalive_send().is_err() {
                    disconnect(&id);
                }
            }
        }
        RUNNING.store(false, std::sync::atomic::Ordering::SeqCst);
    });
}

/// Closes the sessions nobody used for 20 minutes (`busy`: servers with transfers).
pub fn sweep(busy: &[String]) {
    let now = fs::now_ms();
    let idle: Vec<String> = sessions().lock().iter().filter(|(id, s)| !busy.contains(id) && now - s.last_used.load(Ordering::Relaxed) > IDLE_MS).map(|(id, _)| id.clone()).collect();
    for id in idle {
        disconnect(&id);
    }
}
