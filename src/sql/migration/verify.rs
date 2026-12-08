//! Verification of a migration: for every table, the rows of both sides read in the order of the key, every value
//! normalized so that the same value reads the same on every engine (numbers, dates and times in UTC ISO,
//! booleans, NULLs, binary as hex, CHAR padding trimmed, JSON with its keys sorted), a hash per row, and per table
//! the row counts and a checksum of all its row hashes. Rows are matched by key, so the report names sample keys
//! of rows that differ or exist on one side only. Only keys and hashes of rows still waiting for their other side
//! are kept in memory.
use super::super::client::{Client, Ev};
use super::super::copy::{self, Holds, Place};
use super::super::dialect::Dialect;
use super::*;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};

/// What to verify: pairs of (source table, target table); empty = every table of the source that the target has.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VerifyCfg {
    pub source: Place,
    pub target: Place,
    pub tables: Vec<(String, String)>,
    /// sample keys kept per table
    pub samples: usize,
}

impl VerifyCfg {
    pub fn of_migration(cfg: &MigrationCfg) -> VerifyCfg {
        VerifyCfg { source: cfg.source.clone(), target: cfg.target.clone(), tables: cfg.tables.iter().map(|t| (t.source.clone(), t.target.clone())).collect(), samples: 5 }
    }
    pub fn from_json(v: &J) -> VerifyCfg {
        VerifyCfg {
            source: Place::from_json(&v["source"]),
            target: Place::from_json(&v["target"]),
            tables: v["tables"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|t| match t {
                            J::String(s) => Some((s.clone(), s.clone())),
                            o => {
                                let s = o["source"].as_str()?.to_string();
                                let t = o["target"].as_str().filter(|x| !x.is_empty()).map(String::from).unwrap_or_else(|| s.clone());
                                Some((s, t))
                            }
                        })
                        .collect()
                })
                .unwrap_or_default(),
            samples: v["samples"].as_u64().map(|n| n as usize).unwrap_or(5).clamp(0, 100),
        }
    }
}

/// The outcome for one table.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableCheck {
    pub table: String,
    pub target_table: String,
    pub source_rows: u64,
    pub target_rows: u64,
    pub source_sum: String,
    pub target_sum: String,
    pub equal: bool,
    /// rows with the same key and other values
    pub different: u64,
    pub only_source: u64,
    pub only_target: u64,
    /// keys of rows that differ ("id=5 differs", "id=9 only on the source")
    pub samples: Vec<String>,
    /// the rows were matched by key (without one, only the counts and checksums are compared)
    pub keyed: bool,
    pub notes: Vec<String>,
    pub error: Option<String>,
}

impl TableCheck {
    pub fn line(&self) -> String {
        if let Some(e) = &self.error {
            return format!("✗ {}: {e}", self.table);
        }
        if self.equal {
            return format!("✓ {}: {} rows, checksum {} on both sides", self.table, self.source_rows, self.source_sum);
        }
        let mut s = format!("✗ {}: {} rows on the source, {} on the target", self.table, self.source_rows, self.target_rows);
        if self.keyed {
            s.push_str(&format!("; {} differ, {} only on the source, {} only on the target", self.different, self.only_source, self.only_target));
        } else {
            s.push_str(&format!("; checksums {} / {}", self.source_sum, self.target_sum));
        }
        if !self.samples.is_empty() {
            s.push_str(&format!(" (e.g. {})", self.samples.join("; ")));
        }
        s
    }
    pub fn to_json(&self) -> J {
        json!({ "table": self.table, "targetTable": self.target_table, "sourceRows": self.source_rows, "targetRows": self.target_rows, "sourceSum": self.source_sum, "targetSum": self.target_sum, "equal": self.equal, "different": self.different, "onlySource": self.only_source, "onlyTarget": self.only_target, "samples": self.samples, "keyed": self.keyed, "notes": self.notes, "error": self.error, "line": self.line() })
    }
    pub fn from_json(v: &J) -> TableCheck {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_string();
        let n = |k: &str| v[k].as_u64().unwrap_or(0);
        let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
        TableCheck { table: s("table"), target_table: s("targetTable"), source_rows: n("sourceRows"), target_rows: n("targetRows"), source_sum: s("sourceSum"), target_sum: s("targetSum"), equal: v["equal"].as_bool().unwrap_or(false), different: n("different"), only_source: n("onlySource"), only_target: n("onlyTarget"), samples: list("samples"), keyed: v["keyed"].as_bool().unwrap_or(false), notes: list("notes"), error: v["error"].as_str().map(String::from) }
    }
}

