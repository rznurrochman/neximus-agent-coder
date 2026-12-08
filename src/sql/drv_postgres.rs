//! PostgreSQL and CockroachDB (the postgres crate; TLS through postgres-native-tls). Rows are read as they come (with back-pressure), and the binary values the
//! extended protocol gives are written out the way PostgreSQL itself writes them as text. A statement whose
//! columns have a type this file cannot write out is run once more through the simple (text) protocol, so every
//! type shows exactly as psql shows it; texts with several statements always go that way.
use super::client::{Canceller, Cfg, Driver, Push};
use super::*;
use postgres::fallible_iterator::FallibleIterator;
use postgres::types::{FromSql, Kind as TKind, Type};
use postgres::config::SslMode;
use postgres::{Client as PgClient, NoTls, SimpleQueryMessage};
use postgres_native_tls::MakeTlsConnector;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct Postgres {
    client: PgClient,
    /// the TLS of the connection (its cancel request goes the same way)
    tls: Option<MakeTlsConnector>,
    version: String,
    pid: Option<i64>,
    notices: Arc<Mutex<Vec<String>>>,
}

pub fn connect(cfg: &Cfg) -> Res<Box<dyn Driver>> {
    let cockroach = cfg.kind() == Kind::Cockroach;
    let tls = if client::tls_on(cfg) { Some(MakeTlsConnector::new(client::tls_connector(cfg)?)) } else { None };
    let notices: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = notices.clone();
    let mut config = postgres::Config::new();
    config
        .host(&cfg.host)
        .port(if cfg.port == 0 { if cockroach { 26257 } else { 5432 } } else { cfg.port })
        .user(&cfg.user)
        .password(&cfg.password)
        .dbname(cfg.database.as_deref().filter(|d| !d.is_empty()).unwrap_or(if cockroach { "defaultdb" } else { "postgres" }))
        .application_name("Neximus")
        .connect_timeout(Duration::from_secs(15))
        .keepalives(true)
        .ssl_mode(if tls.is_some() { SslMode::Require } else { SslMode::Disable })
        .notice_callback(move |n| {
            if let Ok(mut v) = sink.lock() {
                v.push(format!("{}: {}", n.severity(), n.message()));
            }
        });
    let mut client = match &tls {
        Some(t) => config.connect(t.clone()),
        None => config.connect(NoTls),
    }
    .map_err(err)?;
    let version = if cockroach { simple_first(&mut client, "SELECT version()").map(|v| cockroach_version(&v)).unwrap_or_default() } else { simple_first(&mut client, "SHOW server_version").unwrap_or_default() };
    let pid = simple_first(&mut client, "SELECT pg_backend_pid()").and_then(|p| p.parse().ok());
    Ok(Box::new(Postgres { client, tls, version, pid, notices }))
}

/// "CockroachDB CCL v24.1.0 (x86_64-pc-linux-gnu, ...)" -> "CockroachDB v24.1.0"
pub(crate) fn cockroach_version(text: &str) -> String {
    match text.split_whitespace().find(|w| w.starts_with('v') && w[1..].starts_with(|c: char| c.is_ascii_digit())) {
        Some(v) => format!("CockroachDB {v}"),
        None => text.trim().to_string(),
    }
}

fn simple_first(c: &mut PgClient, sql: &str) -> Option<String> {
    c.simple_query(sql).ok()?.into_iter().find_map(|m| match m {
        SimpleQueryMessage::Row(r) => r.get(0).map(String::from),
        _ => None,
    })
}

fn err(e: postgres::Error) -> SqlError {
    if let Some(db) = e.as_db_error() {
        let detail = [db.detail().map(String::from), db.hint().map(|h| format!("Hint: {h}"))].into_iter().flatten().collect::<Vec<_>>().join("\n");
        let position = match db.position() {
            Some(postgres::error::ErrorPosition::Original(p)) => Some(*p as usize),
            _ => None,
        };
        let code = db.code().code();
        return SqlError { status: if code == "28P01" || code == "28000" { 401 } else { 400 }, message: db.message().to_string(), position, detail: (!detail.is_empty()).then_some(detail), ..Default::default() };
    }
    let text = e.to_string();
    let source = std::error::Error::source(&e).map(|s| format!(": {s}")).unwrap_or_default();
    SqlError::new(if e.is_closed() { 502 } else { 400 }, format!("{text}{source}"))
}

