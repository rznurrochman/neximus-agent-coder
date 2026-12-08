//! Fake data for a table (item 11 of phase 2): a generator per column, picked from its name and type (names,
//! emails, phones, places, companies, URLs, UUIDs, numbers and dates in a range, booleans, lorem text, the values
//! of an ENUM / CHECK, foreign keys from the parent table's values), a share of NULLs for nullable columns, unique
//! keys respected (generated and existing values are tracked), a deterministic seed, and inserts in batches.
//! Its own small PRNG (SplitMix64): no crate needed.
//!
//! Beyond one table: per-column rules (weighted lists, patterns, templates over the row) and presets (`rules`), the
//! Indonesian locale (`locale`), a whole database in foreign-key order (`whole`) and text written by the AI provider
//! of Settings (`ai`).
pub mod ai;
pub mod locale;
pub mod rules;
pub mod whole;

use super::client::Client;
use super::copy;
use super::dialect::Dialect;
use super::*;
use locale::Locale;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

// ---------- random numbers ----------

/// SplitMix64: small, fast, and the same numbers for the same seed everywhere.
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed ^ 0x9E37_79B9_7F4A_7C15)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// 0 <= x < 1
    pub fn float(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// lo..=hi
    pub fn range(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        let span = (hi as i128 - lo as i128 + 1) as u128;
        (lo as i128 + (self.next_u64() as u128 % span) as i128) as i64
    }
    pub fn pick<'a, T>(&mut self, list: &'a [T]) -> &'a T {
        &list[self.range(0, list.len() as i64 - 1) as usize]
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.float() < p
    }
}

// ---------- word lists ----------

const FIRST: &[&str] = &["James", "Mary", "John", "Patricia", "Robert", "Jennifer", "Michael", "Linda", "David", "Elizabeth", "William", "Barbara", "Richard", "Susan", "Joseph", "Jessica", "Thomas", "Sarah", "Daniel", "Karen", "Ahmad", "Siti", "Budi", "Dewi", "Rizky", "Putri", "Hiroshi", "Yuki", "Lukas", "Emma", "Mateo", "Sofia", "Noah", "Olivia", "Liam", "Ava", "Arjun", "Priya", "Chen", "Mei"];
const LAST: &[&str] = &["Smith", "Johnson", "Williams", "Brown", "Jones", "Garcia", "Miller", "Davis", "Rodriguez", "Martinez", "Hernandez", "Lopez", "Wilson", "Anderson", "Taylor", "Thomas", "Moore", "Jackson", "Martin", "Lee", "Santoso", "Wijaya", "Pratama", "Hidayat", "Tanaka", "Suzuki", "Müller", "Schmidt", "Rossi", "Silva", "Kumar", "Wang", "Nguyen", "Kim", "Novak", "Dubois", "Jansen", "Larsen", "Costa", "Ivanov"];
const CITIES: &[&str] = &["New York", "London", "Paris", "Tokyo", "Jakarta", "Berlin", "Madrid", "Rome", "Toronto", "Sydney", "Singapore", "Bandung", "Surabaya", "Osaka", "Seoul", "Mumbai", "São Paulo", "Mexico City", "Cairo", "Lagos", "Amsterdam", "Vienna", "Prague", "Lisbon", "Dublin", "Oslo", "Helsinki", "Warsaw", "Istanbul", "Bangkok"];
const COUNTRIES: &[&str] = &["United States", "United Kingdom", "France", "Japan", "Indonesia", "Germany", "Spain", "Italy", "Canada", "Australia", "Singapore", "South Korea", "India", "Brazil", "Mexico", "Egypt", "Nigeria", "Netherlands", "Austria", "Czechia", "Portugal", "Ireland", "Norway", "Finland", "Poland", "Turkey", "Thailand", "Vietnam", "Malaysia", "Philippines"];
const STREETS: &[&str] = &["Main St", "Oak Ave", "Maple Rd", "Cedar Ln", "Pine St", "Elm St", "Washington Blvd", "Lake View Dr", "Hill Rd", "Park Ave", "Jl. Sudirman", "Jl. Thamrin", "Sunset Blvd", "River Rd", "Station Rd", "High St", "Church St", "Mill Ln", "Garden Way", "Bridge St"];
const COMPANY_A: &[&str] = &["Acme", "Globex", "Initech", "Umbrella", "Stark", "Wayne", "Hooli", "Vandelay", "Soylent", "Tyrell", "Nusantara", "Blue Sky", "Green Leaf", "Silver Line", "Northwind", "Contoso", "Fabrikam", "Pied Piper", "Aperture", "Cyberdyne"];
const COMPANY_B: &[&str] = &["Inc", "LLC", "Ltd", "Group", "Labs", "Systems", "Holdings", "Industries", "Solutions", "Partners", "PT", "GmbH", "Co", "Technologies", "Media"];
const DOMAINS: &[&str] = &["example.com", "example.org", "example.net", "mail.test", "demo.io"];
const LOREM: &[&str] = &[
    "lorem", "ipsum", "dolor", "sit", "amet", "consectetur", "adipiscing", "elit", "sed", "do", "eiusmod", "tempor", "incididunt", "ut", "labore", "et", "dolore", "magna", "aliqua", "enim", "ad", "minim", "veniam", "quis", "nostrud", "exercitation", "ullamco", "laboris", "nisi", "aliquip", "ex", "ea", "commodo", "consequat", "duis", "aute", "irure", "in", "reprehenderit", "voluptate", "velit", "esse", "cillum", "fugiat", "nulla", "pariatur", "excepteur", "sint", "occaecat", "cupidatat", "non", "proident", "sunt", "culpa", "qui", "officia", "deserunt", "mollit", "anim", "id", "est", "laborum",
];

// ---------- dates ----------

/// Days since 1970-01-01 of a civil date.
pub fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of days since 1970-01-01.
pub fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

/// "2026-01-31" -> days since 1970.
pub fn parse_date(s: &str) -> Option<i64> {
    let p: Vec<i64> = s.trim().split('-').map(|x| x.parse().ok()).collect::<Option<Vec<_>>>()?;
    (p.len() == 3 && (1..=12).contains(&p[1]) && (1..=31).contains(&p[2])).then(|| days_from_civil(p[0], p[1], p[2]))
}

pub fn date_text(days: i64) -> String {
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}")
}

// ---------- generators ----------

/// What fills a column.
#[derive(Debug, Clone, PartialEq)]
pub enum Gen {
    /// not inserted: the database fills it (auto increment, computed)
    Skip,
    Null,
    FirstName,
    LastName,
    FullName,
    Username,
    Email,
    Phone,
    City,
    Country,
    Address,
    Company,
    Url,
    Uuid,
    Bool,
    Int { min: i64, max: i64 },
    /// numbers with `scale` decimals, as text
    Decimal { min: f64, max: f64, scale: u32 },
    /// days since 1970
    Date { from: i64, to: i64 },
    /// days since 1970 (with a random time of day)
    Timestamp { from: i64, to: i64 },
    Time,
    Lorem { words: usize },
    /// letters and digits
    Code { len: usize },
    Enum(Vec<String>),
    /// one of these (the parent's keys of a foreign key)
    Pick(Vec<Value>),
    Const(String),
    /// start, start + 1, ... (unique numbers)
    Sequence { start: i64 },
    Bytes { len: usize },
    Json,
    /// one of these, by weight ("list": red:5|green:3|blue)
    Weighted(Vec<(String, f64)>),
    /// text that matches a small regular expression
    Regex(String),
    /// the other columns of the row: {first_name}.{last_name}@example.com
    Template(String),
    Province,
    PostalCode,
    /// Indonesian NIK (16 digits: region, birth date with +40 for women, serial)
    Nik,
    /// Indonesian NPWP: 15 digits formatted, or the 16-digit form
    Npwp { digits: u8 },
    Bank,
    /// licence plate (B 1234 XYZ)
    Plate,
    /// two labels, male|female (empty: the locale's)
    Gender(Vec<String>),
    Ip,
    /// a card number that passes the Luhn check
    Card,
}

