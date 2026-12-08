//! ClickHouse over its HTTP interface (8123; https on 8443 when ssl is not off), with the small client of http.rs.
//! Every statement is one POST: the SQL is the body; the URL carries the database, a session_id (so SET and USE
//! last for the connection), a query_id (what a cancel kills) and the output format
//! JSONCompactEachRowWithNamesAndTypes, read line by line as it streams: names, types, then one row per line. A
//! statement that names its own FORMAT is shown as text, one row per line. Cancel: KILL QUERY WHERE query_id = ...
//! from a request of its own, then the socket of the running request is shut.
use super::client::{Canceller, Cfg, Driver, Push};
use super::http::{self, Abort, Body, Opts, Request, Url};
use super::*;
use regex::Regex;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub struct Clickhouse {
    url: Url,
    tls: Option<native_tls::TlsConnector>,
    user: String,
    password: String,
    database: Option<String>,
    session: String,
    read_only: bool,
    version: String,
    /// the query_id of the running statement
    running: Arc<Mutex<Option<String>>>,
    abort: Abort,
}

/// A random hex id (query and session ids).
pub(crate) fn random_id() -> String {
    let mut b = [0u8; 16];
    let ok = crate::os::fs::File::open("/dev/urandom").and_then(|mut f| {
        use std::io::Read;
        f.read_exact(&mut b)
    });
    if ok.is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        b = t.to_le_bytes();
    }
    hex(&b)
}

/// The address has a port of its own ("https://h:8443/x").
fn has_port(text: &str) -> bool {
    let rest = text.split_once("://").map(|(_, r)| r).unwrap_or(text);
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    if authority.starts_with('[') {
        authority.contains("]:")
    } else {
        authority.contains(':')
    }
}

/// The base URL of a connection: cfg.host is a host name or a whole http(s):// address.
pub(crate) fn base_url(cfg: &Cfg) -> Res<Url> {
    let host = cfg.host.trim();
    if host.contains("://") {
        let mut u = Url::parse(host)?;
        if !has_port(host) && cfg.port != 0 && cfg.port != 8123 {
            u.port = cfg.port;
        }
        return Ok(u);
    }
    if host.is_empty() {
        return Err(SqlError::bad("Host is required."));
    }
    let https = client::tls_on(cfg);
    // 8123 is the plain port; with TLS the default is 8443
    let port = match cfg.port {
        0 => {
            if https {
                8443
            } else {
                8123
            }
        }
        8123 if https => 8443,
        p => p,
    };
    Ok(Url { https, host: host.to_string(), port, path: String::new() })
}

pub fn connect(cfg: &Cfg) -> Res<Box<dyn Driver>> {
    let url = base_url(cfg)?;
    let tls = http::tls_for(&url, cfg)?;
    let mut d = Clickhouse {
        url,
        tls,
        user: if cfg.user.is_empty() { "default".into() } else { cfg.user.clone() },
        password: cfg.password.clone(),
        database: cfg.database.clone().filter(|d| !d.is_empty()),
        session: format!("neximus-{}", random_id()),
        read_only: cfg.read_only,
        version: String::new(),
        running: Arc::new(Mutex::new(None)),
        abort: Abort::default(),
    };
    d.version = d.exec("SELECT version()", &[])?.text(0, 0);
    Ok(Box::new(d))
}

/// The URL (path and query) of a statement.
pub(crate) fn params(database: Option<&str>, session: Option<&str>, query_id: &str, read_only: bool) -> String {
    let mut p: Vec<(&str, &str)> = Vec::new();
    if let Some(db) = database {
        p.push(("database", db));
    }
    if let Some(s) = session {
        p.push(("session_id", s));
        p.push(("session_timeout", "3600"));
    }
    p.push(("query_id", query_id));
    p.push(("default_format", "JSONCompactEachRowWithNamesAndTypes"));
    // 64-bit integers and decimals as strings: no precision lost on the way through JSON
    p.push(("output_format_json_quote_64bit_integers", "1"));
    p.push(("output_format_json_quote_decimals", "1"));
    if read_only {
        // reads only; settings may still change
        p.push(("readonly", "2"));
    }
    format!("/?{}", http::query_string(&p))
}

