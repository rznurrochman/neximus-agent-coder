//! Database clients behind one small interface (legacy/server/sql/drivers.js), so the rest of the SQL menu does
//! not care which database it talks to. Each client is a connection owned by a thread of its own; the `Client`
//! handle sends it work and waits for the answer, one statement at a time:
//!
//!   let c = client::open(&cfg)?;          cfg: kind, host, port, user, password, database, file, ssl, read-only
//!   c.exec(sql, &params)                  a buffered statement -> QResult
//!   let r = c.run(sql, full)              a statement read in pieces
//!       r.read(max) -> Ev::Columns | Ev::Rows | Ev::End { affected } | Ev::Done   (or the statement's error)
//!       r.close()                         abandons what is left (cancelling the statement when it still runs)
//!       r.notices                         what the server printed (NOTICE)
//!   c.cancel()                            stops the statement that runs now (from any thread)
//!
//! A database gets a driver (drv_mysql, drv_postgres, drv_sqlite, drv_mssql, drv_duckdb, drv_clickhouse, drv_libsql)
//! by implementing `Driver`; CockroachDB and TiDB use the PostgreSQL and MySQL drivers.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Everything a client needs to connect. A tunnel replaces host and port by its local end.
#[derive(Debug, Clone, Default)]
pub struct Cfg {
    pub kind: Option<Kind>,
    pub file: String,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub password: String,
    pub database: Option<String>,
    /// off | require (encrypt, do not check the certificate) | verify (check the certificate and the host name)
    pub ssl: String,
    /// PEM file of the certificate authority to trust (ssl verify), "" for the system's
    pub ca_file: String,
    /// PEM client certificate and its key, for servers that ask for one ("" for none)
    pub cert_file: String,
    pub key_file: String,
    pub read_only: bool,
}

