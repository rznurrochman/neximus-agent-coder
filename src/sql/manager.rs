//! Live database connections (legacy SqlManager in server/sql/index.js): a connected database has one "main"
//! client per database for the navigator and the data views, and one client per editor tab, so a tab's
//! transaction and its running statement are its own. Everything here blocks: call it from a thread.
//!
//! A lost connection (server restart, network drop, idle timeout) is opened again on its next use when the
//! connection's "Reconnect automatically" is on (`Event::Reconnected` tells the UI); reads that failed because of
//! it are tried once more. An editor tab whose connection died is told that its transaction is gone. Idle
//! connections get a keep-alive ping from `sweep` (every minute). Every change to data or structure checks
//! `ensure_writable` first: a read-only connection never writes.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::client::{self, read_sets, Cfg, Client, Reader, ResultSet};
use super::dialect::{dialect, Dialect};
use super::records::{self, ConnRec, HistoryEntry};
use super::split::{classify, Class};
use super::tunnel::{self, SshServer, Tunnel};
use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

const TAB_IDLE: Duration = Duration::from_secs(30 * 60);
const MAX_TABS: usize = 16;
const KEY_CACHE: Duration = Duration::from_secs(30);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- the state ----------

struct TabConn {
    client: Client,
    db: String,
    tx_open: bool,
    /// the last result, still open for "fetch more"
    cursor: Option<(String, Reader)>,
    running: bool,
    cancelled: Arc<AtomicBool>,
    last_used: Instant,
    /// a keep-alive ping is on its way
    pinging: bool,
}

/// A connected database.
pub struct Live {
    pub id: String,
    pub kind: Kind,
    pub cfg: Cfg,
    /// the database's own address, as the SSH server sees it (tools run there)
    pub remote: Option<(String, u16)>,
    pub tunnel: Option<Tunnel>,
    pub version: String,
    pub default_db: String,
    pub mariadb: bool,
    read_only: AtomicBool,
    /// open lost connections again on their next use
    auto_reconnect: Arc<AtomicBool>,
    /// a keep-alive ping of the main clients is on its way
    pinging: AtomicBool,
    env: Mutex<String>,
    pub name: Mutex<String>,
    mains: Mutex<HashMap<String, Arc<Mutex<Option<Client>>>>>,
    tabs: Mutex<HashMap<String, Arc<Mutex<TabConn>>>>,
    keys: Mutex<HashMap<String, (Instant, Option<Vec<String>>, Vec<ColumnInfo>)>>,
    /// one transaction at a time on each main client (see `transaction_lock`)
    transactions: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl Live {
    pub fn dialect(&self) -> &'static dyn Dialect {
        dialect(self.kind)
    }
    pub fn read_only(&self) -> bool {
        self.read_only.load(Ordering::SeqCst)
    }
    pub fn auto_reconnect(&self) -> bool {
        self.auto_reconnect.load(Ordering::SeqCst)
    }
    /// Refuses `what` (e.g. "Importing") on a read-only connection.
    pub fn ensure_writable(&self, what: &str) -> Res<()> {
        writable(self, what)
    }
    pub fn env(&self) -> String {
        lock(&self.env).clone()
    }
    /// MySQL reaches every database from one connection and SQLite has only one; the others connect per database
    /// Held from BEGIN to COMMIT by what saves on the main client of a database. Two saves (two tabs, a save and a
    /// structure change, a second click) share that one connection: without this their statements interleaved in a
    /// single transaction, and the rollback of one undid the other, which still said "Saved" (on MySQL the second
    /// START TRANSACTION even committed half of the first).
    fn transaction_lock(&self, db: Option<&str>) -> Arc<Mutex<()>> {
        lock(&self.transactions).entry(self.main_key(db)).or_default().clone()
    }

    fn main_key(&self, db: Option<&str>) -> String {
        if self.kind.one_client() {
            String::new()
        } else {
            db.filter(|d| !d.is_empty()).map(String::from).unwrap_or_else(|| self.default_db.clone())
        }
    }
    fn close_all(&self) {
        for (_, t) in lock(&self.tabs).drain() {
            let mut t = lock(&t);
            if let Some((_, mut r)) = t.cursor.take() {
                r.close();
            }
            t.client.close();
        }
        for (_, slot) in lock(&self.mains).drain() {
            if let Some(c) = lock(&slot).take() {
                c.close();
            }
        }
        if let Some(t) = &self.tunnel {
            t.close();
        }
    }
    pub fn tab_count(&self) -> usize {
        lock(&self.tabs).len()
    }
}

fn live_map() -> &'static Mutex<HashMap<String, Arc<Live>>> {
    static M: OnceLock<Mutex<HashMap<String, Arc<Live>>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

fn connecting() -> &'static Mutex<HashSet<String>> {
    static M: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashSet::new()))
}

fn errors() -> &'static Mutex<HashMap<String, String>> {
    static M: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    M.get_or_init(|| Mutex::new(HashMap::new()))
}

type Hook = Box<dyn Fn() + Send + Sync>;

/// What happened to a connection on its own (the UI tells the user).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// a lost connection (or its SSH tunnel) was opened again
    Reconnected { id: String },
    /// the connection of an editor tab was lost; tx: it had an open transaction, which is gone
    TabLost { id: String, tab: String, tx: bool },
}

type EventHook = Box<dyn Fn(Event) + Send + Sync>;

fn event_hook() -> &'static Mutex<Option<EventHook>> {
    static H: OnceLock<Mutex<Option<EventHook>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(None))
}

/// Called (on any thread) with what happened to connections on their own.
pub fn on_event(f: impl Fn(Event) + Send + Sync + 'static) {
    *lock(event_hook()) = Some(Box::new(f));
}

fn emit(e: Event) {
    // several clients of one connection come back at once: one word about it
    if let Event::Reconnected { id } = &e {
        static LAST: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
        let mut last = lock(LAST.get_or_init(|| Mutex::new(HashMap::new())));
        if last.get(id).is_some_and(|t| t.elapsed() < Duration::from_secs(5)) {
            return;
        }
        last.insert(id.clone(), Instant::now());
    }
    if let Some(f) = lock(event_hook()).as_ref() {
        f(e);
    }
}

fn hook() -> &'static Mutex<Option<Hook>> {
    static H: OnceLock<Mutex<Option<Hook>>> = OnceLock::new();
    H.get_or_init(|| Mutex::new(None))
}

/// Called (on any thread) whenever a connection's state changes: the UI refreshes.
pub fn on_change(f: impl Fn() + Send + Sync + 'static) {
    *lock(hook()) = Some(Box::new(f));
}

/// Tells the UI that something changed (jobs, connections).
pub fn notify() {
    changed();
}

fn changed() {
    if let Some(f) = lock(hook()).as_ref() {
        f();
    }
}

// ---------- status ----------

#[derive(Debug, Clone, Default)]
pub struct Status {
    /// connected | connecting | off
    pub state: &'static str,
    pub version: String,
    pub default_db: String,
    pub tunnel: Option<String>,
    pub tabs: usize,
    pub error: Option<String>,
}

pub fn status(id: &str) -> Status {
    if let Some(l) = lock(live_map()).get(id).cloned() {
        if l.tunnel.as_ref().is_some_and(|t| t.is_closed()) {
            drop_live(id, Some("The SSH tunnel was closed.".into()));
            return status(id);
        }
        return Status { state: "connected", version: l.version.clone(), default_db: l.default_db.clone(), tunnel: l.tunnel.as_ref().map(|t| t.server_name.clone()), tabs: l.tab_count(), error: None };
    }
    Status { state: if lock(connecting()).contains(id) { "connecting" } else { "off" }, error: lock(errors()).get(id).cloned(), ..Default::default() }
}

pub fn live(id: &str) -> Res<Arc<Live>> {
    lock(live_map()).get(id).cloned().ok_or_else(|| SqlError::new(409, "Not connected. Connect to the database first."))
}

pub fn is_connected(id: &str) -> bool {
    lock(live_map()).contains_key(id)
}

/// Refuses `what` ("Importing", "Restoring", ...) when the connection is read-only (403) or not connected. For
/// every entry point that changes data or structure.
pub fn ensure_writable(id: &str, what: &str) -> Res<()> {
    let l = live(id)?;
    writable(&l, what)
}

/// The saved record changed (name, read-only, kind of data): what the live connection knows follows.
pub fn update_record(rec: &ConnRec) {
    if let Some(l) = lock(live_map()).get(&rec.id) {
        l.read_only.store(rec.read_only, Ordering::SeqCst);
        l.auto_reconnect.store(rec.auto_reconnect, Ordering::SeqCst);
        *lock(&l.env) = rec.env.clone();
        *lock(&l.name) = rec.name.clone();
    }
}