/// The error a ClickHouse answer reports: "Code: 62. DB::Exception: Syntax error: failed at position 8 (...). (SYNTAX_ERROR) (version 24.3.1.1)".
pub(crate) fn ch_error(http_status: u16, text: &str) -> SqlError {
    static CODE: OnceLock<Regex> = OnceLock::new();
    static POS: OnceLock<Regex> = OnceLock::new();
    let text = text.trim();
    let code: Option<u32> = CODE.get_or_init(|| Regex::new(r"Code:\s*(\d+)").expect("regex")).captures(text).and_then(|c| c[1].parse().ok());
    let mut message = text.split_once("DB::Exception:").map(|(_, m)| m.trim()).unwrap_or(text).to_string();
    if let Some(i) = message.rfind(" (version ") {
        message.truncate(i);
    }
    let message = message.trim().trim_end_matches('.').to_string();
    let position = POS.get_or_init(|| Regex::new(r"failed at position (\d+)").expect("regex")).captures(&message).and_then(|c| c[1].parse().ok());
    // 516 authentication failed, 192 unknown user, 194 password required
    let login = matches!(code, Some(516) | Some(192) | Some(194)) || ((http_status == 401 || http_status == 403) && code.is_none());
    let message = if message.is_empty() { format!("ClickHouse answered {http_status}.") } else { message };
    SqlError { status: if login { 401 } else { 400 }, message, position, detail: code.map(|c| format!("Code {c}")), ..Default::default() }
}

/// ClickHouse type -> its base type (Nullable(...) and LowCardinality(...) taken off).
pub(crate) fn base_type(t: &str) -> &str {
    let mut t = t.trim();
    loop {
        match t.strip_prefix("Nullable(").or_else(|| t.strip_prefix("LowCardinality(")).and_then(|r| r.strip_suffix(')')) {
            Some(inner) => t = inner.trim(),
            None => return t,
        }
    }
}

pub(crate) fn cat_of(t: &str) -> Cat {
    let b = base_type(t);
    let head = b.split('(').next().unwrap_or(b);
    if head.starts_with("Int") || head.starts_with("UInt") || head.starts_with("Float") || head.starts_with("Decimal") || head == "BFloat16" {
        Cat::Num
    } else if head.starts_with("Date") || head == "Time" || head == "Time64" {
        Cat::Date
    } else if head == "Bool" {
        Cat::Bool
    } else if ["Array", "Tuple", "Map", "Nested", "JSON", "Object", "Variant", "Dynamic"].contains(&head) {
        Cat::Json
    } else {
        Cat::Text
    }
}

/// A JSON cell of the given ClickHouse type.
pub(crate) fn value(v: &serde_json::Value, ty: &str, full: bool) -> Value {
    use serde_json::Value as J;
    let base = base_type(ty);
    let int = base.starts_with("Int") || base.starts_with("UInt");
    let float = base.starts_with("Float");
    match v {
        J::Null => Value::Null,
        J::Bool(b) => Value::Bool(*b),
        J::Number(n) => match (n.as_i64(), n.as_f64()) {
            (Some(i), _) if !float => Value::Int(i),
            (_, Some(f)) if n.as_u64().is_none() || float => Value::Float(f),
            _ => Value::Text(n.to_string()),
        },
        J::String(s) if int => s.parse::<i64>().map(Value::Int).unwrap_or_else(|_| Value::Text(s.clone())),
        J::String(s) if float => s.parse::<f64>().ok().filter(|f| f.is_finite()).map(Value::Float).unwrap_or_else(|| Value::Text(s.clone())),
        J::String(s) => Value::text(s.clone(), full),
        other => Value::text(other.to_string(), full),
    }
}

/// Reads the lines of an answer: names, types, rows; or plain text when the statement chose another format.
#[derive(Default)]
pub(crate) struct Lines {
    names: Option<Vec<String>>,
    types: Vec<String>,
    text: bool,
    /// inside an exception block (`__exception__`) of a stream that failed after it started
    exception: Option<Vec<String>>,
    /// a result set was started
    pub started: bool,
}

