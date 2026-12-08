//! The type mapping between engines, shared by Generate SQL (the dialect converter) and the data transfer: a type of
//! one engine is read into a neutral shape (`Generic`) and written the way the other engine spells it, so every pair
//! of engine families is covered by one table. The user's own rules (the "Type mapping…" dialog, setting
//! `sqlTypeMap`) come first. `map_type` is cheap and safe on any thread: the rules are cached in memory and reloaded
//! when the dialog saves them.
use super::*;
use std::sync::{Arc, OnceLock, RwLock};

/// A column type written for another engine, and what could not be kept (shown as a comment, never silently).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Mapped {
    pub type_: String,
    pub note: Option<String>,
}

impl Mapped {
    fn new(t: impl Into<String>) -> Mapped {
        Mapped {
            type_: t.into(),
            note: None,
        }
    }
    fn note(t: impl Into<String>, note: impl Into<String>) -> Mapped {
        Mapped {
            type_: t.into(),
            note: Some(note.into()),
        }
    }
}

/// The type `type_text` of engine `from` as engine `to` writes it.
pub fn map_type(from: Kind, to: Kind, type_text: &str) -> Mapped {
    let text = type_text.trim();
    if let Some(m) = by_rule(&rules_cached(), from, to, text) {
        return m;
    }
    builtin(from, to, text)
}

/// The built-in mapping only (what "Reset" goes back to).
pub fn builtin(from: Kind, to: Kind, type_text: &str) -> Mapped {
    let text = type_text.trim();
    if text.is_empty() {
        return match to.family() {
            Kind::Sqlite => Mapped::new(""),
            _ => Mapped::note(
                render_plain(to, &Generic::Text(Size::Normal)),
                "the column had no type",
            ),
        };
    }
    let g = parse(from, text);
    render(to, &g, text)
}

/// The engine families the mapping knows (one per `Kind::family()`).
pub const FAMILIES: [Kind; 6] = [
    Kind::Mysql,
    Kind::Postgres,
    Kind::Sqlite,
    Kind::Mssql,
    Kind::Duckdb,
    Kind::Clickhouse,
];

/// The values of an ENUM('a','b') / Enum8('a' = 1) type, None for other types.
pub fn enum_values(type_text: &str) -> Option<Vec<String>> {
    let p = Parts::of(type_text);
    if p.base == "enum" || p.base == "enum8" || p.base == "enum16" {
        Some(
            p.args
                .iter()
                .map(|a| unquote_value(a.split('=').next().unwrap_or(a).trim()))
                .collect(),
        )
    } else {
        None
    }
}

/// The type is a boolean on this engine (tinyint(1) / bit on MySQL, bit on SQL Server, Bool on ClickHouse...).
pub fn is_bool(kind: Kind, type_text: &str) -> bool {
    !type_text.trim().is_empty() && parse(kind, type_text) == Generic::Bool
}

/// ClickHouse spells a nullable column as Nullable(T).
pub fn clickhouse_nullable(type_text: &str) -> String {
    let t = type_text.trim();
    if t.to_lowercase().starts_with("nullable(") {
        t.to_string()
    } else {
        format!("Nullable({t})")
    }
}

// ---------- the neutral shape ----------

#[derive(Debug, Clone, Copy, PartialEq)]
enum Size {
    Tiny,
    Normal,
    Medium,
    Long,
}

#[derive(Debug, Clone, PartialEq)]
enum Generic {
    Bool,
    /// bits (8, 16, 24, 32, 64, 128), unsigned
    Int(u16, bool),
    Decimal(Option<u32>, Option<u32>),
    /// 32 or 64
    Float(u8),
    Money,
    Char(Option<u32>),
    /// None: no length given; Some(0): MAX
    Varchar(Option<u32>),
    Text(Size),
    Date,
    /// with time zone, fractional digits
    Time(bool, Option<u32>),
    Timestamp(bool, Option<u32>),
    Interval,
    Year,
    Json,
    Jsonb,
    Xml,
    Uuid,
    Binary(Option<u32>),
    /// Some(0): MAX
    Varbinary(Option<u32>),
    Blob(Size),
    Bit(Option<u32>),
    Enum(Vec<String>),
    Set(Vec<String>),
    Inet,
    Cidr,
    Macaddr,
    /// the source's name (point, geometry, geography...)
    Spatial(String),
    Array(Box<Generic>),
    /// a type the table does not know: kept as written
    Unknown(String),
}

/// A type text broken into its parts: `timestamp(3) with time zone`, `int(11) unsigned zerofill`, `integer[]`.
#[derive(Debug, Clone, Default, PartialEq)]
struct Parts {
    /// lowercase, single spaces, without the arguments and the modifiers below
    base: String,
    args: Vec<String>,
    unsigned: bool,
    tz: bool,
    /// [] dimensions
    array: usize,
}

impl Parts {
    fn of(text: &str) -> Parts {
        let mut t = text.trim().to_string();
        // ClickHouse wrappers: the column's nullability / storage, not its type
        loop {
            let l = t.to_lowercase();
            let inner = ["nullable(", "lowcardinality("]
                .iter()
                .find(|w| l.starts_with(*w) && l.ends_with(')'))
                .map(|w| t[w.len()..t.len() - 1].to_string());
            match inner {
                Some(i) => t = i.trim().to_string(),
                None => break,
            }
        }
        let mut array = 0;
        loop {
            let tt = t.trim_end().to_string();
            if tt.ends_with(']') {
                if let Some(open) = tt.rfind('[') {
                    // [nvarchar] is a quoted name, not an array
                    if open > 0 {
                        t = tt[..open].to_string();
                        array += 1;
                        continue;
                    }
                }
            }
            if tt.to_lowercase().ends_with(" array") {
                t = tt[..tt.len() - 6].to_string();
                array += 1;
                continue;
            }
            break;
        }
        let (head, args, rest) = match t.find('(') {
            Some(open) => {
                let close = matching(&t, open).unwrap_or(t.len());
                let inner = t.get(open + 1..close).unwrap_or("");
                (
                    t[..open].to_string(),
                    split_args(inner),
                    t.get(close + 1..).unwrap_or("").to_string(),
                )
            }
            None => (t.clone(), Vec::new(), String::new()),
        };
        let clean = |s: &str| s.replace(['[', ']', '"', '`'], "").to_lowercase();
        let mut words: Vec<String> = clean(&head).split_whitespace().map(String::from).collect();
        words.extend(clean(&rest).split_whitespace().map(String::from));
        let mut p = Parts {
            array,
            args,
            ..Default::default()
        };
        let mut out: Vec<String> = Vec::new();
        let mut i = 0;
        while i < words.len() {
            let w = words[i].as_str();
            let next = |k: usize| words.get(i + k).map(|s| s.as_str()).unwrap_or("");
            match w {
                "unsigned" => p.unsigned = true,
                "signed" | "zerofill" if !out.is_empty() => {}
                "with" if next(1) == "time" && next(2) == "zone" => {
                    p.tz = true;
                    i += 2;
                }
                "with" if next(1) == "local" && next(2) == "time" => {
                    p.tz = true;
                    i += 3;
                }
                "without" if next(1) == "time" && next(2) == "zone" => i += 2,
                "character" if next(1) == "set" => i += 2,
                "charset" | "collate" => i += 1,
                _ => out.push(w.to_string()),
            }
            i += 1;
        }
        p.base = out.join(" ");
        p
    }
    fn arg(&self, i: usize) -> Option<u32> {
        self.args.get(i).and_then(|a| a.trim().parse::<u32>().ok())
    }
    /// varchar(max) and friends
    fn max(&self) -> bool {
        self.args
            .first()
            .is_some_and(|a| a.trim().eq_ignore_ascii_case("max"))
    }
}