// ---------- normalizing values ----------

/// How a column's values are compared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hint {
    Bool,
    Int,
    /// exact decimals
    Dec,
    /// floating point: significant digits compared (6 for single precision, 15 for double)
    Float(u8),
    Time,
    Bin,
    Json,
    Text,
}

fn single_float(kind: Kind, t: &str) -> bool {
    let t = t.trim().to_ascii_lowercase();
    let base = t.split(['(', ' ']).next().unwrap_or("");
    matches!(base, "real" | "float4") && kind.family() != Kind::Sqlite || (base == "float" && kind.family() == Kind::Mysql && !t.contains(','))
}

fn hint_one(kind: Kind, t: &str) -> Hint {
    let lt = t.trim().to_ascii_lowercase();
    if lt.contains("json") {
        return Hint::Json;
    }
    match copy::holds(t) {
        Holds::Bool => Hint::Bool,
        Holds::Int => Hint::Int,
        Holds::Num => {
            let base = lt.split(['(', ' ']).next().unwrap_or("");
            if matches!(base, "decimal" | "numeric" | "money" | "smallmoney" | "number") || base.starts_with("decimal") {
                Hint::Dec
            } else if single_float(kind, t) {
                Hint::Float(6)
            } else {
                Hint::Float(15)
            }
        }
        Holds::Time => Hint::Time,
        Holds::Bin => Hint::Bin,
        Holds::Text => Hint::Text,
    }
}

/// The hint of a column from its type on both sides: booleans win (MySQL TINYINT(1) against BOOLEAN), single
/// precision wins over double, else the more specific side.
pub fn hint(from: Kind, source_type: &str, to: Kind, target_type: &str) -> Hint {
    let (a, b) = (hint_one(from, source_type), hint_one(to, target_type));
    match (a, b) {
        (Hint::Bool, _) | (_, Hint::Bool) => Hint::Bool,
        (Hint::Float(x), Hint::Float(y)) => Hint::Float(x.min(y)),
        (Hint::Float(x), Hint::Dec) | (Hint::Dec, Hint::Float(x)) => Hint::Float(x),
        (Hint::Json, _) | (_, Hint::Json) => Hint::Json,
        (Hint::Text, x) => x,
        (x, _) => x,
    }
}

/// "10.500" -> "10.5", "+007.0" -> "7", "-0.00" -> "0"; None when it is not a plain decimal number.
pub fn dec_text(s: &str) -> Option<String> {
    let t = s.trim();
    let (neg, body) = match t.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if body.is_empty() || !body.chars().all(|c| c.is_ascii_digit() || c == '.') || body.matches('.').count() > 1 || body == "." {
        return None;
    }
    let (int, frac) = body.split_once('.').unwrap_or((body, ""));
    let int = int.trim_start_matches('0');
    let frac = frac.trim_end_matches('0');
    let int = if int.is_empty() { "0" } else { int };
    let mut out = if frac.is_empty() { int.to_string() } else { format!("{int}.{frac}") };
    if neg && out != "0" {
        out.insert(0, '-');
    }
    Some(out)
}

