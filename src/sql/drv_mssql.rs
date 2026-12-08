//! SQL Server (tiberius, TDS 7.3) on one current-thread tokio runtime per connection; the connection thread of the
//! client drives it with block_on, so the rest of the app stays synchronous (legacy/server/sql/drivers.js used
//! tedious).
//!
//! - A text is split at its GO lines and every batch is sent as a SQL batch, so USE, SET, #temp tables and
//!   CREATE PROCEDURE behave as in SSMS. Result sets stream with back-pressure; a batch without a result set reports
//!   `SELECT @@ROWCOUNT` as its affected rows (tiberius does not hand out the DONE counts of a batch). A result set
//!   without rows that follows another set of the same batch is not shown (tiberius only streams rows).
//! - Statements with parameters run through sp_executesql (@p1, @p2...).
//! - Cancel: tiberius has no cancel that works from another thread, so the canceller only raises a flag; the
//!   connection thread checks it while it waits for the server (at least every 50 ms), drops what it was reading
//!   and sends the TDS Attention signal (`Client::cancel_query`), which stops the statement and keeps the connection
//!   and its session (a KILL from a second connection would end the whole session, temp tables and all).
//! - PRINT / low-severity RAISERROR messages are not shown: tiberius does not hand INFO tokens out.
//! - TLS: everything is encrypted unless ssl is "off" (then only the login is); the server certificate is trusted
//!   unless ssl is "verify" (then it is checked against cfg.ca_file, or the system's roots).
use super::client::{Canceller, Cfg, Driver, Push};
use super::*;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;
use tiberius::{AuthMethod, Client, ColumnData, ColumnType, Command, Config, EncryptionLevel};
use tokio::net::TcpStream;
use tokio_util::compat::{Compat, TokioAsyncWriteCompatExt};

type Tds = Client<Compat<TcpStream>>;

/// What the canceller and the connection thread share.
#[derive(Default)]
struct CancelState {
    /// a statement runs now
    running: AtomicBool,
    /// stop it
    requested: AtomicBool,
}

pub struct Mssql {
    rt: tokio::runtime::Runtime,
    client: Tds,
    version: String,
    spid: Option<i64>,
    dead: bool,
    cancel: Arc<CancelState>,
}

const DEFAULT_PORT: u16 = 1433;
const CANCELLED: &str = "The statement was cancelled.";

pub fn connect(cfg: &Cfg) -> Res<Box<dyn Driver>> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| SqlError::new(500, format!("Cannot start the SQL Server runtime: {e}")))?;
    let (host, instance) = match cfg.host.split_once('\\') {
        Some((h, i)) => (h.to_string(), Some(i.to_string())),
        None => (cfg.host.clone(), None),
    };
    // a named instance: the SQL Server Browser (UDP 1434) tells its port, unless another port was given
    let port = match &instance {
        Some(name) if cfg.port == 0 || cfg.port == DEFAULT_PORT => browse_port(&host, name)?,
        _ if cfg.port == 0 => DEFAULT_PORT,
        _ => cfg.port,
    };
    let config = config(cfg, &host, port);
    let mut client = rt.block_on(open(config, &host, port))?;
    let first = rt.block_on(async {
        let s = client.simple_query("SELECT CAST(SERVERPROPERTY('ProductVersion') AS nvarchar(50)), CAST(@@SPID AS bigint)").await?;
        s.into_row().await
    });
    let (version, spid) = match first.map_err(err)? {
        Some(row) => {
            let mut it = row.into_iter();
            let v = match it.next() {
                Some(ColumnData::String(Some(s))) => s.into_owned(),
                _ => String::new(),
            };
            let id = match it.next() {
                Some(ColumnData::I64(Some(i))) => Some(i),
                _ => None,
            };
            (v, id)
        }
        None => (String::new(), None),
    };
    Ok(Box::new(Mssql { rt, client, version, spid, dead: false, cancel: Arc::new(CancelState::default()) }))
}

