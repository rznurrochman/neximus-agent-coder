//! MySQL, MariaDB and TiDB (the mysql crate, text protocol). A running statement is stopped with KILL QUERY (TiDB:
//! KILL TIDB QUERY) from a connection of its own, as the Electron app did. TLS (ssl "require" / "verify", a CA file,
//! a client certificate) goes through the crate's native-tls support.
#[allow(unused_imports)]
use crate::os::NxPath;
use super::client::{Canceller, Cfg, Driver, Push};
use super::*;
use mysql::consts::ColumnType as T;
use mysql::prelude::Queryable;
use mysql::{ClientIdentity, Conn as MyConn, OptsBuilder, SslOpts};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub struct Mysql {
    conn: MyConn,
    opts: OptsBuilder,
    version: String,
    mariadb: bool,
    tidb: bool,
    id: i64,
    dead: bool,
    /// the PKCS#12 copy of the client certificate (the crate's native-tls wants one); removed with the connection
    identity: Option<Arc<TempFile>>,
}

/// A file removed when the last connection that uses it is gone.
pub(crate) struct TempFile(pub PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = crate::os::fs::remove_file(&self.0);
    }
}

fn opts(cfg: &Cfg) -> OptsBuilder {
    OptsBuilder::new()
        .ip_or_hostname(Some(cfg.host.clone()))
        .tcp_port(if cfg.port == 0 { if cfg.kind() == Kind::Tidb { 4000 } else { 3306 } } else { cfg.port })
        .user(Some(cfg.user.clone()))
        .pass(Some(cfg.password.clone()))
        .db_name(cfg.database.clone().filter(|d| !d.is_empty()))
        .prefer_socket(false)
        .tcp_connect_timeout(Some(Duration::from_secs(15)))
        // rows matched, not rows changed: saving a cell with a value the server takes as equal ("1.50" for 1.5, a
        // date with 00:00:00) changes nothing, and with the default count of 0 the save was taken for "the row was
        // changed or deleted by someone else" and rolled back
        .additional_capabilities(mysql::consts::CapabilityFlags::CLIENT_FOUND_ROWS)
}

/// The TLS options of cfg (None: plain). "require" encrypts without checking the certificate; "verify" checks the
/// chain (cfg.ca_file, else the system's roots) and the host name. identity: the PKCS#12 file of the client
/// certificate, when there is one.
pub(crate) fn ssl_opts(cfg: &Cfg, identity: Option<&std::path::Path>, password: &str) -> Option<SslOpts> {
    if !client::tls_on(cfg) {
        return None;
    }
    let mut o = SslOpts::default();
    if cfg.ssl == "verify" {
        if !cfg.ca_file.is_empty() {
            o = o.with_root_cert_path(Some(PathBuf::from(&cfg.ca_file)));
        }
    } else {
        o = o.with_danger_accept_invalid_certs(true).with_danger_skip_domain_validation(true);
    }
    if let Some(p) = identity {
        o = o.with_client_identity(Some(ClientIdentity::new(p.to_path_buf()).with_password(password.to_string())));
    }
    Some(o)
}