/// A float with `digits` significant digits, in its shortest form.
pub fn float_sig(f: f64, digits: u8) -> String {
    if !f.is_finite() {
        return f.to_string();
    }
    let s = format!("{:.*e}", digits.saturating_sub(1).max(0) as usize, f);
    let back: f64 = s.parse().unwrap_or(f);
    let mut out = back.to_string();
    if out == "-0" {
        out = "0".into();
    }
    out
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn digits(s: &str) -> Option<i64> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// "2026-01-02 03:04:05.500+02" -> "2026-01-02T01:04:05.5"; "2026-01-02" stays; "03:04:05.000" -> "03:04:05".
/// A time without a zone is taken as it is (as UTC).
pub fn time_text(s: &str) -> String {
    let t = s.trim();
    // a time of day only
    if t.len() >= 5 && t.as_bytes().get(2) == Some(&b':') {
        let (body, _) = split_zone(t, 0);
        return trim_frac(body);
    }
    if t.len() < 10 || t.as_bytes()[4] != b'-' || t.as_bytes()[7] != b'-' {
        return t.to_string();
    }
    let (Some(y), Some(mo), Some(d)) = (digits(&t[..4]), digits(&t[5..7]), digits(&t[8..10])) else { return t.to_string() };
    if t.len() == 10 {
        return t.to_string();
    }
    let rest = &t[10..];
    let rest = rest.strip_prefix(['T', ' ']).unwrap_or(rest);
    let (clock, zone) = split_zone(rest, 0);
    let mut parts = clock.splitn(3, ':');
    let (Some(h), Some(mi)) = (parts.next().and_then(digits), parts.next().and_then(digits)) else { return t.to_string() };
    let sec_txt = parts.next().unwrap_or("00");
    let (sec, frac) = sec_txt.split_once('.').unwrap_or((sec_txt, ""));
    let Some(sec) = digits(sec) else { return t.to_string() };
    let mut total = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + sec;
    if let Some(off) = zone {
        total -= off;
    }
    let (y2, m2, d2) = civil_from_days(total.div_euclid(86_400));
    let r = total.rem_euclid(86_400);
    let frac = frac.trim_end_matches('0');
    format!("{y2:04}-{m2:02}-{d2:02}T{:02}:{:02}:{:02}{}", r / 3600, r % 3600 / 60, r % 60, if frac.is_empty() { String::new() } else { format!(".{frac}") })
}

/// The clock part and the zone offset in seconds ("Z", "+02", "+0530", "-05:00", " UTC").
fn split_zone(s: &str, _: usize) -> (&str, Option<i64>) {
    let s = s.trim();
    if let Some(b) = s.strip_suffix('Z').or_else(|| s.strip_suffix(" UTC")) {
        return (b.trim(), Some(0));
    }
    if let Some(i) = s.rfind(['+', '-']) {
        if i >= 5 {
            let z = &s[i + 1..];
            let sign = if &s[i..i + 1] == "-" { -1 } else { 1 };
            let z = z.replace(':', "");
            let (h, m) = match z.len() {
                2 => (digits(&z), Some(0)),
                4 => (digits(&z[..2]), digits(&z[2..])),
                _ => (None, None),
            };
            if let (Some(h), Some(m)) = (h, m) {
                return (s[..i].trim(), Some(sign * (h * 3600 + m * 60)));
            }
        }
    }
    (s, None)
}

fn trim_frac(t: &str) -> String {
    match t.split_once('.') {
        Some((a, f)) => {
            let f = f.trim_end_matches('0');
            if f.is_empty() {
                a.to_string()
            } else {
                format!("{a}.{f}")
            }
        }
        None => t.to_string(),
    }
}

/// JSON written with the keys of every object sorted (serde_json's map may keep the order they came in).
fn canon_json(v: &J) -> String {
    match v {
        J::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            format!("{{{}}}", keys.iter().map(|k| format!("{}:{}", J::String((*k).clone()), canon_json(&m[k.as_str()]))).collect::<Vec<_>>().join(","))
        }
        J::Array(a) => format!("[{}]", a.iter().map(canon_json).collect::<Vec<_>>().join(",")),
        o => o.to_string(),
    }
}