/// A parameter in PostgreSQL's text format, whatever type the server inferred for it (it parses the text).
#[derive(Debug)]
pub(crate) struct TextParam(Option<String>);

impl postgres::types::ToSql for TextParam {
    fn to_sql(&self, _ty: &Type, out: &mut postgres::types::private::BytesMut) -> Result<postgres::types::IsNull, Box<dyn std::error::Error + Sync + Send>> {
        match &self.0 {
            Some(t) => {
                out.extend_from_slice(t.as_bytes());
                Ok(postgres::types::IsNull::No)
            }
            None => Ok(postgres::types::IsNull::Yes),
        }
    }
    fn accepts(_ty: &Type) -> bool {
        true
    }
    fn encode_format(&self, _ty: &Type) -> postgres::types::Format {
        postgres::types::Format::Text
    }
    postgres::types::to_sql_checked!();
}

pub(crate) fn text_param(v: &Value) -> TextParam {
    TextParam(match v {
        Value::Null => None,
        Value::Bool(b) => Some(if *b { "true".into() } else { "false".into() }),
        Value::Bin { bytes, .. } => Some(format!("\\x{}", hex(bytes))),
        other => Some(other.full_text()),
    })
}

/// The value of a column as the server sent it (binary), read with the column's type afterwards.
struct Raw(Option<Vec<u8>>);

impl<'a> FromSql<'a> for Raw {
    fn from_sql(_ty: &Type, raw: &'a [u8]) -> Result<Raw, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(Some(raw.to_vec())))
    }
    fn from_sql_null(_ty: &Type) -> Result<Raw, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Raw(None))
    }
    fn accepts(_ty: &Type) -> bool {
        true
    }
}

const NUM: &[u32] = &[20, 21, 23, 26, 700, 701, 790, 1700];
const DATE: &[u32] = &[1082, 1083, 1114, 1184, 1186, 1266];

fn nice(base: &str) -> &str {
    match base {
        "int2" => "smallint",
        "int4" => "integer",
        "int8" => "bigint",
        "float4" => "real",
        "float8" => "double precision",
        "bpchar" => "char",
        "bool" => "boolean",
        "timestamptz" => "timestamp with time zone",
        "timetz" => "time with time zone",
        other => other,
    }
}

fn column(c: &postgres::Column) -> Col {
    let ty = c.type_();
    let oid = ty.oid();
    let (array, base) = match ty.kind() {
        TKind::Array(e) => (true, e.name().to_string()),
        _ => (false, ty.name().to_string()),
    };
    let type_ = format!("{}{}", nice(&base), if array { "[]" } else { "" });
    let cat = if array {
        Cat::Text
    } else if NUM.contains(&oid) {
        Cat::Num
    } else if DATE.contains(&oid) {
        Cat::Date
    } else if oid == 16 {
        Cat::Bool
    } else if oid == 17 {
        Cat::Bin
    } else if oid == 114 || oid == 3802 {
        Cat::Json
    } else {
        Cat::Text
    };
    Col { name: c.name().to_string(), type_, cat, table_oid: c.table_oid().filter(|o| *o != 0), attnum: c.column_id().filter(|a| *a > 0), ..Default::default() }
}

// ---------- binary values written out as PostgreSQL writes them ----------

/// Types decode() knows. Others go through the simple protocol.
fn decodable(ty: &Type) -> bool {
    match ty.kind() {
        TKind::Enum(_) => true,
        TKind::Domain(t) => decodable(t),
        TKind::Array(e) => decodable(e),
        _ => matches!(
            ty.oid(),
            16 | 17 | 18 | 19 | 20 | 21 | 23 | 25 | 26 | 28 | 29 | 114 | 142 | 650 | 700 | 701 | 705 | 829 | 869 | 1042 | 1043 | 1082 | 1083 | 1114 | 1184 | 1186 | 1266 | 1700 | 2950 | 3802
        ) || ty.name() == "citext",
    }
}