impl Cfg {
    pub fn kind(&self) -> Kind {
        self.kind.unwrap_or(Kind::Mysql)
    }
    fn place(&self) -> String {
        if self.kind().is_file() {
            self.file.clone()
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

/// One event of a statement read in pieces.
#[derive(Debug, Clone)]
pub enum Ev {
    /// a result set starts
    Columns(Vec<Col>),
    /// rows of the current set
    Rows(Vec<Vec<Value>>),
    /// a result set (or a statement without rows) ended
    End { affected: Option<u64>, insert_id: Option<String>, command: Option<String>, info: String },
    /// the statement is done
    Done,
}

/// What a driver hands its sink, one at a time (rows one by one).
#[derive(Debug, Clone)]
pub enum Push {
    Columns(Vec<Col>),
    Row(Vec<Value>),
    End { affected: Option<u64>, insert_id: Option<String>, command: Option<String>, info: String },
    Notice(String),
}

/// Stops the statement a connection is running, from another thread.
pub type Canceller = Arc<dyn Fn() -> Res<()> + Send + Sync>;

/// A connection to one database. It lives on the thread of its client and is only called from there.
pub trait Driver: Send {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult>;
    /// Runs `sql` and hands every event to `sink`; the sink returns false to stop reading (what is left is
    /// abandoned). full: nothing is cut (exports).
    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()>;
    fn in_transaction(&mut self) -> bool;
    /// the connection was lost
    fn is_dead(&mut self) -> bool;
    fn version(&self) -> String;
    /// the session id the server knows the connection by (MySQL thread id, PostgreSQL backend pid)
    fn id(&self) -> Option<i64>;
    fn mariadb(&self) -> bool {
        false
    }
    fn canceller(&self) -> Canceller;
    /// messages the server printed (PostgreSQL NOTICE)
    fn take_notices(&mut self) -> Vec<String> {
        Vec::new()
    }
}

type Job = Box<dyn FnOnce(&mut dyn Driver) + Send>;

struct Shared {
    dead: AtomicBool,
    version: String,
    id: Option<i64>,
    mariadb: bool,
    canceller: Canceller,
    /// a run is open on the connection (its reader was not closed yet)
    busy: Mutex<Option<Arc<AtomicBool>>>,
}

/// A handle on a connection and its thread. Cloning gives another handle on the same connection; the connection
/// closes when the last handle is dropped.
#[derive(Clone)]
pub struct Client {
    tx: Sender<Job>,
    shared: Arc<Shared>,
    pub kind: Kind,
    /// the database the connection was opened on
    pub database: Option<String>,
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Opens a connection: the driver connects on a thread of its own, which then serves the client.
pub fn open(cfg: &Cfg) -> Res<Client> {
    let kind = cfg.kind.ok_or_else(|| SqlError::bad("Choose a database type."))?;
    type Ready = Res<(String, Option<i64>, bool, Canceller)>;
    let (ready_tx, ready_rx) = mpsc::channel::<Ready>();
    let (tx, rx) = mpsc::channel::<Job>();
    let cfg2 = cfg.clone();
    std::thread::Builder::new()
        .name(format!("sql-{}", kind.as_str()))
        .spawn(move || {
            // (the Android app: a file database is the server's, opened there)
            let driver: Res<Box<dyn Driver>> = if super::drv_remote::wanted(&cfg2) { super::drv_remote::connect(&cfg2) } else { match kind {
                Kind::Mysql | Kind::Tidb => super::drv_mysql::connect(&cfg2),
                Kind::Postgres | Kind::Cockroach => super::drv_postgres::connect(&cfg2),
                Kind::Sqlite => super::drv_sqlite::connect(&cfg2),
                Kind::Mssql => super::drv_mssql::connect(&cfg2),
                Kind::Duckdb => super::drv_duckdb::connect(&cfg2),
                Kind::Clickhouse => super::drv_clickhouse::connect(&cfg2),
                Kind::Libsql => super::drv_libsql::connect(&cfg2),
            } };
            let mut driver = match driver {
                Ok(d) => d,
                Err(e) => {
                    let _ = ready_tx.send(Err(connect_error(e, &cfg2)));
                    return;
                }
            };
            if ready_tx.send(Ok((driver.version(), driver.id(), driver.mariadb(), driver.canceller()))).is_err() {
                return; // the caller gave up (timeout)
            }
            while let Ok(job) = rx.recv() {
                job(driver.as_mut());
            }
        })
        .map_err(|e| SqlError::new(500, format!("Cannot start a thread: {e}")))?;
    let (version, id, mariadb, canceller) = match ready_rx.recv_timeout(CONNECT_TIMEOUT) {
        Ok(r) => r?,
        Err(_) => return Err(SqlError::new(504, format!("Connecting to {} timed out.", if kind.is_file() { cfg.file.clone() } else { cfg.host.clone() }))),
    };
    Ok(Client {
        tx,
        shared: Arc::new(Shared { dead: AtomicBool::new(false), version, id, mariadb, canceller, busy: Mutex::new(None) }),
        kind,
        database: cfg.database.clone(),
    })
}

/// Kept only until dump.rs (the backup port) stops naming it: SQL Server has a driver now (drv_mssql).
pub const MSSQL_MISSING: &str = "SQL Server has no dump tools to run here: choose the native backup (it writes an SQL script through the connection).";

/// What a driver that is not written yet answers.
pub fn missing(kind: Kind) -> SqlError {
    SqlError::new(501, format!("{} is not available in this build of Neximus yet.", kind.label()))
}

// ---------- TLS ----------

/// The connection is encrypted (ssl "require" or "verify"; "off" and "" are plain).
pub fn tls_on(cfg: &Cfg) -> bool {
    cfg.ssl == "require" || cfg.ssl == "verify"
}

fn read_pem(path: &str, what: &str) -> Res<Vec<u8>> {
    crate::os::fs::read(path).map_err(|e| SqlError::bad(format!("Cannot read the {what} file {path}: {e}")))
}

/// The client certificate of cfg (cert_file + key_file, PEM), None when there is none.
pub fn tls_identity(cfg: &Cfg) -> Res<Option<native_tls::Identity>> {
    match (cfg.cert_file.is_empty(), cfg.key_file.is_empty()) {
        (true, true) => return Ok(None),
        (false, false) => {}
        _ => return Err(SqlError::bad("Give both the client certificate and its key (or neither).")),
    }
    let cert = read_pem(&cfg.cert_file, "client certificate")?;
    let key = read_pem(&cfg.key_file, "client key")?;
    if !key.starts_with(b"-----BEGIN PRIVATE KEY-----") {
        return Err(SqlError::bad(format!(
            "The client key {} must be an unencrypted PKCS#8 PEM key (BEGIN PRIVATE KEY). Convert it with: openssl pkcs8 -topk8 -nocrypt -in {} -out key-pkcs8.pem",
            cfg.key_file, cfg.key_file
        )));
    }
    native_tls::Identity::from_pkcs8(&cert, &key).map(Some).map_err(|e| SqlError::bad(format!("The client certificate or key cannot be used: {e}")))
}

/// The TLS of a connection as a native-tls connector: "require" encrypts and accepts any certificate, "verify"
/// checks the chain (against cfg.ca_file when it is set, else the system's roots) and the host name; the client
/// certificate is sent when cfg has one. Used by PostgreSQL (postgres-native-tls) and the HTTP engines.
pub fn tls_connector(cfg: &Cfg) -> Res<native_tls::TlsConnector> {
    let mut b = native_tls::TlsConnector::builder();
    if cfg.ssl == "verify" {
        if !cfg.ca_file.is_empty() {
            let pem = read_pem(&cfg.ca_file, "CA")?;
            let certs = native_tls::Certificate::stack_from_pem(&pem).map_err(|e| SqlError::bad(format!("The CA file {} is not a PEM certificate: {e}", cfg.ca_file)))?;
            if certs.is_empty() {
                return Err(SqlError::bad(format!("The CA file {} holds no certificate.", cfg.ca_file)));
            }
            for c in certs {
                b.add_root_certificate(c);
            }
        }
    } else {
        b.danger_accept_invalid_certs(true);
        b.danger_accept_invalid_hostnames(true);
    }
    if let Some(id) = tls_identity(cfg)? {
        b.identity(id);
    }
    b.build().map_err(|e| SqlError::new(500, format!("Cannot set up TLS: {e}")))
}

/// The database's own words for a failed login or an unreachable server.
pub fn connect_error(e: SqlError, cfg: &Cfg) -> SqlError {
    if e.status == 401 || e.status == 501 || e.status == 504 {
        return e;
    }
    let msg = e.message.clone();
    let lower = msg.to_lowercase();
    let login = ["access denied", "password authentication failed", "login failed", "28p01", "no password supplied", "password is required"].iter().any(|w| lower.contains(w));
    let place = cfg.place();
    if login {
        SqlError::new(401, format!("Login failed on {place}: {msg}"))
    } else if lower.starts_with("cannot connect") || lower.starts_with("cannot open") {
        SqlError::new(502, msg)
    } else {
        SqlError::new(502, format!("Cannot connect to {place}: {msg}"))
    }
}

impl Client {
    pub fn version(&self) -> String {
        self.shared.version.clone()
    }
    pub fn id(&self) -> Option<i64> {
        self.shared.id
    }
    pub fn is_mariadb(&self) -> bool {
        self.shared.mariadb
    }
    pub fn dead(&self) -> bool {
        self.shared.dead.load(Ordering::SeqCst)
    }
    /// Two handles of one connection.
    pub fn same(&self, other: &Client) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    /// Runs `f` with the driver on its thread and waits for the result.
    fn call<T: Send + 'static>(&self, f: impl FnOnce(&mut dyn Driver) -> T + Send + 'static) -> Res<T> {
        if self.dead() {
            return Err(lost());
        }
        let (tx, rx) = mpsc::channel();
        let shared = self.shared.clone();
        let job: Job = Box::new(move |d: &mut dyn Driver| {
            let out = f(d);
            if d.is_dead() {
                shared.dead.store(true, Ordering::SeqCst);
            }
            let _ = tx.send(out);
        });
        self.tx.send(job).map_err(|_| self.mark_lost())?;
        rx.recv().map_err(|_| self.mark_lost())
    }

    fn mark_lost(&self) -> SqlError {
        self.shared.dead.store(true, Ordering::SeqCst);
        lost()
    }

    /// A buffered statement.
    pub fn exec(&self, sql: &str, params: &[Value]) -> Res<QResult> {
        let sql = sql.to_string();
        let params = params.to_vec();
        self.call(move |d| d.exec(&sql, &params))?
    }

    pub fn in_transaction(&self) -> bool {
        self.call(|d| d.in_transaction()).unwrap_or(false)
    }

    /// Stops the statement that runs now.
    pub fn cancel(&self) -> Res<()> {
        (self.shared.canceller)()
    }

    /// A statement read in pieces. Close the reader (or read it to the end) before the next statement on this
    /// client: the connection is busy until then.
    pub fn run(&self, sql: &str, full: bool) -> Res<Reader> {
        if self.dead() {
            return Err(lost());
        }
        // events wait here while nobody reads: the driver pauses when it is full
        let (ev_tx, ev_rx) = mpsc::sync_channel::<Res<Push>>(4000);
        let (done_tx, done_rx) = mpsc::channel::<Res<()>>();
        let stop = Arc::new(AtomicBool::new(false));
        *self.shared.busy.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop.clone());
        let sql2 = sql.to_string();
        let stop2 = stop.clone();
        let shared = self.shared.clone();
        let job: Job = Box::new(move |d: &mut dyn Driver| {
            let result = run_job(d, &sql2, full, &ev_tx, &stop2);
            if d.is_dead() {
                shared.dead.store(true, Ordering::SeqCst);
            }
            *shared.busy.lock().unwrap_or_else(|e| e.into_inner()) = None;
            drop(ev_tx);
            let _ = done_tx.send(result);
        });
        self.tx.send(job).map_err(|_| self.mark_lost())?;
        Ok(Reader { rx: Some(ev_rx), done: Some(done_rx), stop, canceller: self.shared.canceller.clone(), peek: None, finished: false, notices: Vec::new(), set_open: false })
    }

    /// Ends the connection: what runs is stopped; the thread ends once the last handle is dropped.
    pub fn close(&self) {
        if let Some(stop) = self.shared.busy.lock().unwrap_or_else(|e| e.into_inner()).take() {
            stop.store(true, Ordering::SeqCst);
            let c = self.shared.canceller.clone();
            std::thread::spawn(move || {
                let _ = c();
            });
        }
        self.shared.dead.store(true, Ordering::SeqCst);
    }
}

fn lost() -> SqlError {
    SqlError::new(502, "The connection to the database was lost.")
}

fn run_job(d: &mut dyn Driver, sql: &str, full: bool, tx: &SyncSender<Res<Push>>, stop: &AtomicBool) -> Res<()> {
    let mut sink = |p: Push| -> bool {
        if stop.load(Ordering::SeqCst) {
            return false;
        }
        tx.send(Ok(p)).is_ok()
    };
    let r = d.run(sql, full, &mut sink);
    for n in d.take_notices() {
        if tx.try_send(Ok(Push::Notice(n))).is_err() {
            break;
        }
    }
    if stop.load(Ordering::SeqCst) {
        return Ok(()); // abandoned: what it said after that does not matter
    }
    r
}

impl Conn for Client {
    fn exec(&self, sql: &str, params: &[Value]) -> Res<QResult> {
        Client::exec(self, sql, params)
    }
    fn mariadb(&self) -> bool {
        self.is_mariadb()
    }
}

/// A statement read in pieces (see `Client::run`).
pub struct Reader {
    rx: Option<Receiver<Res<Push>>>,
    done: Option<Receiver<Res<()>>>,
    stop: Arc<AtomicBool>,
    canceller: Canceller,
    peek: Option<Push>,
    finished: bool,
    /// a result set was started and has not ended yet
    set_open: bool,
    pub notices: Vec<String>,
}

impl Reader {
    fn next_push(&mut self) -> Res<Option<Push>> {
        if let Some(p) = self.peek.take() {
            return Ok(Some(p));
        }
        loop {
            let Some(rx) = &self.rx else { return Ok(None) };
            match rx.recv() {
                Ok(Ok(Push::Notice(n))) => self.notices.push(n),
                Ok(Ok(p)) => return Ok(Some(p)),
                Ok(Err(e)) => return Err(e),
                Err(_) => {
                    // the statement is over: did it fail?
                    self.rx = None;
                    let result = self.done.take().map(|d| d.recv().unwrap_or(Ok(()))).unwrap_or(Ok(()));
                    result?;
                    return Ok(None);
                }
            }
        }
    }

    /// The next event: the columns of a set, up to `max` rows, the end of a set, or Done.
    pub fn read(&mut self, max: usize) -> Res<Ev> {
        if self.finished {
            return Ok(Ev::Done);
        }
        let first = match self.next_push() {
            Ok(p) => p,
            Err(e) => {
                self.finished = true;
                return Err(e);
            }
        };
        match first {
            None => {
                self.finished = true;
                if self.set_open {
                    // a driver that stopped without closing its last set
                    self.set_open = false;
                    return Ok(Ev::End { affected: None, insert_id: None, command: None, info: String::new() });
                }
                Ok(Ev::Done)
            }
            Some(Push::Columns(c)) => {
                self.set_open = true;
                Ok(Ev::Columns(c))
            }
            Some(Push::End { affected, insert_id, command, info }) => {
                self.set_open = false;
                Ok(Ev::End { affected, insert_id, command, info })
            }
            Some(Push::Notice(n)) => {
                self.notices.push(n);
                self.read(max)
            }
            Some(Push::Row(r)) => {
                let mut rows = vec![r];
                let max = max.max(1);
                // what is already there, without waiting for more
                while rows.len() < max {
                    let Some(rx) = &self.rx else { break };
                    match rx.try_recv() {
                        Ok(Ok(Push::Row(r))) => rows.push(r),
                        Ok(Ok(Push::Notice(n))) => self.notices.push(n),
                        Ok(Ok(p)) => {
                            self.peek = Some(p);
                            break;
                        }
                        Ok(Err(e)) => {
                            self.finished = true;
                            return Err(e);
                        }
                        Err(_) => break,
                    }
                }
                Ok(Ev::Rows(rows))
            }
        }
    }

    pub fn ended(&self) -> bool {
        self.finished
    }

    /// Abandons the rest. The statement is cancelled when it still runs.
    pub fn close(&mut self) {
        if self.rx.is_none() && self.done.is_none() {
            self.finished = true;
            return;
        }
        self.finished = true;
        self.stop.store(true, Ordering::SeqCst);
        let still_running = self.done.as_ref().map(|d| matches!(d.try_recv(), Err(mpsc::TryRecvError::Empty))).unwrap_or(false);
        if still_running {
            // before the next statement can start on this connection: a late cancel would stop that one
            let _ = (self.canceller)();
        }
        // let the driver go: drop what waits, and wait (a little) until it has stopped
        self.rx = None;
        self.peek = None;
        if let Some(done) = self.done.take() {
            let until = Instant::now() + Duration::from_secs(15);
            loop {
                match done.recv_timeout(Duration::from_millis(200)) {
                    Ok(_) | Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) if Instant::now() > until => break,
                    Err(RecvTimeoutError::Timeout) => {}
                }
            }
        }
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.close();
    }
}

/// A result set of a statement.
#[derive(Debug, Clone, Default)]
pub struct ResultSet {
    /// None: a statement without rows (INSERT, CREATE...)
    pub columns: Option<Vec<Col>>,
    pub rows: Vec<Vec<Value>>,
    /// more rows can be fetched
    pub more: bool,
    pub affected: Option<u64>,
    pub command: Option<String>,
    pub insert_id: Option<String>,
    pub info: String,
}

/// Reads sets until the statement is done, or until a set holds `max_rows` rows (the reader then stays open).
/// in_set: continue the rows of a set that was left open. Returns the sets and whether the reader is still open.
pub fn read_sets(reader: &mut Reader, max_rows: usize, in_set: bool) -> Res<(Vec<ResultSet>, bool)> {
    let mut sets: Vec<ResultSet> = Vec::new();
    let mut current: Option<usize> = None;
    if in_set {
        sets.push(ResultSet::default());
        current = Some(0);
    }
    loop {
        if let Some(i) = current {
            if sets[i].rows.len() >= max_rows {
                sets[i].more = true;
                return Ok((sets, true));
            }
        }
        let want = current.map(|i| max_rows - sets[i].rows.len()).unwrap_or(max_rows);
        match reader.read(want)? {
            Ev::Columns(c) => {
                sets.push(ResultSet { columns: Some(c), ..Default::default() });
                current = Some(sets.len() - 1);
            }
            Ev::Rows(rows) => {
                if let Some(i) = current {
                    sets[i].rows.extend(rows);
                }
            }
            Ev::End { affected, insert_id, command, info } => match current.take() {
                Some(i) => {
                    sets[i].more = false;
                    if sets[i].command.is_none() {
                        sets[i].command = command;
                    }
                }
                None => sets.push(ResultSet { columns: None, affected, insert_id, command, info, ..Default::default() }),
            },
            Ev::Done => return Ok((sets, false)),
        }
    }
}

/// A buffered result from a driver's run: the last set with columns, else the last one (what exec returns for a
/// text with several statements).
pub fn buffer_run(d: &mut dyn Driver, sql: &str) -> Res<QResult> {
    let mut sets: Vec<QResult> = Vec::new();
    let mut open = false;
    let mut sink = |p: Push| {
        match p {
            Push::Columns(c) => {
                sets.push(QResult { columns: c, ..Default::default() });
                open = true;
            }
            Push::Row(r) => {
                if let Some(s) = sets.last_mut() {
                    s.rows.push(r);
                }
            }
            Push::End { affected, insert_id, command, .. } => {
                if open {
                    open = false;
                    if let Some(s) = sets.last_mut() {
                        s.command = command;
                    }
                } else {
                    sets.push(QResult { affected, insert_id, command, ..Default::default() });
                }
            }
            Push::Notice(_) => {}
        }
        true
    };
    d.run(sql, false, &mut sink)?;
    let pick = sets.iter().rposition(|s| !s.columns.is_empty()).or(if sets.is_empty() { None } else { Some(sets.len() - 1) });
    Ok(pick.map(|i| sets.swap_remove(i)).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(kind: Kind, port: u16, user: &str, password: &str, db: &str) -> Cfg {
        Cfg { kind: Some(kind), host: "127.0.0.1".into(), port, user: user.into(), password: password.into(), database: Some(db.into()), ssl: "off".into(), ..Default::default() }
    }

    /// Statements, parameters, streaming, transactions and cancel on one live server (e_* tables only).
    fn round_trip(c: &Client, kind: Kind) {
        let d = super::super::dialect::dialect(kind);
        let _ = c.exec("DROP TABLE IF EXISTS e_live", &[]);
        c.exec("CREATE TABLE e_live (id INT PRIMARY KEY, name VARCHAR(20), price DECIMAL(10,2), flag BOOLEAN, n BIGINT)", &[]).unwrap();
        let ins = format!("INSERT INTO e_live (id, name, price) VALUES ({}, {}, {})", d.ph(1), d.ph(2), d.ph(3));
        for i in 1..=3 {
            let r = c.exec(&ins, &[Value::Int(i), Value::Text(format!("n'{i}")), Value::Text("9.90".into())]).unwrap();
            assert_eq!(r.affected, Some(1));
        }
        let r = c.exec(&format!("SELECT id, name, price FROM e_live WHERE id >= {} ORDER BY id", d.ph(1)), &[Value::Int(2)]).unwrap();
        assert_eq!(r.rows.len(), 2);
        assert_eq!(r.rows[0][1], Value::Text("n'2".into()));
        assert_eq!(r.text(0, 2), "9.90");
        // the grid's statements: an integer key, a boolean, a decimal, an integer and NULL as parameters
        let ctx = Ctx { db: Some("shop".into()), schema: (kind.family() == Kind::Postgres).then(|| "public".into()), name: Some("e_live".into()), ..Default::default() };
        let changes = [
            Change::Update { key: vec![("id".into(), Value::Int(3))], set: vec![("flag".into(), Value::Bool(true)), ("price".into(), Value::Text("1.50".into())), ("n".into(), Value::Int(-7)), ("name".into(), Value::Null)] },
            Change::Insert { values: vec![("id".into(), Value::Int(9)), ("flag".into(), Value::Bool(false)), ("n".into(), Value::Int(1))] },
            Change::Delete { key: vec![("id".into(), Value::Int(9))] },
        ];
        for e in super::super::common::edit_statements(d, &ctx, &changes).unwrap() {
            assert_eq!(c.exec(&e.sql, &e.params).unwrap().affected, Some(1), "{}", e.shown);
        }
        let r = c.exec(&format!("SELECT flag, price, n, name FROM e_live WHERE id = {}", d.ph(1)), &[Value::Int(3)]).unwrap();
        assert!(matches!(r.rows[0][0], Value::Bool(true) | Value::Int(1)), "{:?}", r.rows[0]);
        assert_eq!((r.text(0, 1).as_str(), r.rows[0][2].clone(), r.rows[0][3].clone()), ("1.50", Value::Int(-7), Value::Null));
        // two sets in one text, read in pieces
        let mut reader = c.run("SELECT count(*) FROM e_live; UPDATE e_live SET name = 'x' WHERE id = 1", false).unwrap();
        let (sets, open) = read_sets(&mut reader, 100, false).unwrap();
        assert!(!open);
        assert_eq!(sets.len(), 2);
        assert_eq!(sets[0].rows[0][0].full_text(), "3");
        assert_eq!(sets[1].affected, Some(1));
        drop(reader);
        // a transaction
        c.exec(d.begin(), &[]).unwrap();
        c.exec("DELETE FROM e_live", &[]).unwrap();
        assert!(c.in_transaction());
        c.exec(d.rollback(), &[]).unwrap();
        assert!(!c.in_transaction());
        assert_eq!(c.exec("SELECT count(*) FROM e_live", &[]).unwrap().text(0, 0), "3");
        // cancel a long statement; the connection goes on
        let sleep = if kind.family() == Kind::Postgres { "SELECT pg_sleep(20)" } else { "SELECT SLEEP(20)" };
        let c2 = c.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            c2.cancel().unwrap();
        });
        let started = Instant::now();
        let r = c.exec(sleep, &[]);
        t.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(10), "{r:?}");
        assert_eq!(c.exec("SELECT 1", &[]).unwrap().text(0, 0), "1");
        c.exec("DROP TABLE e_live", &[]).unwrap();
        assert!(c.id().is_some());
        if kind == Kind::Postgres {
            // identity, generated and plain columns tell apart (their "char" flags)
            let _ = c.exec("DROP TABLE IF EXISTS e_ident", &[]);
            c.exec("CREATE TABLE e_ident (id int GENERATED BY DEFAULT AS IDENTITY PRIMARY KEY, a int DEFAULT 5, g int GENERATED ALWAYS AS (a * 2) STORED)", &[]).unwrap();
            let t = d.table(c, &Ctx { schema: Some("public".into()), name: Some("e_ident".into()), ..Default::default() }).unwrap();
            c.exec("DROP TABLE e_ident", &[]).unwrap();
            assert!(t.columns[0].auto_increment && t.columns[0].generated.is_none());
            assert!(!t.columns[1].auto_increment && t.columns[1].generated.is_none());
            assert_eq!(t.columns[1].default, "5");
            assert!(!t.columns[2].auto_increment && t.columns[2].generated.as_deref() == Some("(a * 2)"));
        }
    }

    /// Run by hand: NX_E_LIVE=1 cargo test sql_live_engines -- --ignored --nocapture
    /// (PostgreSQL 127.0.0.1:55432 nx / shop, MariaDB 127.0.0.1:53306 nx/nx / shop; NX_E_TLS_CA: the CA of a
    /// PostgreSQL with ssl=on on 127.0.0.1:55433)
    #[test]
    #[ignore]
    fn sql_live_engines() {
        if std::env::var("NX_E_LIVE").is_err() {
            return;
        }
        let pg = open(&cfg(Kind::Postgres, 55432, "nx", "", "shop")).unwrap();
        eprintln!("postgres {}", pg.version());
        round_trip(&pg, Kind::Postgres);
        pg.close();
        let my = open(&cfg(Kind::Mysql, 53306, "nx", "nx", "shop")).unwrap();
        eprintln!("mysql {} mariadb={}", my.version(), my.is_mariadb());
        round_trip(&my, Kind::Mysql);
        my.close();
        // MariaDB 11.4+ makes a certificate of its own: require encrypts without checking it, verify refuses it
        let mut tls = cfg(Kind::Mysql, 53306, "nx", "nx", "shop");
        tls.ssl = "require".into();
        match open(&tls) {
            Ok(c) => {
                let r = c.exec("SHOW SESSION STATUS LIKE 'Ssl_cipher'", &[]).unwrap();
                eprintln!("mysql require: cipher {}", r.text(0, 1));
                assert!(!r.text(0, 1).is_empty());
                c.close();
                // with a client certificate (turned into PKCS#12 for the crate)
                if let Ok(ca) = std::env::var("NX_E_TLS_CA") {
                    let dir = std::path::Path::new(&ca).parent().unwrap().to_path_buf();
                    let mut cert = tls.clone();
                    cert.cert_file = dir.join("client.pem").display().to_string();
                    cert.key_file = dir.join("client.key").display().to_string();
                    // the shared server checks client certificates against its own CA: "unknown ca" shows ours was sent
                    match open(&cert) {
                        Ok(cc) => {
                            assert_eq!(cc.exec("SELECT 1", &[]).unwrap().text(0, 0), "1");
                            cc.close();
                            eprintln!("mysql client certificate: accepted");
                        }
                        Err(e) => {
                            eprintln!("mysql client certificate: sent, refused: {}", e.message);
                            assert!(e.message.contains("unknown ca"), "{}", e.message);
                        }
                    }
                }
                tls.ssl = "verify".into();
                let e = open(&tls).err().map(|e| e.message).unwrap_or_default();
                eprintln!("mysql verify without the CA: {e}");
                assert!(!e.is_empty());
            }
            Err(e) => eprintln!("mysql require: not available on this server: {}", e.message),
        }
        let Ok(ca) = std::env::var("NX_E_TLS_CA") else { return };
        let ssl = |mode: &str, ca: &str| {
            let mut c = cfg(Kind::Postgres, 55433, "nx", "", "postgres");
            c.ssl = mode.into();
            c.ca_file = ca.into();
            open(&c)
        };
        let in_tls = |c: &Client| c.exec("SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()", &[]).unwrap().rows[0][0].clone();
        let off = ssl("off", "").unwrap();
        assert_eq!(in_tls(&off), Value::Bool(false));
        off.close();
        let req = ssl("require", "").unwrap();
        assert_eq!(in_tls(&req), Value::Bool(true));
        // the cancel request goes through TLS too
        let c2 = req.clone();
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            c2.cancel().unwrap();
        });
        let started = Instant::now();
        assert!(req.exec("SELECT pg_sleep(20)", &[]).is_err());
        t.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        req.close();
        let ver = ssl("verify", &ca).unwrap();
        assert_eq!(in_tls(&ver), Value::Bool(true));
        ver.close();
        // a client certificate (PEM, PKCS#8 key) next to the CA file
        let dir = std::path::Path::new(&ca).parent().unwrap().to_path_buf();
        let mut cert = cfg(Kind::Postgres, 55433, "nx", "", "postgres");
        cert.ssl = "verify".into();
        cert.ca_file = ca.clone();
        cert.cert_file = dir.join("client.pem").display().to_string();
        cert.key_file = dir.join("client.key").display().to_string();
        let cc = open(&cert).unwrap();
        let sent = cc.exec("SELECT client_dn FROM pg_stat_ssl WHERE pid = pg_backend_pid()", &[]).unwrap().text(0, 0);
        eprintln!("client certificate: {sent}");
        assert!(sent.contains("nx"));
        cc.close();
        // verify without the CA: the self-signed chain is refused
        let e = ssl("verify", "").err().unwrap();
        eprintln!("verify without CA: {}", e.message);
        assert_eq!(e.status, 502);
        // a host name the certificate does not name is refused
        let mut wrong = cfg(Kind::Postgres, 55433, "nx", "", "postgres");
        wrong.host = "127.0.0.2".into();
        wrong.ssl = "verify".into();
        wrong.ca_file = ca.clone();
        assert!(open(&wrong).is_err());
        eprintln!("tls ok");
    }
}