/// The kinds the column grid offers, in its combo.
pub const KINDS: &[&str] = &["skip", "null", "first name", "last name", "full name", "username", "email", "phone", "city", "country", "address", "company", "url", "uuid", "boolean", "integer", "decimal", "date", "timestamp", "time", "lorem", "code", "enum", "foreign key", "constant", "sequence", "bytes", "json", "list", "regex", "template", "province", "postal code", "nik", "npwp", "bank", "plate", "gender", "ip", "card"];

impl Gen {
    pub fn kind(&self) -> &'static str {
        match self {
            Gen::Skip => "skip",
            Gen::Null => "null",
            Gen::FirstName => "first name",
            Gen::LastName => "last name",
            Gen::FullName => "full name",
            Gen::Username => "username",
            Gen::Email => "email",
            Gen::Phone => "phone",
            Gen::City => "city",
            Gen::Country => "country",
            Gen::Address => "address",
            Gen::Company => "company",
            Gen::Url => "url",
            Gen::Uuid => "uuid",
            Gen::Bool => "boolean",
            Gen::Int { .. } => "integer",
            Gen::Decimal { .. } => "decimal",
            Gen::Date { .. } => "date",
            Gen::Timestamp { .. } => "timestamp",
            Gen::Time => "time",
            Gen::Lorem { .. } => "lorem",
            Gen::Code { .. } => "code",
            Gen::Enum(_) => "enum",
            Gen::Pick(_) => "foreign key",
            Gen::Const(_) => "constant",
            Gen::Sequence { .. } => "sequence",
            Gen::Bytes { .. } => "bytes",
            Gen::Json => "json",
            Gen::Weighted(_) => "list",
            Gen::Regex(_) => "regex",
            Gen::Template(_) => "template",
            Gen::Province => "province",
            Gen::PostalCode => "postal code",
            Gen::Nik => "nik",
            Gen::Npwp { .. } => "npwp",
            Gen::Bank => "bank",
            Gen::Plate => "plate",
            Gen::Gender(_) => "gender",
            Gen::Ip => "ip",
            Gen::Card => "card",
        }
    }

    /// The settings of the generator as the grid edits them ("1..100", "8 words", "a|b|c").
    pub fn params(&self) -> String {
        match self {
            Gen::Int { min, max } => format!("{min}..{max}"),
            Gen::Decimal { min, max, scale } => format!("{}..{} {scale}", copy_num(*min), copy_num(*max)),
            Gen::Date { from, to } | Gen::Timestamp { from, to } => format!("{}..{}", date_text(*from), date_text(*to)),
            Gen::Lorem { words } => words.to_string(),
            Gen::Code { len } | Gen::Bytes { len } => len.to_string(),
            Gen::Enum(v) => v.join("|"),
            Gen::Pick(v) => format!("{} parent values", v.len()),
            Gen::Const(s) => s.clone(),
            Gen::Sequence { start } => start.to_string(),
            Gen::Weighted(v) => rules::weighted_text(v),
            Gen::Regex(p) | Gen::Template(p) => p.clone(),
            Gen::Npwp { digits } => digits.to_string(),
            Gen::Gender(v) => v.join("|"),
            _ => String::new(),
        }
    }

    /// Filled after the other columns of the row (it reads them).
    pub fn late(&self) -> bool {
        matches!(self, Gen::Template(_) | Gen::Nik)
    }

    /// A generator from the grid: its kind and settings. `pick` keeps the parent values of a foreign key.
    pub fn parse(kind: &str, params: &str, pick: &[Value]) -> Result<Gen, String> {
        let p = params.trim();
        let range = |p: &str| -> Option<(String, String)> { p.split_once("..").map(|(a, b)| (a.trim().to_string(), b.trim().split_whitespace().next().unwrap_or("").to_string())) };
        let num = |p: &str, d: usize| -> usize { p.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(d) };
        Ok(match kind {
            "skip" => Gen::Skip,
            "null" => Gen::Null,
            "first name" => Gen::FirstName,
            "last name" => Gen::LastName,
            "full name" => Gen::FullName,
            "username" => Gen::Username,
            "email" => Gen::Email,
            "phone" => Gen::Phone,
            "city" => Gen::City,
            "country" => Gen::Country,
            "address" => Gen::Address,
            "company" => Gen::Company,
            "url" => Gen::Url,
            "uuid" => Gen::Uuid,
            "boolean" => Gen::Bool,
            "time" => Gen::Time,
            "json" => Gen::Json,
            "integer" => {
                let (a, b) = range(p).ok_or("Integers need a range: 1..100")?;
                let (min, max) = (a.parse::<i64>().map_err(|_| "The range is not two numbers.")?, b.parse::<i64>().map_err(|_| "The range is not two numbers.")?);
                if min > max {
                    return Err("The range goes from the smaller number to the bigger one.".into());
                }
                Gen::Int { min, max }
            }
            "decimal" => {
                let (a, b) = range(p).ok_or("Decimals need a range: 0..1000 2")?;
                let scale = p.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(2).min(10);
                Gen::Decimal { min: a.parse().map_err(|_| "The range is not two numbers.")?, max: b.parse().map_err(|_| "The range is not two numbers.")?, scale }
            }
            "date" | "timestamp" => {
                let (a, b) = range(p).ok_or("Dates need a range: 2020-01-01..2026-12-31")?;
                let (from, to) = (parse_date(&a).ok_or("Dates are written 2026-01-31.")?, parse_date(&b).ok_or("Dates are written 2026-01-31.")?);
                if from > to {
                    return Err("The first date comes first.".into());
                }
                if kind == "date" {
                    Gen::Date { from, to }
                } else {
                    Gen::Timestamp { from, to }
                }
            }
            "lorem" => Gen::Lorem { words: num(p, 8).clamp(1, 1000) },
            "code" => Gen::Code { len: num(p, 8).clamp(1, 200) },
            "bytes" => Gen::Bytes { len: num(p, 16).clamp(1, 10_000) },
            "enum" => {
                let v: Vec<String> = p.split('|').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
                if v.is_empty() {
                    return Err("List the values: a|b|c".into());
                }
                Gen::Enum(v)
            }
            "foreign key" => {
                if pick.is_empty() {
                    return Err("The parent table has no rows to point to.".into());
                }
                Gen::Pick(pick.to_vec())
            }
            "constant" => Gen::Const(p.to_string()),
            "sequence" => Gen::Sequence { start: p.parse().unwrap_or(1) },
            "list" => Gen::Weighted(rules::parse_weighted(p)?),
            "regex" => {
                rules::parse_pattern(p)?;
                Gen::Regex(p.to_string())
            }
            "template" => {
                if p.is_empty() {
                    return Err("Write the template, e.g. {first_name}.{last_name}@example.com".into());
                }
                rules::parse_template(p)?;
                Gen::Template(p.to_string())
            }
            "province" => Gen::Province,
            "postal code" => Gen::PostalCode,
            "nik" => Gen::Nik,
            "npwp" => Gen::Npwp { digits: if p.starts_with("16") { 16 } else { 15 } },
            "bank" => Gen::Bank,
            "plate" => Gen::Plate,
            "gender" => {
                let v: Vec<String> = p.split('|').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
                Gen::Gender(if v.len() == 2 { v } else { Vec::new() })
            }
            "ip" => Gen::Ip,
            "card" => Gen::Card,
            other => return Err(format!("Unknown generator \"{other}\".")),
        })
    }
}

fn copy_num(f: f64) -> String {
    float_text(f)
}

/// The values of a MySQL ENUM / SET type: enum('a','b') -> [a, b].
pub fn enum_values(type_: &str) -> Option<Vec<String>> {
    let t = type_.trim();
    let lower = t.to_ascii_lowercase();
    if !(lower.starts_with("enum(") || lower.starts_with("set(")) {
        return None;
    }
    let v = quoted(&t[t.find('(')?..]);
    (!v.is_empty()).then_some(v)
}

/// The strings of a CHECK that limits `column` to a list: "kind IN ('a','b')", PostgreSQL's
/// "((kind)::text = ANY ((ARRAY['a'::character varying, ...])::text[]))".
pub fn check_values(def: &str, column: &str) -> Option<Vec<String>> {
    let lower = def.to_ascii_lowercase();
    let col = column.to_ascii_lowercase();
    if !lower.contains(&col) || !(lower.contains(" in ") || lower.contains(" in(") || lower.contains("any")) {
        return None;
    }
    // the other columns of a CHECK of several columns would mix in: only simple ones
    let v = quoted(def);
    (!v.is_empty()).then_some(v)
}