/// The client certificate (PEM cert + key) as a PKCS#12 file, made with the openssl command (the mysql crate's
/// native-tls reads only PKCS#12). Kept in $XDG_RUNTIME_DIR (private to the user) for the connection's life.
fn pkcs12(cfg: &Cfg) -> Res<Option<(TempFile, String)>> {
    if client::tls_identity(cfg)?.is_none() {
        return Ok(None);
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.nx_is_dir()).unwrap_or_else(std::env::temp_dir);
    let mut rnd = [0u8; 12];
    if let Ok(mut f) = crate::os::fs::File::open("/dev/urandom") {
        use std::io::Read;
        let _ = f.read_exact(&mut rnd);
    }
    let tag = hex(&rnd);
    let file = TempFile(dir.join(format!("neximus-mysql-{tag}.p12")));
    let password = format!("nx{tag}");
    let out = crate::os::process::Command::new("openssl")
        .args(["pkcs12", "-export", "-in", &cfg.cert_file, "-inkey", &cfg.key_file, "-out"])
        .arg(&file.0)
        .arg("-passout")
        .arg(format!("pass:{password}"))
        .output()
        .map_err(|e| SqlError::new(501, format!("A MySQL client certificate needs the openssl command to convert it ({e}). Install OpenSSL, or connect without a client certificate.")))?;
    if !out.status.success() {
        return Err(SqlError::bad(format!("Cannot use the client certificate: {}", String::from_utf8_lossy(&out.stderr).trim())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = crate::os::fs::set_permissions(&file.0, crate::os::fs::Permissions::from_mode(0o600));
    }
    Ok(Some((file, password)))
}

pub fn connect(cfg: &Cfg) -> Res<Box<dyn Driver>> {
    let identity = pkcs12(cfg)?;
    let o = opts(cfg).ssl_opts(ssl_opts(cfg, identity.as_ref().map(|(f, _)| f.0.as_path()), identity.as_ref().map(|(_, p)| p.as_str()).unwrap_or("")));
    let mut conn = MyConn::new(o.clone()).map_err(err)?;
    let version: String = conn.query_first("SELECT VERSION()").map_err(err)?.unwrap_or_default();
    let mariadb = version.to_lowercase().contains("mariadb");
    let tidb = cfg.kind() == Kind::Tidb || version.contains("TiDB");
    // TiDB's ids are 64 bits (the handshake only carries 32 of them)
    let id = if tidb { conn.query_first::<u64, _>("SELECT CONNECTION_ID()").ok().flatten().and_then(|i| i64::try_from(i).ok()).unwrap_or(conn.connection_id() as i64) } else { conn.connection_id() as i64 };
    Ok(Box::new(Mysql { conn, opts: o, version, mariadb, tidb, id, dead: false, identity: identity.map(|(f, _)| Arc::new(f)) }))
}

fn err(e: mysql::Error) -> SqlError {
    match e {
        mysql::Error::MySqlError(m) => {
            let line = regex::Regex::new(r" at line (\d+)").ok().and_then(|r| r.captures(&m.message)).and_then(|c| c[1].parse().ok());
            SqlError { status: if m.code == 1045 || m.code == 1044 { 401 } else { 400 }, message: m.message, line, ..Default::default() }
        }
        mysql::Error::IoError(e) => SqlError::new(502, format!("Cannot connect: {e}")),
        other => SqlError::bad(other.to_string()),
    }
}

fn is_lost(e: &mysql::Error) -> bool {
    matches!(e, mysql::Error::IoError(_) | mysql::Error::DriverError(mysql::DriverError::PacketOutOfSync))
}

fn type_name(t: T) -> &'static str {
    match t {
        T::MYSQL_TYPE_DECIMAL | T::MYSQL_TYPE_NEWDECIMAL => "DECIMAL",
        T::MYSQL_TYPE_TINY => "TINYINT",
        T::MYSQL_TYPE_SHORT => "SMALLINT",
        T::MYSQL_TYPE_LONG => "INT",
        T::MYSQL_TYPE_FLOAT => "FLOAT",
        T::MYSQL_TYPE_DOUBLE => "DOUBLE",
        T::MYSQL_TYPE_NULL => "NULL",
        T::MYSQL_TYPE_TIMESTAMP | T::MYSQL_TYPE_TIMESTAMP2 => "TIMESTAMP",
        T::MYSQL_TYPE_LONGLONG => "BIGINT",
        T::MYSQL_TYPE_INT24 => "MEDIUMINT",
        T::MYSQL_TYPE_DATE | T::MYSQL_TYPE_NEWDATE => "DATE",
        T::MYSQL_TYPE_TIME | T::MYSQL_TYPE_TIME2 => "TIME",
        T::MYSQL_TYPE_DATETIME | T::MYSQL_TYPE_DATETIME2 => "DATETIME",
        T::MYSQL_TYPE_YEAR => "YEAR",
        T::MYSQL_TYPE_VARCHAR | T::MYSQL_TYPE_VAR_STRING => "VARCHAR",
        T::MYSQL_TYPE_BIT => "BIT",
        T::MYSQL_TYPE_JSON => "JSON",
        T::MYSQL_TYPE_ENUM => "ENUM",
        T::MYSQL_TYPE_SET => "SET",
        T::MYSQL_TYPE_TINY_BLOB => "TINYBLOB",
        T::MYSQL_TYPE_MEDIUM_BLOB => "MEDIUMBLOB",
        T::MYSQL_TYPE_LONG_BLOB => "LONGBLOB",
        T::MYSQL_TYPE_BLOB => "BLOB",
        T::MYSQL_TYPE_STRING => "CHAR",
        T::MYSQL_TYPE_GEOMETRY => "GEOMETRY",
        T::MYSQL_TYPE_VECTOR => "VECTOR",
        _ => "UNKNOWN",
    }
}

/// A column as the grid wants it: the type name the user knows, its category, the table it comes from.
fn column(c: &mysql::Column) -> Col {
    let binary = c.character_set() == 63;
    let mut type_ = type_name(c.column_type()).to_string();
    if type_.ends_with("BLOB") && !binary {
        type_ = type_.replace("BLOB", "TEXT");
    }
    if (type_ == "VARCHAR" || type_ == "CHAR") && binary {
        type_ = if type_ == "CHAR" { "BINARY".into() } else { "VARBINARY".into() };
    }
    let cat = match type_.as_str() {
        "DECIMAL" | "TINYINT" | "SMALLINT" | "INT" | "FLOAT" | "DOUBLE" | "BIGINT" | "MEDIUMINT" | "YEAR" => Cat::Num,
        "TIMESTAMP" | "DATE" | "TIME" | "DATETIME" => Cat::Date,
        "JSON" => Cat::Json,
        t if t.contains("BLOB") || t.contains("BINARY") || t == "BIT" || t == "GEOMETRY" => Cat::Bin,
        _ => Cat::Text,
    };
    let opt = |s: std::borrow::Cow<str>| (!s.is_empty()).then(|| s.into_owned());
    Col { name: c.name_str().into_owned(), type_, cat, schema: opt(c.schema_str()), table: opt(c.org_table_str()), column: opt(c.org_name_str()), table_oid: None, attnum: None }
}

fn pad(n: u32, w: usize) -> String {
    format!("{n:0w$}")
}

/// A value of the text protocol (bytes) or of the binary one (prepared statements).
fn value(v: mysql::Value, col: &Col, full: bool) -> Value {
    match v {
        mysql::Value::NULL => Value::Null,
        mysql::Value::Bytes(b) => {
            if col.cat == Cat::Bin {
                return Value::bin(b, full);
            }
            let s = String::from_utf8_lossy(&b).into_owned();
            if col.cat == Cat::Num {
                match col.type_.as_str() {
                    "TINYINT" | "SMALLINT" | "INT" | "MEDIUMINT" | "YEAR" | "BIGINT" => {
                        if let Ok(i) = s.parse::<i64>() {
                            return Value::Int(i);
                        }
                    }
                    "FLOAT" | "DOUBLE" => {
                        if let Ok(f) = s.parse::<f64>() {
                            if f.is_finite() {
                                return Value::Float(f);
                            }
                        }
                    }
                    _ => {}
                }
            }
            Value::text(s, full)
        }
        mysql::Value::Int(i) => Value::Int(i),
        mysql::Value::UInt(u) => i64::try_from(u).map(Value::Int).unwrap_or_else(|_| Value::Text(u.to_string())),
        mysql::Value::Float(f) => Value::Float(f as f64),
        mysql::Value::Double(f) => Value::Float(f),
        mysql::Value::Date(y, m, d, h, i, s, us) => {
            let date = format!("{}-{}-{}", pad(y as u32, 4), pad(m as u32, 2), pad(d as u32, 2));
            if col.type_ == "DATE" {
                Value::Text(date)
            } else {
                let frac = if us > 0 { format!(".{}", pad(us, 6).trim_end_matches('0')) } else { String::new() };
                Value::Text(format!("{date} {}:{}:{}{frac}", pad(h as u32, 2), pad(i as u32, 2), pad(s as u32, 2)))
            }
        }
        mysql::Value::Time(neg, days, h, i, s, us) => {
            let frac = if us > 0 { format!(".{}", pad(us, 6).trim_end_matches('0')) } else { String::new() };
            Value::Text(format!("{}{}:{}:{}{frac}", if neg { "-" } else { "" }, pad(days * 24 + h as u32, 2), pad(i as u32, 2), pad(s as u32, 2)))
        }
    }
}

fn param(v: &Value) -> mysql::Value {
    match v {
        Value::Null => mysql::Value::NULL,
        Value::Bool(b) => mysql::Value::Int(*b as i64),
        Value::Int(i) => mysql::Value::Int(*i),
        Value::Float(f) => mysql::Value::Double(*f),
        Value::Text(s) | Value::Cut { text: s, .. } => mysql::Value::Bytes(s.as_bytes().to_vec()),
        Value::Bin { bytes, .. } => mysql::Value::Bytes(bytes.clone()),
    }
}

impl Driver for Mysql {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult> {
        if params.is_empty() {
            // a text of several statements or a CALL gives one result per statement: keep the last with rows
            return client::buffer_run(self, sql);
        }
        // the prepared protocol sends values apart from the text, whatever the server's escaping mode is
        let ps: Vec<mysql::Value> = params.iter().map(param).collect();
        let result = self.conn.exec_iter(sql, mysql::Params::Positional(ps));
        let mut result = match result {
            Ok(r) => r,
            Err(e) => return Err(self_check(&mut self.dead, e)),
        };
        let cols: Vec<Col> = result.columns().as_ref().iter().map(column).collect();
        if cols.is_empty() {
            let out = QResult { affected: Some(result.affected_rows()), insert_id: result.last_insert_id().filter(|i| *i > 0).map(|i| i.to_string()), ..Default::default() };
            drop(result);
            return Ok(out);
        }
        let mut rows = Vec::new();
        if let Some(set) = result.iter() {
            for row in set {
                let row = row.map_err(|e| self_check(&mut false, e))?;
                rows.push(row.unwrap().into_iter().zip(cols.iter()).map(|(v, c)| value(v, c, false)).collect());
            }
        }
        Ok(QResult { columns: cols, rows, ..Default::default() })
    }

    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        let mut result = match self.conn.query_iter(sql) {
            Ok(r) => r,
            Err(e) => return Err(self_check(&mut self.dead, e)),
        };
        let mut lost = false;
        let mut failure: Option<SqlError> = None;
        'sets: while let Some(set) = result.iter() {
            let cols: Vec<Col> = set.columns().as_ref().iter().map(column).collect();
            if cols.is_empty() {
                let end = Push::End { affected: Some(set.affected_rows()), insert_id: set.last_insert_id().filter(|i| *i > 0).map(|i| i.to_string()), command: None, info: set.info_str().into_owned() };
                drop(set);
                if !sink(end) {
                    break;
                }
                continue;
            }
            if !sink(Push::Columns(cols.clone())) {
                break;
            }
            for row in set {
                match row {
                    Ok(r) => {
                        let values = r.unwrap().into_iter().zip(cols.iter()).map(|(v, c)| value(v, c, full)).collect();
                        if !sink(Push::Row(values)) {
                            break 'sets;
                        }
                    }
                    Err(e) => {
                        lost = is_lost(&e);
                        failure = Some(err(e));
                        break 'sets;
                    }
                }
            }
            if !sink(Push::End { affected: None, insert_id: None, command: None, info: String::new() }) {
                break;
            }
        }
        drop(result);
        if lost {
            self.dead = true;
        }
        failure.map_or(Ok(()), Err)
    }

    fn in_transaction(&mut self) -> bool {
        // TiDB has no @@in_transaction: the start timestamp of the open transaction, 0 outside one
        let sql = if self.tidb { "SELECT @@tidb_current_ts" } else { "SELECT @@in_transaction" };
        self.conn.query_first::<u64, _>(sql).ok().flatten().map(|v| v != 0).unwrap_or(false)
    }

    fn is_dead(&mut self) -> bool {
        self.dead
    }

    fn version(&self) -> String {
        self.version.clone()
    }

    fn id(&self) -> Option<i64> {
        Some(self.id)
    }

    fn mariadb(&self) -> bool {
        self.mariadb
    }

    fn canceller(&self) -> Canceller {
        let opts = self.opts.clone();
        let sql = kill_query(self.id, self.tidb);
        let identity = self.identity.clone();
        Arc::new(move || {
            let _keep = &identity;
            let mut side = MyConn::new(opts.clone()).map_err(err)?;
            side.query_drop(&sql).map_err(err)
        })
    }
}