/// A value as text that reads the same on every engine for the same data.
pub fn norm(v: &Value, h: Hint) -> String {
    let text = match v {
        Value::Null => return "\u{0}N".into(),
        Value::Text(s) | Value::Cut { text: s, .. } => Some(s.as_str()),
        _ => None,
    };
    match h {
        Hint::Bool => match v {
            Value::Bool(b) => (*b as u8).to_string(),
            Value::Int(i) => ((*i != 0) as u8).to_string(),
            Value::Float(f) => ((*f != 0.0) as u8).to_string(),
            Value::Bin { bytes, .. } if bytes.len() == 1 => ((bytes[0] != 0) as u8).to_string(),
            _ => match text.unwrap_or("").trim().to_ascii_lowercase().as_str() {
                "1" | "t" | "true" | "y" | "yes" | "on" => "1".into(),
                "0" | "f" | "false" | "n" | "no" | "off" => "0".into(),
                o => o.to_string(),
            },
        },
        Hint::Int | Hint::Dec => match v {
            Value::Int(i) => i.to_string(),
            Value::Bool(b) => (*b as u8).to_string(),
            Value::Float(f) if h == Hint::Int && f.fract() == 0.0 && f.abs() < 9.0e18 => (*f as i64).to_string(),
            Value::Float(f) => float_sig(*f, 15),
            _ => {
                let t = text.unwrap_or("").trim();
                dec_text(t).or_else(|| t.parse::<f64>().ok().map(|f| float_sig(f, 15))).unwrap_or_else(|| t.to_string())
            }
        },
        Hint::Float(d) => match v {
            Value::Int(i) => float_sig(*i as f64, d),
            Value::Float(f) => float_sig(*f, d),
            Value::Bool(b) => (*b as u8).to_string(),
            _ => {
                let t = text.unwrap_or("").trim();
                t.parse::<f64>().map(|f| float_sig(f, d)).unwrap_or_else(|_| t.to_string())
            }
        },
        Hint::Time => match text {
            Some(t) => time_text(t),
            None => v.full_text(),
        },
        Hint::Bin => match v {
            Value::Bin { bytes, .. } => hex(bytes),
            _ => {
                let t = text.map(String::from).unwrap_or_else(|| v.full_text());
                match t.strip_prefix("\\x").or_else(|| t.strip_prefix("0x")) {
                    Some(h) if h.bytes().all(|b| b.is_ascii_hexdigit()) => h.to_ascii_lowercase(),
                    _ => hex(t.as_bytes()),
                }
            }
        },
        Hint::Json => {
            let t = text.map(String::from).unwrap_or_else(|| v.full_text());
            match serde_json::from_str::<J>(&t) {
                Ok(j) => canon_json(&j),
                Err(_) => t.trim().to_string(),
            }
        }
        Hint::Text => match v {
            Value::Bool(b) => (*b as u8).to_string(),
            Value::Bin { bytes, .. } => String::from_utf8(bytes.clone()).unwrap_or_else(|_| hex(bytes)),
            _ => text.map(|t| t.trim_end_matches(' ').to_string()).unwrap_or_else(|| v.full_text()),
        },
    }
}

fn row_hash(cells: &[String]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    cells.hash(&mut h);
    h.finish()
}