/// Every '...' string of a text ('' is a quote inside).
fn quoted(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\'' {
            continue;
        }
        let mut v = String::new();
        loop {
            match chars.next() {
                Some('\'') if chars.peek() == Some(&'\'') => {
                    chars.next();
                    v.push('\'');
                }
                Some('\'') | None => break,
                Some(x) => v.push(x),
            }
        }
        out.push(v);
    }
    out
}

/// The longest text a type holds: varchar(20) -> 20.
pub fn max_len(type_: &str) -> Option<usize> {
    let t = type_.to_ascii_lowercase();
    if !(t.contains("char") || t.contains("varying") || t.starts_with("string") || t.contains("binary")) {
        return None;
    }
    let inner = t.split_once('(')?.1.split(')').next()?;
    inner.split(',').next()?.trim().parse().ok()
}

fn has(name: &str, words: &[&str]) -> bool {
    words.iter().any(|w| name.contains(w))
}

/// The generator a column gets by its name and type. `parent`: the values of the parent table of a foreign key on
/// this column; `listed`: the values of an ENUM / CHECK.
pub fn guess(col: &ColumnInfo, parent: Option<&[Value]>, listed: Option<Vec<String>>) -> Gen {
    if col.auto_increment || col.generated.is_some() {
        return Gen::Skip;
    }
    if let Some(p) = parent {
        return if p.is_empty() { if col.nullable { Gen::Null } else { Gen::Int { min: 1, max: 10 } } } else { Gen::Pick(p.to_vec()) };
    }
    if let Some(v) = listed.or_else(|| enum_values(&col.type_)) {
        return Gen::Enum(v);
    }
    let n = col.name.to_ascii_lowercase().replace(['_', '-', ' '], "");
    let t = col.type_.to_ascii_lowercase();
    let len = max_len(&col.type_);
    let today = days_from_civil(2026, 12, 31);
    match copy::holds(&col.type_) {
        Holds::Bool => return Gen::Bool,
        Holds::Int => {
            let (lo, hi) = if t.starts_with("tinyint") { (0, 127) } else if t.starts_with("smallint") || t == "int2" { (0, 32_000) } else { (1, 100_000) };
            return if has(&n, &["age"]) {
                Gen::Int { min: 18, max: 90 }
            } else if has(&n, &["year"]) {
                Gen::Int { min: 1990, max: 2030 }
            } else if has(&n, &["qty", "quantity", "count", "stock"]) {
                Gen::Int { min: 0, max: 100 }
            } else if has(&n, &["price", "amount", "total", "cost", "balance", "salary"]) {
                Gen::Int { min: 1, max: 10_000.min(hi) }
            } else {
                Gen::Int { min: lo, max: hi }
            };
        }
        Holds::Num => {
            let scale = t.split_once(',').and_then(|(_, s)| s.trim_end_matches(')').trim().parse::<u32>().ok()).unwrap_or(if t.contains("float") || t.contains("double") || t.contains("real") { 3 } else { 2 });
            let precision = t.split_once('(').and_then(|(_, s)| s.split([',', ')']).next()).and_then(|p| p.trim().parse::<i32>().ok());
            let cap = precision.map(|p| 10f64.powi((p - scale as i32).clamp(0, 15)) - 1.0).unwrap_or(1e9).max(0.0);
            return Gen::Decimal { min: 0.0, max: if has(&n, &["rate", "ratio", "percent"]) { 1.0f64.min(cap) } else { 1000.0f64.min(cap) }, scale };
        }
        Holds::Time => {
            return if t.starts_with("date") && !t.starts_with("datetime") {
                Gen::Date { from: days_from_civil(if has(&n, &["birth", "born", "dob", "lahir"]) { 1950 } else { 2018 }, 1, 1), to: if has(&n, &["birth", "born", "dob", "lahir"]) { days_from_civil(2008, 12, 31) } else { today } }
            } else if t.starts_with("time") && !t.starts_with("timestamp") {
                Gen::Time
            } else {
                Gen::Timestamp { from: days_from_civil(2018, 1, 1), to: today }
            };
        }
        Holds::Bin => return Gen::Bytes { len: len.unwrap_or(16).min(64) },
        Holds::Text => {}
    }
    if t.contains("uuid") || t == "uniqueidentifier" || has(&n, &["uuid", "guid"]) {
        return Gen::Uuid;
    }
    if t.starts_with("json") {
        return Gen::Json;
    }
    let by_name = if let Some(g) = guess_more(&n, &t, len) {
        Some(g)
    } else if has(&n, &["email", "mail"]) {
        Some(Gen::Email)
    } else if has(&n, &["firstname", "givenname", "forename"]) {
        Some(Gen::FirstName)
    } else if has(&n, &["lastname", "surname", "familyname"]) {
        Some(Gen::LastName)
    } else if has(&n, &["username", "login", "nick", "handle"]) {
        Some(Gen::Username)
    } else if has(&n, &["phone", "mobile", "tel", "fax"]) {
        Some(Gen::Phone)
    } else if has(&n, &["city", "town"]) {
        Some(Gen::City)
    } else if has(&n, &["country", "nation"]) {
        Some(Gen::Country)
    } else if has(&n, &["address", "street"]) {
        Some(Gen::Address)
    } else if has(&n, &["company", "organization", "organisation", "employer", "vendor", "supplier"]) {
        Some(Gen::Company)
    } else if has(&n, &["url", "website", "homepage", "link"]) {
        Some(Gen::Url)
    } else if has(&n, &["zip", "postal", "postcode", "sku", "code"]) {
        Some(Gen::Code { len: len.unwrap_or(8).min(10) })
    } else if has(&n, &["name"]) {
        Some(Gen::FullName)
    } else if has(&n, &["title", "subject", "label", "headline"]) {
        Some(Gen::Lorem { words: 4 })
    } else if has(&n, &["description", "note", "comment", "body", "text", "bio", "summary", "content", "message"]) {
        Some(Gen::Lorem { words: 16 })
    } else {
        None
    };
    match (by_name, len) {
        (Some(g), _) => g,
        (None, Some(l)) if l <= 4 => Gen::Code { len: l },
        (None, Some(l)) => Gen::Lorem { words: (l / 8).clamp(1, 6) },
        (None, None) => Gen::Lorem { words: 6 },
    }
}

use super::copy::Holds;

/// The kinds the first guess knows by name beyond the English ones: the Indonesian names of columns (nama, alamat,
/// kota, telepon …) and NIK, NPWP, province, postal code, bank, plate, gender, IP and card columns.
fn guess_more(n: &str, t: &str, len: Option<usize>) -> Option<Gen> {
    let fits = |min: usize| len.is_none_or(|l| l >= min);
    if t.starts_with("inet") || n == "ip" || has(n, &["ipaddress", "ipaddr", "lastip", "clientip", "remoteip", "remoteaddr"]) {
        return fits(7).then_some(Gen::Ip);
    }
    if (n == "nik" || n.starts_with("nik") || has(n, &["noktp", "nomorktp", "nonik", "nomornik"])) && fits(16) {
        return Some(Gen::Nik);
    }
    if has(n, &["npwp"]) && fits(15) {
        return Some(Gen::Npwp { digits: if len.is_some_and(|l| l < 20) { 16 } else { 15 } });
    }
    if has(n, &["province", "provinsi", "propinsi"]) || n == "state" {
        return Some(Gen::Province);
    }
    if has(n, &["postal", "zip", "postcode", "kodepos"]) && fits(5) {
        return Some(Gen::PostalCode);
    }
    if has(n, &["cardnumber", "ccnumber", "creditcard", "cardno", "nokartu"]) || n == "card" {
        return fits(16).then_some(Gen::Card);
    }
    if has(n, &["plate", "nopol", "nomorpolisi", "platnomor", "nopolisi"]) || n == "plat" {
        return Some(Gen::Plate);
    }
    if has(n, &["gender", "jeniskelamin", "kelamin"]) || n == "sex" {
        return Some(if len.is_some_and(|l| l < 4) { Gen::Gender(vec!["L".into(), "P".into()]) } else { Gen::Gender(Vec::new()) });
    }
    if (n == "bank" || has(n, &["bankname", "namabank"])) && !has(n, &["account", "rekening"]) {
        return Some(Gen::Bank);
    }
    if has(n, &["namadepan"]) {
        return Some(Gen::FirstName);
    }
    if has(n, &["namabelakang"]) {
        return Some(Gen::LastName);
    }
    if has(n, &["perusahaan", "namapt", "instansi"]) {
        return Some(Gen::Company);
    }
    if has(n, &["alamat"]) || n.starts_with("jalan") {
        return Some(Gen::Address);
    }
    if n == "kota" || n.ends_with("kota") || has(n, &["namakota", "kotakab", "kabupaten", "kotaasal", "kotatujuan"]) {
        return Some(Gen::City);
    }
    if has(n, &["negara"]) {
        return Some(Gen::Country);
    }
    if has(n, &["telepon", "telp", "nohp", "whatsapp", "handphone"]) || n == "hp" || n == "wa" {
        return Some(Gen::Phone);
    }
    if n == "nama" || has(n, &["namalengkap", "namapelanggan", "namakaryawan", "namapegawai"]) {
        return Some(Gen::FullName);
    }
    None
}

