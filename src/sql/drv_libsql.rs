//! libSQL / Turso over HTTP: the "hrana" pipeline API (POST /v2/pipeline). cfg.host is the URL (libsql://x.turso.io
//! is https://x.turso.io; http://127.0.0.1:8080 for a local sqld) and cfg.password the auth token (Bearer).
//!
//! The stream is kept open between statements through its baton, so a transaction, PRAGMA foreign_keys and temp
//! tables last for the connection, as on a local SQLite file; a stream the server let expire while no transaction
//! was open is replaced without a word. Values travel typed: integers as strings, floats, text, base64 blobs, null.
//! Cancel shuts the socket of the running request (hrana has no cancel); the server may finish the statement.
use super::client::{Canceller, Cfg, Driver, Push};
use super::http::{self, Abort, Body, Opts, Request, Url};
use super::*;
use serde_json::{json, Value as J};
use std::sync::Arc;
use std::time::Duration;

pub struct Libsql {
    url: Url,
    tls: Option<native_tls::TlsConnector>,
    token: String,
    baton: Option<String>,
    /// where the server asked the next requests of the stream to go (base_url)
    stream_url: Option<Url>,
    in_tx: bool,
    version: String,
    abort: Abort,
}

fn is_local(host: &str) -> bool {
    host == "localhost" || host.starts_with("127.") || host == "::1" || host == "[::1]"
}

/// The http(s) URL of a database: libsql:// and wss:// are https (http for localhost), ws:// is http; a bare host is
/// https (http for localhost). cfg.port is used when the address has none.
pub(crate) fn libsql_url(cfg: &Cfg) -> Res<Url> {
    let raw = cfg.host.trim();
    if raw.is_empty() {
        return Err(SqlError::bad("Give the database URL (libsql://name-org.turso.io or http://127.0.0.1:8080)."));
    }
    let (scheme, rest) = raw.split_once("://").unwrap_or(("", raw));
    let host_part = rest.split(['/', '?']).next().unwrap_or(rest);
    let bare_host = host_part.rsplit_once(':').map(|(h, _)| h).unwrap_or(host_part);
    let https = match scheme.to_ascii_lowercase().as_str() {
        "https" | "wss" => true,
        "http" | "ws" => false,
        "libsql" | "" => !is_local(bare_host),
        other => return Err(SqlError::bad(format!("\"{other}://\" is not a libSQL address."))),
    };
    let rest = rest.split('?').next().unwrap_or(rest);
    let mut url = Url::parse(&format!("{}://{rest}", if https { "https" } else { "http" }))?;
    if !host_part.contains(':') && cfg.port != 0 {
        url.port = cfg.port;
    }
    Ok(url)
}

pub fn connect(cfg: &Cfg) -> Res<Box<dyn Driver>> {
    let url = libsql_url(cfg)?;
    let tls = http::tls_for(&url, cfg)?;
    let mut d = Libsql { url, tls, token: cfg.password.trim().to_string(), baton: None, stream_url: None, in_tx: false, version: String::new(), abort: Abort::default() };
    let v = d.exec("SELECT sqlite_version()", &[])?;
    d.version = format!("libSQL (SQLite {})", v.text(0, 0));
    Ok(Box::new(d))
}

// ---------- hrana values ----------

pub(crate) fn encode_value(v: &Value) -> J {
    use base64::Engine;
    match v {
        Value::Null => json!({"type": "null"}),
        Value::Bool(b) => json!({"type": "integer", "value": if *b { "1" } else { "0" }}),
        Value::Int(i) => json!({"type": "integer", "value": i.to_string()}),
        Value::Float(f) if f.is_finite() => json!({"type": "float", "value": f}),
        Value::Float(f) => json!({"type": "text", "value": f.to_string()}),
        Value::Text(s) | Value::Cut { text: s, .. } => json!({"type": "text", "value": s}),
        Value::Bin { bytes, .. } => json!({"type": "blob", "base64": base64::engine::general_purpose::STANDARD_NO_PAD.encode(bytes)}),
    }
}