impl Lines {
    /// One line of the body -> what to hand the sink (if anything), or the error the server put in the stream.
    /// The first line of a text answer gives the columns and its own row.
    pub fn feed(&mut self, line: &str, full: bool) -> Res<Vec<Push>> {
        if let Some(ex) = &mut self.exception {
            if line.trim() == "__exception__" {
                let msg = ex.iter().find(|l| l.contains("Code:")).cloned().unwrap_or_else(|| ex.join("\n"));
                return Err(ch_error(500, &msg));
            }
            ex.push(line.to_string());
            return Ok(Vec::new());
        }
        if line.trim() == "__exception__" {
            self.exception = Some(Vec::new());
            return Ok(Vec::new());
        }
        if line.starts_with("Code: ") && line.contains("DB::Exception") {
            return Err(ch_error(500, line));
        }
        if self.text {
            return Ok(vec![Push::Row(vec![Value::text(line.to_string(), full)])]);
        }
        let parsed: Option<Vec<serde_json::Value>> = serde_json::from_str(line).ok();
        match (&self.names, parsed) {
            (None, Some(names)) if names.iter().all(|n| n.is_string()) => {
                self.names = Some(names.iter().map(|n| n.as_str().unwrap_or_default().to_string()).collect());
                Ok(Vec::new())
            }
            (None, _) => {
                // the statement named its own FORMAT: show its lines
                self.text = true;
                self.started = true;
                Ok(vec![Push::Columns(vec![Col { name: "result".into(), type_: "String".into(), ..Default::default() }]), Push::Row(vec![Value::text(line.to_string(), full)])])
            }
            (Some(names), Some(types)) if !self.started => {
                self.types = types.iter().map(|t| t.as_str().unwrap_or_default().to_string()).collect();
                self.started = true;
                let cols = names.iter().zip(self.types.iter()).map(|(n, t)| Col { name: n.clone(), type_: t.clone(), cat: cat_of(t), ..Default::default() }).collect();
                Ok(vec![Push::Columns(cols)])
            }
            (Some(_), Some(row)) => Ok(vec![Push::Row(row.iter().enumerate().map(|(i, v)| value(v, self.types.get(i).map(String::as_str).unwrap_or(""), full)).collect())]),
            (Some(_), None) if line.trim().is_empty() => Ok(Vec::new()),
            (Some(_), None) => Err(SqlError::new(502, format!("Unexpected answer from ClickHouse: {}", line.chars().take(200).collect::<String>()))),
        }
    }
}

/// written_rows of the X-ClickHouse-Summary header ({"read_rows":"0","written_rows":"3",...}).
pub(crate) fn written_rows(summary: Option<&str>) -> Option<u64> {
    let v: serde_json::Value = serde_json::from_str(summary?).ok()?;
    let w = v.get("written_rows")?;
    w.as_u64().or_else(|| w.as_str().and_then(|s| s.parse().ok()))
}

/// A ClickHouse literal (strings with backslash escapes).
pub(crate) fn lit(v: &Value) -> String {
    match v {
        Value::Null => "NULL".into(),
        Value::Bool(b) => if *b { "true" } else { "false" }.into(),
        Value::Int(i) => i.to_string(),
        Value::Float(f) => float_text(*f),
        Value::Text(s) | Value::Cut { text: s, .. } => str_lit(s),
        Value::Bin { bytes, .. } => format!("unhex('{}')", hex(bytes)),
    }
}