/// The tiberius configuration of a connection.
fn config(cfg: &Cfg, host: &str, port: u16) -> Config {
    let mut c = Config::new();
    c.host(host);
    c.port(port);
    if let Some(db) = cfg.database.as_deref().filter(|d| !d.is_empty()) {
        c.database(db);
    }
    c.application_name("Neximus");
    c.authentication(AuthMethod::sql_server(&cfg.user, &cfg.password));
    if cfg.read_only {
        // ApplicationIntent=ReadOnly, as the Electron app (readOnlyIntent)
        c.readonly(true);
    }
    let tls = tls_plan(cfg);
    c.encryption(if tls.encrypt { EncryptionLevel::Required } else { EncryptionLevel::Off });
    // trust_cert and trust_cert_ca exclude each other (tiberius panics on both)
    match (&tls.trust, tls.ca_file.as_deref()) {
        (Trust::Any, _) => c.trust_cert(),
        (Trust::Verify, Some(ca)) => c.trust_cert_ca(ca),
        (Trust::Verify, None) => {}
    }
    if let Some((cert, key)) = tls.identity {
        c.client_certificate(cert, key);
    }
    c.handshake_timeout(Some(Duration::from_secs(15)));
    c
}

#[derive(Debug, PartialEq)]
enum Trust {
    /// any certificate (ssl off / require)
    Any,
    /// check it (ssl verify)
    Verify,
}

/// How TLS is set up for a connection (pure, for the tests).
#[derive(Debug, PartialEq)]
struct TlsPlan {
    encrypt: bool,
    trust: Trust,
    ca_file: Option<String>,
    identity: Option<(String, String)>,
}

fn tls_plan(cfg: &Cfg) -> TlsPlan {
    let mode = cfg.ssl.as_str();
    let verify = mode == "verify";
    TlsPlan {
        encrypt: mode == "require" || verify,
        trust: if verify { Trust::Verify } else { Trust::Any },
        ca_file: Some(cfg.ca_file.clone()).filter(|f| verify && !f.is_empty()),
        identity: (!cfg.cert_file.is_empty() && !cfg.key_file.is_empty()).then(|| (cfg.cert_file.clone(), cfg.key_file.clone())),
    }
}

/// TCP + TDS login; follows one redirect (Azure SQL sends the client on to another node).
async fn open(config: Config, host: &str, port: u16) -> Res<Tds> {
    let tcp = tcp(host, port).await?;
    match Client::connect(config.clone(), tcp.compat_write()).await {
        Ok(c) => Ok(c),
        Err(tiberius::error::Error::Routing { host, port }) => {
            let mut config = config;
            config.host(&host);
            config.port(port);
            let tcp = self::tcp(&host, port).await?;
            Client::connect(config, tcp.compat_write()).await.map_err(err)
        }
        Err(e) => Err(err(e)),
    }
}