pub(crate) fn decode_value(v: &J, full: bool) -> Value {
    use base64::Engine;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str());
    match s("type").unwrap_or("null") {
        "integer" => {
            let t = v.get("value").map(|x| x.as_str().map(String::from).unwrap_or_else(|| x.to_string())).unwrap_or_default();
            t.parse::<i64>().map(Value::Int).unwrap_or(Value::Text(t))
        }
        "float" => v.get("value").and_then(|x| x.as_f64()).map(Value::Float).unwrap_or(Value::Null),
        "text" => Value::text(s("value").unwrap_or("").to_string(), full),
        "blob" => {
            let b64 = s("base64").unwrap_or("").trim_end_matches('=');
            Value::bin(base64::engine::general_purpose::STANDARD_NO_PAD.decode(b64).unwrap_or_default(), full)
        }
        _ => Value::Null,
    }
}

/// The body of a pipeline: one execute (with its positional arguments), the stream's baton.
pub(crate) fn pipeline_body(baton: Option<&str>, sql: &str, args: &[Value], close: bool) -> J {
    let mut requests = vec![json!({"type": "execute", "stmt": {"sql": sql, "args": args.iter().map(encode_value).collect::<Vec<_>>(), "want_rows": true}})];
    if close {
        requests.push(json!({"type": "close"}));
    }
    json!({"baton": baton, "requests": requests})
}

/// What an execute gave: its columns and rows (a statement without rows has no columns), the rows it changed and
/// the last rowid.
#[derive(Debug, Default)]
pub(crate) struct Executed {
    pub columns: Vec<Col>,
    pub rows: Vec<Vec<Value>>,
    pub affected: Option<u64>,
    pub last_rowid: Option<String>,
}

/// The answer of a pipeline -> (new baton, base_url, the first result or its error).
pub(crate) fn parse_pipeline(body: &J, full: bool) -> (Option<String>, Option<String>, Res<Executed>) {
    let baton = body.get("baton").and_then(|b| b.as_str()).map(String::from);
    let base = body.get("base_url").and_then(|b| b.as_str()).map(String::from);
    let Some(first) = body.get("results").and_then(|r| r.as_array()).and_then(|r| r.first()) else {
        return (baton, base, Err(SqlError::new(502, "libSQL sent no result.")));
    };
    if first.get("type").and_then(|t| t.as_str()) == Some("error") {
        let e = &first["error"];
        let msg = e.get("message").and_then(|m| m.as_str()).unwrap_or("The statement failed.").to_string();
        let code = e.get("code").and_then(|c| c.as_str()).map(String::from);
        let status = if code.as_deref().is_some_and(|c| c.contains("AUTH")) { 401 } else { 400 };
        return (baton, base, Err(SqlError { status, message: msg, detail: code, ..Default::default() }));
    }
    let r = &first["response"]["result"];
    let rows_json = r.get("rows").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let rows: Vec<Vec<Value>> = rows_json.iter().map(|row| row.as_array().map(|cells| cells.iter().map(|c| decode_value(c, full)).collect()).unwrap_or_default()).collect();
    let cols_json = r.get("cols").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    let columns = cols_json
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let decl = c.get("decltype").and_then(|d| d.as_str()).unwrap_or("").to_string();
            // an expression has no declared type: tell its kind by its first value
            let cat = if decl.is_empty() {
                match rows.first().and_then(|r| r.get(i)) {
                    Some(Value::Int(_)) | Some(Value::Float(_)) => Cat::Num,
                    Some(Value::Bin { .. }) => Cat::Bin,
                    _ => Cat::Text,
                }
            } else {
                super::drv_sqlite::cat_of(&decl)
            };
            Col { name: c.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(), type_: decl, cat, ..Default::default() }
        })
        .collect();
    let affected = r.get("affected_row_count").and_then(|a| a.as_u64());
    let last_rowid = r.get("last_insert_rowid").and_then(|x| x.as_str().map(String::from).or_else(|| x.as_i64().map(|i| i.to_string())));
    (baton, base, Ok(Executed { columns, rows, affected, last_rowid }))
}

/// The message of an HTTP error answer of sqld / Turso.
fn http_error(status: u16, body: &str) -> SqlError {
    let msg = serde_json::from_str::<J>(body).ok().and_then(|v| v.get("message").or_else(|| v.get("error")).and_then(|m| m.as_str()).map(String::from)).unwrap_or_else(|| body.trim().to_string());
    let msg = if msg.is_empty() { format!("libSQL answered {status}.") } else { msg };
    SqlError::new(if status == 401 || status == 403 { 401 } else if status >= 500 { 502 } else { 400 }, msg)
}