fn be_i16(b: &[u8], at: usize) -> Option<i16> {
    b.get(at..at + 2).map(|s| i16::from_be_bytes([s[0], s[1]]))
}
fn be_i32(b: &[u8], at: usize) -> Option<i32> {
    b.get(at..at + 4).map(|s| i32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}
fn be_i64(b: &[u8], at: usize) -> Option<i64> {
    b.get(at..at + 8).map(|s| i64::from_be_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]))
}

/// (year, month, day) of a count of days since 1970-01-01.
pub fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// days from 1970-01-01 to 2000-01-01, PostgreSQL's epoch
const PG_EPOCH_DAYS: i64 = 10_957;

fn date_text(days_since_2000: i64) -> String {
    let (y, m, d) = civil(days_since_2000 + PG_EPOCH_DAYS);
    if y <= 0 {
        format!("{:04}-{m:02}-{d:02} BC", 1 - y)
    } else {
        format!("{y:04}-{m:02}-{d:02}")
    }
}

fn time_text(micros: i64) -> String {
    let (h, rest) = (micros / 3_600_000_000, micros % 3_600_000_000);
    let (mi, rest) = (rest / 60_000_000, rest % 60_000_000);
    let (s, us) = (rest / 1_000_000, rest % 1_000_000);
    let frac = if us > 0 { format!(".{:06}", us).trim_end_matches('0').to_string() } else { String::new() };
    format!("{h:02}:{mi:02}:{s:02}{frac}")
}

fn timestamp_text(micros: i64) -> String {
    if micros == i64::MAX {
        return "infinity".into();
    }
    if micros == i64::MIN {
        return "-infinity".into();
    }
    let days = micros.div_euclid(86_400_000_000);
    let rest = micros.rem_euclid(86_400_000_000);
    let date = date_text(days);
    match date.strip_suffix(" BC") {
        Some(d) => format!("{d} {} BC", time_text(rest)),
        None => format!("{date} {}", time_text(rest)),
    }
}

fn zone_text(seconds_east: i32) -> String {
    let sign = if seconds_east < 0 { '-' } else { '+' };
    let a = seconds_east.unsigned_abs();
    let (h, m, s) = (a / 3600, a % 3600 / 60, a % 60);
    if s != 0 {
        format!("{sign}{h:02}:{m:02}:{s:02}")
    } else if m != 0 {
        format!("{sign}{h:02}:{m:02}")
    } else {
        format!("{sign}{h:02}")
    }
}

fn interval_text(micros: i64, days: i32, months: i32) -> String {
    let mut parts: Vec<String> = Vec::new();
    let unit = |n: i64, one: &str, many: &str| format!("{n} {}", if n.abs() == 1 { one } else { many });
    let (years, mons) = (months / 12, months % 12);
    if years != 0 {
        parts.push(unit(years as i64, "year", "years"));
    }
    if mons != 0 {
        parts.push(unit(mons as i64, "mon", "mons"));
    }
    if days != 0 {
        parts.push(unit(days as i64, "day", "days"));
    }
    if micros != 0 || parts.is_empty() {
        let neg = micros < 0;
        let t = time_text(micros.abs());
        parts.push(format!("{}{t}", if neg { "-" } else { "" }));
    }
    parts.join(" ")
}