async fn tcp(host: &str, port: u16) -> Res<TcpStream> {
    let stream = match tokio::time::timeout(Duration::from_secs(15), TcpStream::connect((host, port))).await {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(SqlError::new(502, format!("Cannot connect to {host}:{port}: {e}"))),
        Err(_) => return Err(SqlError::new(504, format!("Connecting to {host}:{port} timed out."))),
    };
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// The TCP port of a named instance, from the SQL Server Browser service.
fn browse_port(host: &str, instance: &str) -> Res<u16> {
    use std::net::{ToSocketAddrs, UdpSocket};
    let fail = |why: String| SqlError::new(502, format!("Cannot find the SQL Server instance {host}\\{instance}: {why}. Give its port instead."));
    let addr = (host, 1434).to_socket_addrs().map_err(|e| fail(e.to_string()))?.next().ok_or_else(|| fail("unknown host".into()))?;
    let socket = UdpSocket::bind(if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" }).map_err(|e| fail(e.to_string()))?;
    let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
    let mut ask = vec![0x04u8];
    ask.extend_from_slice(instance.as_bytes());
    socket.send_to(&ask, addr).map_err(|e| fail(e.to_string()))?;
    let mut buf = [0u8; 4096];
    let n = socket.recv(&mut buf).map_err(|_| fail("the SQL Server Browser did not answer".into()))?;
    browser_port(&buf[..n], instance).ok_or_else(|| fail("the instance has no TCP port".into()))
}

/// The tcp port in an SQL Server Browser answer (0x05, length, "ServerName;X;InstanceName;Y;...;tcp;1433;;").
fn browser_port(answer: &[u8], instance: &str) -> Option<u16> {
    let text = String::from_utf8_lossy(answer.get(3..)?);
    for entry in text.split(";;") {
        let parts: Vec<&str> = entry.split(';').collect();
        let field = |name: &str| parts.chunks(2).find(|p| p[0].eq_ignore_ascii_case(name)).and_then(|p| p.get(1)).copied();
        if field("InstanceName").is_some_and(|i| i.eq_ignore_ascii_case(instance)) {
            return field("tcp").and_then(|p| p.parse().ok());
        }
    }
    None
}

fn err(e: tiberius::error::Error) -> SqlError {
    use tiberius::error::Error as E;
    match e {
        E::Server(t) => {
            // 18456 login failed, 4060 cannot open the database of the login
            let status = if t.code() == 18456 || t.code() == 4060 { 401 } else { 400 };
            let mut detail = format!("Msg {}, Level {}, State {}", t.code(), t.class(), t.state());
            if !t.procedure().is_empty() {
                detail.push_str(&format!(", Procedure {}", t.procedure()));
            }
            SqlError { status, message: t.message().to_string(), line: (t.line() > 0).then_some(t.line() as usize), detail: Some(detail), ..Default::default() }
        }
        E::Io { message, .. } => SqlError::new(502, format!("Cannot connect: {message}")),
        E::Tls(m) => SqlError::new(502, format!("TLS: {m}. For a self-signed server certificate set Encryption to \"require\", or give its CA file and use \"verify\".")),
        E::Routing { host, port } => SqlError::new(502, format!("The server redirected the connection to {host}:{port} again.")),
        other => SqlError::bad(other.to_string()),
    }
}

fn is_lost(e: &tiberius::error::Error) -> bool {
    matches!(e, tiberius::error::Error::Io { .. } | tiberius::error::Error::Protocol(_))
}

/// Awaits `fut`, but gives up (None) as soon as `flag` is raised: checked whenever the future waits, at least
/// every 50 ms. Dropping a tiberius future mid-response is safe when cancel_query follows.
async fn or_cancel<F: Future>(fut: F, flag: &AtomicBool) -> Option<F::Output> {
    let mut fut = std::pin::pin!(fut);
    let mut tick = Box::pin(tokio::time::sleep(Duration::from_millis(50)));
    std::future::poll_fn(|cx| {
        if let Poll::Ready(v) = fut.as_mut().poll(cx) {
            return Poll::Ready(Some(v));
        }
        if flag.load(Ordering::SeqCst) {
            return Poll::Ready(None);
        }
        while tick.as_mut().poll(cx).is_ready() {
            tick.as_mut().reset(tokio::time::Instant::now() + Duration::from_millis(50));
        }
        Poll::Pending
    })
    .await
}

// ---------- columns and values ----------

/// The type name the user knows and the category of a TDS column type.
pub(crate) fn type_of(t: ColumnType) -> (&'static str, Cat) {
    use ColumnType as T;
    match t {
        T::Null => ("null", Cat::Text),
        T::Bit | T::Bitn => ("bit", Cat::Bool),
        T::Int1 => ("tinyint", Cat::Num),
        T::Int2 => ("smallint", Cat::Num),
        T::Int4 | T::Intn => ("int", Cat::Num),
        T::Int8 => ("bigint", Cat::Num),
        T::Float4 => ("real", Cat::Num),
        T::Float8 | T::Floatn => ("float", Cat::Num),
        T::Money => ("money", Cat::Num),
        T::Money4 => ("smallmoney", Cat::Num),
        T::Decimaln => ("decimal", Cat::Num),
        T::Numericn => ("numeric", Cat::Num),
        T::Datetime4 => ("smalldatetime", Cat::Date),
        T::Datetime | T::Datetimen => ("datetime", Cat::Date),
        T::Daten => ("date", Cat::Date),
        T::Timen => ("time", Cat::Date),
        T::Datetime2 => ("datetime2", Cat::Date),
        T::DatetimeOffsetn => ("datetimeoffset", Cat::Date),
        T::Guid => ("uniqueidentifier", Cat::Text),
        T::BigVarBin => ("varbinary", Cat::Bin),
        T::BigBinary => ("binary", Cat::Bin),
        T::Image => ("image", Cat::Bin),
        T::Udt => ("udt", Cat::Bin),
        T::BigVarChar => ("varchar", Cat::Text),
        T::BigChar => ("char", Cat::Text),
        T::NVarchar => ("nvarchar", Cat::Text),
        T::NChar => ("nchar", Cat::Text),
        T::Text => ("text", Cat::Text),
        T::NText => ("ntext", Cat::Text),
        T::Xml => ("xml", Cat::Text),
        T::SSVariant => ("sql_variant", Cat::Text),
    }
}

fn columns(cols: &[tiberius::Column]) -> Vec<Col> {
    cols.iter()
        .map(|c| {
            let (type_, cat) = type_of(c.column_type());
            Col { name: c.name().to_string(), type_: type_.into(), cat, ..Default::default() }
        })
        .collect()
}

/// days from 0001-01-01 to 1970-01-01
const DAYS_0001: i64 = 719_162;
/// days from 1900-01-01 to 1970-01-01
const DAYS_1900: i64 = 25_567;

fn date_text(days_since_1970: i64) -> String {
    let (y, m, d) = super::drv_postgres::civil(days_since_1970);
    format!("{y:04}-{m:02}-{d:02}")
}

/// hh:mm:ss[.fraction] of a count of 10^-scale seconds since midnight
fn time_text(increments: u64, scale: u8) -> String {
    let per_sec = 10u64.pow(scale as u32);
    let secs = increments / per_sec;
    let frac = increments % per_sec;
    let base = format!("{:02}:{:02}:{:02}", secs / 3600, (secs / 60) % 60, secs % 60);
    if scale == 0 {
        base
    } else {
        format!("{base}.{:0w$}", frac, w = scale as usize)
    }
}

/// datetime: days since 1900-01-01 and 1/300 seconds since midnight (shown with milliseconds, as SSMS does)
pub(crate) fn datetime_text(days: i32, fragments: u32) -> String {
    let ms = (fragments as u64 * 1000 + 150) / 300;
    format!("{} {}", date_text(days as i64 - DAYS_1900), time_text(ms, 3))
}

/// smalldatetime: days since 1900-01-01 and minutes since midnight
pub(crate) fn smalldatetime_text(days: u16, minutes: u16) -> String {
    format!("{} {}", date_text(days as i64 - DAYS_1900), time_text(minutes as u64 * 60, 0))
}

/// date: days since 0001-01-01
pub(crate) fn date2_text(days: u32) -> String {
    date_text(days as i64 - DAYS_0001)
}

/// datetime2: days since 0001-01-01 and the time of day
pub(crate) fn datetime2_text(days: u32, increments: u64, scale: u8) -> String {
    format!("{} {}", date2_text(days), time_text(increments, scale))
}

/// datetimeoffset: the UTC moment and the offset in minutes, shown in the offset's local time ("... +02:00")
pub(crate) fn datetimeoffset_text(days: u32, increments: u64, scale: u8, offset: i16) -> String {
    let per_day = 86_400i128 * 10i128.pow(scale as u32);
    let per_min = 60i128 * 10i128.pow(scale as u32);
    let total = days as i128 * per_day + increments as i128 + offset as i128 * per_min;
    let (d, t) = (total.div_euclid(per_day), total.rem_euclid(per_day));
    let sign = if offset < 0 { '-' } else { '+' };
    let o = offset.unsigned_abs();
    format!("{} {} {sign}{:02}:{:02}", date_text(d as i64 - DAYS_0001), time_text(t as u64, scale), o / 60, o % 60)
}

/// A decimal written out exactly from its unscaled value and scale.
pub(crate) fn decimal_text(value: i128, scale: u8) -> String {
    let neg = value < 0;
    let digits = value.unsigned_abs().to_string();
    let scale = scale as usize;
    let body = if scale == 0 {
        digits
    } else if digits.len() > scale {
        format!("{}.{}", &digits[..digits.len() - scale], &digits[digits.len() - scale..])
    } else {
        format!("0.{}{digits}", "0".repeat(scale - digits.len()))
    };
    if neg {
        format!("-{body}")
    } else {
        body
    }
}

pub(crate) fn value(v: ColumnData<'static>, ty: ColumnType, full: bool) -> Value {
    use ColumnData as D;
    match v {
        D::U8(Some(i)) => Value::Int(i as i64),
        D::I16(Some(i)) => Value::Int(i as i64),
        D::I32(Some(i)) => Value::Int(i as i64),
        D::I64(Some(i)) => Value::Int(i),
        // money is a fixed-point number with 4 decimals: keep them
        D::F64(Some(f)) if matches!(ty, ColumnType::Money | ColumnType::Money4) => Value::Text(format!("{f:.4}")),
        D::F32(Some(f)) => Value::Float(f as f64),
        D::F64(Some(f)) => Value::Float(f),
        D::Bit(Some(b)) => Value::Bool(b),
        D::String(Some(s)) => Value::text(s.into_owned(), full),
        D::Guid(Some(g)) => Value::Text(g.to_string().to_uppercase()),
        D::Binary(Some(b)) => Value::bin(b.into_owned(), full),
        D::Numeric(Some(n)) => Value::Text(decimal_text(n.value(), n.scale())),
        D::Xml(Some(x)) => Value::text(x.into_owned().into_string(), full),
        D::DateTime(Some(d)) => Value::Text(datetime_text(d.days(), d.seconds_fragments())),
        D::SmallDateTime(Some(d)) => Value::Text(smalldatetime_text(d.days(), d.seconds_fragments())),
        D::Time(Some(t)) => Value::Text(time_text(t.increments(), t.scale())),
        D::Date(Some(d)) => Value::Text(date2_text(d.days())),
        D::DateTime2(Some(d)) => Value::Text(datetime2_text(d.date().days(), d.time().increments(), d.time().scale())),
        D::DateTimeOffset(Some(d)) => {
            let dt = d.datetime2();
            Value::Text(datetimeoffset_text(dt.date().days(), dt.time().increments(), dt.time().scale(), d.offset()))
        }
        _ => Value::Null,
    }
}

fn row_values(row: tiberius::Row, full: bool) -> Vec<Value> {
    let types: Vec<ColumnType> = row.columns().iter().map(|c| c.column_type()).collect();
    row.into_iter().zip(types).map(|(v, t)| value(v, t, full)).collect()
}

/// A parameter and its type in the @params declaration of sp_executesql.
pub(crate) fn param(v: &Value) -> (ColumnData<'static>, &'static str) {
    match v {
        Value::Null => (ColumnData::String(None), "nvarchar(4000)"),
        Value::Bool(b) => (ColumnData::Bit(Some(*b)), "bit"),
        Value::Int(i) => (ColumnData::I64(Some(*i)), "bigint"),
        Value::Float(f) => (ColumnData::F64(Some(*f)), "float"),
        Value::Text(s) | Value::Cut { text: s, .. } => (ColumnData::String(Some(s.clone().into())), "nvarchar(max)"),
        Value::Bin { bytes, .. } => (ColumnData::Binary(Some(bytes.clone().into())), "varbinary(max)"),
    }
}

/// "@p1 bigint, @p2 nvarchar(max)"
pub(crate) fn param_decl(params: &[Value]) -> String {
    params.iter().enumerate().map(|(i, v)| format!("@p{} {}", i + 1, param(v).1)).collect::<Vec<_>>().join(", ")
}

/// The batches of a text: its GO lines split it.
pub(crate) fn batches(sql: &str) -> Vec<String> {
    let pieces = super::split::split_sql(sql, "mssql", true);
    if pieces.is_empty() {
        vec![sql.to_string()]
    } else {
        pieces.into_iter().map(|p| p.sql).collect()
    }
}

/// Why a statement did not finish.
enum Failure {
    /// the canceller raised the flag
    Cancelled,
    /// the sink stopped reading
    Abandoned,
    Tds(tiberius::error::Error),
}

impl From<tiberius::error::Error> for Failure {
    fn from(e: tiberius::error::Error) -> Failure {
        Failure::Tds(e)
    }
}

fn end(affected: Option<u64>) -> Push {
    Push::End { affected, insert_id: None, command: None, info: String::new() }
}

/// One batch: its result sets to the sink.
async fn run_batch(client: &mut Tds, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool, flag: &AtomicBool) -> Result<(), Failure> {
    let mut stream = or_cancel(client.simple_query(sql), flag).await.ok_or(Failure::Cancelled)??;
    // the columns of the first set, even when it has no rows
    let first: Option<Vec<Col>> = or_cancel(stream.columns(), flag).await.ok_or(Failure::Cancelled)??.map(columns);
    let mut current: Option<usize> = None;
    if let Some(cols) = first {
        if !sink(Push::Columns(cols)) {
            return Err(Failure::Abandoned);
        }
        current = Some(0);
    }
    let mut rows = stream.into_row_stream();
    loop {
        let row = match or_cancel(std::future::poll_fn(|cx| rows.as_mut().poll_next(cx)), flag).await.ok_or(Failure::Cancelled)? {
            None => break,
            Some(r) => r?,
        };
        let index = row.result_index();
        if current != Some(index) {
            if current.is_some() && !sink(end(None)) {
                return Err(Failure::Abandoned);
            }
            if !sink(Push::Columns(columns(row.columns()))) {
                return Err(Failure::Abandoned);
            }
            current = Some(index);
        }
        if !sink(Push::Row(row_values(row, full))) {
            return Err(Failure::Abandoned);
        }
    }
    drop(rows);
    if current.is_some() {
        return if sink(end(None)) { Ok(()) } else { Err(Failure::Abandoned) };
    }
    // no result set: what the last statement changed
    let affected = match client.simple_query("SELECT CAST(@@ROWCOUNT AS bigint)").await?.into_row().await? {
        Some(r) => r.into_iter().next().and_then(|v| if let ColumnData::I64(Some(n)) = v { u64::try_from(n).ok() } else { None }),
        None => None,
    };
    if sink(end(affected)) {
        Ok(())
    } else {
        Err(Failure::Abandoned)
    }
}

/// A statement with parameters through sp_executesql, buffered.
async fn run_params(client: &mut Tds, sql: &str, params: &[Value], flag: &AtomicBool) -> Result<QResult, Failure> {
    let mut cmd = Command::new("sp_executesql");
    cmd.bind_param("@stmt", sql.to_string());
    cmd.bind_param("@params", param_decl(params));
    for (i, v) in params.iter().enumerate() {
        cmd.bind_param(format!("@p{}", i + 1), param(v).0);
    }
    let stream = or_cancel(cmd.exec(client), flag).await.ok_or(Failure::Cancelled)??;
    let res = or_cancel(stream.into_command_result(), flag).await.ok_or(Failure::Cancelled)??;
    let mut sets: Vec<&Vec<tiberius::Row>> = Vec::new();
    while let Some(rows) = res.to_query_result(sets.len()) {
        sets.push(rows);
    }
    let affected = res.rows_affected().last().copied();
    // the last set that has rows (a set without rows has no columns to show here)
    match sets.iter().rev().find(|s| !s.is_empty()) {
        Some(rows) => {
            let cols = columns(rows[0].columns());
            let rows = rows.iter().map(|r| r.cells().map(|(c, v)| value(v.clone(), c.column_type(), false)).collect()).collect();
            Ok(QResult { columns: cols, rows, ..Default::default() })
        }
        None => Ok(QResult { affected: if sets.is_empty() { affected } else { None }, ..Default::default() }),
    }
}

impl Mssql {
    /// Arms the cancel flag for one statement.
    fn arm(&self) {
        self.cancel.requested.store(false, Ordering::SeqCst);
        self.cancel.running.store(true, Ordering::SeqCst);
    }

    fn disarm(&self) {
        self.cancel.running.store(false, Ordering::SeqCst);
        self.cancel.requested.store(false, Ordering::SeqCst);
    }

    /// After a statement: an abandoned or cancelled one gets the Attention signal; a lost connection is dead.
    fn settle<T>(&mut self, r: Result<T, Failure>, abandoned: T) -> Res<T> {
        match r {
            Ok(v) => Ok(v),
            Err(Failure::Abandoned) => {
                self.attention();
                Ok(abandoned)
            }
            Err(Failure::Cancelled) => {
                self.attention();
                Err(SqlError::bad(CANCELLED))
            }
            Err(Failure::Tds(e)) => {
                if is_lost(&e) {
                    self.dead = true;
                }
                Err(err(e))
            }
        }
    }

    fn attention(&mut self) {
        let client = &mut self.client;
        let ok = self.rt.block_on(async { matches!(tokio::time::timeout(Duration::from_secs(15), client.cancel_query()).await, Ok(Ok(()))) });
        if !ok {
            self.dead = true;
        }
    }

    fn scalar(&mut self, sql: &str) -> Option<ColumnData<'static>> {
        let client = &mut self.client;
        self.rt.block_on(async { client.simple_query(sql).await.ok()?.into_row().await.ok()?.and_then(|r| r.into_iter().next()) })
    }
}

impl Driver for Mssql {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult> {
        if params.is_empty() {
            return client::buffer_run(self, sql);
        }
        self.arm();
        let flag = self.cancel.clone();
        let client = &mut self.client;
        let r = self.rt.block_on(run_params(client, sql, params, &flag.requested));
        let out = self.settle(r, QResult::default());
        self.disarm();
        out
    }

    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        self.arm();
        let flag = self.cancel.clone();
        let client = &mut self.client;
        let r = self.rt.block_on(async {
            for batch in batches(sql) {
                run_batch(client, &batch, full, &mut *sink, &flag.requested).await?;
            }
            Ok(())
        });
        let out = self.settle(r, ());
        self.disarm();
        out
    }

    fn in_transaction(&mut self) -> bool {
        matches!(self.scalar("SELECT @@TRANCOUNT"), Some(ColumnData::I32(Some(n))) if n > 0)
    }

    fn is_dead(&mut self) -> bool {
        self.dead
    }

    fn version(&self) -> String {
        self.version.clone()
    }

    fn id(&self) -> Option<i64> {
        self.spid
    }

    fn canceller(&self) -> Canceller {
        let state = self.cancel.clone();
        Arc::new(move || {
            if state.running.load(Ordering::SeqCst) {
                state.requested.store(true, Ordering::SeqCst);
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_mssql_dates_and_times() {
        // 1900-01-01 is day 0 of datetime; 300 fragments a second
        assert_eq!(datetime_text(0, 0), "1900-01-01 00:00:00.000");
        assert_eq!(datetime_text(45_000, 300 * 3661 + 150), "2023-03-17 01:01:01.500");
        assert_eq!(smalldatetime_text(36_524, 61), "2000-01-01 01:01:00");
        // date: days since 0001-01-01
        assert_eq!(date2_text(0), "0001-01-01");
        assert_eq!(date2_text(730_119), "2000-01-01");
        assert_eq!(time_text(123_456_7891, 7), "00:02:03.4567891");
        assert_eq!(time_text(3_600, 0), "01:00:00");
        assert_eq!(datetime2_text(730_119, 45_296_120, 3), "2000-01-01 12:34:56.120");
        // 23:30 UTC at +02:00 is 01:30 the next day
        assert_eq!(datetimeoffset_text(730_119, 23 * 3600 + 30 * 60, 0, 120), "2000-01-02 01:30:00 +02:00");
        assert_eq!(datetimeoffset_text(730_119, 30 * 60, 0, -90), "1999-12-31 23:00:00 -01:30");
    }

    #[test]
    fn sql_mssql_values() {
        assert_eq!(decimal_text(12345, 2), "123.45");
        assert_eq!(decimal_text(-5, 3), "-0.005");
        assert_eq!(decimal_text(7, 0), "7");
        assert_eq!(value(ColumnData::F64(Some(12.5)), ColumnType::Money, false), Value::Text("12.5000".into()));
        assert_eq!(value(ColumnData::F64(Some(12.5)), ColumnType::Floatn, false), Value::Float(12.5));
        assert_eq!(value(ColumnData::Bit(Some(true)), ColumnType::Bitn, false), Value::Bool(true));
        assert_eq!(value(ColumnData::I32(None), ColumnType::Intn, false), Value::Null);
        assert_eq!(value(ColumnData::U8(Some(200)), ColumnType::Int1, false), Value::Int(200));
        let g = tiberius::Uuid::parse_str("6f9619ff-8b86-d011-b42d-00c04fc964ff").unwrap();
        assert_eq!(value(ColumnData::Guid(Some(g)), ColumnType::Guid, false), Value::Text("6F9619FF-8B86-D011-B42D-00C04FC964FF".into()));
        match value(ColumnData::Binary(Some(vec![0u8; 5000].into())), ColumnType::BigVarBin, false) {
            Value::Bin { bytes, size } => assert_eq!((bytes.len(), size), (MAX_BIN, 5000)),
            other => panic!("{other:?}"),
        }
        let x = tiberius::xml::XmlData::new("<a>1</a>");
        assert_eq!(value(ColumnData::Xml(Some(std::borrow::Cow::Owned(x))), ColumnType::Xml, false), Value::Text("<a>1</a>".into()));
        assert_eq!(type_of(ColumnType::Decimaln), ("decimal", Cat::Num));
        assert_eq!(type_of(ColumnType::DatetimeOffsetn), ("datetimeoffset", Cat::Date));
        assert_eq!(type_of(ColumnType::BigVarBin), ("varbinary", Cat::Bin));
        assert_eq!(type_of(ColumnType::Bitn), ("bit", Cat::Bool));
        assert_eq!(type_of(ColumnType::Guid).1, Cat::Text);
    }

    #[test]
    fn sql_mssql_params_and_batches() {
        let p = [Value::Int(1), Value::Text("x".into()), Value::Null, Value::Bool(false), Value::Float(1.5), Value::Bin { bytes: vec![1], size: 1 }];
        assert_eq!(param_decl(&p), "@p1 bigint, @p2 nvarchar(max), @p3 nvarchar(4000), @p4 bit, @p5 float, @p6 varbinary(max)");
        assert_eq!(batches("SELECT 1\nGO\nSELECT 2;SELECT 3\ngo\n"), vec!["SELECT 1".to_string(), "SELECT 2;SELECT 3".to_string()]);
        assert_eq!(batches("  "), vec!["  ".to_string()]);
    }

    #[test]
    fn sql_mssql_browser_and_tls() {
        let mut answer = vec![0x05, 0, 0];
        answer.extend_from_slice(b"ServerName;DB1;InstanceName;MSSQLSERVER;IsClustered;No;Version;16.0;tcp;1433;;ServerName;DB1;InstanceName;SQLEXPRESS;IsClustered;No;Version;16.0;tcp;50123;;");
        assert_eq!(browser_port(&answer, "sqlexpress"), Some(50123));
        assert_eq!(browser_port(&answer, "MSSQLSERVER"), Some(1433));
        assert_eq!(browser_port(&answer, "other"), None);
        assert_eq!(browser_port(&[5], "x"), None);
        let mut cfg = Cfg { ssl: "off".into(), ca_file: "/ca.pem".into(), ..Default::default() };
        assert_eq!(tls_plan(&cfg), TlsPlan { encrypt: false, trust: Trust::Any, ca_file: None, identity: None });
        cfg.ssl = "require".into();
        assert_eq!(tls_plan(&cfg), TlsPlan { encrypt: true, trust: Trust::Any, ca_file: None, identity: None });
        cfg.ssl = "verify".into();
        cfg.cert_file = "/c.pem".into();
        cfg.key_file = "/k.pem".into();
        assert_eq!(tls_plan(&cfg), TlsPlan { encrypt: true, trust: Trust::Verify, ca_file: Some("/ca.pem".into()), identity: Some(("/c.pem".into(), "/k.pem".into())) });
    }

    #[test]
    fn sql_mssql_or_cancel() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        assert_eq!(rt.block_on(or_cancel(async { 5 }, &flag)), Some(5));
        let f2 = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(120));
            f2.store(true, Ordering::SeqCst);
        });
        let started = std::time::Instant::now();
        assert_eq!(rt.block_on(async { or_cancel(tokio::time::sleep(Duration::from_secs(10)), &flag).await }), None);
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