// ---------- connecting ----------

/// What connect needs besides the record: the password (typed, or the saved one decrypted), the SSH server of the
/// tunnel (its password decrypted, with its jump server), the host key fingerprints the user just trusted.
#[derive(Debug, Clone, Default)]
pub struct Opening {
    pub password: String,
    pub server: Option<SshServer>,
    pub trust: Vec<String>,
}

/// Host keys to remember: (SSH server id, fingerprint).
pub type Trusted = Vec<(String, String)>;

/// Opens everything a connection needs: the tunnel, then a first client. Returns the live connection and the host
/// keys to remember (when the user trusted new ones).
fn open_live(rec: &ConnRec, o: &Opening) -> Res<(Live, Trusted)> {
    let kind = rec.kind.ok_or_else(|| SqlError::bad("Choose a database type."))?;
    if kind.is_file() && !rec.create_if_missing && !std::path::Path::new(&rec.file).nx_exists() {
        return Err(SqlError::new(404, format!("{} does not exist (the connection does not create missing files).", rec.file)));
    }
    let auto = Arc::new(AtomicBool::new(rec.auto_reconnect));
    // ClickHouse over HTTPS listens on 8443 by default
    let default_port = if kind == Kind::Clickhouse && !rec.ssl.is_empty() && rec.ssl != "off" { Some(8443) } else { kind.default_port() };
    let port = rec.port.or(default_port).unwrap_or(0);
    let mut cfg = Cfg { kind: Some(kind), file: rec.file.clone(), host: rec.host.clone(), port, user: rec.user.clone(), password: o.password.clone(), database: None, ssl: rec.ssl.clone(), ca_file: rec.ca_file.clone(), cert_file: rec.cert_file.clone(), key_file: rec.key_file.clone(), read_only: rec.read_only };
    let mut tunnel = None;
    let mut remote = None;
    let mut trusted = Vec::new();
    if !rec.ssh_server_id.is_empty() && !kind.is_file() {
        let server = o.server.clone().ok_or_else(|| SqlError::bad("The SSH server of the tunnel no longer exists."))?;
        let id = rec.id.clone();
        let again: tunnel::OnReconnect = Arc::new(move || emit(Event::Reconnected { id: id.clone() }));
        let (t, fp) = tunnel::open_hops(&server, &rec.host, port, &o.trust, Some((auto.clone(), again)))?;
        trusted = fp;
        remote = Some((rec.host.clone(), port));
        cfg.host = "127.0.0.1".into();
        cfg.port = t.port;
        tunnel = Some(t);
    } else if !kind.is_file() {
        // (the Android app: the database as the server reaches it, through a bridge; the desktop: unchanged)
        let (h, p) = crate::os::net::endpoint(&cfg.host, cfg.port);
        cfg.host = h;
        cfg.port = p;
    }
    let first_cfg = Cfg { database: Some(rec.database.clone()).filter(|d| !d.is_empty()), ..cfg.clone() };
    let first = match client::open(&first_cfg) {
        Ok(c) => c,
        Err(e) => {
            if let Some(t) = &tunnel {
                let why = t.last_error();
                t.close();
                if let Some(why) = why.filter(|_| e.status != 401) {
                    return Err(SqlError::new(502, format!("{} [SSH tunnel through {}: {why}]", e.message, t.server_name)));
                }
            }
            return Err(e);
        }
    };
    let mut default_db = rec.database.clone();
    if default_db.is_empty() && kind.family() == Kind::Postgres {
        default_db = if kind == Kind::Cockroach { "defaultdb".into() } else { "postgres".into() };
    }
    let live = Live {
        id: rec.id.clone(),
        kind,
        cfg,
        remote,
        tunnel,
        version: first.version(),
        default_db,
        mariadb: first.is_mariadb(),
        read_only: AtomicBool::new(rec.read_only),
        auto_reconnect: auto,
        pinging: AtomicBool::new(false),
        env: Mutex::new(rec.env.clone()),
        name: Mutex::new(rec.name.clone()),
        mains: Mutex::new(HashMap::new()),
        tabs: Mutex::new(HashMap::new()),
        keys: Mutex::new(HashMap::new()),
        transactions: Mutex::new(HashMap::new()),
    };
    let key = live.main_key(Some(&live.default_db.clone()));
    lock(&live.mains).insert(key, Arc::new(Mutex::new(Some(first))));
    Ok((live, trusted))
}

/// Connects a saved connection (does nothing when it already is). Returns its status and a host key to remember.
pub fn connect(rec: &ConnRec, o: &Opening) -> Res<(Status, Trusted)> {
    if is_connected(&rec.id) {
        return Ok((status(&rec.id), Vec::new()));
    }
    if !lock(connecting()).insert(rec.id.clone()) {
        return Err(SqlError::new(409, "Already connecting."));
    }
    changed();
    let result = open_live(rec, o);
    lock(connecting()).remove(&rec.id);
    let out = match result {
        Ok((live, trusted)) => {
            lock(errors()).remove(&rec.id);
            lock(live_map()).insert(rec.id.clone(), Arc::new(live));
            Ok((status(&rec.id), trusted))
        }
        Err(e) => {
            if e.host_key.is_none() {
                lock(errors()).insert(rec.id.clone(), e.message.clone());
            }
            Err(e)
        }
    };
    changed();
    out
}

/// Tries a connection that may not be saved yet. Returns the version, the tunnel's server and host keys to remember.
pub fn test(rec: &ConnRec, o: &Opening) -> Res<(String, Option<String>, Trusted)> {
    let (live, trusted) = open_live(rec, o)?;
    let info = (live.version.clone(), live.tunnel.as_ref().map(|t| t.server_name.clone()), trusted);
    live.close_all();
    Ok(info)
}

fn drop_live(id: &str, error: Option<String>) {
    let live = lock(live_map()).remove(id);
    if let Some(l) = live {
        l.close_all();
        if let Some(e) = error {
            lock(errors()).insert(id.to_string(), e);
        }
        changed();
    }
}

pub fn disconnect(id: &str) {
    lock(errors()).remove(id);
    drop_live(id, None);
    changed();
}

/// Closes every connection (the app quits).
pub fn disconnect_all() {
    let ids: Vec<String> = lock(live_map()).keys().cloned().collect();
    for id in ids {
        drop_live(&id, None);
    }
}

/// Every minute: closes the editor connections nobody used for a while, and pings the idle ones (a keep-alive
/// for firewalls and idle timeouts; a connection found dead is opened again, or its tab is told).
pub fn sweep() {
    let lives: Vec<Arc<Live>> = lock(live_map()).values().cloned().collect();
    for l in lives {
        if l.tunnel.as_ref().is_some_and(|t| t.is_closed()) {
            drop_live(&l.id, Some("The SSH tunnel was closed.".into()));
            continue;
        }
        let idle: Vec<String> = lock(&l.tabs)
            .iter()
            .filter(|(_, t)| {
                let t = lock(t);
                !t.running && !t.tx_open && t.last_used.elapsed() > TAB_IDLE
            })
            .map(|(k, _)| k.clone())
            .collect();
        for k in idle {
            close_tab_of(&l, &k);
        }
        keep_alive(&l);
    }
}

/// Pings the main clients and the idle editor connections of a live connection, each on a thread of its own.
fn keep_alive(l: &Arc<Live>) {
    if !l.pinging.swap(true, Ordering::SeqCst) {
        let mains: Vec<(String, Client)> = lock(&l.mains).iter().filter_map(|(k, slot)| slot.try_lock().ok().and_then(|g| g.clone()).filter(|c| !c.dead()).map(|c| (k.clone(), c))).collect();
        let l2 = l.clone();
        std::thread::spawn(move || {
            for (key, c) in mains {
                if c.exec("SELECT 1", &[]).is_err() && c.dead() && is_connected(&l2.id) {
                    // opened again right away when it may be, else the connection ends
                    let _ = main(&l2.id, Some(key.as_str()).filter(|k| !k.is_empty()));
                }
            }
            l2.pinging.store(false, Ordering::SeqCst);
        });
    }
    // editor tabs: not while they run, read a result or hold a transaction (that one the server may time out)
    let tabs: Vec<(String, Arc<Mutex<TabConn>>)> = lock(&l.tabs).iter().map(|(k, t)| (k.clone(), t.clone())).collect();
    for (key, t) in tabs {
        let client = {
            let Ok(mut g) = t.try_lock() else { continue };
            if g.running || g.pinging || g.cursor.is_some() || g.tx_open || g.client.dead() {
                continue;
            }
            g.pinging = true;
            g.client.clone()
        };
        let id = l.id.clone();
        std::thread::spawn(move || {
            let lost = client.exec("SELECT 1", &[]).is_err() && client.dead();
            lock(&t).pinging = false;
            if lost {
                emit(Event::TabLost { id, tab: key, tx: false });
            }
        });
    }
}