/// A column of the generator: how it is filled.
#[derive(Debug, Clone, PartialEq)]
pub struct ColSpec {
    pub name: String,
    pub type_: String,
    pub gen: Gen,
    /// share of NULLs (0..1), for nullable columns
    pub nulls: f64,
    pub nullable: bool,
    pub max_len: Option<usize>,
}

impl ColSpec {
    pub fn new(col: &ColumnInfo, gen: Gen) -> ColSpec {
        let fk_or_key = matches!(gen, Gen::Pick(_) | Gen::Skip) || col.pk;
        ColSpec { name: col.name.clone(), type_: col.type_.clone(), nullable: col.nullable && !col.pk, nulls: if col.nullable && !fk_or_key { 0.1 } else { 0.0 }, max_len: max_len(&col.type_), gen }
    }
}

/// What a row's person and place are (so the name, e-mail, gender, NIK, address, phone and plate of one row agree).
#[derive(Debug, Clone, Copy, Default)]
struct RowCtx {
    female: bool,
    first: usize,
    last: usize,
    region: usize,
    district: usize,
    city: usize,
}

fn random_ctx(r: &mut Rng) -> RowCtx {
    RowCtx { female: r.chance(0.5), first: r.range(0, 9999) as usize, last: r.range(0, 9999) as usize, region: r.range(0, locale::REGIONS.len() as i64 - 1) as usize, district: r.range(0, 9) as usize, city: r.range(0, CITIES.len() as i64 - 1) as usize }
}

const US_STATES: &[&str] = &["California", "Texas", "New York", "Florida", "Illinois", "Washington", "Ohio", "Georgia", "Oregon", "Colorado", "Arizona", "Michigan", "Virginia", "Massachusetts", "Nevada"];
const BANKS_EN: &[&str] = &["First National Bank", "Northwind Bank", "Contoso Savings", "Fabrikam Credit Union", "Example Trust", "Blue Sky Bank", "Silver Line Bank"];

fn first_name(l: Locale, female: bool, i: usize) -> &'static str {
    match l {
        // the English list alternates: male, female, male …
        Locale::En => FIRST[(i % (FIRST.len() / 2)) * 2 + female as usize],
        Locale::Id => {
            if female {
                locale::FIRST_F[i % locale::FIRST_F.len()]
            } else {
                locale::FIRST_M[i % locale::FIRST_M.len()]
            }
        }
    }
}

fn last_name(l: Locale, female: bool, i: usize) -> &'static str {
    match l {
        Locale::En => LAST[i % LAST.len()],
        Locale::Id if female && i % 3 == 0 => locale::LAST_F[i % locale::LAST_F.len()],
        Locale::Id => locale::LAST[i % locale::LAST.len()],
    }
}

fn card(r: &mut Rng) -> String {
    let mut d: Vec<u8> = vec![4];
    for _ in 0..14 {
        d.push(r.range(0, 9) as u8);
    }
    d.push(locale::luhn_digit(&d));
    d.iter().map(|x| (b'0' + x) as char).collect()
}

/// Makes rows. Unique groups (the key, unique indexes) are kept free of repeats, against what was generated and
/// the existing values handed to `existing`.
pub struct Generator {
    pub cols: Vec<ColSpec>,
    rng: Rng,
    /// columns (indexes in `cols`) that must be unique together, and the values seen
    uniques: Vec<(Vec<usize>, HashSet<Vec<String>>)>,
    seq: Vec<i64>,
    counter: u64,
    pub locale: Locale,
    row: RowCtx,
    /// the patterns and templates of the columns, parsed once
    patterns: Vec<Option<rules::Pattern>>,
    templates: Vec<Option<Vec<rules::Part>>>,
    /// the column of the birth date (a NIK carries it)
    birth: Option<usize>,
}

impl Generator {
    /// `unique`: groups of column names that must be unique together.
    pub fn new(cols: Vec<ColSpec>, unique: &[Vec<String>], seed: u64) -> Generator {
        let uniques = unique
            .iter()
            .filter_map(|g| {
                let at: Option<Vec<usize>> = g.iter().map(|n| cols.iter().position(|c| &c.name == n)).collect();
                at.filter(|a| !a.is_empty() && a.iter().all(|&i| cols[i].gen != Gen::Skip)).map(|a| (a, HashSet::new()))
            })
            .collect();
        let seq = cols.iter().map(|c| if let Gen::Sequence { start } = c.gen { start } else { 0 }).collect();
        let patterns = cols.iter().map(|c| if let Gen::Regex(p) = &c.gen { rules::parse_pattern(p).ok() } else { None }).collect();
        let templates = cols.iter().map(|c| if let Gen::Template(t) = &c.gen { rules::parse_template(t).ok() } else { None }).collect();
        let birth = cols.iter().position(|c| {
            let n = c.name.to_ascii_lowercase().replace(['_', '-', ' '], "");
            has(&n, &["birth", "born", "dob", "lahir"]) && matches!(c.gen, Gen::Date { .. } | Gen::Timestamp { .. })
        });
        Generator { cols, rng: Rng::new(seed), uniques, seq, counter: 0, locale: Locale::En, row: RowCtx::default(), patterns, templates, birth }
    }

    pub fn with_locale(mut self, l: Locale) -> Generator {
        self.locale = l;
        self
    }

    /// One value of a generator, the same for the same seed (masking uses it: the seed comes from the input).
    pub fn one(gen: Gen, l: Locale, seed: u64, max_len: Option<usize>) -> Value {
        let col = ColSpec { name: "v".into(), type_: String::new(), gen, nulls: 0.0, nullable: false, max_len };
        let mut g = Generator::new(vec![col], &[], seed).with_locale(l);
        g.row().ok().and_then(|r| r.into_iter().next()).unwrap_or(Value::Null)
    }

    /// The columns that get values (the others are left to the database).
    pub fn insert_columns(&self) -> Vec<&ColSpec> {
        self.cols.iter().filter(|c| c.gen != Gen::Skip).collect()
    }

    /// The unique groups, as column names (to load the existing values).
    pub fn unique_groups(&self) -> Vec<Vec<String>> {
        self.uniques.iter().map(|(a, _)| a.iter().map(|&i| self.cols[i].name.clone()).collect()).collect()
    }

    /// Values that already exist for unique group `group` (in its column order).
    pub fn existing(&mut self, group: usize, rows: impl IntoIterator<Item = Vec<Value>>) {
        if let Some((_, seen)) = self.uniques.get_mut(group) {
            for r in rows {
                if !r.iter().any(|v| v.is_null()) {
                    seen.insert(r.iter().map(super::diff::canon).collect());
                }
            }
        }
    }