/// NUMERIC in its binary form: digits in base 10000.
fn numeric_text(b: &[u8]) -> Option<String> {
    let ndigits = be_i16(b, 0)? as usize;
    let weight = be_i16(b, 2)? as i32;
    let sign = be_i16(b, 4)? as u16;
    let dscale = be_i16(b, 6)? as usize;
    match sign {
        0xC000 => return Some("NaN".into()),
        0xD000 => return Some("Infinity".into()),
        0xF000 => return Some("-Infinity".into()),
        _ => {}
    }
    let digits: Vec<i32> = (0..ndigits).map(|i| be_i16(b, 8 + i * 2).map(|d| d as i32)).collect::<Option<_>>()?;
    let mut int = String::new();
    if weight < 0 {
        int.push('0');
    } else {
        for w in 0..=weight {
            let d = digits.get(w as usize).copied().unwrap_or(0);
            if int.is_empty() {
                int.push_str(&d.to_string());
            } else {
                int.push_str(&format!("{d:04}"));
            }
        }
    }
    let mut frac = String::new();
    if dscale > 0 {
        let mut i = weight + 1;
        while frac.len() < dscale {
            let d = if i >= 0 { digits.get(i as usize).copied().unwrap_or(0) } else { 0 };
            frac.push_str(&format!("{d:04}"));
            i += 1;
        }
        frac.truncate(dscale);
    }
    let sign = if sign == 0x4000 { "-" } else { "" };
    Some(if frac.is_empty() { format!("{sign}{int}") } else { format!("{sign}{int}.{frac}") })
}

fn inet_text(b: &[u8], cidr: bool) -> Option<String> {
    let family = *b.first()?;
    let bits = *b.get(1)? as u32;
    let len = *b.get(3)? as usize;
    let addr = b.get(4..4 + len)?;
    let (text, full) = if family == 2 || len == 4 {
        (std::net::Ipv4Addr::new(addr[0], addr[1], addr[2], addr[3]).to_string(), 32)
    } else {
        let mut a = [0u8; 16];
        a.copy_from_slice(addr.get(..16)?);
        (std::net::Ipv6Addr::from(a).to_string(), 128)
    };
    Some(if cidr || bits != full { format!("{text}/{bits}") } else { text })
}

fn uuid_text(b: &[u8]) -> Option<String> {
    let h = hex(b.get(..16)?);
    Some(format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]))
}

/// A value as text (None: not decoded; the caller then shows hex).
fn text_of(ty: &Type, b: &[u8]) -> Option<String> {
    if let TKind::Enum(_) = ty.kind() {
        return Some(String::from_utf8_lossy(b).into_owned());
    }
    if let TKind::Domain(t) = ty.kind() {
        return text_of(t, b);
    }
    if let TKind::Array(e) = ty.kind() {
        return array_text(e, b);
    }
    Some(match ty.oid() {
        16 => (if b.first()? != &0 { "true" } else { "false" }).into(),
        21 => be_i16(b, 0)?.to_string(),
        23 => be_i32(b, 0)?.to_string(),
        20 => be_i64(b, 0)?.to_string(),
        26 | 28 | 29 => (be_i32(b, 0)? as u32).to_string(),
        700 => {
            let f = f32::from_be_bytes(b.get(..4)?.try_into().ok()?);
            float_pg(f as f64, f.to_string())
        }
        701 => {
            let f = f64::from_be_bytes(b.get(..8)?.try_into().ok()?);
            float_pg(f, f.to_string())
        }
        1700 => numeric_text(b)?,
        3802 => String::from_utf8_lossy(b.get(1..)?).into_owned(),
        17 => format!("\\x{}", hex(b)),
        2950 => uuid_text(b)?,
        1082 => match be_i32(b, 0)? {
            i32::MAX => "infinity".into(),
            i32::MIN => "-infinity".into(),
            d => date_text(d as i64),
        },
        1083 => time_text(be_i64(b, 0)?),
        1266 => format!("{}{}", time_text(be_i64(b, 0)?), zone_text(-be_i32(b, 8)?)),
        1114 => timestamp_text(be_i64(b, 0)?),
        1184 => {
            let t = timestamp_text(be_i64(b, 0)?);
            if t.ends_with("infinity") { t } else { format!("{t}+00") }
        }
        1186 => interval_text(be_i64(b, 0)?, be_i32(b, 8)?, be_i32(b, 12)?),
        869 => inet_text(b, false)?,
        650 => inet_text(b, true)?,
        829 => b.get(..6)?.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(":"),
        _ => String::from_utf8_lossy(b).into_owned(),
    })
}

fn float_pg(f: f64, s: String) -> String {
    if f.is_nan() {
        "NaN".into()
    } else if f == f64::INFINITY {
        "Infinity".into()
    } else if f == f64::NEG_INFINITY {
        "-Infinity".into()
    } else {
        s
    }
}