/// What stops the running statement of connection `id` from a second connection.
fn kill_query(id: i64, tidb: bool) -> String {
    if tidb {
        format!("KILL TIDB QUERY {id}")
    } else {
        format!("KILL QUERY {id}")
    }
}

fn self_check(dead: &mut bool, e: mysql::Error) -> SqlError {
    if is_lost(&e) {
        *dead = true;
    }
    err(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_mysql_tls_options() {
        let mut cfg = Cfg { kind: Some(Kind::Mysql), ssl: "off".into(), ca_file: "/ca.pem".into(), ..Default::default() };
        assert!(ssl_opts(&cfg, None, "").is_none());
        cfg.ssl = String::new();
        assert!(ssl_opts(&cfg, None, "").is_none());
        cfg.ssl = "require".into();
        let o = ssl_opts(&cfg, None, "").unwrap();
        assert!(o.accept_invalid_certs() && o.skip_domain_validation());
        assert!(o.root_cert_path().is_none() && o.client_identity().is_none());
        cfg.ssl = "verify".into();
        let o = ssl_opts(&cfg, Some(std::path::Path::new("/run/x.p12")), "pw").unwrap();
        assert!(!o.accept_invalid_certs() && !o.skip_domain_validation());
        assert_eq!(o.root_cert_path(), Some(std::path::Path::new("/ca.pem")));
        let id = o.client_identity().unwrap();
        assert_eq!((id.pkcs12_path(), id.password()), (std::path::Path::new("/run/x.p12"), Some("pw")));
        cfg.ca_file.clear();
        assert!(ssl_opts(&cfg, None, "").unwrap().root_cert_path().is_none());
        assert_eq!(kill_query(7, false), "KILL QUERY 7");
        assert_eq!(kill_query(7, true), "KILL TIDB QUERY 7");
        assert_eq!(mysql::Opts::from(opts(&Cfg { kind: Some(Kind::Tidb), ..Default::default() })).get_tcp_port(), 4000);
        // a key that is not PKCS#8 is refused with the command that converts it
        let dir = std::env::temp_dir().join(format!("nx-sql-tls-{}", std::process::id()));
        crate::os::fs::create_dir_all(&dir).unwrap();
        crate::os::fs::write(dir.join("k.pem"), "-----BEGIN RSA PRIVATE KEY-----\nx\n").unwrap();
        crate::os::fs::write(dir.join("c.pem"), "x").unwrap();
        let tls = Cfg { ssl: "verify".into(), cert_file: dir.join("c.pem").display().to_string(), key_file: dir.join("k.pem").display().to_string(), ..Default::default() };
        assert!(client::tls_identity(&tls).err().unwrap().message.contains("openssl pkcs8 -topk8"));
        assert!(client::tls_identity(&Cfg { cert_file: "/a".into(), ..Default::default() }).is_err());
        assert!(client::tls_identity(&Cfg::default()).unwrap().is_none());
        assert!(client::tls_connector(&Cfg { ssl: "verify".into(), ca_file: dir.join("missing.pem").display().to_string(), ..Default::default() }).err().unwrap().message.contains("Cannot read the CA file"));
        assert!(client::tls_connector(&Cfg { ssl: "verify".into(), ca_file: dir.join("c.pem").display().to_string(), ..Default::default() }).is_err());
        assert!(client::tls_connector(&Cfg { ssl: "require".into(), ..Default::default() }).is_ok());
        let _ = crate::os::fs::remove_dir_all(&dir);
    }
}