/// The index of the parenthesis closing the one at `open` (quotes respected).
fn matching(t: &str, open: usize) -> Option<usize> {
    let b = t.as_bytes();
    let mut depth = 0;
    let mut quote: Option<u8> = None;
    for (i, &c) in b.iter().enumerate().skip(open) {
        if let Some(q) = quote {
            if c == q {
                quote = None;
            }
            continue;
        }
        match c {
            b'\'' | b'"' => quote = Some(c),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// "10, 2" / "'a','b,c'" -> the arguments, split at the commas outside quotes and parentheses.
fn split_args(inner: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0;
    let mut quote: Option<char> = None;
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if let Some(q) = quote {
            cur.push(c);
            if c == q {
                if chars.peek() == Some(&q) {
                    cur.push(chars.next().unwrap_or(q));
                } else {
                    quote = None;
                }
            }
            continue;
        }
        match c {
            '\'' | '"' => {
                quote = Some(c);
                cur.push(c);
            }
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() || !out.is_empty() {
        out.push(cur.trim().to_string());
    }
    out
}

fn unquote_value(a: &str) -> String {
    let a = a.trim();
    if a.len() >= 2 && a.starts_with('\'') && a.ends_with('\'') {
        a[1..a.len() - 1].replace("''", "'").replace("\\'", "'")
    } else {
        a.to_string()
    }
}

fn quote_value(v: &str) -> String {
    format!("'{}'", v.replace('\'', "''"))
}

// ---------- reading a type ----------

fn parse(from: Kind, text: &str) -> Generic {
    let p = Parts::of(text);
    // ClickHouse Array(T)
    if p.base == "array" && p.args.len() == 1 {
        return Generic::Array(Box::new(parse(from, &p.args[0])));
    }
    let mut g = parse_base(from.family(), &p, text.trim());
    for _ in 0..p.array {
        g = Generic::Array(Box::new(g));
    }
    g
}

fn parse_base(fam: Kind, p: &Parts, text: &str) -> Generic {
    use Generic as G;
    let b = p.base.as_str();
    let u = p.unsigned;
    // names that mean different things per engine first
    match (fam, b) {
        (Kind::Mysql, "tinyint") if p.arg(0) == Some(1) => return G::Bool,
        (Kind::Mysql, "bit") if p.arg(0).unwrap_or(1) == 1 => return G::Bool,
        (Kind::Mysql, "serial") => return G::Int(64, true),
        (Kind::Mysql, "real") => return G::Float(64),
        (Kind::Mysql, "float") if p.arg(0).is_some_and(|n| n > 24) => return G::Float(64),
        (Kind::Mysql, "timestamp") | (Kind::Mysql, "datetime") => {
            return G::Timestamp(false, p.arg(0))
        }
        (Kind::Mssql, "tinyint") => return G::Int(8, true),
        (Kind::Mssql, "bit") => return G::Bool,
        (Kind::Mssql, "timestamp") | (Kind::Mssql, "rowversion") => return G::Binary(Some(8)),
        (Kind::Mssql, "float") => {
            return G::Float(if p.arg(0).is_some_and(|n| n <= 24) {
                32
            } else {
                64
            })
        }
        (Kind::Mssql, "real") => return G::Float(32),
        (Kind::Mssql, "text") | (Kind::Mssql, "ntext") => return G::Text(Size::Long),
        (Kind::Mssql, "image") => return G::Blob(Size::Long),
        (Kind::Mssql, "datetime") | (Kind::Mssql, "smalldatetime") => {
            return G::Timestamp(false, None)
        }
        (Kind::Mssql, "datetime2") => return G::Timestamp(false, p.arg(0)),
        (Kind::Mssql, "datetimeoffset") => return G::Timestamp(true, p.arg(0)),
        (Kind::Sqlite, "integer") => return G::Int(64, false),
        (Kind::Sqlite, "real") | (Kind::Sqlite, "double") | (Kind::Sqlite, "float") => {
            return G::Float(64)
        }
        (Kind::Sqlite, "datetime") => return G::Timestamp(false, None),
        (Kind::Postgres, "float") if p.arg(0).is_none() => return G::Float(64),
        (Kind::Clickhouse, "int8") => return G::Int(8, false),
        (Kind::Clickhouse, "datetime") => return G::Timestamp(!p.args.is_empty(), None),
        (Kind::Clickhouse, "datetime64") => return G::Timestamp(p.args.len() > 1, p.arg(0)),
        (Kind::Clickhouse, "string") => return G::Text(Size::Long),
        (Kind::Clickhouse, "fixedstring") => return G::Char(p.arg(0)),
        (Kind::Clickhouse, "json") | (Kind::Clickhouse, "object") => return G::Json,
        _ => {}
    }
    let chars = [
        "char",
        "character",
        "nchar",
        "national char",
        "national character",
        "bpchar",
    ];
    let varchars = [
        "varchar",
        "character varying",
        "nvarchar",
        "national varchar",
        "varchar2",
        "nvarchar2",
        "char varying",
        "string",
    ];
    match b {
        "bool" | "boolean" | "logical" => G::Bool,
        "tinyint" | "int1" => G::Int(8, u),
        "utinyint" | "uint8" => G::Int(8, true),
        "smallint" | "int2" | "int16" | "smallserial" | "serial2" | "short" => G::Int(16, u),
        "usmallint" | "uint16" => G::Int(16, true),
        "mediumint" | "middleint" | "int3" => G::Int(24, u),
        "int" | "integer" | "int4" | "int32" | "serial" | "serial4" | "signed" => G::Int(32, u),
        "uinteger" | "uint32" => G::Int(32, true),
        "int8" | "bigint" | "int64" | "bigserial" | "serial8" | "long" | "big int"
        | "unsigned big int" => G::Int(64, u || b == "unsigned big int"),
        "ubigint" | "uint64" => G::Int(64, true),
        "hugeint" | "int128" | "int256" => G::Int(128, false),
        "uhugeint" | "uint128" | "uint256" => G::Int(128, true),
        "decimal" | "numeric" | "dec" | "fixed" | "number" => G::Decimal(p.arg(0), p.arg(1)),
        "decimal32" => G::Decimal(Some(9), p.arg(0)),
        "decimal64" => G::Decimal(Some(18), p.arg(0)),
        "decimal128" => G::Decimal(Some(38), p.arg(0)),
        "decimal256" => G::Decimal(Some(76), p.arg(0)),
        "real" | "float4" | "float32" => G::Float(32),
        "float" => G::Float(if p.arg(0).is_some_and(|n| n > 24) {
            64
        } else {
            32
        }),
        "double" | "double precision" | "float8" | "float64" => G::Float(64),
        "money" | "smallmoney" => G::Money,
        _ if chars.contains(&b) && p.max() => G::Varchar(Some(0)),
        // bpchar without a length is char with any length
        "bpchar" if p.args.is_empty() => G::Varchar(None),
        _ if chars.contains(&b) => G::Char(Some(p.arg(0).unwrap_or(1))),
        _ if varchars.contains(&b) && p.max() => G::Varchar(Some(0)),
        _ if varchars.contains(&b) => G::Varchar(p.arg(0)),
        "tinytext" => G::Text(Size::Tiny),
        // "text" has no limit outside MySQL (where it holds 64 KB): mapped to MySQL's 64 KB text, longer values of
        // PostgreSQL, SQLite or DuckDB were cut or refused in a transfer
        "text" | "clob" | "citext" if !matches!(fam, Kind::Mysql) => G::Text(Size::Long),
        "text" | "clob" | "citext" | "name" => G::Text(Size::Normal),
        "mediumtext" => G::Text(Size::Medium),
        "longtext" | "ntext" => G::Text(Size::Long),
        "date" | "date32" => G::Date,
        "time" => G::Time(p.tz, p.arg(0)),
        "timetz" => G::Time(true, p.arg(0)),
        "timestamp" | "datetime" | "timestamp_s" | "timestamp_ms" | "timestamp_ns"
        | "timestamp_us" => G::Timestamp(p.tz, p.arg(0)),
        "timestamptz" => G::Timestamp(true, p.arg(0)),
        "interval" => G::Interval,
        "year" => G::Year,
        "json" => G::Json,
        "jsonb" => G::Jsonb,
        "xml" => G::Xml,
        "uuid" | "uniqueidentifier" => G::Uuid,
        "binary" if p.max() => G::Varbinary(Some(0)),
        "binary" => G::Binary(p.arg(0)),
        "varbinary" | "binary varying" if p.max() => G::Varbinary(Some(0)),
        "varbinary" | "binary varying" => G::Varbinary(p.arg(0)),
        "tinyblob" => G::Blob(Size::Tiny),
        "blob" | "bytea" | "bytes" if !matches!(fam, Kind::Mysql) => G::Blob(Size::Long),
        "blob" | "bytea" | "bytes" => G::Blob(Size::Normal),
        "mediumblob" => G::Blob(Size::Medium),
        "longblob" => G::Blob(Size::Long),
        "bit" | "bit varying" | "varbit" | "bitstring" => G::Bit(p.arg(0)),
        "enum" | "enum8" | "enum16" => G::Enum(enum_values(text).unwrap_or_default()),
        "set" => G::Set(p.args.iter().map(|a| unquote_value(a)).collect()),
        "inet" | "ipv4" | "ipv6" => G::Inet,
        "cidr" => G::Cidr,
        "macaddr" | "macaddr8" => G::Macaddr,
        "geometry" | "geography" | "point" | "linestring" | "polygon" | "multipoint"
        | "multilinestring" | "multipolygon" | "geometrycollection" | "line" | "lseg" | "box"
        | "path" | "circle" | "ring" => G::Spatial(b.to_string()),
        _ if fam == Kind::Sqlite => affinity(b),
        _ => G::Unknown(text.to_lowercase()),
    }
}

/// SQLite's rules for a declared type it does not know (section 3.1 of its datatype page).
fn affinity(b: &str) -> Generic {
    let up = b.to_uppercase();
    if up.contains("INT") {
        Generic::Int(64, false)
    } else if up.contains("CHAR") || up.contains("CLOB") || up.contains("TEXT") {
        Generic::Text(Size::Normal)
    } else if up.contains("BLOB") {
        Generic::Blob(Size::Normal)
    } else if up.contains("REAL") || up.contains("FLOA") || up.contains("DOUB") {
        Generic::Float(64)
    } else {
        Generic::Decimal(None, None)
    }
}

// ---------- writing a type ----------

fn render(to: Kind, g: &Generic, source: &str) -> Mapped {
    use Generic as G;
    let fam = to.family();
    let list = |values: &[String]| {
        values
            .iter()
            .map(|v| quote_value(v))
            .collect::<Vec<_>>()
            .join(", ")
    };
    match g {
        G::Unknown(raw) => Mapped::note(
            source.to_string(),
            format!("type {raw} is not in the mapping table; kept as written"),
        ),
        G::Enum(values) => match fam {
            Kind::Mysql => Mapped::new(format!(
                "enum({})",
                values
                    .iter()
                    .map(|v| quote_value(v))
                    .collect::<Vec<_>>()
                    .join(",")
            )),
            Kind::Clickhouse => {
                let w = if values.len() > 127 { 16 } else { 8 };
                Mapped::new(format!(
                    "Enum{w}({})",
                    values
                        .iter()
                        .enumerate()
                        .map(|(i, v)| format!("{} = {}", quote_value(v), i + 1))
                        .collect::<Vec<_>>()
                        .join(", ")
                ))
            }
            _ => {
                let n = values
                    .iter()
                    .map(|v| v.chars().count())
                    .max()
                    .unwrap_or(1)
                    .max(1) as u32;
                Mapped::note(
                    render_plain(to, &G::Varchar(Some(n))),
                    format!(
                        "enum values {}: a CHECK constraint keeps them",
                        list(values)
                    ),
                )
            }
        },
        G::Set(values) if fam != Kind::Mysql => Mapped::note(
            render_plain(to, &G::Text(Size::Normal)),
            format!("SET({}) is stored as comma-separated text", list(values)),
        ),
        G::Array(inner) => match fam {
            Kind::Postgres | Kind::Duckdb => {
                let m = render(to, inner, source);
                Mapped {
                    type_: format!("{}[]", m.type_),
                    note: m.note,
                }
            }
            Kind::Clickhouse => {
                let m = render(to, inner, source);
                Mapped {
                    type_: format!("Array({})", m.type_),
                    note: m.note,
                }
            }
            _ => Mapped::note(
                render_plain(to, &G::Json),
                format!("{} has no arrays: stored as JSON", to.label()),
            ),
        },
        G::Spatial(name) => match fam {
            Kind::Mysql => Mapped::new(
                if [
                    "geometry",
                    "point",
                    "linestring",
                    "polygon",
                    "multipoint",
                    "multilinestring",
                    "multipolygon",
                    "geometrycollection",
                ]
                .contains(&name.as_str())
                {
                    name.clone()
                } else {
                    "geometry".into()
                },
            ),
            Kind::Postgres
                if to == Kind::Postgres
                    && ["point", "line", "lseg", "box", "path", "polygon", "circle"]
                        .contains(&name.as_str()) =>
            {
                Mapped::new(name.clone())
            }
            Kind::Postgres => Mapped::note(
                "geometry",
                "spatial type: needs PostGIS (CockroachDB has it built in)",
            ),
            Kind::Mssql => Mapped::note(
                if name == "geography" {
                    "geography"
                } else {
                    "geometry"
                },
                "spatial values must be converted (WKT / WKB)",
            ),
            _ => Mapped::note(
                render_plain(to, &G::Blob(Size::Long)),
                format!(
                    "spatial type {name} stored as binary (WKB); {} has no such type",
                    to.label()
                ),
            ),
        },
        _ => Mapped {
            type_: render_plain(to, g),
            note: lost(to, g),
        },
    }
}

/// What a target cannot keep of a type (precision, time zone, unsigned range...).
fn lost(to: Kind, g: &Generic) -> Option<String> {
    use Generic as G;
    let fam = to.family();
    let label = to.label();
    let text = |what: &str| Some(format!("{label} has no {what} type: stored as text"));
    match (fam, g) {
        (Kind::Mysql | Kind::Sqlite, G::Timestamp(true, _)) => {
            Some(format!("{label} keeps no time zone with the value"))
        }
        (Kind::Mysql | Kind::Sqlite | Kind::Mssql, G::Time(true, _)) => {
            Some(format!("{label} keeps no time zone with the value"))
        }
        (Kind::Mysql | Kind::Sqlite | Kind::Mssql | Kind::Clickhouse, G::Interval) => {
            text("interval")
        }
        (Kind::Clickhouse, G::Time(..)) => text("time-of-day"),
        (Kind::Postgres | Kind::Mssql, G::Int(64, true)) => {
            Some("unsigned 64-bit: a 20-digit decimal is used".into())
        }
        (Kind::Sqlite, G::Int(64, true)) => {
            Some("SQLite integers are signed 64-bit: values above 2^63 do not fit".into())
        }
        (Kind::Mysql | Kind::Postgres | Kind::Mssql, G::Int(128, _)) => {
            Some("128-bit integer stored as a decimal".into())
        }
        (Kind::Sqlite, G::Int(128, _)) => Some("SQLite integers are 64-bit".into()),
        (Kind::Mssql, G::Json | G::Jsonb) => Some("stored as text; check it with ISJSON()".into()),
        (Kind::Mysql, G::Jsonb) => Some("binary JSON (jsonb) becomes plain JSON".into()),
        (Kind::Mysql | Kind::Sqlite | Kind::Duckdb | Kind::Clickhouse, G::Xml) => text("XML"),
        (Kind::Postgres, G::Xml) if to == Kind::Cockroach => text("XML"),
        (Kind::Clickhouse, G::Inet) => {
            Some("IPv4 or IPv6 cannot be told apart: stored as text".into())
        }
        (
            Kind::Mysql | Kind::Duckdb | Kind::Mssql | Kind::Sqlite | Kind::Clickhouse,
            G::Inet | G::Cidr | G::Macaddr,
        ) => text("network address"),
        (Kind::Mssql, G::Decimal(Some(p), _)) if *p > 38 => {
            Some("SQL Server decimals have at most 38 digits".into())
        }
        (Kind::Mysql, G::Decimal(Some(p), _)) if *p > 65 => {
            Some("MySQL decimals have at most 65 digits".into())
        }
        (Kind::Duckdb, G::Decimal(Some(p), _)) if *p > 38 => {
            Some("DuckDB decimals have at most 38 digits: DOUBLE used".into())
        }
        (Kind::Mysql | Kind::Mssql | Kind::Duckdb | Kind::Clickhouse, G::Decimal(None, _)) => {
            Some("the source has no precision: a wide decimal is used".into())
        }
        (
            Kind::Mysql | Kind::Postgres | Kind::Duckdb | Kind::Clickhouse | Kind::Sqlite,
            G::Money,
        ) => Some("money becomes a decimal".into()),
        (Kind::Clickhouse, G::Bit(_)) => Some("bit string stored as an integer".into()),
        (Kind::Mssql, G::Bit(Some(n))) if *n > 1 => Some("bit strings become varbinary".into()),
        (Kind::Clickhouse, G::Binary(_) | G::Varbinary(_) | G::Blob(_)) => {
            Some("binary values are stored in a String".into())
        }
        _ => None,
    }
}

fn len(n: Option<u32>) -> String {
    n.map(|n| format!("({n})")).unwrap_or_default()
}

/// The type a target writes for a neutral type (without notes).
fn render_plain(to: Kind, g: &Generic) -> String {
    use Generic as G;
    let fam = to.family();
    let prec = |p: &Option<u32>| p.map(|p| format!("({p})")).unwrap_or_default();
    match fam {
        Kind::Mysql => match g {
            G::Bool => "tinyint(1)".into(),
            G::Int(bits, u) => {
                let n = match bits {
                    8 => "tinyint",
                    16 => "smallint",
                    24 => "mediumint",
                    32 => "int",
                    64 => "bigint",
                    _ => return "decimal(39,0)".into(),
                };
                format!("{n}{}", if *u { " unsigned" } else { "" })
            }
            G::Decimal(p, s) => match (p, s) {
                (Some(p), Some(s)) => format!("decimal({},{})", p.min(&65), s.min(&30)),
                (Some(p), None) => format!("decimal({},0)", p.min(&65)),
                _ => "decimal(65,30)".into(),
            },
            G::Float(32) => "float".into(),
            G::Float(_) => "double".into(),
            G::Money => "decimal(19,4)".into(),
            G::Char(n) if n.unwrap_or(1) <= 255 => format!("char{}", len(*n)),
            G::Char(_) => "text".into(),
            G::Varchar(Some(0)) | G::Varchar(None) => "longtext".into(),
            G::Varchar(Some(n)) if *n > 16383 => "mediumtext".into(),
            G::Varchar(n) => format!("varchar{}", len(*n)),
            G::Text(Size::Tiny) => "tinytext".into(),
            G::Text(Size::Normal) => "text".into(),
            G::Text(Size::Medium) => "mediumtext".into(),
            G::Text(Size::Long) => "longtext".into(),
            G::Date => "date".into(),
            G::Time(_, p) => format!("time{}", prec(&p.map(|p| p.min(6)))),
            G::Timestamp(_, p) => format!("datetime{}", prec(&p.map(|p| p.min(6)))),
            G::Interval => "varchar(64)".into(),
            G::Year => "year".into(),
            G::Json | G::Jsonb => "json".into(),
            G::Xml => "longtext".into(),
            G::Uuid => "char(36)".into(),
            G::Binary(n) if n.unwrap_or(1) <= 255 => format!("binary{}", len(*n)),
            G::Binary(_) => "blob".into(),
            G::Varbinary(Some(0)) | G::Varbinary(None) => "longblob".into(),
            G::Varbinary(n) => format!("varbinary{}", len(*n)),
            G::Blob(Size::Tiny) => "tinyblob".into(),
            G::Blob(Size::Normal) => "blob".into(),
            G::Blob(Size::Medium) => "mediumblob".into(),
            G::Blob(Size::Long) => "longblob".into(),
            G::Bit(n) => format!("bit{}", len(n.map(|n| n.min(64)))),
            G::Set(v) => format!(
                "set({})",
                v.iter()
                    .map(|x| quote_value(x))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
            G::Inet | G::Cidr => "varchar(43)".into(),
            G::Macaddr => "varchar(17)".into(),
            _ => "text".into(),
        },
        Kind::Postgres => {
            let cockroach = to == Kind::Cockroach;
            match g {
                G::Bool => "boolean".into(),
                G::Int(bits, u) => match (bits, u) {
                    (8, _) | (16, false) => "smallint".into(),
                    (16, true) | (24, _) | (32, false) => "integer".into(),
                    (32, true) | (64, false) => "bigint".into(),
                    (64, true) => "numeric(20,0)".into(),
                    _ => "numeric(39,0)".into(),
                },
                G::Decimal(p, s) => match (p, s) {
                    (Some(p), Some(s)) => format!("numeric({p},{s})"),
                    (Some(p), None) => format!("numeric({p})"),
                    _ => "numeric".into(),
                },
                G::Float(32) => "real".into(),
                G::Float(_) => "double precision".into(),
                G::Money => "numeric(19,4)".into(),
                G::Char(n) => format!("char{}", len(*n)),
                G::Varchar(Some(0)) | G::Varchar(None) => "text".into(),
                G::Varchar(n) => format!("varchar{}", len(*n)),
                G::Text(_) | G::Set(_) => "text".into(),
                G::Date => "date".into(),
                G::Time(tz, p) => format!("{}{}", if *tz { "timetz" } else { "time" }, prec(p)),
                G::Timestamp(tz, p) => format!(
                    "{}{}",
                    if *tz { "timestamptz" } else { "timestamp" },
                    prec(p)
                ),
                G::Interval => "interval".into(),
                G::Year => "smallint".into(),
                G::Json if cockroach => "jsonb".into(),
                G::Json => "json".into(),
                G::Jsonb => "jsonb".into(),
                G::Xml if cockroach => "text".into(),
                G::Xml => "xml".into(),
                G::Uuid => "uuid".into(),
                G::Binary(_) | G::Varbinary(_) | G::Blob(_) => "bytea".into(),
                G::Bit(n) => format!("bit{}", len(*n)),
                G::Inet => "inet".into(),
                G::Cidr if cockroach => "inet".into(),
                G::Cidr => "cidr".into(),
                G::Macaddr if cockroach => "text".into(),
                G::Macaddr => "macaddr".into(),
                _ => "text".into(),
            }
        }
        Kind::Sqlite => match g {
            G::Bool => "BOOLEAN".into(),
            G::Int(..) => "INTEGER".into(),
            G::Decimal(Some(p), Some(s)) => format!("DECIMAL({p},{s})"),
            G::Decimal(..) | G::Money => "NUMERIC".into(),
            G::Float(_) => "REAL".into(),
            G::Char(n) => format!("CHAR{}", len(*n)),
            G::Varchar(Some(0)) | G::Varchar(None) => "TEXT".into(),
            G::Varchar(n) => format!("VARCHAR{}", len(*n)),
            G::Date => "DATE".into(),
            G::Time(..) => "TIME".into(),
            G::Timestamp(..) => "DATETIME".into(),
            G::Year => "INTEGER".into(),
            G::Binary(_) | G::Varbinary(_) | G::Blob(_) | G::Bit(_) => "BLOB".into(),
            _ => "TEXT".into(),
        },
        Kind::Mssql => match g {
            G::Bool => "bit".into(),
            G::Int(bits, u) => match (bits, u) {
                (8, true) => "tinyint".into(),
                (8, false) | (16, false) => "smallint".into(),
                (16, true) | (24, _) | (32, false) => "int".into(),
                (32, true) | (64, false) => "bigint".into(),
                (64, true) => "decimal(20,0)".into(),
                _ => "decimal(38,0)".into(),
            },
            G::Decimal(p, s) => match (p, s) {
                (Some(p), Some(s)) => format!("decimal({},{})", p.min(&38), s.min(&38)),
                (Some(p), None) => format!("decimal({},0)", p.min(&38)),
                _ => "decimal(38,10)".into(),
            },
            G::Float(32) => "real".into(),
            G::Float(_) => "float".into(),
            G::Money => "money".into(),
            G::Char(n) if n.unwrap_or(1) <= 4000 => format!("nchar{}", len(*n)),
            G::Char(_) => "nvarchar(max)".into(),
            G::Varchar(Some(n)) if *n > 0 && *n <= 4000 => format!("nvarchar({n})"),
            G::Varchar(_) | G::Text(_) | G::Json | G::Jsonb | G::Set(_) => "nvarchar(max)".into(),
            G::Date => "date".into(),
            G::Time(_, p) => format!("time{}", prec(&p.map(|p| p.min(7)))),
            G::Timestamp(false, p) => format!("datetime2{}", prec(&p.map(|p| p.min(7)))),
            G::Timestamp(true, p) => format!("datetimeoffset{}", prec(&p.map(|p| p.min(7)))),
            G::Interval => "nvarchar(64)".into(),
            G::Year => "smallint".into(),
            G::Xml => "xml".into(),
            G::Uuid => "uniqueidentifier".into(),
            G::Binary(n) if n.unwrap_or(1) <= 8000 => format!("binary{}", len(*n)),
            G::Varbinary(Some(n)) if *n > 0 && *n <= 8000 => format!("varbinary({n})"),
            G::Binary(_) | G::Varbinary(_) | G::Blob(_) => "varbinary(max)".into(),
            G::Bit(n) if n.unwrap_or(1) <= 1 => "bit".into(),
            G::Bit(_) => "varbinary(8)".into(),
            G::Inet | G::Cidr => "nvarchar(43)".into(),
            G::Macaddr => "nvarchar(17)".into(),
            _ => "nvarchar(max)".into(),
        },
        Kind::Duckdb => match g {
            G::Bool => "BOOLEAN".into(),
            G::Int(bits, u) => match (bits, u) {
                (8, false) => "TINYINT",
                (8, true) => "UTINYINT",
                (16, false) => "SMALLINT",
                (16, true) => "USMALLINT",
                (24 | 32, false) => "INTEGER",
                (24 | 32, true) => "UINTEGER",
                (64, false) => "BIGINT",
                (64, true) => "UBIGINT",
                (_, false) => "HUGEINT",
                (_, true) => "UHUGEINT",
            }
            .into(),
            G::Decimal(p, s) => match (p, s) {
                (Some(p), Some(s)) if *p <= 38 => format!("DECIMAL({p},{s})"),
                (Some(p), None) if *p <= 38 => format!("DECIMAL({p},0)"),
                (Some(_), _) => "DOUBLE".into(),
                _ => "DECIMAL(38,10)".into(),
            },
            G::Float(32) => "REAL".into(),
            G::Float(_) => "DOUBLE".into(),
            G::Money => "DECIMAL(19,4)".into(),
            G::Date => "DATE".into(),
            G::Time(true, _) => "TIMETZ".into(),
            G::Time(..) => "TIME".into(),
            G::Timestamp(true, _) => "TIMESTAMPTZ".into(),
            G::Timestamp(..) => "TIMESTAMP".into(),
            G::Interval => "INTERVAL".into(),
            G::Year => "SMALLINT".into(),
            G::Json | G::Jsonb => "JSON".into(),
            G::Uuid => "UUID".into(),
            G::Binary(_) | G::Varbinary(_) | G::Blob(_) => "BLOB".into(),
            G::Bit(_) => "BIT".into(),
            _ => "VARCHAR".into(),
        },
        Kind::Clickhouse => match g {
            G::Bool => "Bool".into(),
            G::Int(bits, u) => format!(
                "{}Int{}",
                if *u { "U" } else { "" },
                if *bits == 24 { 32 } else { *bits }
            ),
            G::Decimal(p, s) => match (p, s) {
                (Some(p), s) if *p <= 76 => format!("Decimal({p}, {})", s.unwrap_or(0)),
                _ => "Decimal(38, 10)".into(),
            },
            G::Float(32) => "Float32".into(),
            G::Float(_) => "Float64".into(),
            G::Money => "Decimal(19, 4)".into(),
            G::Date => "Date32".into(),
            G::Timestamp(tz, p) => match (p, tz) {
                (Some(p), true) if *p > 0 => format!("DateTime64({p}, 'UTC')"),
                (Some(p), false) if *p > 0 => format!("DateTime64({p})"),
                (_, true) => "DateTime('UTC')".into(),
                _ => "DateTime".into(),
            },
            G::Year => "UInt16".into(),
            G::Uuid => "UUID".into(),
            G::Bit(_) => "UInt64".into(),
            _ => "String".into(),
        },
        _ => String::new(),
    }
}

// ---------- the user's rules ----------

/// One rule of the user: a type of engine family `from` ("*": any) becomes `target` on family `to` ("*": any).
/// `source` is matched without case against the type as written (spaces collapsed), `*` matches anything, a
/// source without parentheses also matches the type with any arguments. In `target`, {args} is the source's
/// argument list and {1}, {2} its first and second argument.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Rule {
    pub from: String,
    pub to: String,
    pub source: String,
    pub target: String,
}

impl Rule {
    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({ "from": self.from, "to": self.to, "source": self.source, "target": self.target })
    }
    pub fn from_json(v: &serde_json::Value) -> Option<Rule> {
        let s = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let r = Rule {
            from: s("from"),
            to: s("to"),
            source: s("source"),
            target: s("target"),
        };
        (!r.source.is_empty() && !r.target.is_empty()).then_some(r)
    }
    fn applies(&self, from: Kind, to: Kind) -> bool {
        let fits = |w: &str, k: Kind| {
            w == "*"
                || w.is_empty()
                || w.eq_ignore_ascii_case(k.family().as_str())
                || w.eq_ignore_ascii_case(k.as_str())
        };
        fits(&self.from, from) && fits(&self.to, to)
    }
}

/// The setting the rules are saved in (a JSON array of {from, to, source, target}).
pub const SETTING: &str = "sqlTypeMap";

static RULES: RwLock<Option<Arc<Vec<Rule>>>> = RwLock::new(None);

/// The user's rules (read from the store the first time, then from memory).
pub fn rules() -> Vec<Rule> {
    rules_cached().as_ref().clone()
}

fn rules_cached() -> Arc<Vec<Rule>> {
    #[cfg(test)]
    if let Some(r) = TEST_RULES.with(|t| t.borrow().clone()) {
        return r;
    }
    if let Some(r) = RULES.read().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return r.clone();
    }
    let loaded = Arc::new(load());
    *RULES.write().unwrap_or_else(|e| e.into_inner()) = Some(loaded.clone());
    loaded
}

#[cfg(not(test))]
fn load() -> Vec<Rule> {
    // the store file opened on this thread: map_type may run on a worker thread
    crate::store::Store::open()
        .ok()
        .and_then(|s| s.setting(SETTING))
        .map(|v| parse_rules(&v))
        .unwrap_or_default()
}

#[cfg(test)]
fn load() -> Vec<Rule> {
    Vec::new()
}

// tests run in parallel: their rules stay on their own thread
#[cfg(test)]
thread_local! {
    static TEST_RULES: std::cell::RefCell<Option<Arc<Vec<Rule>>>> = const { std::cell::RefCell::new(None) };
}

pub fn parse_rules(v: &serde_json::Value) -> Vec<Rule> {
    v.as_array()
        .map(|a| a.iter().filter_map(Rule::from_json).collect())
        .unwrap_or_default()
}

/// Saves the rules and puts them in use at once (every thread sees them on its next map_type).
pub fn set_rules(rules: Vec<Rule>) {
    #[cfg(test)]
    TEST_RULES.with(|t| *t.borrow_mut() = Some(Arc::new(rules)));
    #[cfg(not(test))]
    {
        let json = serde_json::Value::Array(rules.iter().map(Rule::to_json).collect());
        if let Ok(s) = crate::store::Store::open() {
            s.set_setting(SETTING, &json);
        }
        *RULES.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(rules));
    }
}

/// Forgets the cache: the next map_type reads the store again.
pub fn reload() {
    *RULES.write().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The type text as rules see it: lowercase, single spaces, no spaces around parentheses and commas.
pub fn normalize(text: &str) -> String {
    let flat = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    flat.replace("( ", "(")
        .replace(" (", "(")
        .replace(" )", ")")
        .replace(", ", ",")
        .replace(" ,", ",")
}

fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, None, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == t[ti] || p[pi] == '?') {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Does the rule's source match this type?
pub fn rule_matches(source: &str, type_text: &str) -> bool {
    let pat = normalize(source);
    let t = normalize(type_text);
    if glob(&pat, &t) {
        return true;
    }
    // "varchar" matches "varchar(20)"; "int unsigned" matches "int(11) unsigned"
    if !pat.contains('(') {
        let bare = match (t.find('('), t.rfind(')')) {
            (Some(a), Some(b)) if b > a => format!("{}{}", &t[..a], &t[b + 1..]),
            _ => t.clone(),
        };
        return glob(&pat, bare.trim());
    }
    false
}

fn by_rule(rules: &[Rule], from: Kind, to: Kind, text: &str) -> Option<Mapped> {
    // exact source names win over patterns, rules for one engine over rules for any
    let mut best: Option<(&Rule, u8)> = None;
    for r in rules
        .iter()
        .filter(|r| r.applies(from, to) && rule_matches(&r.source, text))
    {
        let exact = (normalize(&r.source) == normalize(text)) as u8;
        let score =
            exact * 4 + (!r.source.contains('*')) as u8 * 2 + (r.from != "*" && r.to != "*") as u8;
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((r, score));
        }
    }
    let (r, _) = best?;
    let p = Parts::of(text);
    let mut out = r.target.replace("{args}", &p.args.join(","));
    for (i, a) in p.args.iter().enumerate() {
        out = out.replace(&format!("{{{}}}", i + 1), a);
    }
    // a placeholder with no argument behind it
    static HOLE: OnceLock<regex::Regex> = OnceLock::new();
    let hole = HOLE.get_or_init(|| {
        regex::Regex::new(r"\(\s*\{[0-9a-z]+\}\s*\)|\(\s*\)|\{[0-9a-z]+\}").expect("regex")
    });
    let out = hole.replace_all(&out, "").to_string();
    Some(Mapped {
        type_: out.trim().to_string(),
        note: None,
    })
}

/// Example types of a family, the rows the type mapping dialog starts with.
pub fn common_types(from: Kind) -> &'static [&'static str] {
    match from.family() {
        Kind::Mysql => &[
            "tinyint(1)",
            "tinyint",
            "smallint",
            "mediumint",
            "int",
            "int unsigned",
            "bigint",
            "bigint unsigned",
            "decimal(10,2)",
            "float",
            "double",
            "bit(1)",
            "char(36)",
            "varchar(255)",
            "text",
            "mediumtext",
            "longtext",
            "date",
            "time",
            "datetime",
            "timestamp",
            "year",
            "json",
            "binary(16)",
            "varbinary(255)",
            "blob",
            "longblob",
            "enum('a','b')",
            "set('a','b')",
            "geometry",
        ],
        Kind::Postgres => &[
            "smallint",
            "integer",
            "bigint",
            "serial",
            "bigserial",
            "numeric(10,2)",
            "numeric",
            "real",
            "double precision",
            "money",
            "boolean",
            "character(10)",
            "character varying(255)",
            "character varying",
            "text",
            "date",
            "time",
            "time with time zone",
            "timestamp",
            "timestamp with time zone",
            "interval",
            "json",
            "jsonb",
            "uuid",
            "bytea",
            "inet",
            "cidr",
            "xml",
            "bit(8)",
            "integer[]",
            "text[]",
            "point",
        ],
        Kind::Sqlite => &[
            "INTEGER",
            "INT",
            "REAL",
            "NUMERIC",
            "DECIMAL(10,2)",
            "BOOLEAN",
            "TEXT",
            "VARCHAR(255)",
            "BLOB",
            "DATE",
            "DATETIME",
            "JSON",
        ],
        Kind::Mssql => &[
            "bit",
            "tinyint",
            "smallint",
            "int",
            "bigint",
            "decimal(18,2)",
            "money",
            "float",
            "real",
            "char(10)",
            "varchar(255)",
            "varchar(max)",
            "nvarchar(255)",
            "nvarchar(max)",
            "text",
            "ntext",
            "date",
            "time",
            "datetime",
            "datetime2",
            "smalldatetime",
            "datetimeoffset",
            "uniqueidentifier",
            "binary(16)",
            "varbinary(max)",
            "image",
            "xml",
            "geography",
            "rowversion",
        ],
        Kind::Duckdb => &[
            "BOOLEAN",
            "TINYINT",
            "SMALLINT",
            "INTEGER",
            "BIGINT",
            "HUGEINT",
            "UTINYINT",
            "UINTEGER",
            "UBIGINT",
            "DECIMAL(18,3)",
            "REAL",
            "DOUBLE",
            "VARCHAR",
            "DATE",
            "TIME",
            "TIMESTAMP",
            "TIMESTAMPTZ",
            "INTERVAL",
            "UUID",
            "JSON",
            "BLOB",
            "INTEGER[]",
        ],
        _ => &[
            "Bool",
            "Int8",
            "Int16",
            "Int32",
            "Int64",
            "UInt8",
            "UInt32",
            "UInt64",
            "Int128",
            "Float32",
            "Float64",
            "Decimal(18, 4)",
            "String",
            "FixedString(16)",
            "UUID",
            "Date",
            "Date32",
            "DateTime",
            "DateTime64(3)",
            "Enum8('a' = 1, 'b' = 2)",
            "Array(Int32)",
            "Nullable(String)",
            "LowCardinality(String)",
            "IPv4",
            "JSON",
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(from: Kind, to: Kind, t: &str) -> String {
        builtin(from, to, t).type_
    }

    #[test]
    fn sql_typemap_parts() {
        let p = Parts::of("int(11) unsigned zerofill");
        assert_eq!(
            (p.base.as_str(), p.unsigned, p.arg(0)),
            ("int", true, Some(11))
        );
        let p = Parts::of("timestamp(3) with time zone");
        assert_eq!(
            (p.base.as_str(), p.tz, p.arg(0)),
            ("timestamp", true, Some(3))
        );
        let p = Parts::of("character varying(20)[]");
        assert_eq!(
            (p.base.as_str(), p.array, p.arg(0)),
            ("character varying", 1, Some(20))
        );
        assert_eq!(Parts::of("Nullable(LowCardinality(String))").base, "string");
        assert_eq!(Parts::of("[nvarchar](max)").base, "nvarchar");
        assert_eq!(
            enum_values("enum('a','it''s','b,c')"),
            Some(vec!["a".to_string(), "it's".to_string(), "b,c".to_string()])
        );
        assert_eq!(
            enum_values("Enum8('x' = 1, 'y' = 2)"),
            Some(vec!["x".to_string(), "y".to_string()])
        );
        assert!(is_bool(Kind::Mysql, "tinyint(1)"));
        assert!(!is_bool(Kind::Mysql, "tinyint(4)"));
        assert!(is_bool(Kind::Mssql, "bit"));
    }

    #[test]
    fn sql_typemap_mysql_to_others() {
        use Kind::*;
        assert_eq!(m(Mysql, Postgres, "tinyint(1)"), "boolean");
        assert_eq!(m(Mysql, Postgres, "int(11) unsigned"), "bigint");
        assert_eq!(m(Mysql, Postgres, "bigint unsigned"), "numeric(20,0)");
        assert_eq!(m(Mysql, Postgres, "decimal(10,2)"), "numeric(10,2)");
        assert_eq!(m(Mysql, Postgres, "double"), "double precision");
        assert_eq!(m(Mysql, Postgres, "datetime(3)"), "timestamp(3)");
        assert_eq!(m(Mysql, Postgres, "longtext"), "text");
        assert_eq!(m(Mysql, Postgres, "varchar(255)"), "varchar(255)");
        assert_eq!(m(Mysql, Postgres, "longblob"), "bytea");
        assert_eq!(m(Mysql, Postgres, "json"), "json");
        assert_eq!(m(Mysql, Mssql, "tinyint(1)"), "bit");
        assert_eq!(m(Mysql, Mssql, "tinyint"), "smallint");
        assert_eq!(m(Mysql, Mssql, "tinyint unsigned"), "tinyint");
        assert_eq!(m(Mysql, Mssql, "varchar(100)"), "nvarchar(100)");
        assert_eq!(m(Mysql, Mssql, "longtext"), "nvarchar(max)");
        assert_eq!(m(Mysql, Mssql, "datetime"), "datetime2");
        assert_eq!(m(Mysql, Mssql, "blob"), "varbinary(max)");
        assert_eq!(m(Mysql, Sqlite, "int(11)"), "INTEGER");
        assert_eq!(m(Mysql, Sqlite, "varchar(20)"), "VARCHAR(20)");
        assert_eq!(m(Mysql, Duckdb, "int unsigned"), "UINTEGER");
        assert_eq!(m(Mysql, Clickhouse, "bigint unsigned"), "UInt64");
        assert_eq!(m(Mysql, Clickhouse, "varchar(20)"), "String");
        assert_eq!(m(Mysql, Clickhouse, "datetime(3)"), "DateTime64(3)");
        let e = builtin(Mysql, Postgres, "enum('a','b')");
        assert_eq!(e.type_, "varchar(1)");
        assert!(e.note.unwrap().contains("CHECK"));
        assert_eq!(
            m(Mysql, Clickhouse, "enum('a','b')"),
            "Enum8('a' = 1, 'b' = 2)"
        );
        assert!(builtin(Mysql, Postgres, "geometry").note.is_some());
    }

    #[test]
    fn sql_typemap_postgres_mssql_sqlite_duckdb_clickhouse() {
        use Kind::*;
        assert_eq!(m(Postgres, Mysql, "boolean"), "tinyint(1)");
        assert_eq!(m(Postgres, Mysql, "character varying(30)"), "varchar(30)");
        assert_eq!(m(Postgres, Mysql, "character varying"), "longtext");
        assert_eq!(m(Postgres, Mysql, "timestamp with time zone"), "datetime");
        assert!(builtin(Postgres, Mysql, "timestamptz").note.is_some());
        assert_eq!(m(Postgres, Mysql, "uuid"), "char(36)");
        assert_eq!(m(Postgres, Mysql, "jsonb"), "json");
        assert_eq!(m(Postgres, Mysql, "integer[]"), "json");
        assert_eq!(m(Postgres, Mysql, "numeric"), "decimal(65,30)");
        assert_eq!(m(Postgres, Mysql, "character(10)"), "char(10)");
        assert_eq!(m(Postgres, Mssql, "uuid"), "uniqueidentifier");
        assert_eq!(m(Postgres, Mssql, "timestamptz"), "datetimeoffset");
        assert_eq!(m(Postgres, Mssql, "bytea"), "varbinary(max)");
        assert_eq!(m(Postgres, Duckdb, "text[]"), "VARCHAR[]");
        assert_eq!(m(Postgres, Clickhouse, "integer[]"), "Array(Int32)");
        assert_eq!(m(Postgres, Sqlite, "double precision"), "REAL");
        assert_eq!(m(Postgres, Cockroach, "json"), "jsonb");
        assert_eq!(m(Mssql, Postgres, "bit"), "boolean");
        assert_eq!(m(Mssql, Postgres, "tinyint"), "smallint");
        assert_eq!(m(Mssql, Postgres, "nvarchar(max)"), "text");
        assert_eq!(m(Mssql, Postgres, "uniqueidentifier"), "uuid");
        assert_eq!(m(Mssql, Postgres, "datetime2(7)"), "timestamp(7)");
        assert_eq!(m(Mssql, Postgres, "datetimeoffset"), "timestamptz");
        assert_eq!(m(Mssql, Postgres, "money"), "numeric(19,4)");
        assert_eq!(m(Mssql, Mysql, "float"), "double");
        assert_eq!(m(Mssql, Mysql, "varbinary(max)"), "longblob");
        assert_eq!(m(Sqlite, Postgres, "INTEGER"), "bigint");
        assert_eq!(m(Sqlite, Postgres, "VARCHAR(20)"), "varchar(20)");
        assert_eq!(m(Sqlite, Postgres, "DATETIME"), "timestamp");
        assert_eq!(m(Sqlite, Postgres, "UNSIGNED BIG INT"), "numeric(20,0)");
        assert_eq!(m(Sqlite, Postgres, "MYSTERY"), "numeric");
        // (a BLOB or TEXT without a limit goes to MySQL's types without the 64 KB limit)
        assert_eq!(m(Sqlite, Mysql, "BLOB"), "longblob");
        assert_eq!(m(Postgres, Mysql, "text"), "longtext");
        assert_eq!(m(Mysql, Mysql, "text"), "text");
        assert_eq!(m(Duckdb, Postgres, "HUGEINT"), "numeric(39,0)");
        assert_eq!(m(Duckdb, Mysql, "UBIGINT"), "bigint unsigned");
        assert_eq!(m(Clickhouse, Postgres, "Nullable(String)"), "text");
        assert_eq!(m(Clickhouse, Postgres, "UInt8"), "smallint");
        assert_eq!(m(Clickhouse, Postgres, "Int8"), "smallint");
        assert_eq!(
            m(Clickhouse, Postgres, "DateTime64(3, 'UTC')"),
            "timestamptz(3)"
        );
        assert_eq!(m(Clickhouse, Mysql, "Array(Int32)"), "json");
        assert_eq!(m(Clickhouse, Postgres, "LowCardinality(String)"), "text");
        // unknown types stay, with a note
        let u = builtin(Postgres, Mysql, "tsvector");
        assert_eq!(u.type_, "tsvector");
        assert!(u.note.is_some());
        // same family: the type survives
        assert_eq!(m(Mysql, Tidb, "varchar(10)"), "varchar(10)");
        assert_eq!(
            m(Postgres, Postgres, "timestamp(3) with time zone"),
            "timestamptz(3)"
        );
    }

    #[test]
    fn sql_typemap_rules_and_overrides() {
        use Kind::*;
        assert!(rule_matches("varchar", "VARCHAR(20)"));
        assert!(rule_matches("varchar(*)", "varchar(20)"));
        assert!(rule_matches("int unsigned", "int(11) unsigned"));
        assert!(!rule_matches("int", "bigint"));
        let rules = vec![
            Rule {
                from: "mysql".into(),
                to: "postgres".into(),
                source: "tinyint(1)".into(),
                target: "smallint".into(),
            },
            Rule {
                from: "*".into(),
                to: "postgres".into(),
                source: "varchar(*)".into(),
                target: "text".into(),
            },
            Rule {
                from: "mysql".into(),
                to: "postgres".into(),
                source: "varchar(255)".into(),
                target: "varchar({1})".into(),
            },
            Rule {
                from: "mysql".into(),
                to: "mssql".into(),
                source: "decimal".into(),
                target: "numeric({args})".into(),
            },
        ];
        assert_eq!(
            by_rule(&rules, Mysql, Postgres, "tinyint(1)")
                .unwrap()
                .type_,
            "smallint"
        );
        assert_eq!(
            by_rule(&rules, Mysql, Cockroach, "tinyint(1)")
                .unwrap()
                .type_,
            "smallint"
        );
        assert_eq!(
            by_rule(&rules, Mysql, Postgres, "varchar(20)")
                .unwrap()
                .type_,
            "text"
        );
        assert_eq!(
            by_rule(&rules, Mysql, Postgres, "varchar(255)")
                .unwrap()
                .type_,
            "varchar(255)"
        );
        assert_eq!(
            by_rule(&rules, Mysql, Mssql, "decimal(12,3)")
                .unwrap()
                .type_,
            "numeric(12,3)"
        );
        assert_eq!(
            by_rule(&rules, Mysql, Mssql, "decimal").unwrap().type_,
            "numeric"
        );
        assert!(by_rule(&rules, Postgres, Mysql, "tinyint(1)").is_none());
        // through the cache, as map_type sees them
        set_rules(rules.clone());
        assert_eq!(map_type(Mysql, Postgres, "tinyint(1)").type_, "smallint");
        assert_eq!(map_type(Mysql, Postgres, "int").type_, "integer");
        let from_json = parse_rules(&serde_json::Value::Array(
            rules.iter().map(Rule::to_json).collect(),
        ));
        assert_eq!(from_json, rules);
        // another thread (here: without the test's rules) maps with the built-in table
        let t = std::thread::spawn(|| map_type(Mssql, Postgres, "bit").type_)
            .join()
            .unwrap();
        assert_eq!(t, "boolean");
        set_rules(Vec::new());
        assert_eq!(map_type(Mysql, Postgres, "tinyint(1)").type_, "boolean");
    }
}