// ---------- clients ----------

/// The client for navigator and data work on a database (opened when first needed).
pub fn main(id: &str, db: Option<&str>) -> Res<(Arc<Live>, Client)> {
    let live = live(id)?;
    let key = live.main_key(db);
    let slot = lock(&live.mains).entry(key.clone()).or_insert_with(|| Arc::new(Mutex::new(None))).clone();
    let mut guard = lock(&slot);
    if let Some(c) = guard.as_ref().filter(|c| !c.dead()) {
        return Ok((live.clone(), c.clone()));
    }
    let lost = guard.is_some();
    if lost && !live.auto_reconnect() {
        drop(guard);
        drop_live(id, Some(format!("The connection to {} was lost.", lock(&live.name))));
        return Err(SqlError::new(409, "The connection to the database was lost. Connect again (or turn on \"Reconnect automatically\" for this connection)."));
    }
    let database = if key.is_empty() { if live.kind.family() == Kind::Mysql { None } else { Some(live.default_db.clone()) } } else { Some(key) };
    let c = client::open(&Cfg { database: database.filter(|d| !d.is_empty()), ..live.cfg.clone() })?;
    if !is_connected(id) {
        c.close();
        return Err(SqlError::new(409, "Disconnected."));
    }
    *guard = Some(c.clone());
    if lost {
        emit(Event::Reconnected { id: id.to_string() });
    }
    Ok((live.clone(), c))
}

/// A client of its own for one job (an export, a plan, a dump), closed when dropped.
pub fn temp(id: &str, db: Option<&str>) -> Res<Client> {
    let live = live(id)?;
    let database = if live.kind.single_db() { None } else { db.filter(|d| !d.is_empty()).map(String::from).or_else(|| Some(live.default_db.clone()).filter(|d| !d.is_empty())) };
    client::open(&Cfg { database, ..live.cfg.clone() })
}

fn writable(live: &Live, what: &str) -> Res<()> {
    if live.read_only() {
        return Err(SqlError::new(403, format!("{what} is not possible: the connection is read-only.")));
    }
    Ok(())
}

// ---------- navigator ----------

/// What the page needs to know about a connected database.
#[derive(Debug, Clone)]
pub struct Meta {
    pub kind: Kind,
    pub has_databases: bool,
    pub has_schemas: bool,
    pub default_db: String,
    pub default_schema: Option<&'static str>,
    pub version: String,
    pub mariadb: bool,
    pub types: &'static [&'static str],
    pub no_comments: bool,
    pub sessions: bool,
    pub users: bool,
    pub users_roles: bool,
    pub privileges: &'static [&'static str],
    pub levels: &'static [&'static str],
    pub db_roles: Option<&'static [&'static str]>,
    pub can_create_database: bool,
    pub can_create_schema: bool,
    pub tunnel: bool,
}

pub fn meta(id: &str) -> Res<Meta> {
    let l = live(id)?;
    let d = l.dialect();
    Ok(Meta {
        kind: l.kind,
        has_databases: d.has_databases(),
        has_schemas: d.has_schemas(),
        default_db: l.default_db.clone(),
        default_schema: d.default_schema(),
        version: l.version.clone(),
        mariadb: l.mariadb,
        types: d.types(),
        no_comments: d.no_comments(),
        sessions: d.has_sessions(),
        users: d.has_users(),
        users_roles: d.users_roles(),
        privileges: d.privileges(),
        levels: d.grant_levels(),
        db_roles: d.db_roles(),
        can_create_database: d.create_database_sql("x").is_some(),
        can_create_schema: d.create_schema_sql("x").is_some(),
        tunnel: l.tunnel.is_some(),
    })
}