    fn value(&mut self, i: usize, attempt: usize) -> Value {
        let c = &self.cols[i];
        if c.nullable && c.nulls > 0.0 && attempt == 0 && self.rng.chance(c.nulls) {
            return Value::Null;
        }
        // the row's person and place; a retry takes new ones
        let ctx = if attempt == 0 { self.row } else { random_ctx(&mut self.rng) };
        let l = self.locale;
        let r = &mut self.rng;
        let n = self.counter;
        let text = |s: String| Value::Text(s);
        let (first, last) = (first_name(l, ctx.female, ctx.first), last_name(l, ctx.female, ctx.last));
        let short = |min: usize| c.max_len.is_some_and(|m| m < min);
        let v = match &c.gen {
            Gen::Skip | Gen::Null | Gen::Template(_) | Gen::Nik => Value::Null,
            Gen::FirstName => text(first.to_string()),
            Gen::LastName => text(last.to_string()),
            Gen::FullName => text(format!("{first} {last}")),
            Gen::Username => text(format!("{}{}", ascii(first).to_lowercase(), r.range(1, 9999))),
            Gen::Email => text(format!("{}.{}{}@{}", ascii(first).to_lowercase(), ascii(last).to_lowercase(), r.range(1, 999), r.pick(DOMAINS))),
            Gen::Phone if l == Locale::Id => text(locale::phone(r, short(16))),
            Gen::Phone => text(format!("+{} {:03} {:03} {:04}", r.range(1, 99), r.range(100, 999), r.range(100, 999), r.range(0, 9999))),
            Gen::City if l == Locale::Id => text(locale::REGIONS[ctx.region].city.to_string()),
            Gen::City => text(CITIES[ctx.city].to_string()),
            Gen::Country if l == Locale::Id && r.chance(0.85) => text("Indonesia".to_string()),
            Gen::Country => text(r.pick(COUNTRIES).to_string()),
            Gen::Address if l == Locale::Id => text(locale::address(r, ctx.region, ctx.district, short(90))),
            Gen::Address => text(format!("{} {}, {}", r.range(1, 999), r.pick(STREETS), CITIES[ctx.city])),
            Gen::Company if l == Locale::Id => text(locale::company(r)),
            Gen::Company => text(format!("{} {}", r.pick(COMPANY_A), r.pick(COMPANY_B))),
            Gen::Url => text(format!("https://{}.{}/{}", ascii(r.pick(COMPANY_A)).to_lowercase().replace(' ', "-"), r.pick(DOMAINS), r.pick(LOREM))),
            Gen::Uuid => {
                let (a, b) = (r.next_u64(), r.next_u64());
                text(format!("{:08x}-{:04x}-4{:03x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xffff, a & 0xfff, (b >> 48) & 0x3fff | 0x8000, b & 0xffff_ffff_ffff))
            }
            Gen::Bool => Value::Bool(r.chance(0.5)),
            Gen::Int { min, max } => Value::Int(r.range(*min, *max)),
            Gen::Decimal { min, max, scale } => {
                let x = min + (max - min) * r.float();
                let f = 10f64.powi(*scale as i32);
                text(format!("{:.*}", *scale as usize, ((x * f).floor() / f).clamp(*min, *max)))
            }
            Gen::Date { from, to } => text(date_text(r.range(*from, *to))),
            Gen::Timestamp { from, to } => {
                let d = r.range(*from, *to);
                text(format!("{} {:02}:{:02}:{:02}", date_text(d), r.range(0, 23), r.range(0, 59), r.range(0, 59)))
            }
            Gen::Time => text(format!("{:02}:{:02}:{:02}", r.range(0, 23), r.range(0, 59), r.range(0, 59))),
            Gen::Lorem { words } => {
                let list = if l == Locale::Id { locale::LOREM_ID } else { LOREM };
                let w: Vec<&str> = (0..*words).map(|_| *r.pick(list)).collect();
                let mut s = w.join(" ");
                if let Some(f) = s.get_mut(0..1) {
                    f.make_ascii_uppercase();
                }
                text(s)
            }
            Gen::Code { len } => {
                const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
                text((0..*len).map(|_| A[r.range(0, A.len() as i64 - 1) as usize] as char).collect())
            }
            Gen::Enum(v) => text(r.pick(v).clone()),
            Gen::Pick(v) => r.pick(v).clone(),
            Gen::Const(s) => text(s.clone()),
            Gen::Sequence { .. } => {
                let x = self.seq[i];
                self.seq[i] += 1;
                Value::Int(x)
            }
            Gen::Bytes { len } => {
                let b: Vec<u8> = (0..*len).map(|_| r.next_u64() as u8).collect();
                Value::Bin { size: b.len(), bytes: b }
            }
            Gen::Json => text(format!("{{\"id\": {}, \"tag\": \"{}\", \"ok\": {}}}", r.range(1, 1000), r.pick(LOREM), r.chance(0.5))),
            Gen::Weighted(v) => text(rules::pick_weighted(r, v).to_string()),
            Gen::Regex(p) => match &self.patterns[i] {
                Some(pat) => text(pat.gen(r)),
                None => text(p.clone()),
            },
            Gen::Province if l == Locale::Id => text(locale::province(&locale::REGIONS[ctx.region]).to_string()),
            Gen::Province => text(r.pick(US_STATES).to_string()),
            Gen::PostalCode if l == Locale::Id => text(locale::postal(r, ctx.region)),
            Gen::PostalCode => text(format!("{:05}", r.range(501, 99950))),
            Gen::Npwp { digits } => text(locale::npwp(r, *digits)),
            Gen::Bank if l == Locale::Id => text(r.pick(locale::BANKS).to_string()),
            Gen::Bank => text(r.pick(BANKS_EN).to_string()),
            Gen::Plate if l == Locale::Id => text(locale::plate(r, ctx.region)),
            Gen::Plate => {
                const L: &[u8] = b"ABCDEFGHJKLMNPRSTUVWXYZ";
                let a: String = (0..3).map(|_| L[r.range(0, L.len() as i64 - 1) as usize] as char).collect();
                text(format!("{a}-{:04}", r.range(0, 9999)))
            }
            Gen::Gender(v) => {
                let labels: [&str; 2] = if v.len() == 2 { [&v[0], &v[1]] } else if l == Locale::Id { ["Laki-laki", "Perempuan"] } else { ["male", "female"] };
                text(labels[ctx.female as usize].to_string())
            }
            Gen::Ip => {
                let a = r.range(0, 2);
                text(match a {
                    0 => format!("10.{}.{}.{}", r.range(0, 255), r.range(0, 255), r.range(1, 254)),
                    1 => format!("192.168.{}.{}", r.range(0, 255), r.range(1, 254)),
                    _ => format!("172.{}.{}.{}", r.range(16, 31), r.range(0, 255), r.range(1, 254)),
                })
            }
            Gen::Card => text(card(r)),
        };
        self.finish(i, v, attempt, n)
    }

    /// A retry of a unique text value gets a number that makes it new; text is cut to the column's length.
    fn finish(&self, i: usize, mut v: Value, attempt: usize, n: u64) -> Value {
        let c = &self.cols[i];
        let from = if matches!(c.gen, Gen::Template(_)) { 0 } else { 8 };
        if attempt > from {
            if let Value::Text(s) = &v {
                if !matches!(c.gen, Gen::Enum(_) | Gen::Const(_) | Gen::Weighted(_) | Gen::Gender(_)) {
                    v = Value::Text(match s.split_once('@') {
                        Some((a, b)) => format!("{a}{n}x{attempt}@{b}"),
                        None => format!("{s} {n}-{attempt}"),
                    });
                }
            }
        }
        if let (Some(max), Value::Text(s)) = (c.max_len, &v) {
            if s.chars().count() > max {
                v = Value::Text(s.chars().take(max).collect());
            }
        }
        v
    }

    /// The columns that read the others of the row (templates, the NIK).
    fn late_value(&mut self, i: usize, attempt: usize, full: &[Value]) -> Value {
        let c = &self.cols[i];
        if c.nullable && c.nulls > 0.0 && attempt == 0 && self.rng.chance(c.nulls) {
            return Value::Null;
        }
        let n = self.counter;
        let v = match &c.gen {
            Gen::Template(_) => {
                let names: Vec<&str> = self.cols.iter().map(|c| c.name.as_str()).collect();
                let lookup = |name: &str| names.iter().position(|x| *x == name).and_then(|j| full.get(j)).filter(|v| !v.is_null()).map(|v| v.full_text()).unwrap_or_default();
                match &self.templates[i] {
                    Some(parts) => Value::Text(rules::render(parts, &lookup, n)),
                    None => Value::Null,
                }
            }
            Gen::Nik => {
                let ctx = if attempt == 0 { self.row } else { random_ctx(&mut self.rng) };
                let born = self.birth.and_then(|j| full.get(j)).and_then(|v| match v {
                    Value::Text(s) => parse_date(s.get(..10).unwrap_or(s)),
                    _ => None,
                });
                let born = born.unwrap_or_else(|| self.rng.range(days_from_civil(1950, 1, 1), days_from_civil(2008, 12, 31)));
                Value::Text(locale::nik(&mut self.rng, ctx.region, ctx.district, born, ctx.female))
            }
            _ => Value::Null,
        };
        self.finish(i, v, attempt, n)
    }

    /// The next row: the values of `insert_columns()`, in that order.
    pub fn row(&mut self) -> Result<Vec<Value>, String> {
        self.row_with(&[])
    }

    /// The next row with some values given (`over`: index in `cols`, value), e.g. what the AI wrote or a tuple of a
    /// foreign key of several columns. A given value that breaks a unique group is replaced by a generated one.
    pub fn row_with(&mut self, over: &[(usize, Value)]) -> Result<Vec<Value>, String> {
        self.counter += 1;
        self.row = random_ctx(&mut self.rng);
        let count = self.cols.len();
        let mut full: Vec<Value> = (0..count).map(|i| if self.cols[i].gen == Gen::Skip || self.cols[i].gen.late() { Value::Null } else { self.value(i, 0) }).collect();
        let mut given = vec![false; count];
        for (i, v) in over {
            if *i < count && self.cols[*i].gen != Gen::Skip {
                full[*i] = v.clone();
                given[*i] = true;
            }
        }
        for i in 0..count {
            if self.cols[i].gen.late() && !given[i] {
                let v = self.late_value(i, 0, &full);
                full[i] = v;
            }
        }
        for g in 0..self.uniques.len() {
            let cols = self.uniques[g].0.clone();
            let mut attempt = 0;
            loop {
                let key: Vec<String> = cols.iter().map(|&i| super::diff::canon(&full[i])).collect();
                let has_null = cols.iter().any(|&i| full[i].is_null());
                if has_null || !self.uniques[g].1.contains(&key) {
                    if !has_null {
                        self.uniques[g].1.insert(key);
                    }
                    break;
                }
                attempt += 1;
                if attempt > 60 {
                    let names: Vec<&str> = cols.iter().map(|&i| self.cols[i].name.as_str()).collect();
                    return Err(format!("No new unique value for {} after 60 tries: widen its range or list, or make fewer rows.", names.join(", ")));
                }
                for &i in &cols {
                    let v = if self.cols[i].gen.late() { self.late_value(i, attempt, &full) } else { self.value(i, attempt) };
                    full[i] = v;
                }
            }
        }
        Ok(full.into_iter().zip(&self.cols).filter(|(_, c)| c.gen != Gen::Skip).map(|(v, _)| v).collect())
    }
}

fn ascii(s: &str) -> String {
    s.chars().map(|c| match c {
        'ü' => 'u',
        'ã' | 'á' => 'a',
        'é' => 'e',
        c if c.is_ascii_alphanumeric() => c,
        _ => '-',
    }).collect()
}

// ---------- loading what a table needs, inserting ----------

/// What the generator of a table needs from its database: the structure, the parents' key values of its foreign
/// keys (up to `parents`), the values of CHECK lists, and the unique groups.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    pub info: TableInfo,
    pub cols: Vec<ColSpec>,
    pub unique: Vec<Vec<String>>,
    pub notes: Vec<String>,
}

/// Reads the table and picks a generator per column.
pub fn plan(c: &dyn Conn, d: &dyn Dialect, ctx: &Ctx, parents: usize) -> Res<Plan> {
    let info = copy::table_info(c, d, ctx)?;
    if info.kind != "table" {
        return Err(SqlError::bad(format!("{} is not a table.", ctx.name_str())));
    }
    let mut notes = Vec::new();
    let checks: Vec<String> = match super::diff::checks_sql(d.kind()) {
        Some(sql) => {
            let params = if d.kind().family() == Kind::Mysql { vec![Value::Text(ctx.db_str().into()), Value::Text(ctx.name_str().into())] } else { vec![Value::Text(d.name(ctx)?)] };
            c.exec(sql, &params).map(|r| r.rows.iter().filter_map(|r| r.get(1).map(|v| v.full_text())).collect()).unwrap_or_default()
        }
        None if d.kind().family() == Kind::Sqlite => c.exec("SELECT sql FROM sqlite_master WHERE type = 'table' AND name = ?", &[Value::Text(ctx.name_str().into())]).map(|r| r.rows.iter().map(|r| r[0].full_text()).collect()).unwrap_or_default(),
        None => Vec::new(),
    };
    let mut cols = Vec::new();
    for col in &info.columns {
        let fk = info.foreign_keys.iter().find(|f| f.columns.len() == 1 && f.columns[0] == col.name);
        let parent: Option<Vec<Value>> = match fk {
            Some(f) => {
                let pctx = Ctx { schema: f.ref_schema.clone().or(ctx.schema.clone()), name: Some(f.ref_table.clone()), ..ctx.clone() };
                let sql = format!("SELECT DISTINCT {} FROM {}", d.q(&f.ref_columns[0]), d.name(&pctx)?);
                match c.exec(&d.page(&sql, "", parents.max(1), 0), &[]) {
                    Ok(r) => Some(r.rows.into_iter().filter_map(|r| r.into_iter().next()).filter(|v| !v.is_null()).collect()),
                    Err(e) => {
                        notes.push(format!("{}: the parent {} could not be read ({})", col.name, f.ref_table, e.message));
                        Some(Vec::new())
                    }
                }
            }
            None => None,
        };
        if parent.as_ref().is_some_and(|p| p.is_empty()) {
            notes.push(format!("{}: the parent table has no rows: fill it first", col.name));
        }
        let listed = checks.iter().find_map(|def| {
            // SQLite: the CHECK of this column inside CREATE TABLE
            let part = if d.kind().family() == Kind::Sqlite { sqlite_check_of(def, &col.name)? } else { def.clone() };
            check_values(&part, &col.name)
        });
        let gen = guess(col, parent.as_deref(), listed);
        cols.push(ColSpec::new(col, gen));
    }
    let mut unique = Vec::new();
    if let Some(k) = info.key() {
        unique.push(k);
    }
    for i in info.indexes.iter().filter(|i| i.unique && !i.primary) {
        if !unique.contains(&i.columns) {
            unique.push(i.columns.clone());
        }
    }
    Ok(Plan { info, cols, unique, notes })
}

/// The CHECK (...) text of a column inside SQLite's CREATE TABLE.
fn sqlite_check_of(create: &str, column: &str) -> Option<String> {
    let lower = create.to_ascii_lowercase();
    let mut at = 0;
    while let Some(i) = lower[at..].find("check") {
        let start = at + i;
        let open = start + lower[start..].find('(')?;
        let mut depth = 0;
        let mut end = open;
        for (j, ch) in create[open..].char_indices() {
            match ch {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        end = open + j;
                        break;
                    }
                }
                _ => {}
            }
        }
        let body = &create[open..=end.max(open)];
        if body.to_ascii_lowercase().contains(&column.to_ascii_lowercase()) {
            return Some(body.to_string());
        }
        at = end.max(start + 5);
    }
    None
}