pub(crate) fn str_lit(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// The statement with its {pN:Type} placeholders replaced by the values, written as literals (a typed query
/// parameter would refuse a String compared with a number).
pub(crate) fn bind(sql: &str, params: &[Value]) -> String {
    static PH: OnceLock<Regex> = OnceLock::new();
    PH.get_or_init(|| Regex::new(r"\{p(\d+):[^}]*\}").expect("regex"))
        .replace_all(sql, |c: &regex::Captures| c[1].parse::<usize>().ok().and_then(|i| params.get(i.wrapping_sub(1))).map(lit).unwrap_or_else(|| "NULL".into()))
        .into_owned()
}

/// USE db: the database the statement switches to.
fn used_database(sql: &str) -> Option<String> {
    static USE: OnceLock<Regex> = OnceLock::new();
    let c = USE.get_or_init(|| Regex::new(r"(?is)^\s*use\s+(`(?:[^`]|``)+`|\x22(?:[^\x22]|\x22\x22)+\x22|[A-Za-z0-9_]+)\s*;?\s*$").expect("regex")).captures(sql)?;
    let n = &c[1];
    Some(if (n.starts_with('`') && n.ends_with('`')) || (n.starts_with('"') && n.ends_with('"')) { n[1..n.len() - 1].replace("``", "`").replace("\"\"", "\"") } else { n.to_string() })
}

impl Clickhouse {
    fn request(&self, sql: &str, query_id: &str) -> Request {
        let mut r = Request::post(&self.url, &params(self.database.as_deref(), Some(&self.session), query_id, self.read_only)).body(Body::text(sql)).header("X-ClickHouse-User", &self.user);
        if !self.password.is_empty() {
            r = r.header("X-ClickHouse-Key", &self.password);
        }
        r
    }

    /// One statement, its result to the sink. Ok(false): the sink stopped reading.
    fn statement(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<bool> {
        let qid = random_id();
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = Some(qid.clone());
        let result = self.statement_inner(sql, &qid, full, sink);
        *self.running.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.abort.clear();
        result
    }

    fn statement_inner(&mut self, sql: &str, qid: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<bool> {
        let opts = Opts { connect: Duration::from_secs(15), read: None };
        let mut tries = 0;
        let res = loop {
            let mut req = self.request(sql, qid);
            let res = http::send(&mut req, self.tls.as_ref(), &opts, Some(&self.abort))?;
            if res.status == 200 {
                break res;
            }
            let status = res.status;
            let e = ch_error(status, &res.text(1 << 20).unwrap_or_default());
            // the session is still busy with a statement that was just cancelled: wait for it
            if e.detail.as_deref() == Some("Code 373") && tries < 25 {
                tries += 1;
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            return Err(e);
        };
        let affected = written_rows(res.header("X-ClickHouse-Summary"));
        let mut lines = Lines::default();
        let mut failure: Option<SqlError> = None;
        let mut stopped = false;
        res.lines(|line| {
            match lines.feed(line, full) {
                Ok(pushes) => {
                    for p in pushes {
                        if !sink(p) {
                            stopped = true;
                            return false;
                        }
                    }
                }
                Err(e) => {
                    failure = Some(e);
                    return false;
                }
            }
            true
        })?;
        if let Some(e) = failure {
            return Err(e);
        }
        if stopped {
            // abandoned: stop the server too
            let _ = kill(&self.url, self.tls.as_ref(), &self.user, &self.password, qid);
            return Ok(false);
        }
        if let Some(db) = used_database(sql) {
            self.database = Some(db);
        }
        Ok(sink(Push::End { affected: if lines.started { None } else { affected }, insert_id: None, command: None, info: String::new() }))
    }
}

/// KILL QUERY of a query id, from a request of its own (outside the session, which is busy).
fn kill(url: &Url, tls: Option<&native_tls::TlsConnector>, user: &str, password: &str, qid: &str) -> Res<()> {
    let sql = format!("KILL QUERY WHERE query_id = {}", str_lit(qid));
    let mut req = Request::post(url, &params(None, None, &random_id(), false)).body(Body::text(&sql)).header("X-ClickHouse-User", user);
    if !password.is_empty() {
        req = req.header("X-ClickHouse-Key", password);
    }
    let res = http::send(&mut req, tls, &Opts::default(), None)?;
    if res.status != 200 {
        let status = res.status;
        return Err(ch_error(status, &res.text(1 << 16).unwrap_or_default()));
    }
    Ok(())
}

impl Driver for Clickhouse {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult> {
        if params.is_empty() {
            client::buffer_run(self, sql)
        } else {
            client::buffer_run(self, &bind(sql, params))
        }
    }

    /// One request per statement of the text (the HTTP interface takes one at a time).
    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        for p in super::split::split_sql(sql, Kind::Clickhouse.split_dialect(), false) {
            if !self.statement(&p.sql, full, sink)? {
                return Ok(());
            }
        }
        Ok(())
    }

    fn in_transaction(&mut self) -> bool {
        false
    }

    /// HTTP has no connection to lose: every statement reaches the server anew
    fn is_dead(&mut self) -> bool {
        false
    }

    fn version(&self) -> String {
        self.version.clone()
    }

    fn id(&self) -> Option<i64> {
        None
    }

    fn canceller(&self) -> Canceller {
        let (url, tls, user, password, running, abort) = (self.url.clone(), self.tls.clone(), self.user.clone(), self.password.clone(), self.running.clone(), self.abort.clone());
        Arc::new(move || {
            let qid = running.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let Some(qid) = qid else { return Ok(()) };
            let r = kill(&url, tls.as_ref(), &user, &password, &qid);
            // the answer of a killed query ends with its error soon; do not wait for it longer
            std::thread::sleep(Duration::from_millis(300));
            if running.lock().unwrap_or_else(|e| e.into_inner()).as_deref() == Some(qid.as_str()) {
                abort.abort();
            }
            r
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed_all(body: &str) -> (Vec<Push>, Option<SqlError>) {
        let mut l = Lines::default();
        let mut out = Vec::new();
        for line in body.lines() {
            match l.feed(line, false) {
                Ok(p) => out.extend(p),
                Err(e) => return (out, Some(e)),
            }
        }
        (out, None)
    }

    #[test]
    fn sql_clickhouse_rows() {
        let body = "[\"id\",\"name\",\"price\",\"tags\",\"at\",\"ok\",\"big\"]\n[\"UInt64\",\"Nullable(String)\",\"Decimal(10, 2)\",\"Array(String)\",\"DateTime\",\"Bool\",\"UInt64\"]\n[\"1\",\"a\",\"9.90\",[\"x\",\"y\"],\"2024-01-02 03:04:05\",true,\"18446744073709551615\"]\n[\"2\",null,\"0.10\",[],\"2024-01-03 00:00:00\",false,\"3\"]\n";
        let (out, err) = feed_all(body);
        assert!(err.is_none());
        let Push::Columns(cols) = &out[0] else { panic!("{:?}", out[0]) };
        assert_eq!(cols.iter().map(|c| (c.name.as_str(), c.cat)).collect::<Vec<_>>(), vec![("id", Cat::Num), ("name", Cat::Text), ("price", Cat::Num), ("tags", Cat::Json), ("at", Cat::Date), ("ok", Cat::Bool), ("big", Cat::Num)]);
        let Push::Row(r) = &out[1] else { panic!() };
        assert_eq!(r[0], Value::Int(1));
        assert_eq!(r[2], Value::Text("9.90".into()));
        assert_eq!(r[3], Value::Text("[\"x\",\"y\"]".into()));
        assert_eq!(r[5], Value::Bool(true));
        assert_eq!(r[6], Value::Text("18446744073709551615".into()));
        let Push::Row(r) = &out[2] else { panic!() };
        assert_eq!(r[1], Value::Null);
        assert_eq!(out.len(), 3);
        // an error after the stream started
        let (out, err) = feed_all("[\"n\"]\n[\"UInt64\"]\n[\"1\"]\nCode: 395. DB::Exception: Value passed to 'throwIf' function is non-zero. (FUNCTION_THROW_IF_VALUE_IS_NON_ZERO) (version 24.3.1.1)\n");
        assert_eq!(out.len(), 2);
        assert_eq!(err.unwrap().message, "Value passed to 'throwIf' function is non-zero. (FUNCTION_THROW_IF_VALUE_IS_NON_ZERO)");
        let (_, err) = feed_all("[\"n\"]\n[\"UInt64\"]\n__exception__\nCode: 241. DB::Exception: Memory limit exceeded. (MEMORY_LIMIT_EXCEEDED)\n52 abc\n__exception__\n");
        assert!(err.unwrap().message.starts_with("Memory limit exceeded"));
        // FORMAT chosen by the statement: text lines
        let (out, _) = feed_all("a,b\n1,2\n");
        assert!(matches!(&out[0], Push::Columns(c) if c[0].name == "result"));
        assert!(matches!(&out[1], Push::Row(r) if r[0] == Value::Text("a,b".into())));
        assert!(matches!(&out[2], Push::Row(r) if r[0] == Value::Text("1,2".into())));
        assert_eq!(value(&serde_json::json!(1.5), "Float64", false), Value::Float(1.5));
        assert_eq!(value(&serde_json::json!("nan"), "Float32", false), Value::Text("nan".into()));
        assert_eq!(value(&serde_json::json!(-3), "Int8", false), Value::Int(-3));
        assert_eq!(value(&serde_json::json!(3), "Float64", false), Value::Float(3.0));
        assert_eq!(base_type("LowCardinality(Nullable(String))"), "String");
    }

    #[test]
    fn sql_clickhouse_errors_and_params() {
        let e = ch_error(400, "Code: 62. DB::Exception: Syntax error: failed at position 8 ('FRO') (line 1, col 8): FRO x. Expected one of: ... (SYNTAX_ERROR) (version 24.3.1.1 (official build))\n");
        assert_eq!(e.status, 400);
        assert_eq!(e.position, Some(8));
        assert_eq!(e.detail.as_deref(), Some("Code 62"));
        assert!(e.message.starts_with("Syntax error: failed at position 8"));
        assert!(e.message.ends_with("(SYNTAX_ERROR)"));
        assert_eq!(ch_error(516, "Code: 516. DB::Exception: default: Authentication failed: password is incorrect, or there is no user with such name. (AUTHENTICATION_FAILED) (version 24.3.1.1 (official build))").status, 401);
        assert_eq!(ch_error(502, "").message, "ClickHouse answered 502.");
        assert_eq!(written_rows(Some("{\"read_rows\":\"0\",\"read_bytes\":\"0\",\"written_rows\":\"3\",\"written_bytes\":\"24\"}")), Some(3));
        assert_eq!(written_rows(None), None);
        let p = params(Some("my db"), Some("s1"), "q1", true);
        assert_eq!(p, "/?database=my%20db&session_id=s1&session_timeout=3600&query_id=q1&default_format=JSONCompactEachRowWithNamesAndTypes&output_format_json_quote_64bit_integers=1&output_format_json_quote_decimals=1&readonly=2");
        assert_eq!(bind("SELECT * FROM t WHERE a = {p1:String} AND b = {p2:Int64} AND c = {p3:String}", &[Value::Text("it's".into()), Value::Int(4)]), "SELECT * FROM t WHERE a = 'it\\'s' AND b = 4 AND c = NULL");
        assert_eq!(lit(&Value::Bin { bytes: vec![0xff], size: 1 }), "unhex('ff')");
        assert_eq!(used_database("USE `my``db`;"), Some("my`db".into()));
        assert_eq!(used_database(" use analytics "), Some("analytics".into()));
        assert_eq!(used_database("SELECT 1"), None);
        let cfg = Cfg { host: "ch.local".into(), port: 8123, ssl: "require".into(), ..Default::default() };
        assert_eq!(base_url(&cfg).unwrap().to_text(), "https://ch.local:8443");
        assert_eq!(base_url(&Cfg { host: "ch.local".into(), ..Default::default() }).unwrap().to_text(), "http://ch.local:8123");
        assert_eq!(base_url(&Cfg { host: "https://x.clickhouse.cloud:8443".into(), port: 8123, ..Default::default() }).unwrap().port, 8443);
        assert_eq!(base_url(&Cfg { host: "https://x.clickhouse.cloud".into(), port: 9443, ..Default::default() }).unwrap().port, 9443);
        assert_eq!(random_id().len(), 32);
    }

    #[test]
    fn sql_clickhouse_http_framing() {
        // a chunked streamed answer, read line by line as the driver reads it
        let raw = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nX-ClickHouse-Summary: {\"written_rows\":\"0\"}\r\n\r\n12\r\n[\"n\"]\n[\"UInt8\"]\n[1\r\n4\r\n]\n[2\r\n2\r\n]\n\r\n0\r\n\r\n";
        let res = http::response_of(raw);
        assert_eq!(written_rows(res.header("x-clickhouse-summary")), Some(0));
        let mut l = Lines::default();
        let mut rows = Vec::new();
        res.lines(|line| {
            for p in l.feed(line, false).unwrap() {
                if let Push::Row(r) = p {
                    rows.push(r);
                }
            }
            true
        })
        .unwrap();
        assert_eq!(rows, vec![vec![Value::Int(1)], vec![Value::Int(2)]]);
    }
}