/// Order of two keys: numbers by value, the rest as text.
fn cmp_key(a: &[String], b: &[String]) -> std::cmp::Ordering {
    for (x, y) in a.iter().zip(b) {
        let o = match (x.parse::<f64>(), y.parse::<f64>()) {
            (Ok(p), Ok(q)) => p.partial_cmp(&q).unwrap_or(std::cmp::Ordering::Equal),
            _ => x.cmp(y),
        };
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    a.len().cmp(&b.len())
}

/// Matches the rows of both sides by key; the checksum of a side is the sum of its row hashes.
#[derive(Default)]
pub struct Tally {
    key: Vec<usize>,
    names: Vec<String>,
    keep: usize,
    pending_src: HashMap<Vec<String>, u64>,
    pending_tgt: HashMap<Vec<String>, u64>,
    pub src_rows: u64,
    pub tgt_rows: u64,
    pub src_sum: u64,
    pub tgt_sum: u64,
    pub different: u64,
    pub only_source: u64,
    pub only_target: u64,
    pub samples: Vec<String>,
    last_src: Option<Vec<String>>,
    last_tgt: Option<Vec<String>>,
}

impl Tally {
    /// `key`: indexes of the key columns (empty: rows are not matched), `names`: their names (for the samples).
    pub fn new(key: Vec<usize>, names: Vec<String>, keep: usize) -> Tally {
        Tally { key, names, keep, ..Default::default() }
    }
    fn sample(&mut self, key: &[String], what: &str) {
        if self.samples.len() < self.keep {
            let shown: Vec<String> = self.names.iter().zip(key).map(|(n, k)| format!("{n}={}", if k == "\u{0}N" { "NULL" } else { k })).collect();
            self.samples.push(format!("{} {what}", shown.join(", ")));
        }
    }
    pub fn push(&mut self, source: bool, cells: Vec<String>) {
        let h = row_hash(&cells);
        if source {
            self.src_rows += 1;
            self.src_sum = self.src_sum.wrapping_add(h);
        } else {
            self.tgt_rows += 1;
            self.tgt_sum = self.tgt_sum.wrapping_add(h);
        }
        if self.key.is_empty() {
            return;
        }
        let k: Vec<String> = self.key.iter().map(|&i| cells.get(i).cloned().unwrap_or_default()).collect();
        let (mine, other) = if source { (&mut self.pending_src, &mut self.pending_tgt) } else { (&mut self.pending_tgt, &mut self.pending_src) };
        match other.remove(&k) {
            Some(oh) => {
                if oh != h {
                    self.different += 1;
                    self.sample(&k, "differs");
                }
            }
            None => {
                mine.insert(k.clone(), h);
            }
        }
        if source {
            self.last_src = Some(k);
        } else {
            self.last_tgt = Some(k);
        }
    }
    pub fn waiting(&self) -> usize {
        self.pending_src.len() + self.pending_tgt.len()
    }
    /// Which side to read next: the one whose last key is behind (true: the source).
    pub fn source_next(&self) -> bool {
        match (&self.last_src, &self.last_tgt) {
            (Some(s), Some(t)) => cmp_key(s, t) != std::cmp::Ordering::Greater,
            (None, _) => true,
            (_, None) => false,
        }
    }
    pub fn finish(&mut self) {
        let mut src: Vec<Vec<String>> = self.pending_src.drain().map(|(k, _)| k).collect();
        src.sort_by(|a, b| cmp_key(a, b));
        for k in src {
            self.only_source += 1;
            self.sample(&k, "only on the source");
        }
        let mut tgt: Vec<Vec<String>> = self.pending_tgt.drain().map(|(k, _)| k).collect();
        tgt.sort_by(|a, b| cmp_key(a, b));
        for k in tgt {
            self.only_target += 1;
            self.sample(&k, "only on the target");
        }
    }
    pub fn equal(&self) -> bool {
        self.src_rows == self.tgt_rows && self.src_sum == self.tgt_sum && self.different == 0 && self.only_source == 0 && self.only_target == 0
    }
}

// ---------- running ----------

/// Verifies the tables. `progress` gets "Verifying orders (3/12)".
pub fn verify(cfg: &VerifyCfg, cancel: &AtomicBool, progress: &mut dyn FnMut(&str)) -> Res<Vec<TableCheck>> {
    let sl = manager::live(&cfg.source.conn)?;
    let tl = manager::live(&cfg.target.conn)?;
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tgt = manager::temp(&cfg.target.conn, cfg.target.db.as_deref())?;
    let r = (|| -> Res<Vec<TableCheck>> {
        let tables = if cfg.tables.is_empty() {
            let s = manager::objects(&cfg.source.conn, &cfg.source.base())?.tables.unwrap_or_default();
            let t: Vec<String> = manager::objects(&cfg.target.conn, &cfg.target.base())?.tables.unwrap_or_default().into_iter().map(|t| t.name).collect();
            s.into_iter().filter_map(|x| t.iter().find(|n| n.eq_ignore_ascii_case(&x.name)).map(|n| (x.name.clone(), n.clone()))).collect()
        } else {
            cfg.tables.clone()
        };
        let mut out = Vec::new();
        for (i, (s, t)) in tables.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(SqlError::new(499, "Stopped."));
            }
            progress(&format!("Verifying {s} ({}/{})", i + 1, tables.len()));
            let check = match verify_table(&src, sl.kind, &cfg.source, s, &tgt, tl.kind, &cfg.target, t, cfg.samples, cancel) {
                Ok(c) => c,
                Err(e) => TableCheck { table: s.clone(), target_table: t.clone(), error: Some(e.message), ..Default::default() },
            };
            out.push(check);
        }
        Ok(out)
    })();
    src.close();
    tgt.close();
    r
}

fn select(d: &dyn Dialect, place: &Place, table: &str, cols: &[&str], key: &[&str]) -> Res<String> {
    let mut sql = format!("SELECT {} FROM {}", cols.iter().map(|c| d.q(c)).collect::<Vec<_>>().join(", "), d.name(&place.ctx(table))?);
    if !key.is_empty() {
        sql.push_str(&format!(" ORDER BY {}", key.iter().map(|c| d.q(c)).collect::<Vec<_>>().join(", ")));
    }
    Ok(sql)
}