/// Loads the existing values of the unique groups (up to `max` rows each), so the new rows do not repeat them.
pub fn load_existing(c: &dyn Conn, d: &dyn Dialect, ctx: &Ctx, g: &mut Generator, max: usize) -> Res<()> {
    for (i, group) in g.unique_groups().into_iter().enumerate() {
        let sql = format!("SELECT {} FROM {}", group.iter().map(|n| d.q(n)).collect::<Vec<_>>().join(", "), d.name(ctx)?);
        let r = c.exec(&d.page(&sql, "", max.max(1), 0), &[])?;
        g.existing(i, r.rows);
    }
    Ok(())
}

/// Inserts `count` rows in batches (a transaction each). `progress(done)` after every batch; stops between
/// batches when `cancel` is set. Returns the rows inserted.
pub fn insert(c: &Client, d: &dyn Dialect, ctx: &Ctx, g: &mut Generator, count: u64, batch: usize, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> Res<u64> {
    let cols: Vec<(String, String)> = g.insert_columns().iter().map(|c| (c.name.clone(), c.type_.clone())).collect();
    insert_rows(c, d, ctx, &cols, count, batch, cancel, &mut |_| g.row(), progress)
}

/// Inserts `count` rows made by `next(index)` (the values of `cols`, in that order) in batches, a transaction each.
#[allow(clippy::too_many_arguments)]
pub fn insert_rows(c: &Client, d: &dyn Dialect, ctx: &Ctx, cols: &[(String, String)], count: u64, batch: usize, cancel: &AtomicBool, next: &mut dyn FnMut(u64) -> Result<Vec<Value>, String>, progress: &mut dyn FnMut(u64)) -> Res<u64> {
    let table = d.name(ctx)?;
    if cols.is_empty() {
        return Err(SqlError::bad("Every column is left to the database: nothing to generate."));
    }
    let kind = d.kind();
    let per = copy::rows_per_insert(kind, cols.len(), batch);
    let mut done = 0u64;
    while done < count {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        let n = (count - done).min(batch as u64) as usize;
        let mut rows = Vec::with_capacity(n);
        for k in 0..n {
            rows.push(next(done + k as u64).map_err(SqlError::bad)?);
        }
        let tx = kind != Kind::Clickhouse;
        if tx {
            c.exec(d.begin(), &[])?;
        }
        let r = (|| -> Res<()> {
            for chunk in rows.chunks(per) {
                let sql = copy::insert_sql(d, &table, cols, chunk.len(), None).unwrap_or_default();
                let params: Vec<Value> = chunk.iter().flat_map(|r| r.iter().cloned().zip(cols).map(|(v, (_, t))| copy::coerce(v, t, kind))).collect();
                c.exec(&sql, &params)?;
            }
            Ok(())
        })();
        if let Err(e) = r {
            if tx {
                let _ = c.exec(d.rollback(), &[]);
            }
            return Err(SqlError::new(e.status, format!("Rows {}–{} failed: {} (the rows before stay).", done + 1, done + n as u64, e.message)));
        }
        if tx {
            c.exec(d.commit(), &[])?;
        }
        done += n as u64;
        progress(done);
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col(name: &str, t: &str) -> ColumnInfo {
        ColumnInfo { name: name.into(), type_: t.into(), nullable: true, ..Default::default() }
    }

    #[test]
    fn sql_fake_rng_and_dates() {
        let mut a = Rng::new(7);
        let mut b = Rng::new(7);
        let xs: Vec<u64> = (0..5).map(|_| a.next_u64()).collect();
        assert_eq!(xs, (0..5).map(|_| b.next_u64()).collect::<Vec<_>>());
        assert_ne!(Rng::new(8).next_u64(), xs[0]);
        for _ in 0..1000 {
            let x = a.range(-3, 3);
            assert!((-3..=3).contains(&x));
            let f = a.float();
            assert!((0.0..1.0).contains(&f));
        }
        assert_eq!(a.range(5, 5), 5);
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(days_from_civil(2024, 2, 29)), (2024, 2, 29));
        assert_eq!(date_text(parse_date("2026-12-31").unwrap()), "2026-12-31");
        assert_eq!(parse_date("2026-13-01"), None);
    }

    #[test]
    fn sql_fake_guess() {
        assert_eq!(guess(&col("email", "varchar(100)"), None, None), Gen::Email);
        assert_eq!(guess(&col("first_name", "text"), None, None), Gen::FirstName);
        assert_eq!(guess(&col("customer_name", "varchar(50)"), None, None), Gen::FullName);
        assert_eq!(guess(&col("phone", "varchar(30)"), None, None), Gen::Phone);
        assert_eq!(guess(&col("age", "int"), None, None), Gen::Int { min: 18, max: 90 });
        assert_eq!(guess(&col("active", "tinyint(1)"), None, None), Gen::Bool);
        assert_eq!(guess(&col("born", "date"), None, None), Gen::Date { from: days_from_civil(1950, 1, 1), to: days_from_civil(2008, 12, 31) });
        assert!(matches!(guess(&col("created", "timestamp"), None, None), Gen::Timestamp { .. }));
        assert_eq!(guess(&col("price", "numeric(6,2)"), None, None), Gen::Decimal { min: 0.0, max: 1000.0, scale: 2 });
        assert_eq!(guess(&col("p", "decimal(4,2)"), None, None), Gen::Decimal { min: 0.0, max: 99.0, scale: 2 });
        assert_eq!(guess(&col("kind", "enum('a','b')"), None, None), Gen::Enum(vec!["a".into(), "b".into()]));
        assert_eq!(guess(&ColumnInfo { auto_increment: true, ..col("id", "int") }, None, None), Gen::Skip);
        assert_eq!(guess(&col("customer_id", "int"), Some(&[Value::Int(1)]), None), Gen::Pick(vec![Value::Int(1)]));
        assert_eq!(guess(&col("id", "uuid"), None, None), Gen::Uuid);
        assert_eq!(guess(&col("cc", "char(2)"), None, None), Gen::Code { len: 2 });
        assert_eq!(guess(&col("note", "text"), None, None), Gen::Lorem { words: 16 });
        assert_eq!(check_values("((kind)::text = ANY ((ARRAY['a'::character varying, 'it''s'::character varying])::text[]))", "kind"), Some(vec!["a".into(), "it's".into()]));
        assert_eq!(check_values("kind IN ('x', 'y')", "kind"), Some(vec!["x".into(), "y".into()]));
        assert_eq!(check_values("price > 0", "price"), None);
        assert_eq!(sqlite_check_of("CREATE TABLE t (a int CHECK (a > 0), kind text CHECK (kind IN ('p','q')))", "kind").as_deref(), Some("(kind IN ('p','q'))"));
        assert_eq!(max_len("character varying(20)"), Some(20));
        assert_eq!(max_len("text"), None);
    }

    #[test]
    fn sql_fake_parse_params() {
        for g in [Gen::Int { min: 1, max: 9 }, Gen::Decimal { min: 0.5, max: 10.0, scale: 3 }, Gen::Date { from: 10, to: 20 }, Gen::Timestamp { from: 0, to: 5 }, Gen::Lorem { words: 3 }, Gen::Enum(vec!["a".into(), "b".into()]), Gen::Sequence { start: 5 }, Gen::Email] {
            assert_eq!(Gen::parse(g.kind(), &g.params(), &[]).unwrap(), g);
        }
        assert!(Gen::parse("integer", "9..1", &[]).is_err());
        assert!(Gen::parse("foreign key", "", &[]).is_err());
        assert!(KINDS.iter().all(|k| Gen::parse(k, "1..2", &[Value::Int(1)]).is_ok() || ["enum", "date", "timestamp"].contains(k)));
    }

    #[test]
    fn sql_fake_rows_deterministic_ranges_unique() {
        let cols = vec![
            ColSpec { nulls: 0.0, ..ColSpec::new(&ColumnInfo { pk: true, nullable: false, ..col("id", "int") }, Gen::Sequence { start: 10 }) },
            ColSpec::new(&col("email", "varchar(40)"), Gen::Email),
            ColSpec::new(&col("n", "int"), Gen::Int { min: 5, max: 7 }),
            ColSpec::new(&col("d", "date"), Gen::Date { from: 100, to: 110 }),
            ColSpec::new(&ColumnInfo { auto_increment: true, ..col("auto", "int") }, Gen::Skip),
            ColSpec::new(&col("code", "char(3)"), Gen::Code { len: 3 }),
        ];
        let unique = vec![vec!["id".to_string()], vec!["email".to_string()], vec!["code".to_string()]];
        let mut g = Generator::new(cols.clone(), &unique, 42);
        g.existing(1, vec![vec![Value::Text("taken@example.com".into())]]);
        assert_eq!(g.insert_columns().len(), 5);
        let rows: Vec<Vec<Value>> = (0..2000).map(|_| g.row().unwrap()).collect();
        let again: Vec<Vec<Value>> = {
            let mut g2 = Generator::new(cols.clone(), &unique, 42);
            (0..2000).map(|_| g2.row().unwrap()).collect()
        };
        assert_eq!(rows, again, "the same seed gives the same rows");
        let mut emails = HashSet::new();
        let mut codes = HashSet::new();
        for (i, r) in rows.iter().enumerate() {
            assert_eq!(r[0], Value::Int(10 + i as i64));
            if let Value::Text(e) = &r[1] {
                assert!(e.len() <= 40 && e.contains('@'));
                assert!(emails.insert(e.clone()), "{e} twice");
                assert_ne!(e, "taken@example.com");
            }
            match &r[2] {
                Value::Int(n) => assert!((5..=7).contains(n)),
                Value::Null => {}
                v => panic!("{v:?}"),
            }
            if let Value::Text(d) = &r[3] {
                let days = parse_date(d).unwrap();
                assert!((100..=110).contains(&days), "{d}");
            }
            if let Value::Text(c) = &r[4] {
                assert!(c.chars().count() <= 3);
                assert!(codes.insert(c.clone()));
            }
        }
        assert!(rows.iter().any(|r| r[1].is_null()), "nullable columns get some NULLs");
        assert!(rows.iter().all(|r| !r[0].is_null()));
        // a unique range that is too small ends with a clear error
        let tiny = vec![ColSpec { nulls: 0.0, ..ColSpec::new(&ColumnInfo { nullable: false, ..col("x", "int") }, Gen::Int { min: 1, max: 3 }) }];
        let mut g = Generator::new(tiny, &[vec!["x".to_string()]], 1);
        for _ in 0..3 {
            g.row().unwrap();
        }
        assert!(g.row().unwrap_err().contains("unique"));
    }

    #[test]
    fn sql_gen_new_kinds_and_locale() {
        for g in [Gen::Weighted(vec![("a".into(), 2.0), ("b".into(), 1.0)]), Gen::Regex("[A-Z]{2}\\d{3}".into()), Gen::Template("{a}-{#}".into()), Gen::Npwp { digits: 16 }, Gen::Npwp { digits: 15 }, Gen::Gender(vec!["L".into(), "P".into()]), Gen::Nik, Gen::Plate, Gen::Card, Gen::Ip, Gen::Province, Gen::PostalCode, Gen::Bank] {
            assert_eq!(Gen::parse(g.kind(), &g.params(), &[]).unwrap(), g);
        }
        assert!(Gen::parse("template", "{a", &[]).is_err());
        assert!(Gen::parse("regex", "(", &[]).is_err());
        // Indonesian names of columns
        assert_eq!(guess(&col("nik", "char(16)"), None, None), Gen::Nik);
        assert_eq!(guess(&col("npwp", "varchar(20)"), None, None), Gen::Npwp { digits: 15 });
        assert_eq!(guess(&col("npwp", "varchar(16)"), None, None), Gen::Npwp { digits: 16 });
        assert_eq!(guess(&col("nama", "varchar(80)"), None, None), Gen::FullName);
        assert_eq!(guess(&col("alamat", "text"), None, None), Gen::Address);
        assert_eq!(guess(&col("no_hp", "varchar(20)"), None, None), Gen::Phone);
        assert_eq!(guess(&col("kode_pos", "varchar(5)"), None, None), Gen::PostalCode);
        assert_eq!(guess(&col("provinsi", "text"), None, None), Gen::Province);
        assert_eq!(guess(&col("jenis_kelamin", "char(1)"), None, None), Gen::Gender(vec!["L".into(), "P".into()]));
        assert_eq!(guess(&col("plat_nomor", "varchar(12)"), None, None), Gen::Plate);
        assert_eq!(guess(&col("ip_address", "varchar(45)"), None, None), Gen::Ip);
        assert_eq!(guess(&col("tanggal_lahir", "date"), None, None), Gen::Date { from: days_from_civil(1950, 1, 1), to: days_from_civil(2008, 12, 31) });

        // one row's person and place agree: name, e-mail, gender, NIK (region, birth date, +40), city, province, postal code
        let names = ["first_name", "last_name", "email", "jenis_kelamin", "nik", "tanggal_lahir", "kota", "provinsi", "kode_pos", "alamat", "no_hp", "npwp", "plat", "username"];
        let cols: Vec<ColSpec> = names
            .iter()
            .map(|n| {
                let ci = ColumnInfo { nullable: false, ..col(n, if *n == "tanggal_lahir" { "date" } else if *n == "kode_pos" { "varchar(5)" } else { "varchar(200)" }) };
                let g = guess(&ci, None, None);
                ColSpec::new(&ci, g)
            })
            .collect();
        assert_eq!(cols[0].gen, Gen::FirstName);
        assert_eq!(cols[13].gen, Gen::Username);
        let mut g = Generator::new(cols, &[vec!["email".to_string()], vec!["nik".to_string()]], 11).with_locale(Locale::Id);
        for _ in 0..500 {
            let r: Vec<String> = g.row().unwrap().iter().map(|v| v.full_text()).collect();
            let female = r[3] == "Perempuan";
            assert!(female || r[3] == "Laki-laki", "{}", r[3]);
            assert!(locale::FIRST_F.contains(&r[0].as_str()) == female, "{} {}", r[0], r[3]);
            let (prov, nik_female) = locale::check_nik(&r[4]).unwrap_or_else(|e| panic!("{}: {e}", r[4]));
            assert_eq!(nik_female, female);
            assert_eq!(prov, r[7], "the NIK's province is the row's");
            let born = &r[5];
            let day: i64 = born[8..10].parse().unwrap();
            assert_eq!(&r[4][6..8], format!("{:02}", day + if female { 40 } else { 0 }));
            assert_eq!(&r[4][8..12], format!("{}{}", &born[5..7], &born[2..4]));
            let region = locale::REGIONS.iter().find(|x| x.city == r[6]).expect("a known city");
            assert_eq!(&r[4][..4], region.code);
            assert!(r[8].starts_with(region.postal), "{} {}", r[8], region.postal);
            assert!(r[9].contains(&format!("{} {}", r[7], &r[8][..3])), "{}", r[9]);
            assert!(r[2].starts_with(&format!("{}.", ascii(&r[0]).to_lowercase())), "{} {}", r[2], r[0]);
            assert!(r[10].starts_with("+62 8"));
            assert!(locale::check_npwp(&r[11]), "{}", r[11]);
            assert!(r[12].starts_with(region.plate), "{} {}", r[12], region.plate);
        }

        // a template over the row, kept unique by a number when two rows meet
        let tc = vec![
            ColSpec::new(&ColumnInfo { nullable: false, ..col("first_name", "text") }, Gen::Enum(vec!["Ann".into(), "Bob".into()])),
            ColSpec::new(&ColumnInfo { nullable: false, ..col("last_name", "text") }, Gen::Const("Lee".into())),
            ColSpec::new(&ColumnInfo { nullable: false, ..col("email", "varchar(60)") }, Gen::Template("{first_name|lower}.{last_name|lower}@example.com".into())),
        ];
        let mut g = Generator::new(tc, &[vec!["email".to_string()]], 5);
        let mut seen = HashSet::new();
        for _ in 0..300 {
            let r = g.row().unwrap();
            let (f, e) = (r[0].full_text(), r[2].full_text());
            assert!(e.starts_with(&format!("{}.lee", f.to_lowercase())) && e.ends_with("@example.com"), "{e}");
            assert!(seen.insert(e));
        }
        // given values (the AI's), and one that breaks the unique group is replaced
        let oc = vec![ColSpec::new(&ColumnInfo { nullable: false, ..col("title", "varchar(10)") }, Gen::Code { len: 6 }), ColSpec::new(&col("body", "text"), Gen::Lorem { words: 2 })];
        let mut g = Generator::new(oc, &[vec!["title".to_string()]], 2);
        let a = g.row_with(&[(0, Value::Text("Hello".into())), (1, Value::Text("World".into()))]).unwrap();
        assert_eq!(a, vec![Value::Text("Hello".into()), Value::Text("World".into())]);
        let b = g.row_with(&[(0, Value::Text("Hello".into()))]).unwrap();
        assert_ne!(b[0], Value::Text("Hello".into()), "a repeat of a unique value is generated instead");
        // one value per seed, the same each time (masking)
        assert_eq!(Generator::one(Gen::FullName, Locale::Id, 42, None), Generator::one(Gen::FullName, Locale::Id, 42, None));
        assert!(matches!(Generator::one(Gen::Nik, Locale::Id, 9, None), Value::Text(ref s) if locale::check_nik(s).is_ok()));
        assert!(matches!(Generator::one(Gen::Card, Locale::En, 9, None), Value::Text(ref s) if locale::luhn_ok(s)));
    }
}