impl Libsql {
    /// One statement through the pipeline (the stream stays open).
    fn execute(&mut self, sql: &str, args: &[Value], full: bool) -> Res<Executed> {
        let mut retried = false;
        loop {
            let target = self.stream_url.clone().unwrap_or_else(|| self.url.clone());
            let mut req = Request::post(&target, "/v2/pipeline").body(Body::json(&pipeline_body(self.baton.as_deref(), sql, args, false)));
            if !self.token.is_empty() {
                req = req.header("Authorization", &format!("Bearer {}", self.token));
            }
            let sent = http::send(&mut req, self.tls.as_ref(), &Opts { connect: Duration::from_secs(15), read: None }, Some(&self.abort));
            self.abort.clear();
            let res = match sent {
                Ok(r) => r,
                Err(e) => {
                    // the stream is lost with the request
                    self.forget_stream();
                    return Err(e);
                }
            };
            let status = res.status;
            let body = res.text(256 << 20)?;
            if status != 200 {
                let e = http_error(status, &body);
                let stream_gone = self.baton.is_some() && (e.message.to_lowercase().contains("baton") || e.message.to_lowercase().contains("stream"));
                self.forget_stream();
                // an expired stream outside a transaction: start a new one
                if stream_gone && !self.in_tx && !retried {
                    retried = true;
                    continue;
                }
                return Err(e);
            }
            let json: J = serde_json::from_str(&body).map_err(|e| SqlError::new(502, format!("Unexpected answer from libSQL: {e}")))?;
            let (baton, base, result) = parse_pipeline(&json, full);
            self.baton = baton;
            if let Some(b) = base.filter(|b| !b.is_empty()) {
                self.stream_url = Url::parse(&b).ok();
            }
            return result;
        }
    }

    fn forget_stream(&mut self) {
        self.baton = None;
        self.stream_url = None;
        self.in_tx = false;
    }
}