/// Runs read work on the main client. When it failed because the connection was lost, it runs once more on a new
/// one (reads only: a write might have happened before the connection broke).
fn with_main<T>(id: &str, db: Option<&str>, f: impl Fn(&Client, &'static dyn Dialect, &Live) -> Res<T>) -> Res<T> {
    let (live, c) = main(id, db)?;
    match f(&c, live.dialect(), &live) {
        Err(_) if c.dead() && live.auto_reconnect() && is_connected(id) => {
            let (live, c) = main(id, db)?;
            f(&c, live.dialect(), &live)
        }
        r => r,
    }
}

/// Write work on the main client: no second try, but a lost connection says so.
fn with_main_write<T>(id: &str, db: Option<&str>, f: impl FnOnce(&Client, &'static dyn Dialect, &Live) -> Res<T>) -> Res<T> {
    let (live, c) = main(id, db)?;
    f(&c, live.dialect(), &live).map_err(|e| lost_note(e, &c))
}

/// "... The connection was lost: ..." added to the error of a statement whose connection died.
fn lost_note(mut e: SqlError, c: &Client) -> SqlError {
    if c.dead() && !e.message.contains("was lost") {
        e.message = format!("{}\nThe connection to the database was lost; nothing of this was saved. Try again: a new connection is opened.", e.message);
    }
    e
}

pub fn databases(id: &str) -> Res<Vec<DbItem>> {
    with_main(id, None, |c, d, _| d.databases(c))
}

pub fn schemas(id: &str, db: Option<&str>) -> Res<Vec<DbItem>> {
    with_main(id, db, |c, d, _| d.schemas(c))
}

pub fn objects(id: &str, ctx: &Ctx) -> Res<Objects> {
    with_main(id, ctx.db.as_deref(), |c, d, _| d.objects(c, ctx))
}

pub fn table(id: &str, ctx: &Ctx) -> Res<TableInfo> {
    with_main(id, ctx.db.as_deref(), |c, d, _| d.table(c, ctx))
}

pub fn ddl(id: &str, ctx: &Ctx) -> Res<String> {
    with_main(id, ctx.db.as_deref(), |c, d, _| d.ddl(c, ctx))
}

pub fn completion(id: &str, db: Option<&str>) -> Res<Completion> {
    with_main(id, db, |c, d, _| d.completion(c, db))
}

pub fn er(id: &str, ctx: &Ctx) -> Res<ErModel> {
    with_main(id, ctx.db.as_deref(), |c, d, _| d.er(c, ctx))
}

/// Drop / truncate / create database / create schema. apply: false only gives the statement.
pub fn object_action(id: &str, action: &str, kind: &str, ctx: &Ctx, apply: bool) -> Res<String> {
    let live = live(id)?;
    let d = live.dialect();
    let sql = match action {
        "drop" => d.drop_sql(ctx, kind)?,
        "truncate" => d.truncate_sql(ctx)?,
        "createDatabase" => d.create_database_sql(ctx.db_str()).ok_or_else(|| SqlError::bad("Unknown action."))??,
        "createSchema" => d.create_schema_sql(ctx.schema_str()).ok_or_else(|| SqlError::bad("Unknown action."))??,
        _ => return Err(SqlError::bad("Unknown action.")),
    };
    if !apply {
        return Ok(sql);
    }
    writable(&live, "This change")?;
    let mut db = ctx.db.clone();
    if kind == "database" || action == "createDatabase" {
        // a database cannot be dropped from inside itself, nor while Neximus still has connections to it
        db = Some(live.default_db.clone());
        if action == "drop" {
            if ctx.db.as_deref() == Some(live.default_db.as_str()) {
                return Err(SqlError::bad(format!("{} is the database this connection logs in to; it cannot be dropped from here.", live.default_db)));
            }
            drop_database_clients(id, ctx.db_str());
        }
    }
    let (_, c) = main(id, db.as_deref())?;
    c.exec(&sql, &[])?;
    lock(&live.keys).clear();
    Ok(sql)
}

// ---------- table data and inline editing ----------

pub fn table_data(id: &str, ctx: &Ctx, where_: &str, order_by: &[OrderBy], limit: usize, offset: usize) -> Res<TableData> {
    let max = limit.clamp(1, 5000);
    with_main(id, ctx.db.as_deref(), |c, d, _| {
        let info = d.table(c, ctx)?;
        let sql = common::select_page(d, ctx, where_, order_by, max + 1, offset)?;
        let res = c.exec(&sql, &[])?;
        let more = res.rows.len() > max;
        let mut rows = res.rows;
        rows.truncate(max);
        let columns = res
            .columns
            .into_iter()
            .map(|col| {
                let t = info.columns.iter().find(|x| x.name == col.name).map(|x| x.type_.clone()).unwrap_or(col.type_.clone());
                Col { type_: t, ..col }
            })
            .collect();
        Ok(TableData { columns, rows, more, kind: info.kind.clone(), key: info.key(), meta: info.columns.clone(), sql: common::select_page(d, ctx, where_, order_by, max, offset)? })
    })
}

pub fn table_count(id: &str, ctx: &Ctx, where_: &str) -> Res<i64> {
    with_main(id, ctx.db.as_deref(), |c, d, _| {
        let r = c.exec(&common::count_sql(d, ctx, where_)?, &[])?;
        Ok(r.text(0, 0).parse::<i64>().unwrap_or(0))
    })
}

/// The statements of the staged changes, with the values written out.
pub fn preview_edits(id: &str, ctx: &Ctx, changes: &[Change]) -> Res<Vec<String>> {
    let live = live(id)?;
    Ok(common::edit_statements(live.dialect(), ctx, changes)?.into_iter().map(|s| s.shown).collect())
}

/// Saves the staged changes of a grid in one transaction. Returns how many statements ran.
pub fn apply_edits(id: &str, ctx: &Ctx, changes: &[Change]) -> Res<usize> {
    let live = live(id)?;
    let statements = common::edit_statements(live.dialect(), ctx, changes)?;
    writable(&live, "Saving")?;
    if statements.is_empty() {
        return Ok(0);
    }
    with_main_write(id, ctx.db.as_deref(), |c, d, live| {
        let turn = live.transaction_lock(ctx.db.as_deref());
        let _turn = lock(&turn);
        c.exec(d.begin(), &[])?;
        let run = || -> Res<()> {
            for (i, s) in statements.iter().enumerate() {
                let res = c.exec(&s.sql, &s.params)?;
                if s.kind != "insert" {
                    if let Some(n) = res.affected.filter(|n| *n != 1) {
                        let what = if n == 0 { "change no row (the row was changed or deleted by someone else)".to_string() } else { format!("change {n} rows instead of one") };
                        return Err(SqlError::new(409, format!("Change {} would {what}. Nothing was saved.\n{}", i + 1, s.shown)));
                    }
                }
            }
            c.exec(d.commit(), &[])?;
            Ok(())
        };
        if let Err(e) = run() {
            let _ = c.exec(d.rollback(), &[]);
            return Err(e);
        }
        Ok(statements.len())
    })
}

// ---------- structure ----------

/// Creates (original None) or alters a table from the structure editor. apply: false only gives the statements.
/// Returns the statements shown and the name of the table.
pub fn alter_table(id: &str, ctx: &Ctx, original: Option<&str>, spec: &TableInfo, apply: bool) -> Res<(Vec<String>, String)> {
    let live = live(id)?;
    let d = live.dialect();
    let clean = common::clean_spec(spec)?;
    let base = Ctx { db: ctx.db.clone(), schema: ctx.schema.clone(), ..Default::default() };
    let (_, c) = main(id, ctx.db.as_deref())?;
    let statements = match original {
        Some(name) => {
            let before = d.table(&c, &base.named(&common::ident(name, "Table")?))?;
            d.alter_sql(&base, &before, &clean)?
        }
        None => d.create_sql(&base, &clean)?,
    };
    let shown: Vec<String> = statements.iter().map(|s| s.shown.clone()).collect();
    if !apply {
        return Ok((shown, clean.name));
    }
    writable(&live, "Changing the structure")?;
    if statements.is_empty() {
        return Ok((shown, clean.name));
    }
    let turn = live.transaction_lock(ctx.db.as_deref());
    let _turn = lock(&turn);
    let wrap = d.ddl_transactional() && !d.own_transaction();
    if wrap {
        c.exec(d.begin(), &[])?;
    }
    let mut at = 0;
    for s in &statements {
        if let Err(e) = c.exec(&s.sql, &[]) {
            if wrap || d.own_transaction() {
                let _ = c.exec(d.rollback(), &[]);
            }
            if d.own_transaction() {
                let _ = c.exec("PRAGMA foreign_keys = ON", &[]);
            }
            let undone = if wrap || d.own_transaction() || at == 0 {
                "Nothing was changed.".to_string()
            } else {
                format!("The {at} statement{} before it stay applied (this database cannot undo structure changes).", if at == 1 { "" } else { "s" })
            };
            return Err(SqlError::bad(format!("Statement {} failed: {}\n{undone}\n\n{}", at + 1, e.message, s.shown)));
        }
        at += 1;
    }
    if wrap {
        c.exec(d.commit(), &[])?;
    }
    lock(&live.keys).clear();
    Ok((shown, clean.name))
}

// ---------- editor tabs ----------

/// The tab's own connection (opened when needed). The text is a notice for the tab when its old connection was
/// found dead (and with it the transaction it had).
fn tab_conn(live: &Arc<Live>, tab_id: &str, db: Option<&str>) -> Res<(Arc<Mutex<TabConn>>, Option<String>)> {
    let key: String = tab_id.chars().take(80).collect();
    if key.is_empty() {
        return Err(SqlError::bad("Missing tab."));
    }
    let wanted = if live.kind.single_db() { String::new() } else { db.filter(|d| !d.is_empty()).map(String::from).unwrap_or_else(|| live.default_db.clone()) };
    let existing = lock(&live.tabs).get(&key).cloned();
    let mut notice = None;
    if let Some(t) = existing {
        let (dead, same, running, tx) = {
            let g = lock(&t);
            (g.client.dead(), g.db == wanted, g.running, g.tx_open)
        };
        if !dead && same {
            lock(&t).last_used = Instant::now();
            return Ok((t, None));
        }
        if dead && !running {
            let what = if tx { "The connection of this tab was lost, and with it its open transaction: what it had not committed is gone (the server rolled it back)." } else { "The connection of this tab was lost." };
            if !live.auto_reconnect() {
                close_tab_of(live, &key);
                drop_live(&live.id, Some(format!("The connection to {} was lost.", lock(&live.name))));
                return Err(SqlError::new(409, format!("{what} Connect again (or turn on \"Reconnect automatically\" for this connection).")));
            }
            notice = Some(format!("{what} This runs on a new connection."));
        }
        if running {
            return Err(SqlError::new(409, "This tab is still running a statement."));
        }
        if tx && !dead {
            let db = lock(&t).db.clone();
            return Err(SqlError::new(409, format!("This tab has an open transaction on {db}. Commit or roll it back before switching the database.")));
        }
        close_tab_of(live, &key);
    }
    if live.tab_count() >= MAX_TABS {
        let idle = lock(&live.tabs)
            .iter()
            .filter_map(|(k, t)| {
                let g = lock(t);
                (!g.running && !g.tx_open).then(|| (k.clone(), g.last_used))
            })
            .min_by_key(|(_, at)| *at)
            .map(|(k, _)| k);
        match idle {
            Some(k) => close_tab_of(live, &k),
            None => return Err(SqlError::new(409, format!("All {MAX_TABS} tab connections of this database are busy. Commit or close a tab first."))),
        }
    }
    let client = client::open(&Cfg { database: Some(wanted.clone()).filter(|d| !d.is_empty()), ..live.cfg.clone() })?;
    if !is_connected(&live.id) {
        client.close();
        return Err(SqlError::new(409, "Disconnected."));
    }
    if live.read_only() {
        if let Some(sql) = live.dialect().read_only_sql() {
            let _ = client.exec(sql, &[]);
        }
    }
    let t = Arc::new(Mutex::new(TabConn { client, db: wanted, tx_open: false, cursor: None, running: false, cancelled: Arc::new(AtomicBool::new(false)), last_used: Instant::now(), pinging: false }));
    lock(&live.tabs).insert(key, t.clone());
    if notice.is_some() {
        emit(Event::Reconnected { id: live.id.clone() });
    }
    changed();
    Ok((t, notice))
}

fn close_tab_of(live: &Live, tab_id: &str) {
    let t = lock(&live.tabs).remove(tab_id);
    if let Some(t) = t {
        let mut g = lock(&t);
        if let Some((_, mut r)) = g.cursor.take() {
            r.close();
        }
        g.client.close();
        drop(g);
        changed();
    }
}

/// The tab was closed: its connection ends (an open transaction is rolled back with it).
pub fn close_tab(id: &str, tab_id: &str) {
    if let Ok(live) = live(id) {
        close_tab_of(&live, tab_id);
    }
}

/// Closes every connection Neximus holds to one database (before it is dropped or restored).
pub fn drop_database_clients(id: &str, db: &str) {
    let Ok(live) = live(id) else { return };
    if live.kind.one_client() {
        return;
    }
    let key = live.main_key(Some(db));
    if let Some(slot) = lock(&live.mains).remove(&key) {
        if let Some(c) = lock(&slot).take() {
            c.close();
        }
    }
    let tabs: Vec<String> = lock(&live.tabs).iter().filter(|(_, t)| lock(t).db == db).map(|(k, _)| k.clone()).collect();
    for k in tabs {
        close_tab_of(&live, &k);
    }
}

/// A statement that needs a second look before it runs.
#[derive(Debug, Clone)]
pub struct Risk {
    pub index: usize,
    pub reason: String,
    pub sql: String,
}

fn risks(env: &str, classes: &[Class], list: &[String]) -> Vec<Risk> {
    let mut out = Vec::new();
    for (index, c) in classes.iter().enumerate() {
        let sql: String = list[index].chars().take(300).collect();
        if c.no_where || c.drop_all {
            out.push(Risk { index, reason: c.danger.clone().unwrap_or_default(), sql });
        } else if env == "prod" {
            if let Some(d) = &c.danger {
                out.push(Risk { index, reason: format!("{d} on a production connection"), sql });
            }
        }
    }
    out
}

/// How a statement of a script ended.
#[derive(Debug, Clone, Default)]
pub struct ExecLine {
    pub index: usize,
    pub ok: bool,
    pub ms: u64,
    pub sets: Vec<ResultSet>,
    /// the last result is still open: fetch more with this id
    pub cursor: Option<String>,
    pub notices: Vec<String>,
    pub tx: bool,
    pub error: Option<SqlError>,
    /// the rows of the result can be edited in place
    pub edit: Option<EditInfo>,
}

/// A result whose columns all come from one table with its key.
#[derive(Debug, Clone, Default)]
pub struct EditInfo {
    pub db: Option<String>,
    pub schema: Option<String>,
    pub name: String,
    pub key: Vec<String>,
    /// the table column of each result column
    pub columns: Vec<String>,
    pub meta: Vec<ColumnInfo>,
}

#[derive(Debug, Clone, Default)]
pub struct ExecReq {
    pub tab: String,
    pub db: Option<String>,
    pub statements: Vec<String>,
    pub max_rows: usize,
    pub autocommit: bool,
    pub confirmed: bool,
    pub editable: bool,
    pub stop_on_error: bool,
}

pub enum ExecError {
    /// these statements need a confirmation
    Confirm(Vec<Risk>),
    Failed(SqlError),
}

impl From<SqlError> for ExecError {
    fn from(e: SqlError) -> ExecError {
        ExecError::Failed(e)
    }
}

/// Runs statements one after another on the tab's own connection; emit gets each statement as it finishes. The
/// last statement's result stays open for "fetch more" when it has more rows. Returns (transaction open,
/// cancelled).
pub fn execute(id: &str, req: &ExecReq, emit: &mut dyn FnMut(ExecLine)) -> Result<(bool, bool), ExecError> {
    let live = live(id)?;
    let list: Vec<String> = req.statements.iter().filter(|s| !s.trim().is_empty()).cloned().collect();
    if list.is_empty() {
        return Err(SqlError::bad("Nothing to run.").into());
    }
    if list.len() > 5000 {
        return Err(SqlError::bad("That script has more than 5000 statements. Run it in parts (or restore it from the Backup tab).").into());
    }
    let classes: Vec<Class> = list.iter().map(|s| classify(s)).collect();
    if live.read_only() {
        if let Some(c) = classes.iter().find(|c| c.write) {
            let w = if c.word.is_empty() { "this".to_string() } else { c.word.to_uppercase() };
            return Err(SqlError::new(403, format!("This connection is read-only: {w} statements are not run.")).into());
        }
    }
    let r = risks(&live.env(), &classes, &list);
    if !r.is_empty() && !req.confirmed {
        return Err(ExecError::Confirm(r));
    }
    let max = req.max_rows.clamp(1, 100_000);
    let (mut tab, mut notice) = tab_conn(&live, &req.tab, req.db.as_deref())?;
    let claim = |tab: &Arc<Mutex<TabConn>>| -> Result<(Client, Arc<AtomicBool>, String), ExecError> {
        let mut g = lock(tab);
        if g.running {
            return Err(SqlError::new(409, "This tab is still running a statement.").into());
        }
        g.running = true;
        g.cancelled.store(false, Ordering::SeqCst);
        if let Some((_, mut r)) = g.cursor.take() {
            r.close();
        }
        Ok((g.client.clone(), g.cancelled.clone(), g.db.clone()))
    };
    let (mut client, mut cancelled, tab_db) = claim(&tab)?;
    changed();
    let d = live.dialect();
    let mut retried = false;
    let mut index = 0;
    while index < list.len() {
        let sql = &list[index];
        if cancelled.load(Ordering::SeqCst) {
            break;
        }
        let cls = &classes[index];
        let started = Instant::now();
        let mut notices: Vec<String> = notice.take().into_iter().collect();
        let tx_before = lock(&tab).tx_open;
        let result = (|| -> Res<(Vec<ResultSet>, Option<String>, Option<EditInfo>)> {
            let tx_open = lock(&tab).tx_open;
            if !req.autocommit && !tx_open && cls.tx.is_none() {
                client.exec(d.begin(), &[])?;
                lock(&tab).tx_open = true;
            }
            let mut reader = client.run(sql, false)?;
            let read = read_sets(&mut reader, max, false);
            notices.append(&mut reader.notices);
            let (mut sets, open) = read?;
            let last = index == list.len() - 1;
            let mut cursor = None;
            if open && last {
                let cid = records::uuid();
                lock(&tab).cursor = Some((cid.clone(), reader));
                cursor = Some(cid);
            } else {
                reader.close();
            }
            {
                let mut g = lock(&tab);
                match cls.tx {
                    Some("begin") => g.tx_open = true,
                    Some(_) => g.tx_open = false,
                    None => {}
                }
            }
            let mut edit = None;
            if req.editable && last && sets.len() == 1 {
                if let Some(cols) = sets[0].columns.clone() {
                    edit = edit_info(&live, &tab_db, &cols, sql).ok().flatten();
                }
            }
            for s in sets.iter_mut() {
                if let Some(cols) = s.columns.as_mut() {
                    for c in cols.iter_mut() {
                        c.schema = None;
                        c.table = None;
                        c.column = None;
                    }
                }
            }
            Ok((sets, cursor, edit))
        })();
        let ms = started.elapsed().as_millis() as u64;
        match result {
            Ok((sets, cursor, edit)) => {
                let rows: usize = sets.iter().map(|s| s.rows.len()).sum();
                let affected = sets.iter().rev().find_map(|s| s.affected);
                let tx = lock(&tab).tx_open;
                emit(ExecLine { index, ok: true, ms, sets, cursor, notices, tx, error: None, edit });
                records::history_add(id, &HistoryEntry { sql: sql.clone(), ms: ms as i64, ok: true, db: tab_db.clone(), rows: Some(rows as i64), affected: affected.map(|a| a as i64), ..Default::default() });
            }
            Err(mut e) => {
                if client.dead() {
                    // a read that found the connection already gone runs once more on a new one
                    if index == 0 && !retried && !tx_before && !cls.write && cls.tx.is_none() && live.auto_reconnect() && is_connected(id) && !cancelled.load(Ordering::SeqCst) {
                        retried = true;
                        lock(&tab).running = false;
                        if let Ok((t, n)) = tab_conn(&live, &req.tab, req.db.as_deref()) {
                            if let Ok((c, k, _)) = claim(&t) {
                                tab = t;
                                client = c;
                                cancelled = k;
                                notice = Some(n.unwrap_or_else(|| "The connection of this tab was lost; this ran again on a new connection.".into()));
                                continue;
                            }
                        }
                        lock(&tab).running = true;
                    }
                    lock(&tab).tx_open = false;
                    e.message = format!(
                        "{}\nThe connection of this tab was lost{}. The next run opens a new connection.",
                        e.message,
                        if tx_before { ", and with it the open transaction: what it had not committed is gone" } else { "" }
                    );
                }
                let tx = lock(&tab).tx_open;
                records::history_add(id, &HistoryEntry { sql: sql.clone(), ms: ms as i64, ok: false, db: tab_db.clone(), error: Some(e.message.clone()), ..Default::default() });
                emit(ExecLine { index, ok: false, ms, notices, tx, error: Some(e), ..Default::default() });
                if req.stop_on_error {
                    break;
                }
            }
        }
        index += 1;
    }
    let tx = {
        let mut g = lock(&tab);
        g.running = false;
        g.last_used = Instant::now();
        // an interrupted SQLite statement may have ended the transaction
        // (not while its result is still open: the connection is busy reading it)
        if live.kind == Kind::Sqlite && g.tx_open && g.cursor.is_none() && !g.client.in_transaction() {
            g.tx_open = false;
        }
        g.tx_open
    };
    changed();
    Ok((tx, cancelled.load(Ordering::SeqCst)))
}

fn simple_sqlite_source(sql: &str, names: &[String]) -> Option<String> {
    // SQLite gives no origin of result columns in this build: a plain "SELECT cols FROM table ..." is recognized
    use regex::Regex;
    static R: OnceLock<Regex> = OnceLock::new();
    let r = R.get_or_init(|| Regex::new(r#"(?is)^\s*select\s+(.+?)\s+from\s+("(?:[^"]|"")+"|\[[^\]]+\]|`[^`]+`|[A-Za-z_][\w$]*)\s*(?:(?:where|order\s+by|limit)\b.*)?;?\s*$"#).expect("regex"));
    let lower = split::strip_comments(sql).to_lowercase();
    if [" join ", " group ", " union ", " distinct ", " having ", "(", " intersect ", " except "].iter().any(|w| lower.contains(w)) {
        return None;
    }
    let c = r.captures(sql.trim())?;
    let list = c[1].trim();
    let table = c[2].trim_matches(|ch| ch == '"' || ch == '[' || ch == ']' || ch == '`').replace("\"\"", "\"");
    if list != "*" {
        let items: Vec<String> = list.split(',').map(|s| s.trim().trim_matches(|ch| ch == '"' || ch == '[' || ch == ']' || ch == '`').to_string()).collect();
        if items.len() != names.len() || items.iter().zip(names).any(|(a, b)| a != b) {
            return None;
        }
    }
    Some(table)
}

/// Can the rows of this result be edited in place? Yes when every column comes from one table and its key is there.
fn edit_info(live: &Arc<Live>, db: &str, columns: &[Col], sql: &str) -> Res<Option<EditInfo>> {
    let names: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
    // (schema, table, column of each result column)
    let (schema, table, origin): (Option<String>, String, Vec<Option<String>>) = match live.kind.family() {
        Kind::Postgres => {
            let oids: HashSet<u32> = columns.iter().filter_map(|c| c.table_oid).collect();
            if oids.len() != 1 || columns.iter().any(|c| c.table_oid.is_none()) {
                return Ok(None);
            }
            let oid = *oids.iter().next().unwrap_or(&0);
            let (_, c) = main(&live.id, Some(db))?;
            let map = live.dialect().origins(&c, &[oid])?;
            let Some(t) = map.get(&oid) else { return Ok(None) };
            (Some(t.schema.clone()), t.table.clone(), columns.iter().map(|c| c.attnum.and_then(|a| t.columns.get(&a).cloned())).collect())
        }
        Kind::Sqlite => match simple_sqlite_source(sql, &names) {
            Some(t) => (None, t, names.iter().map(|n| Some(n.clone())).collect()),
            None => return Ok(None),
        },
        _ => {
            let first = &columns[0];
            let Some(t) = first.table.clone() else { return Ok(None) };
            if columns.iter().any(|c| c.column.is_none() || c.table.as_deref() != Some(t.as_str()) || c.schema != first.schema) {
                return Ok(None);
            }
            (first.schema.clone(), t, columns.iter().map(|c| c.column.clone()).collect())
        }
    };
    if origin.iter().any(|o| o.is_none()) {
        return Ok(None);
    }
    let origin: Vec<String> = origin.into_iter().flatten().collect();
    let ctx = match live.kind.family() {
        Kind::Mysql => Ctx { db: Some(schema.clone().unwrap_or_else(|| db.to_string())), name: Some(table.clone()), ..Default::default() },
        Kind::Postgres => Ctx { db: Some(db.to_string()), schema: schema.clone(), name: Some(table.clone()), ..Default::default() },
        _ => Ctx { db: Some(db.to_string()).filter(|d| !d.is_empty()), name: Some(table.clone()), ..Default::default() },
    };
    let cache_key = format!("{:?}", (&ctx.db, &ctx.schema, &ctx.name));
    let cached = lock(&live.keys).get(&cache_key).filter(|(at, _, _)| at.elapsed() < KEY_CACHE).map(|(_, k, m)| (k.clone(), m.clone()));
    let (key, meta) = match cached {
        Some(v) => v,
        None => {
            let (_, c) = main(&live.id, ctx.db.as_deref())?;
            let info = live.dialect().table(&c, &ctx)?;
            let v = (info.key(), info.columns.clone());
            lock(&live.keys).insert(cache_key, (Instant::now(), v.0.clone(), v.1.clone()));
            v
        }
    };
    let Some(key) = key else { return Ok(None) };
    if live.kind.family() == Kind::Sqlite && origin.iter().any(|o| !meta.iter().any(|m| &m.name == o)) {
        return Ok(None);
    }
    let unique: HashSet<&String> = origin.iter().collect();
    if !key.iter().all(|k| origin.contains(k)) || unique.len() != origin.len() {
        return Ok(None);
    }
    Ok(Some(EditInfo { db: ctx.db.clone(), schema: ctx.schema.clone(), name: table, key, columns: origin, meta }))
}

/// The next rows of the tab's open result: (rows, more, the result sets that came after it).
pub fn fetch_more(id: &str, tab_id: &str, cursor: &str, max_rows: usize) -> Res<(Vec<Vec<Value>>, bool, Vec<ResultSet>)> {
    let live = live(id)?;
    let tab = lock(&live.tabs).get(tab_id).cloned();
    let Some(tab) = tab else { return Err(SqlError::new(410, "This result is no longer open (another statement ran in this tab). Run the query again.")) };
    let mut reader = {
        let mut g = lock(&tab);
        if g.cursor.as_ref().map(|(c, _)| c.as_str()) != Some(cursor) {
            return Err(SqlError::new(410, "This result is no longer open (another statement ran in this tab). Run the query again."));
        }
        if g.running {
            return Err(SqlError::new(409, "This tab is still running a statement."));
        }
        g.running = true;
        g.cursor.take().map(|(_, r)| r)
    }
    .ok_or_else(|| SqlError::new(410, "This result is no longer open."))?;
    let result = read_sets(&mut reader, max_rows.clamp(1, 100_000), true);
    let mut g = lock(&tab);
    g.running = false;
    g.last_used = Instant::now();
    match result {
        Ok((mut sets, open)) => {
            if open {
                g.cursor = Some((cursor.to_string(), reader));
            }
            let first = if sets.is_empty() { ResultSet::default() } else { sets.remove(0) };
            Ok((first.rows, first.more, sets.into_iter().filter(|s| s.columns.is_some()).collect()))
        }
        Err(e) => Err(e),
    }
}

/// Stops the tab's running statement (or closes its open result). Returns whether a statement was running.
pub fn cancel(id: &str, tab_id: &str) -> Res<bool> {
    let live = live(id)?;
    let tab = lock(&live.tabs).get(tab_id).cloned();
    let Some(tab) = tab else { return Ok(false) };
    let (running, client) = {
        let g = lock(&tab);
        (g.running, g.client.clone())
    };
    if running {
        lock(&tab).cancelled.store(true, Ordering::SeqCst);
        let _ = client.cancel();
        return Ok(true);
    }
    if let Some((_, mut r)) = lock(&tab).cursor.take() {
        r.close();
    }
    Ok(false)
}

/// Commit or roll back the tab's transaction.
pub fn transaction(id: &str, tab_id: &str, commit: bool) -> Res<()> {
    let live = live(id)?;
    let tab = lock(&live.tabs).get(tab_id).cloned();
    let Some(tab) = tab else { return Ok(()) };
    let client = {
        let mut g = lock(&tab);
        if !g.tx_open {
            return Ok(());
        }
        if g.running {
            return Err(SqlError::new(409, "This tab is still running a statement."));
        }
        g.running = true;
        if let Some((_, mut r)) = g.cursor.take() {
            r.close();
        }
        g.client.clone()
    };
    let d = live.dialect();
    let result = if live.kind.family() != Kind::Sqlite || client.in_transaction() { client.exec(if commit { d.commit() } else { d.rollback() }, &[]).map(|_| ()) } else { Ok(()) };
    let mut g = lock(&tab);
    // a failed COMMIT leaves nothing open on these databases; a failed ROLLBACK means the connection is gone
    g.tx_open = false;
    g.running = false;
    g.last_used = Instant::now();
    drop(g);
    changed();
    result
}

// ---------- plans, sessions, users ----------

pub fn explain(id: &str, db: Option<&str>, sql: &str, analyze: bool) -> Res<Plan> {
    let live = live(id)?;
    let statement = sql.trim().trim_end_matches(|c: char| c == ';' || c.is_whitespace()).to_string();
    if statement.is_empty() {
        return Err(SqlError::bad("Nothing to explain."));
    }
    let cls = classify(&statement);
    if cls.tx.is_some() || ["create", "alter", "drop", "truncate", "grant", "revoke", "use", "set"].contains(&cls.word.as_str()) {
        return Err(SqlError::bad(format!("There is no plan for {} statements.", cls.word.to_uppercase())));
    }
    let d = live.dialect();
    let really = analyze && live.kind.family() != Kind::Sqlite;
    if really && cls.write && live.read_only() {
        return Err(SqlError::new(403, "Analyze would run this statement, and the connection is read-only."));
    }
    let c = temp(id, db)?;
    // "analyze" really runs the statement: what it changes is rolled back
    let undo = really && cls.write;
    if undo {
        c.exec(d.begin(), &[])?;
    }
    let plan = d.explain(&c, &statement, really);
    if undo {
        let _ = c.exec(d.rollback(), &[]);
    }
    c.close();
    let mut plan = plan?;
    plan.analyzed = really;
    plan.rolled_back = undo;
    Ok(plan)
}

pub fn sessions(id: &str) -> Res<Sessions> {
    let live = live(id)?;
    let d = live.dialect();
    if !d.has_sessions() {
        return Err(SqlError::bad(format!("{} has no sessions to list.", d.label())));
    }
    let mut own: Vec<String> = lock(&live.mains).values().filter_map(|s| lock(s).as_ref().and_then(|c| c.id())).map(|i| i.to_string()).collect();
    own.extend(lock(&live.tabs).values().filter_map(|t| lock(t).client.id()).map(|i| i.to_string()));
    let (_, c) = main(id, None)?;
    let mut s = d.sessions(&c)?;
    s.own = own;
    Ok(s)
}

pub fn kill_session(id: &str, pid: i64, cancel: bool) -> Res<()> {
    kill_session_id(id, &pid.to_string(), cancel)
}

/// Like kill_session, for engines whose session / query ids are text (CockroachDB sessions, ClickHouse queries).
pub fn kill_session_id(id: &str, sid: &str, cancel: bool) -> Res<()> {
    let live = live(id)?;
    let sql = live.dialect().kill_sql_id(sid, cancel).ok_or_else(|| SqlError::bad("Not supported for this database."))?;
    writable(&live, if cancel { "Cancelling another session's query" } else { "Ending a session" })?;
    let (_, c) = main(id, None)?;
    c.exec(&sql, &[])?;
    Ok(())
}

pub fn users(id: &str, db: Option<&str>) -> Res<UsersList> {
    let live = live(id)?;
    if !live.dialect().has_users() {
        return Err(SqlError::bad(format!("{} has no users.", live.dialect().label())));
    }
    with_main(id, db, |c, d, _| d.users_list(c))
}

pub fn user_detail(id: &str, db: Option<&str>, user: &str) -> Res<Vec<String>> {
    with_main(id, db, |c, d, _| d.users_detail(c, user))
}

/// action: create | password | grant | revoke | drop. apply: false only gives the statements (passwords hidden).
pub fn user_action(id: &str, db: Option<&str>, action: &str, input: &UserInput, apply: bool) -> Res<Vec<String>> {
    let live = live(id)?;
    let d = live.dialect();
    if !d.has_users() || !["create", "password", "grant", "revoke", "drop"].contains(&action) {
        return Err(SqlError::bad("Unknown action."));
    }
    if (action == "create" || action == "password") && live.kind.family() != Kind::Postgres && input.password.is_empty() {
        return Err(SqlError::bad("Type a password."));
    }
    let statements = d.user_action(action, input)?;
    let shown: Vec<String> = statements.iter().map(|s| s.shown.clone()).collect();
    if !apply {
        return Ok(shown);
    }
    writable(&live, "Changing users")?;
    let (_, c) = main(id, db)?;
    for s in &statements {
        c.exec(&s.sql, &[])?;
    }
    Ok(shown)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlite_sources() {
        let n = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(simple_sqlite_source("SELECT * FROM users WHERE id > 1 ORDER BY id LIMIT 5", &n(&["id", "name"])).as_deref(), Some("users"));
        assert_eq!(simple_sqlite_source("select id, \"name\" from \"my t\"", &n(&["id", "name"])).as_deref(), Some("my t"));
        assert_eq!(simple_sqlite_source("select id, name as n from t", &n(&["id", "n"])), None);
        assert_eq!(simple_sqlite_source("select * from a join b on a.id = b.id", &n(&["id"])), None);
        assert_eq!(simple_sqlite_source("select count(*) from t", &n(&["count(*)"])), None);
    }

    #[test]
    fn risky_statements() {
        let list = vec!["DELETE FROM t".to_string(), "DELETE FROM t WHERE id = 1".to_string(), "SELECT 1".to_string()];
        let classes: Vec<Class> = list.iter().map(|s| classify(s)).collect();
        let dev = risks("dev", &classes, &list);
        assert_eq!(dev.len(), 1);
        assert_eq!(dev[0].reason, "DELETE without WHERE");
        let prod = risks("prod", &classes, &list);
        assert_eq!(prod.len(), 2);
        assert_eq!(prod[1].reason, "DELETE on a production connection");
    }

    #[test]
    fn sqlite_end_to_end() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("nx-sql-e2e-{}", std::process::id()));
        let _ = crate::os::fs::create_dir_all(&dir);
        // the history goes to this folder, never to the user's data
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let file = dir.join("t.db").to_string_lossy().into_owned();
        let rec = records::normalize(&records::ConnInput { kind: "sqlite".into(), file: file.clone(), ..Default::default() }, None, &[]).unwrap();
        connect(&rec, &Opening::default()).unwrap();
        assert_eq!(status(&rec.id).state, "connected");
        let mut lines = Vec::new();
        let req = ExecReq { tab: "t1".into(), statements: vec!["CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT, n REAL)".into(), "INSERT INTO t (name, n) VALUES ('a', 1.5), ('b', 2), ('c', NULL)".into(), "SELECT * FROM t ORDER BY id".into()], max_rows: 2, autocommit: true, editable: true, stop_on_error: true, ..Default::default() };
        let r = execute(&rec.id, &req, &mut |l| lines.push(l));
        assert!(r.is_ok());
        assert_eq!(lines.len(), 3);
        assert!(lines.iter().all(|l| l.ok), "{:?}", lines.iter().map(|l| l.error.clone()).collect::<Vec<_>>());
        assert_eq!(lines[1].sets[0].affected, Some(3));
        let last = &lines[2];
        assert_eq!(last.sets[0].rows.len(), 2);
        assert!(last.sets[0].more);
        assert_eq!(last.sets[0].columns.as_ref().unwrap()[0].cat, Cat::Num);
        let edit = last.edit.clone().expect("editable");
        assert_eq!(edit.key, vec!["id".to_string()]);
        let (rows, more, _) = fetch_more(&rec.id, "t1", last.cursor.as_deref().unwrap(), 10).unwrap();
        assert_eq!((rows.len(), more), (1, false));
        // a destructive statement asks first
        let del = ExecReq { tab: "t1".into(), statements: vec!["DELETE FROM t".into()], max_rows: 10, autocommit: true, ..Default::default() };
        assert!(matches!(execute(&rec.id, &del, &mut |_| {}), Err(ExecError::Confirm(_))));
        // transactions stay open until commit / rollback
        let tx = ExecReq { tab: "t1".into(), statements: vec!["UPDATE t SET n = 9 WHERE id = 1".into()], max_rows: 10, autocommit: false, ..Default::default() };
        assert_eq!(execute(&rec.id, &tx, &mut |_| {}).ok().map(|r| r.0), Some(true));
        transaction(&rec.id, "t1", false).unwrap();
        let ctx = Ctx { name: Some("t".into()), ..Default::default() };
        let data = table_data(&rec.id, &ctx, "", &[OrderBy { column: "id".into(), desc: false }], 2, 0).unwrap();
        assert_eq!((data.rows.len(), data.more, data.key.clone()), (2, true, Some(vec!["id".to_string()])));
        assert_eq!(data.rows[0][2], Value::Float(1.5));
        assert_eq!(table_count(&rec.id, &ctx, "n IS NOT NULL").unwrap(), 2);
        let changes = vec![Change::Update { key: vec![("id".into(), Value::Int(1))], set: vec![("name".into(), Value::Text("z".into()))] }, Change::Insert { values: vec![("name".into(), Value::Text("d".into()))] }, Change::Delete { key: vec![("id".into(), Value::Int(3))] }];
        assert_eq!(apply_edits(&rec.id, &ctx, &changes).unwrap(), 3);
        // a change that finds no row is refused, and nothing is saved
        let stale = vec![Change::Update { key: vec![("id".into(), Value::Int(99))], set: vec![("name".into(), Value::Text("x".into()))] }];
        assert_eq!(apply_edits(&rec.id, &ctx, &stale).unwrap_err().status, 409);
        let mut spec = table(&rec.id, &ctx).unwrap();
        for c in spec.columns.iter_mut() {
            c.orig = Some(c.name.clone());
        }
        spec.columns.push(ColumnInfo { name: "extra".into(), type_: "TEXT".into(), nullable: true, ..Default::default() });
        let (shown, name) = alter_table(&rec.id, &Ctx::default(), Some("t"), &spec, true).unwrap();
        assert_eq!(name, "t");
        assert!(shown[0].contains("ADD COLUMN"), "{shown:?}");
        let objs = objects(&rec.id, &Ctx::default()).unwrap();
        assert_eq!(objs.tables.unwrap().len(), 1);
        let out = dir.join("t.csv");
        let n = transfer::export(&rec.id, None, &transfer::Source { table: Some(ctx.clone()), ..Default::default() }, &transfer::ExportOpts { format: "csv".into(), header: true, delimiter: ",".into(), ..Default::default() }, &out, &AtomicBool::new(false), &mut |_| {}).unwrap();
        assert_eq!(n, 3);
        let csv = crate::os::fs::read_to_string(&out).unwrap();
        assert!(csv.starts_with("id,name,n,extra\r\n1,z,1.5,"), "{csv}");
        let back = transfer::import_csv(&rec.id, &out, &transfer::ImportReq { table: "t".into(), delimiter: ',', header: true, mapping: vec![("name".into(), 1)], empty_as_null: true, ..Default::default() }, &mut |_| {}).unwrap();
        assert_eq!(back, 3);
        for format in ["json", "sql", "xlsx"] {
            let f = dir.join(format!("t.{format}"));
            assert_eq!(transfer::export(&rec.id, None, &transfer::Source { sql: Some("SELECT * FROM t".into()), ..Default::default() }, &transfer::ExportOpts { format: format.into(), ..Default::default() }, &f, &AtomicBool::new(false), &mut |_| {}).unwrap(), 6);
        }
        let plan = explain(&rec.id, None, "SELECT * FROM t WHERE id = 1", false).unwrap();
        assert!(!plan.rows.is_empty());
        assert!(!records::history_list(&rec.id).is_empty());
        let job = dump::start(&rec.id, &dump::DumpReq { action: "backup".into(), file: dir.join("b.sql").to_string_lossy().into_owned(), format: "sql".into(), ..Default::default() }).unwrap();
        for _ in 0..100 {
            if dump::list().iter().any(|j| j.id == job && j.state != "running") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let j = dump::list().into_iter().find(|j| j.id == job).unwrap();
        assert_eq!(j.state, "done", "{}", j.log);
        close_tab(&rec.id, "t1");
        disconnect(&rec.id);
        assert_eq!(status(&rec.id).state, "off");
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    /// Live check of auto-reconnect against the shared test PostgreSQL (NX_SQL_LIVE_PG=127.0.0.1:55432): the backends
    /// of this test are ended with pg_terminate_backend from psql, and the next use must work again.
    #[test]
    fn sql_live_reconnect_postgres() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(addr) = std::env::var("NX_SQL_LIVE_PG") else { return };
        let (host, port) = addr.split_once(':').unwrap_or((addr.as_str(), "5432"));
        let dir = std::env::temp_dir().join(format!("nx-sql-live-{}", std::process::id()));
        let _ = crate::os::fs::create_dir_all(&dir);
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let kill = |pid: i64| {
            let out = crate::os::process::Command::new("psql").args(["-h", host, "-p", port, "-U", "nx", "-d", "postgres", "-Atc", &format!("SELECT pg_terminate_backend({pid})")]).output().unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "t", "{}", String::from_utf8_lossy(&out.stderr));
            std::thread::sleep(Duration::from_millis(300));
        };
        let events = Arc::new(Mutex::new(Vec::new()));
        let e2 = events.clone();
        on_event(move |e| lock(&e2).push(e));
        let rec = records::normalize(&records::ConnInput { kind: "postgres".into(), host: host.into(), port: port.into(), user: "nx".into(), database: "postgres".into(), name: "c live".into(), ..Default::default() }, None, &[]).unwrap();
        connect(&rec, &Opening::default()).unwrap();
        // the main client: killed, the next navigator read works again
        let (_, c) = main(&rec.id, None).unwrap();
        let pid = c.id().unwrap();
        kill(pid);
        let dbs = databases(&rec.id).expect("reconnected read");
        assert!(dbs.iter().any(|d| d.name == "postgres"));
        let (_, c2) = main(&rec.id, None).unwrap();
        assert_ne!(c2.id(), Some(pid));
        assert!(lock(&events).iter().any(|e| *e == Event::Reconnected { id: rec.id.clone() }));
        // an editor tab without a transaction: the next run works and says so
        let run = |sql: &str, auto: bool| {
            let mut lines = Vec::new();
            let req = ExecReq { tab: "live".into(), statements: vec![sql.into()], max_rows: 10, autocommit: auto, stop_on_error: true, ..Default::default() };
            let r = execute(&rec.id, &req, &mut |l| lines.push(l));
            assert!(r.is_ok());
            lines.remove(0)
        };
        let l = run("SELECT pg_backend_pid()", true);
        let tab_pid = l.sets[0].rows[0][0].full_text().parse::<i64>().unwrap();
        kill(tab_pid);
        let l = run("SELECT 1", true);
        assert!(l.ok, "{:?}", l.error);
        assert!(l.notices.iter().any(|n| n.contains("lost")), "{:?}", l.notices);
        // with an open transaction: told that it is gone, then a fresh connection
        let l = run("SELECT pg_backend_pid()", false);
        assert!(l.tx);
        let tab_pid = l.sets[0].rows[0][0].full_text().parse::<i64>().unwrap();
        kill(tab_pid);
        let l = run("SELECT 1", false);
        assert!(!l.ok);
        assert!(l.error.as_ref().unwrap().message.contains("open transaction"), "{:?}", l.error);
        let l = run("SELECT 2", true);
        assert!(l.ok, "{:?}", l.error);
        // the keep-alive ping finds a killed idle main client and opens it again
        let (_, c3) = main(&rec.id, None).unwrap();
        kill(c3.id().unwrap());
        lock(&events).clear();
        sweep();
        std::thread::sleep(Duration::from_millis(1500));
        assert!(lock(&events).iter().any(|e| *e == Event::Reconnected { id: rec.id.clone() }) || main(&rec.id, None).unwrap().1.id() != c3.id());
        // read-only: every write path is refused
        let mut ro = rec.clone();
        ro.read_only = true;
        update_record(&ro);
        assert_eq!(ensure_writable(&rec.id, "Importing").unwrap_err().status, 403);
        let ctx = Ctx { db: Some("postgres".into()), schema: Some("public".into()), name: Some("nope".into()), ..Default::default() };
        assert_eq!(apply_edits(&rec.id, &ctx, &[Change::Delete { key: vec![("id".into(), Value::Int(1))] }]).unwrap_err().status, 403);
        assert_eq!(object_action(&rec.id, "truncate", "table", &ctx, true).unwrap_err().status, 403);
        assert!(matches!(execute(&rec.id, &ExecReq { tab: "live".into(), statements: vec!["DELETE FROM nope WHERE id = 1".into()], max_rows: 1, autocommit: true, ..Default::default() }, &mut |_| {}), Err(ExecError::Failed(e)) if e.status == 403));
        close_tab(&rec.id, "live");
        disconnect(&rec.id);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }

    /// The same for MariaDB / MySQL (NX_SQL_LIVE_MY=127.0.0.1:53306, user nx / nx): the session is ended with KILL.
    #[test]
    fn sql_live_reconnect_mysql() {
        let _data = crate::views::publish::kit::engine::DATA_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(addr) = std::env::var("NX_SQL_LIVE_MY") else { return };
        let (host, port) = addr.split_once(':').unwrap_or((addr.as_str(), "3306"));
        let dir = std::env::temp_dir().join(format!("nx-sql-live-my-{}", std::process::id()));
        let _ = crate::os::fs::create_dir_all(&dir);
        std::env::set_var("NEXIMUS_DATA", dir.join("state.json"));
        let rec = records::normalize(&records::ConnInput { kind: "mysql".into(), host: host.into(), port: port.into(), user: "nx".into(), database: "shop".into(), name: "c live my".into(), ..Default::default() }, None, &[]).unwrap();
        connect(&rec, &Opening { password: "nx".into(), ..Default::default() }).unwrap();
        let (_, c) = main(&rec.id, None).unwrap();
        let pid = c.id().unwrap();
        let killer = temp(&rec.id, None).unwrap();
        killer.exec(&format!("KILL {pid}"), &[]).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let dbs = databases(&rec.id).expect("reconnected read");
        assert!(dbs.iter().any(|d| d.name == "shop"));
        assert_ne!(main(&rec.id, None).unwrap().1.id(), Some(pid));
        killer.close();
        disconnect(&rec.id);
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