#[allow(clippy::too_many_arguments)]
fn verify_table(src: &Client, from: Kind, sp: &Place, s: &str, tgt: &Client, to: Kind, tp: &Place, t: &str, samples: usize, cancel: &AtomicBool) -> Res<TableCheck> {
    let (sd, td) = (super::super::dialect::dialect(from), super::super::dialect::dialect(to));
    let si = copy::table_info(src, sd, &sp.ctx(s))?;
    let ti = copy::table_info(tgt, td, &tp.ctx(t))?;
    let mut notes = Vec::new();
    // the columns both have (by name, then ignoring case); computed columns are left out
    let mut cols: Vec<(String, String, Hint)> = Vec::new();
    for c in si.columns.iter().filter(|c| c.generated.is_none()) {
        match ti.columns.iter().find(|x| x.name == c.name).or_else(|| ti.columns.iter().find(|x| x.name.eq_ignore_ascii_case(&c.name))) {
            Some(x) if x.generated.is_none() => cols.push((c.name.clone(), x.name.clone(), hint(from, &c.type_, to, &x.type_))),
            Some(_) => {}
            None => notes.push(format!("{} is not on the target: not compared", c.name)),
        }
    }
    if cols.is_empty() {
        return Err(SqlError::bad("The tables have no column in common."));
    }
    let key: Vec<usize> = si.key().map(|k| k.iter().filter_map(|n| cols.iter().position(|c| &c.0 == n)).collect()).unwrap_or_default();
    let keyed = !key.is_empty() && si.key().map(|k| k.len()) == Some(key.len());
    let key = if keyed { key } else { Vec::new() };
    if !keyed {
        notes.push("no key: rows are not matched one by one, only counted and summed".into());
    }
    let ssql = select(sd, sp, s, &cols.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), &key.iter().map(|&i| cols[i].0.as_str()).collect::<Vec<_>>())?;
    let tsql = select(td, tp, t, &cols.iter().map(|c| c.1.as_str()).collect::<Vec<_>>(), &key.iter().map(|&i| cols[i].1.as_str()).collect::<Vec<_>>())?;
    let hints: Vec<Hint> = cols.iter().map(|c| c.2).collect();
    let mut tally = Tally::new(key.clone(), key.iter().map(|&i| cols[i].0.clone()).collect(), samples);
    let (mut sr, mut tr) = (src.run(&ssql, true)?, tgt.run(&tsql, true)?);
    let (mut s_done, mut t_done) = (false, false);
    let chunk = 2000;
    while !(s_done && t_done) {
        if cancel.load(Ordering::SeqCst) {
            sr.close();
            tr.close();
            return Err(SqlError::new(499, "Stopped."));
        }
        let from_source = !s_done && (t_done || !keyed || tally.source_next());
        let reader = if from_source { &mut sr } else { &mut tr };
        let mut got = 0;
        while got < chunk {
            match reader.read(chunk - got)? {
                Ev::Rows(rows) => {
                    got += rows.len();
                    for r in rows {
                        let cells: Vec<String> = r.iter().zip(&hints).map(|(v, h)| norm(v, *h)).collect();
                        tally.push(from_source, cells);
                    }
                }
                Ev::Done => {
                    if from_source {
                        s_done = true;
                    } else {
                        t_done = true;
                    }
                    break;
                }
                _ => {}
            }
        }
        if tally.waiting() > 2_000_000 {
            sr.close();
            tr.close();
            return Err(SqlError::bad("More than two million rows could not be matched: the two databases sort the key differently (collation)."));
        }
    }
    tally.finish();
    Ok(TableCheck {
        table: s.into(),
        target_table: t.into(),
        source_rows: tally.src_rows,
        target_rows: tally.tgt_rows,
        source_sum: format!("{:016x}", tally.src_sum),
        target_sum: format!("{:016x}", tally.tgt_sum),
        equal: tally.equal(),
        different: tally.different,
        only_source: tally.only_source,
        only_target: tally.only_target,
        samples: tally.samples.clone(),
        keyed,
        notes,
        error: None,
    })
}