/// An array in its binary form, written as {a,b,"c d",NULL}.
fn array_text(elem: &Type, b: &[u8]) -> Option<String> {
    let ndim = be_i32(b, 0)? as usize;
    if ndim == 0 {
        return Some("{}".into());
    }
    let mut dims = Vec::new();
    let mut at = 12;
    for _ in 0..ndim {
        dims.push(be_i32(b, at)? as usize);
        at += 8;
    }
    let mut items: Vec<String> = Vec::new();
    let total: usize = dims.iter().product();
    for _ in 0..total {
        let len = be_i32(b, at)?;
        at += 4;
        if len < 0 {
            items.push("NULL".into());
            continue;
        }
        let data = b.get(at..at + len as usize)?;
        at += len as usize;
        let t = text_of(elem, data)?;
        let quote = t.is_empty() || t.eq_ignore_ascii_case("null") || t.chars().any(|c| matches!(c, ',' | '{' | '}' | '"' | '\\') || c.is_whitespace());
        items.push(if quote { format!("\"{}\"", t.replace('\\', "\\\\").replace('"', "\\\"")) } else { t });
    }
    fn nest(items: &[String], dims: &[usize]) -> String {
        if dims.len() <= 1 {
            return format!("{{{}}}", items.join(","));
        }
        let step = items.len() / dims[0].max(1);
        let parts: Vec<String> = items.chunks(step.max(1)).map(|c| nest(c, &dims[1..])).collect();
        format!("{{{}}}", parts.join(","))
    }
    Some(nest(&items, &dims))
}

fn value(ty: &Type, col: &Col, raw: Option<Vec<u8>>, full: bool) -> Value {
    let Some(b) = raw else { return Value::Null };
    match ty.oid() {
        16 => return Value::Bool(b.first().is_some_and(|x| *x != 0)),
        17 => return Value::bin(b, full),
        // "char": the binary protocol sends an empty one as a NUL byte (attidentity, attgenerated...)
        18 => return Value::Text(String::from_utf8_lossy(&b).trim_matches('\0').to_string()),
        21 | 23 | 20 => {
            if let Some(t) = text_of(ty, &b) {
                if let Ok(i) = t.parse::<i64>() {
                    return Value::Int(i);
                }
            }
        }
        700 | 701 => {
            if let Some(t) = text_of(ty, &b) {
                if let Ok(f) = t.parse::<f64>() {
                    if f.is_finite() {
                        return Value::Float(f);
                    }
                }
                return Value::Text(t);
            }
        }
        _ => {}
    }
    let _ = col;
    match text_of(ty, &b) {
        Some(t) => Value::text(t, full),
        None => Value::Text(format!("\\x{}", hex(&b))),
    }
}

/// A value of the simple (text) protocol: booleans arrive as t / f.
fn text_value(text: Option<&str>, col: &Col, full: bool) -> Value {
    match text {
        None => Value::Null,
        Some(t) => match col.cat {
            Cat::Bool => Value::Bool(t == "t"),
            Cat::Num if !t.contains('.') && !t.contains('e') => t.parse::<i64>().map(Value::Int).unwrap_or_else(|_| Value::text(t.to_string(), full)),
            Cat::Bin => match t.strip_prefix("\\x") {
                Some(h) => Value::bin((0..h.len() / 2).filter_map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()).collect(), full),
                None => Value::text(t.to_string(), full),
            },
            _ => Value::text(t.to_string(), full),
        },
    }
}

fn command_of(sql: &str) -> Option<String> {
    let w: String = split::strip_comments(sql).trim_start().chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    (!w.is_empty()).then(|| w.to_uppercase())
}