impl Driver for Libsql {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult> {
        if params.is_empty() {
            return client::buffer_run(self, sql);
        }
        let r = self.execute(sql, params, false)?;
        Ok(QResult { affected: (r.columns.is_empty()).then_some(r.affected).flatten(), insert_id: r.last_rowid.filter(|i| i != "0"), columns: r.columns, rows: r.rows, command: None })
    }

    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        for p in super::split::split_sql(sql, Kind::Libsql.split_dialect(), false) {
            let class = super::split::classify(&p.sql);
            let r = self.execute(&p.sql, &[], full)?;
            match class.tx {
                Some("begin") => self.in_tx = true,
                Some(_) => self.in_tx = false,
                None => {}
            }
            if !r.columns.is_empty() {
                if !sink(Push::Columns(r.columns)) {
                    return Ok(());
                }
                for row in r.rows {
                    if !sink(Push::Row(row)) {
                        return Ok(());
                    }
                }
                if !sink(Push::End { affected: None, insert_id: None, command: None, info: String::new() }) {
                    return Ok(());
                }
            } else if !sink(Push::End { affected: r.affected, insert_id: r.last_rowid.filter(|i| i != "0"), command: None, info: String::new() }) {
                return Ok(());
            }
        }
        Ok(())
    }

    fn in_transaction(&mut self) -> bool {
        self.in_tx
    }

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
        let abort = self.abort.clone();
        Arc::new(move || {
            abort.abort();
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sql_libsql_urls() {
        let url = |host: &str, port: u16| libsql_url(&Cfg { host: host.into(), port, ..Default::default() }).map(|u| u.to_text());
        assert_eq!(url("libsql://db-me.turso.io", 0).unwrap(), "https://db-me.turso.io");
        assert_eq!(url("db-me.turso.io", 0).unwrap(), "https://db-me.turso.io");
        assert_eq!(url("http://127.0.0.1:8080", 0).unwrap(), "http://127.0.0.1:8080");
        assert_eq!(url("libsql://127.0.0.1:8080", 0).unwrap(), "http://127.0.0.1:8080");
        assert_eq!(url("localhost", 8080).unwrap(), "http://localhost:8080");
        assert_eq!(url("wss://db.example.com/?tls=1", 0).unwrap(), "https://db.example.com");
        assert!(url("ftp://x", 0).is_err());
        assert!(url("", 0).is_err());
    }

    #[test]
    fn sql_libsql_hrana() {
        let args = [Value::Int(42), Value::Float(1.5), Value::Text("hi".into()), Value::Null, Value::Bin { bytes: vec![1, 2, 3, 4], size: 4 }, Value::Bool(true)];
        let body = pipeline_body(Some("b1"), "INSERT INTO t VALUES (?, ?, ?, ?, ?, ?)", &args, false);
        assert_eq!(
            body,
            json!({"baton": "b1", "requests": [{"type": "execute", "stmt": {"sql": "INSERT INTO t VALUES (?, ?, ?, ?, ?, ?)", "args": [
                {"type": "integer", "value": "42"}, {"type": "float", "value": 1.5}, {"type": "text", "value": "hi"}, {"type": "null"}, {"type": "blob", "base64": "AQIDBA"}, {"type": "integer", "value": "1"}
            ], "want_rows": true}}]})
        );
        assert_eq!(pipeline_body(None, "SELECT 1", &[], true)["requests"][1], json!({"type": "close"}));
        assert_eq!(pipeline_body(None, "SELECT 1", &[], true)["baton"], J::Null);
        for v in &args[..5] {
            assert_eq!(&decode_value(&encode_value(v), true), v);
        }
        assert_eq!(decode_value(&json!({"type": "blob", "base64": "AQIDBA=="}), true), Value::Bin { bytes: vec![1, 2, 3, 4], size: 4 });
        assert_eq!(decode_value(&json!({"type": "integer", "value": "9223372036854775807"}), true), Value::Int(i64::MAX));
        let answer = json!({"baton": "b2", "base_url": null, "results": [
            {"type": "ok", "response": {"type": "execute", "result": {
                "cols": [{"name": "id", "decltype": "INTEGER"}, {"name": "name", "decltype": "TEXT"}, {"name": "n", "decltype": null}],
                "rows": [[{"type": "integer", "value": "1"}, {"type": "text", "value": "a"}, {"type": "float", "value": 2.5}], [{"type": "integer", "value": "2"}, {"type": "null"}, {"type": "float", "value": 3.0}]],
                "affected_row_count": 0, "last_insert_rowid": null, "replication_index": "5"}}}
        ]});
        let (baton, base, r) = parse_pipeline(&answer, false);
        assert_eq!((baton.as_deref(), base), (Some("b2"), None));
        let r = r.unwrap();
        assert_eq!(r.columns.iter().map(|c| (c.name.as_str(), c.cat)).collect::<Vec<_>>(), vec![("id", Cat::Num), ("name", Cat::Text), ("n", Cat::Num)]);
        assert_eq!(r.rows[1], vec![Value::Int(2), Value::Null, Value::Float(3.0)]);
        let insert = json!({"baton": null, "results": [{"type": "ok", "response": {"type": "execute", "result": {"cols": [], "rows": [], "affected_row_count": 3, "last_insert_rowid": "17"}}}]});
        let r = parse_pipeline(&insert, false).2.unwrap();
        assert_eq!((r.affected, r.last_rowid.as_deref(), r.columns.len()), (Some(3), Some("17"), 0));
        let err = json!({"baton": "b3", "results": [{"type": "error", "error": {"message": "SQLite error: no such table: x", "code": "SQLITE_ERROR"}}]});
        let (baton, _, r) = parse_pipeline(&err, false);
        assert_eq!(baton.as_deref(), Some("b3"));
        let e = r.unwrap_err();
        assert_eq!((e.status, e.message.as_str(), e.detail.as_deref()), (400, "SQLite error: no such table: x", Some("SQLITE_ERROR")));
        assert_eq!(http_error(401, "{\"error\": \"Unauthorized: invalid token\"}").status, 401);
        assert_eq!(http_error(400, "{\"message\": \"The stream has expired due to inactivity\"}").message, "The stream has expired due to inactivity");
        assert_eq!(http_error(500, "").message, "libSQL answered 500.");
    }
}