impl Postgres {
    /// The simple protocol: every statement of the text, every value as text. cols: the columns as a prepare
    /// described them (for their types), when there is one statement.
    fn simple(&mut self, sql: &str, cols: Option<Vec<Col>>, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        let messages = self.client.simple_query(sql).map_err(err)?;
        let mut current: Option<Vec<Col>> = None;
        for m in messages {
            match m {
                SimpleQueryMessage::RowDescription(desc) => {
                    let c: Vec<Col> = match &cols {
                        Some(c) if c.len() == desc.len() => c.clone(),
                        _ => desc.iter().map(|d| Col { name: d.name().to_string(), type_: "text".into(), ..Default::default() }).collect(),
                    };
                    if !sink(Push::Columns(c.clone())) {
                        return Ok(());
                    }
                    current = Some(c);
                }
                SimpleQueryMessage::Row(r) => {
                    let Some(c) = &current else { continue };
                    let row: Vec<Value> = c.iter().enumerate().map(|(i, col)| text_value(r.get(i), col, full)).collect();
                    if !sink(Push::Row(row)) {
                        return Ok(());
                    }
                }
                SimpleQueryMessage::CommandComplete(n) => {
                    let end = if current.take().is_some() { Push::End { affected: None, insert_id: None, command: None, info: String::new() } } else { Push::End { affected: Some(n), insert_id: None, command: None, info: String::new() } };
                    if !sink(end) {
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

impl Driver for Postgres {
    fn exec(&mut self, sql: &str, params: &[Value]) -> Res<QResult> {
        if params.is_empty() {
            return client::buffer_run(self, sql);
        }
        // parameters go in the text format with the types the server inferred, as psql and the Electron app
        // (node-postgres) send them: "5" becomes an integer for an integer column, "true" a boolean...
        let stmt = self.client.prepare(sql).map_err(err)?;
        let texts: Vec<TextParam> = params.iter().map(text_param).collect();
        let refs: Vec<&(dyn postgres::types::ToSql + Sync)> = texts.iter().map(|t| t as &(dyn postgres::types::ToSql + Sync)).collect();
        let cols: Vec<Col> = stmt.columns().iter().map(column).collect();
        if cols.is_empty() {
            let n = self.client.execute(&stmt, &refs).map_err(err)?;
            return Ok(QResult { affected: Some(n), command: command_of(sql), ..Default::default() });
        }
        let types: Vec<Type> = stmt.columns().iter().map(|c| c.type_().clone()).collect();
        let rows = self.client.query(&stmt, &refs).map_err(err)?;
        let rows = rows
            .iter()
            .map(|r| (0..cols.len()).map(|i| value(&types[i], &cols[i], r.try_get::<_, Raw>(i).ok().and_then(|x| x.0), false)).collect())
            .collect();
        Ok(QResult { columns: cols, rows, ..Default::default() })
    }

    fn run(&mut self, sql: &str, full: bool, sink: &mut dyn FnMut(Push) -> bool) -> Res<()> {
        let stmt = match self.client.prepare(sql) {
            Ok(s) => s,
            // a text with several statements cannot be prepared: run it the simple way, unpaged
            Err(e) if e.as_db_error().is_some_and(|d| d.code().code() == "42601" && d.message().contains("multiple commands")) => return self.simple(sql, None, full, sink),
            Err(e) => return Err(err(e)),
        };
        let cols: Vec<Col> = stmt.columns().iter().map(column).collect();
        if cols.is_empty() {
            let n = self.client.execute(&stmt, &[]).map_err(err)?;
            let command = command_of(sql);
            let counts = matches!(command.as_deref(), Some("INSERT" | "UPDATE" | "DELETE" | "MERGE" | "COPY" | "MOVE" | "FETCH" | "WITH"));
            sink(Push::End { affected: counts.then_some(n), insert_id: None, command, info: String::new() });
            return Ok(());
        }
        if !stmt.columns().iter().all(|c| decodable(c.type_())) {
            return self.simple(sql, Some(cols), full, sink);
        }
        let types: Vec<Type> = stmt.columns().iter().map(|c| c.type_().clone()).collect();
        if !sink(Push::Columns(cols.clone())) {
            return Ok(());
        }
        let mut it = self.client.query_raw(&stmt, std::iter::empty::<&(dyn postgres::types::ToSql + Sync)>()).map_err(err)?;
        while let Some(row) = it.next().map_err(err)? {
            let values: Vec<Value> = (0..cols.len()).map(|i| value(&types[i], &cols[i], row.try_get::<_, Raw>(i).ok().and_then(|x| x.0), full)).collect();
            if !sink(Push::Row(values)) {
                return Ok(());
            }
        }
        sink(Push::End { affected: None, insert_id: None, command: command_of(sql), info: String::new() });
        Ok(())
    }

    fn in_transaction(&mut self) -> bool {
        simple_first(&mut self.client, "SELECT now() <> statement_timestamp()").map(|v| v == "t").unwrap_or(false)
    }

    fn is_dead(&mut self) -> bool {
        self.client.is_closed()
    }

    fn version(&self) -> String {
        self.version.clone()
    }

    fn id(&self) -> Option<i64> {
        self.pid
    }

    fn canceller(&self) -> Canceller {
        let token = self.client.cancel_token();
        let tls = self.tls.clone();
        Arc::new(move || match &tls {
            Some(t) => token.cancel_query(t.clone()).map_err(err),
            None => token.cancel_query(NoTls).map_err(err),
        })
    }

    fn take_notices(&mut self) -> Vec<String> {
        self.notices.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_and_times() {
        assert_eq!(date_text(0), "2000-01-01");
        assert_eq!(date_text(-1), "1999-12-31");
        assert_eq!(date_text(9132), "2025-01-01");
        assert_eq!(timestamp_text(86_400_000_000 + 3_723_500_000), "2000-01-02 01:02:03.5");
        assert_eq!(time_text(45_296_000_001), "12:34:56.000001");
        assert_eq!(interval_text(3_723_000_000, 3, 14), "1 year 2 mons 3 days 01:02:03");
        assert_eq!(interval_text(0, 0, 0), "00:00:00");
        assert_eq!(zone_text(3600), "+01");
        assert_eq!(zone_text(-(5 * 3600 + 1800)), "-05:30");
    }

    #[test]
    fn numerics() {
        // 1234.5600: ndigits 2, weight 0, sign +, dscale 4: [1234, 5600]
        let b = [0, 2, 0, 0, 0, 0, 0, 4, 0x04, 0xD2, 0x15, 0xE0];
        assert_eq!(numeric_text(&b).as_deref(), Some("1234.5600"));
        // -0.05: weight -1, digits [500], dscale 2
        let b = [0, 1, 0xFF, 0xFF, 0x40, 0, 0, 2, 0x01, 0xF4];
        assert_eq!(numeric_text(&b).as_deref(), Some("-0.05"));
        // 10000: weight 1, digits [1]
        let b = [0, 1, 0, 1, 0, 0, 0, 0, 0, 1];
        assert_eq!(numeric_text(&b).as_deref(), Some("10000"));
    }

    #[test]
    fn addresses_and_ids() {
        assert_eq!(inet_text(&[2, 32, 0, 4, 10, 0, 0, 1], false).as_deref(), Some("10.0.0.1"));
        assert_eq!(inet_text(&[2, 24, 1, 4, 10, 0, 0, 0], true).as_deref(), Some("10.0.0.0/24"));
        assert_eq!(uuid_text(&[0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0, 1, 2, 3, 4, 5, 6, 7]).as_deref(), Some("12345678-9abc-def0-0001-020304050607"));
    }

    #[test]
    fn arrays() {
        // int4[] {1,NULL,3}: ndim 1, has null 1, elem oid 23, dim 3 lbound 1, items
        let mut b = vec![0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 23, 0, 0, 0, 3, 0, 0, 0, 1];
        b.extend_from_slice(&[0, 0, 0, 4, 0, 0, 0, 1, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 4, 0, 0, 0, 3]);
        assert_eq!(array_text(&Type::INT4, &b).as_deref(), Some("{1,NULL,3}"));
        let mut t = vec![0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 25, 0, 0, 0, 2, 0, 0, 0, 1];
        t.extend_from_slice(&[0, 0, 0, 3, b'a', b' ', b'b', 0, 0, 0, 1, b'c']);
        assert_eq!(array_text(&Type::TEXT, &t).as_deref(), Some("{\"a b\",c}"));
    }
}
