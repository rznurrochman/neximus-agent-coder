//! Copy with masking: chosen tables go from a source connection (production) to a target (a dev database) with their
//! personal data masked. Columns are detected by name and type (names, e-mails, phones, NIK / NPWP, addresses, card
//! numbers, IP addresses, birth dates, secrets, free text) and every column's method can be changed:
//!
//! - fake: a consistent fake value of a kind (the same input gives the same output in every table and column of the
//!   run: the seed is an HMAC of the value under a secret made for the run, so foreign keys and joins keep matching);
//! - partial: keep the last characters (4 by default), the rest becomes *;
//! - hash: an HMAC of the value (text: hex, numbers: a number), also consistent;
//! - null, shuffle (the column's values in another order), shift (dates moved by up to ± N days, the same input the
//!   same shift), keep.
//!
//! Relations stay intact: key and foreign key columns only take consistent methods, and a foreign key column takes
//! the method of the column it points to. The source is only read (its session is made read-only where the engine
//! can); the target must be another place. The result is a report of what was masked. `run_task` runs a "mask" task.
use super::client::{Client, Ev};
use super::copy::{self, ColMap, Mode, Place, TableMap};
use super::dialect::{dialect, Dialect};
use super::fakegen::locale::Locale;
use super::fakegen::{self, Gen, Generator, Rng};
use super::tasks::Task;
use super::*;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::{json, Value as J};
use sha2::Sha256;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

// ---------- methods ----------

#[derive(Debug, Clone, PartialEq)]
pub enum Method {
    Keep,
    /// a consistent fake value of a generator kind (full name, email, phone, nik, address, lorem …)
    Fake(String),
    /// keep the last n characters
    Partial(usize),
    Hash,
    Null,
    Shuffle,
    /// move dates by up to ± days
    Shift(i64),
}

pub const METHODS: &[&str] = &["keep", "fake", "partial", "hash", "null", "shuffle", "shift"];
/// The kinds a fake replacement can take.
pub const FAKE_KINDS: &[&str] = &["full name", "first name", "last name", "email", "phone", "address", "city", "username", "company", "nik", "npwp", "card", "ip", "postal code", "plate", "lorem", "code"];

impl Method {
    pub fn as_str(&self) -> String {
        match self {
            Method::Keep => "keep".into(),
            Method::Fake(k) => format!("fake:{k}"),
            Method::Partial(n) => format!("partial:{n}"),
            Method::Hash => "hash".into(),
            Method::Null => "null".into(),
            Method::Shuffle => "shuffle".into(),
            Method::Shift(d) => format!("shift:{d}"),
        }
    }
    /// "fake:email", "partial", "partial:6", "shift:30" …
    pub fn parse(s: &str) -> Result<Method, String> {
        let (m, arg) = s.trim().split_once(':').map(|(a, b)| (a.trim(), b.trim())).unwrap_or((s.trim(), ""));
        Ok(match m {
            "keep" | "" => Method::Keep,
            "fake" => {
                let k = if arg.is_empty() { "lorem" } else { arg };
                if !FAKE_KINDS.contains(&k) {
                    return Err(format!("Unknown fake kind \"{k}\" (there are: {}).", FAKE_KINDS.join(", ")));
                }
                Method::Fake(k.into())
            }
            "partial" => Method::Partial(if arg.is_empty() { 4 } else { arg.parse().map_err(|_| "partial:N keeps the last N characters.")? }),
            "hash" => Method::Hash,
            "null" => Method::Null,
            "shuffle" => Method::Shuffle,
            "shift" => {
                let d: i64 = if arg.is_empty() { 30 } else { arg.parse().map_err(|_| "shift:N moves dates by up to N days.")? };
                if !(1..=3650).contains(&d) {
                    return Err("shift:N takes 1 to 3650 days.".into());
                }
                Method::Shift(d)
            }
            other => return Err(format!("Unknown masking method \"{other}\" (there are: {}).", METHODS.join(", "))),
        })
    }
    /// The same input always gives the same output (keys, foreign keys and joins keep matching).
    pub fn consistent(&self) -> bool {
        matches!(self, Method::Keep | Method::Fake(_) | Method::Hash | Method::Shift(_))
    }
    pub fn base(&self) -> &'static str {
        match self {
            Method::Keep => "keep",
            Method::Fake(_) => "fake",
            Method::Partial(_) => "partial",
            Method::Hash => "hash",
            Method::Null => "null",
            Method::Shuffle => "shuffle",
            Method::Shift(_) => "shift",
        }
    }
}

// ---------- detection ----------

/// Tables of people: a plain "name" column there is a person's name.
const PEOPLE: &[&str] = &["user", "customer", "client", "employee", "member", "person", "people", "patient", "student", "contact", "account", "staff", "pelanggan", "karyawan", "pegawai", "siswa", "pasien", "anggota", "nasabah", "penduduk", "warga", "author", "driver", "guest"];

fn has(n: &str, words: &[&str]) -> bool {
    words.iter().any(|w| n.contains(w))
}

/// The method a column gets by its name and type, and why ("" when it is kept).
pub fn detect(table: &str, col: &ColumnInfo) -> (Method, String) {
    let n = col.name.to_ascii_lowercase().replace(['_', '-', ' '], "");
    let t = col.type_.to_ascii_lowercase();
    let holds = copy::holds(&col.type_);
    let people = has(&table.to_ascii_lowercase(), PEOPLE);
    let text = holds == copy::Holds::Text;
    let fake = |k: &str, why: &str| (Method::Fake(k.into()), why.to_string());
    if col.generated.is_some() {
        return (Method::Keep, String::new());
    }
    if holds == copy::Holds::Time && has(&n, &["birth", "born", "dob", "lahir"]) {
        return (Method::Shift(180), "a birth date".into());
    }
    if t.starts_with("inet") || n == "ip" || has(&n, &["ipaddress", "ipaddr", "lastip", "clientip", "remoteip", "remoteaddr", "loginip"]) {
        return fake("ip", "an IP address");
    }
    if holds == copy::Holds::Bin {
        return if has(&n, &["photo", "avatar", "foto", "signature", "ttd", "scan", "ktp"]) { (if col.nullable { Method::Null } else { Method::Hash }, "a picture of a person".into()) } else { (Method::Keep, String::new()) };
    }
    if (has(&n, &["password", "passwd", "pwd", "secret", "token", "apikey", "otpcode", "otpsecret", "pincode", "pinhash", "salt", "katasandi"]) || n == "otp" || n == "pin") && !has(&n, &["expire", "count", "type"]) {
        return (if col.nullable { Method::Null } else { Method::Hash }, "a secret".into());
    }
    if !text && holds != copy::Holds::Int {
        return (Method::Keep, String::new());
    }
    if has(&n, &["email", "mail"]) && text {
        return fake("email", "an e-mail address");
    }
    if (n == "nik" || n.starts_with("nik") || has(&n, &["ktp", "nationalid", "ssn", "identitynumber", "noidentitas"])) && !has(&n, &["foto", "photo", "scan"]) {
        return fake("nik", "an identity number (NIK)");
    }
    if has(&n, &["npwp", "taxid", "taxnumber"]) || n == "tin" {
        return fake("npwp", "a tax number (NPWP)");
    }
    if has(&n, &["cardnumber", "ccnumber", "creditcard", "cardno", "nokartu"]) || n == "pan" {
        return (Method::Partial(4), "a card number".into());
    }
    if has(&n, &["iban", "accountnumber", "accountno", "norek", "rekening", "bankaccount"]) {
        return (Method::Partial(4), "a bank account".into());
    }
    if has(&n, &["phone", "mobile", "telp", "telepon", "nohp", "handphone", "whatsapp", "fax"]) || n == "hp" || n == "wa" || n == "tel" {
        return fake("phone", "a phone number");
    }
    if !text {
        return (Method::Keep, String::new());
    }
    if has(&n, &["firstname", "givenname", "forename", "namadepan"]) {
        return fake("first name", "a first name");
    }
    if has(&n, &["lastname", "surname", "familyname", "namabelakang"]) {
        return fake("last name", "a last name");
    }
    if has(&n, &["username", "login", "nickname", "handle"]) {
        return fake("username", "a user name");
    }
    if has(&n, &["fullname", "customername", "contactname", "personname", "namalengkap", "namapelanggan", "namakaryawan", "namapegawai", "mothername", "namaibu", "accountname", "holdername", "cardholder", "recipient", "penerima"]) || ((n == "name" || n == "nama") && people) {
        return fake("full name", "a person's name");
    }
    if has(&n, &["address", "street", "alamat"]) || n.starts_with("jalan") {
        return fake("address", "an address");
    }
    if has(&n, &["postal", "zip", "postcode", "kodepos"]) && people {
        return fake("postal code", "a postal code");
    }
    if has(&n, &["plate", "nopol", "platnomor", "nomorpolisi"]) {
        return fake("plate", "a licence plate");
    }
    if has(&n, &["comment", "note", "notes", "message", "bio", "remark", "keterangan", "catatan", "feedback", "review", "pesan", "komentar", "chat"]) {
        return fake("lorem", "free text (may hold personal data)");
    }
    (Method::Keep, String::new())
}

/// Every column of a table with its detected method.
pub fn detect_table(info: &TableInfo) -> Vec<ColMask> {
    info.columns
        .iter()
        .map(|c| {
            let (method, reason) = detect(&info.name, c);
            ColMask { name: c.name.clone(), type_: c.type_.clone(), method, reason }
        })
        .collect()
}

// ---------- the configuration ----------

#[derive(Debug, Clone, PartialEq)]
pub struct ColMask {
    pub name: String,
    pub type_: String,
    pub method: Method,
    /// why it was detected ("" when kept / set by hand)
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableMask {
    pub source: String,
    pub target: String,
    /// the columns' methods (a column not listed is detected when the run starts)
    pub columns: Vec<ColMask>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct MaskCfg {
    pub source: Place,
    pub target: Place,
    pub tables: Vec<TableMask>,
    pub mode: Mode,
    pub batch: usize,
    pub locale: Locale,
    pub foreign_keys: bool,
}

impl Default for MaskCfg {
    fn default() -> Self {
        MaskCfg { source: Place::default(), target: Place::default(), tables: Vec::new(), mode: Mode::Replace, batch: 500, locale: Locale::En, foreign_keys: true }
    }
}

impl MaskCfg {
    pub fn to_json(&self) -> J {
        json!({
            "source": self.source.to_json(), "target": self.target.to_json(), "mode": self.mode.as_str(), "batch": self.batch, "locale": self.locale.as_str(), "foreignKeys": self.foreign_keys,
            "tables": self.tables.iter().map(|t| json!({
                "source": t.source, "target": t.target,
                "columns": t.columns.iter().map(|c| json!({ "name": c.name, "type": c.type_, "method": c.method.as_str(), "reason": c.reason })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }
    pub fn from_json(v: &J) -> Result<MaskCfg, String> {
        let d = MaskCfg::default();
        let s = |j: &J| j.as_str().unwrap_or("").to_string();
        let mut tables = Vec::new();
        for t in v["tables"].as_array().into_iter().flatten() {
            let source = if t.is_string() { s(t) } else { s(&t["source"]) };
            if source.is_empty() {
                continue;
            }
            let mut columns = Vec::new();
            for c in t["columns"].as_array().into_iter().flatten() {
                let method = Method::parse(c["method"].as_str().unwrap_or("keep")).map_err(|e| format!("{source}.{}: {e}", s(&c["name"])))?;
                columns.push(ColMask { name: s(&c["name"]), type_: s(&c["type"]), method, reason: s(&c["reason"]) });
            }
            let target = Some(s(&t["target"])).filter(|x| !x.is_empty()).unwrap_or_else(|| source.clone());
            tables.push(TableMask { source, target, columns });
        }
        Ok(MaskCfg {
            source: Place::from_json(&v["source"]),
            target: Place::from_json(&v["target"]),
            tables,
            mode: v["mode"].as_str().map(Mode::parse).unwrap_or(d.mode),
            batch: v["batch"].as_u64().map(|b| b as usize).unwrap_or(d.batch).clamp(1, 100_000),
            locale: Locale::parse(v["locale"].as_str().unwrap_or("")),
            foreign_keys: v["foreignKeys"].as_bool().unwrap_or(true),
        })
    }
}

// ---------- masking values ----------

/// Masks values under a secret of the run.
pub struct Masker {
    key: Vec<u8>,
    pub locale: Locale,
}

fn canon_text(v: &Value) -> String {
    match v {
        Value::Text(s) => s.trim().to_string(),
        Value::Cut { text, .. } => text.trim().to_string(),
        other => super::diff::canon(other),
    }
}

impl Masker {
    pub fn new(key: &[u8], locale: Locale) -> Masker {
        Masker { key: key.to_vec(), locale }
    }
    /// A masker with a new random secret (it is never saved: another run masks differently).
    pub fn random(locale: Locale) -> Res<Masker> {
        Ok(Masker::new(&super::connio::random(32)?, locale))
    }
    fn mac(&self, tag: &str, v: &str) -> [u8; 32] {
        let mut m = <Hmac<Sha256> as KeyInit>::new_from_slice(&self.key).expect("HMAC takes keys of any length");
        m.update(tag.as_bytes());
        m.update(&[0]);
        m.update(v.as_bytes());
        m.finalize().into_bytes().into()
    }
    fn seed(&self, tag: &str, v: &str) -> u64 {
        u64::from_le_bytes(self.mac(tag, v)[..8].try_into().unwrap_or([0; 8]))
    }

    /// The masked value of `v` in a column of `type_` (`unique`: the column is a key or unique: fake values carry a
    /// short hash so different inputs stay different).
    pub fn mask(&self, m: &Method, v: &Value, type_: &str, max_len: Option<usize>, unique: bool) -> Value {
        if v.is_null() {
            return Value::Null;
        }
        let holds = copy::holds(type_);
        let input = canon_text(v);
        let cut = |s: String| -> Value {
            match max_len {
                Some(m) if s.chars().count() > m => Value::Text(s.chars().take(m).collect()),
                _ => Value::Text(s),
            }
        };
        match m {
            Method::Keep | Method::Shuffle => v.clone(),
            Method::Null => Value::Null,
            Method::Partial(keep) => {
                let total = input.chars().filter(|c| c.is_alphanumeric()).count();
                let mut seen = 0;
                let s: String = input
                    .chars()
                    .map(|c| {
                        if c.is_alphanumeric() {
                            seen += 1;
                            if seen + keep > total { c } else { '*' }
                        } else {
                            c
                        }
                    })
                    .collect();
                if holds == copy::Holds::Text { cut(s) } else { v.clone() }
            }
            Method::Hash => {
                let mac = self.mac("hash", &input);
                match holds {
                    copy::Holds::Int | copy::Holds::Num => Value::Int((u64::from_le_bytes(mac[..8].try_into().unwrap_or([0; 8])) % 2_000_000_000) as i64),
                    copy::Holds::Bin => Value::Bin { size: 32, bytes: mac.to_vec() },
                    copy::Holds::Bool | copy::Holds::Time => v.clone(),
                    copy::Holds::Text => {
                        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
                        cut(hex)
                    }
                }
            }
            Method::Shift(days) => {
                let text = v.full_text();
                let Some(d) = text.get(..10).and_then(fakegen::parse_date) else { return v.clone() };
                let span = (*days).max(1);
                let mut off = (self.seed("shift", &input) % (2 * span as u64 + 1)) as i64 - span;
                if off == 0 {
                    off = 1;
                }
                Value::Text(format!("{}{}", fakegen::date_text(d + off), &text[10..]))
            }
            Method::Fake(kind) => {
                let seed = self.seed(&format!("fake:{kind}"), &input);
                if matches!(holds, copy::Holds::Int | copy::Holds::Num) {
                    // a number column (a phone kept as a number): a number of the same size
                    let digits = input.trim_start_matches('-').chars().filter(|c| c.is_ascii_digit()).count().clamp(1, 18) as u32;
                    let lo = if digits > 1 { 10u64.pow(digits - 1) } else { 0 };
                    return Value::Int((lo + seed % (10u64.pow(digits) - lo)) as i64);
                }
                if holds != copy::Holds::Text {
                    return v.clone();
                }
                let gen = match kind.as_str() {
                    "lorem" => Gen::Lorem { words: input.split_whitespace().count().clamp(1, 60) },
                    "code" => Gen::Code { len: input.chars().count().clamp(1, 64) },
                    k => Gen::parse(k, "", &[]).unwrap_or(Gen::Lorem { words: 3 }),
                };
                let mut out = Generator::one(gen, self.locale, seed, None).full_text();
                let tag: String = self.mac("tag", &input)[..3].iter().map(|b| format!("{b:02x}")).collect();
                if kind == "email" {
                    // e-mails are often unique: a short hash keeps different inputs apart
                    if let Some((a, b)) = out.split_once('@') {
                        let a: String = a.trim_end_matches(|c: char| c.is_ascii_digit()).to_string();
                        out = format!("{a}.{tag}@{b}");
                    }
                } else if unique && !matches!(kind.as_str(), "nik" | "npwp" | "card" | "phone" | "ip") {
                    out = format!("{out}-{}", &tag[..4]);
                }
                cut(out)
            }
        }
    }
}

/// The column's values in another order (seeded by the run's secret).
pub fn shuffle(values: &mut [Value], seed: u64) {
    let mut r = Rng::new(seed);
    for i in (1..values.len()).rev() {
        let j = r.range(0, i as i64) as usize;
        values.swap(i, j);
    }
}

// ---------- checking a configuration against the structure ----------

/// The methods of every column of the tables (detected where not given), with the foreign keys made to follow the
/// column they point to, and the checks: keys and foreign keys only take consistent methods, NOT NULL columns no
/// NULL, shuffle and partial no key. Returns the methods per table (in column order) and notes.
pub fn resolve(infos: &[TableInfo], tables: &[TableMask]) -> Result<(Vec<Vec<Method>>, Vec<String>), String> {
    let mut methods: Vec<Vec<Method>> = Vec::new();
    for (info, t) in infos.iter().zip(tables) {
        methods.push(info.columns.iter().map(|c| t.columns.iter().find(|m| m.name == c.name).map(|m| m.method.clone()).unwrap_or_else(|| detect(&info.name, c).0)).collect());
    }
    let mut notes = Vec::new();
    let at: HashMap<&str, usize> = infos.iter().enumerate().map(|(i, t)| (t.name.as_str(), i)).collect();
    // foreign keys follow their parent (a few rounds, for chains)
    for _ in 0..4 {
        let mut changed = false;
        for (i, info) in infos.iter().enumerate() {
            for f in &info.foreign_keys {
                let Some(&p) = at.get(f.ref_table.as_str()) else { continue };
                for (c, r) in f.columns.iter().zip(&f.ref_columns) {
                    let (Some(ci), Some(ri)) = (info.columns.iter().position(|x| &x.name == c), infos[p].columns.iter().position(|x| &x.name == r)) else { continue };
                    let want = methods[p][ri].clone();
                    if methods[i][ci] != want {
                        notes.push(format!("{}.{} follows {}.{} ({}) so the relation keeps matching.", info.name, c, f.ref_table, r, want.as_str()));
                        methods[i][ci] = want;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    // keys, unique columns and foreign keys (both ends) need a consistent method
    let mut keyed: Vec<HashSet<String>> = infos.iter().map(|_| HashSet::new()).collect();
    for (i, info) in infos.iter().enumerate() {
        keyed[i].extend(info.columns.iter().filter(|c| c.pk).map(|c| c.name.clone()));
        keyed[i].extend(info.indexes.iter().filter(|x| x.unique).flat_map(|x| x.columns.iter().cloned()));
        for f in &info.foreign_keys {
            keyed[i].extend(f.columns.iter().cloned());
            if let Some(&p) = at.get(f.ref_table.as_str()) {
                keyed[p].extend(f.ref_columns.iter().cloned());
            }
        }
    }
    for (i, info) in infos.iter().enumerate() {
        for (c, m) in info.columns.iter().zip(&methods[i]) {
            if keyed[i].contains(&c.name) && !m.consistent() {
                return Err(format!("{}.{} is a key, unique or a foreign key: {} would break it. Choose keep, fake, hash or shift for it.", info.name, c.name, m.base()));
            }
            if *m == Method::Null && !c.nullable {
                return Err(format!("{}.{} cannot be NULL: choose another method for it.", info.name, c.name));
            }
            if *m == Method::Hash && keyed[i].contains(&c.name) && matches!(copy::holds(&c.type_), copy::Holds::Int | copy::Holds::Num) {
                notes.push(format!("{}.{}: hashed numbers may meet (rarely); keep is safer for number keys.", info.name, c.name));
            }
        }
    }
    Ok((methods, notes))
}

// ---------- running ----------

#[derive(Debug, Clone)]
pub enum MEv {
    Log(String),
    Progress { table: usize, rows: u64, total: Option<u64>, rate: f64 },
    Done { table: usize, ok: bool },
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ColReport {
    pub name: String,
    pub method: String,
    pub reason: String,
    /// values that came out different
    pub changed: u64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TableReport {
    pub source: String,
    pub target: String,
    pub rows: u64,
    pub ok: bool,
    pub message: String,
    pub ms: u64,
    pub columns: Vec<ColReport>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Report {
    pub tables: Vec<TableReport>,
    pub notes: Vec<String>,
    pub ms: u64,
    pub stopped: bool,
}

impl Report {
    pub fn to_json(&self) -> J {
        json!({
            "notes": self.notes, "ms": self.ms, "stopped": self.stopped,
            "rows": self.tables.iter().map(|t| t.rows).sum::<u64>(),
            "masked": self.tables.iter().flat_map(|t| t.columns.iter()).map(|c| c.changed).sum::<u64>(),
            "failed": self.tables.iter().filter(|t| !t.ok).count(),
            "tables": self.tables.iter().map(|t| json!({
                "source": t.source, "target": t.target, "rows": t.rows, "ok": t.ok, "message": t.message, "ms": t.ms,
                "columns": t.columns.iter().map(|c| json!({ "name": c.name, "method": c.method, "reason": c.reason, "changed": c.changed })).collect::<Vec<_>>(),
            })).collect::<Vec<_>>(),
        })
    }
    pub fn text(&self) -> String {
        let mut out = String::from("Masking report\n");
        for t in &self.tables {
            out.push_str(&format!("{} → {}: {} rows{}{}\n", t.source, t.target, t.rows, if t.ok { "" } else { ", FAILED" }, if t.message.is_empty() { String::new() } else { format!(" — {}", t.message) }));
            for c in t.columns.iter().filter(|c| c.method != "keep") {
                out.push_str(&format!("  {}: {} ({} values changed){}\n", c.name, c.method, c.changed, if c.reason.is_empty() { String::new() } else { format!(" — {}", c.reason) }));
            }
        }
        for n in &self.notes {
            out.push_str(&format!("Note: {n}\n"));
        }
        out.push_str("The secret of this run was not saved: another run masks to other values.\n");
        out
    }
}

/// Runs a masked copy. Listed in Background tasks while it runs.
pub fn run_mask(cfg: &MaskCfg, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<Report> {
    let name = |id: &str| manager::live(id).ok().map(|l| l.name.lock().map(|n| n.clone()).unwrap_or_default()).filter(|n| !n.is_empty()).unwrap_or_else(|| id.to_string());
    let tracked = crate::tasks::adhoc::track("SQL masked copy", &format!("{} table(s) masked", cfg.tables.len()), &format!("{} → {}", name(&cfg.source.conn), name(&cfg.target.conn)), crate::tasks::OpenTarget::new("sql", "", "sql", "SQL"), true);
    let n = cfg.tables.len().max(1);
    let mut finished = 0usize;
    let r = mask_body(cfg, cancel, &mut |e: MEv| {
        match &e {
            MEv::Log(s) => tracked.log(s),
            MEv::Progress { table, rows, total, rate } => {
                let part = total.filter(|t| *t > 0).map(|t| (*rows as f32 / t as f32).min(1.0)).unwrap_or(0.0);
                tracked.progress(Some((finished as f32 + part) / n as f32));
                tracked.status(&format!("{}: {rows} rows", cfg.tables.get(*table).map(|t| t.target.as_str()).unwrap_or("")), Some(*rate), "rows");
            }
            MEv::Done { .. } => finished += 1,
        }
        if tracked.cancelled() {
            cancel.store(true, Ordering::SeqCst);
        }
        ev(e)
    });
    tracked.finish(r.as_ref().map(|_| ()).map_err(|e| e.message.clone()));
    r
}

fn mask_body(cfg: &MaskCfg, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<Report> {
    if cfg.tables.is_empty() {
        return Err(SqlError::bad("Pick at least one table."));
    }
    if cfg.source == cfg.target {
        return Err(SqlError::bad("The target is the source: masking never writes to the source. Pick another connection, database or schema as the target."));
    }
    let slive = manager::live(&cfg.source.conn)?;
    let tlive = manager::live(&cfg.target.conn)?;
    if tlive.read_only() {
        return Err(SqlError::new(403, "The target connection is read-only."));
    }
    let src = manager::temp(&cfg.source.conn, cfg.source.db.as_deref())?;
    let tgt = manager::temp(&cfg.target.conn, cfg.target.db.as_deref())?;
    read_only(&src, slive.kind);
    let r = mask_with(cfg, (slive.kind, tlive.kind), (&src, &tgt), cancel, ev);
    src.close();
    tgt.close();
    r
}

/// The source's session only reads, where the engine has such a switch.
fn read_only(c: &Client, kind: Kind) {
    let sql = match kind.family() {
        Kind::Postgres => "SET SESSION CHARACTERISTICS AS TRANSACTION READ ONLY",
        Kind::Mysql => "SET SESSION TRANSACTION READ ONLY",
        Kind::Sqlite if kind == Kind::Sqlite => "PRAGMA query_only = ON",
        _ => return,
    };
    let _ = c.exec(sql, &[]);
}

fn exists(d: &dyn Dialect, c: &Client, ctx: &Ctx) -> Res<bool> {
    match d.table(c, ctx) {
        Ok(_) => Ok(true),
        Err(e) if e.status == 404 => Ok(false),
        Err(e) => Err(e),
    }
}

fn mask_with(cfg: &MaskCfg, kinds: (Kind, Kind), clients: (&Client, &Client), cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<Report> {
    let started = Instant::now();
    let (from, to) = kinds;
    let (sd, td) = (dialect(from), dialect(to));
    let (src, tgt) = clients;
    let mut infos = Vec::new();
    for t in &cfg.tables {
        infos.push(copy::table_info(src, sd, &cfg.source.ctx(&t.source))?);
    }
    let (methods, notes) = resolve(&infos, &cfg.tables).map_err(SqlError::bad)?;
    for n in &notes {
        ev(MEv::Log(format!("Note: {n}")));
    }
    let masker = Masker::random(cfg.locale)?;
    let maps: Vec<TableMap> = cfg.tables.iter().zip(&infos).map(|(t, info)| TableMap { source: t.source.clone(), target: t.target.clone(), columns: copy::default_columns(from, to, info) }).collect();
    let names: HashMap<String, &TableMap> = maps.iter().map(|m| (m.source.clone(), m)).collect();
    let index: HashMap<&str, usize> = maps.iter().enumerate().map(|(i, m)| (m.source.as_str(), i)).collect();
    let deps: Vec<Vec<usize>> = infos.iter().map(|i| i.foreign_keys.iter().filter_map(|f| index.get(f.ref_table.as_str()).copied()).collect()).collect();
    let order = copy::topo_order(&deps);
    let mut report = Report { notes, ..Default::default() };
    report.tables = cfg.tables.iter().map(|t| TableReport { source: t.source.clone(), target: t.target.clone(), ..Default::default() }).collect();
    // Replace / Truncate: children first
    if matches!(cfg.mode, Mode::Replace | Mode::Truncate) {
        for &i in order.iter().rev() {
            let ctx = cfg.target.ctx(&maps[i].target);
            if exists(td, tgt, &ctx)? {
                let sql = if cfg.mode == Mode::Replace { td.drop_sql(&ctx, "table")? } else { td.truncate_sql(&ctx)? };
                ev(MEv::Log(format!("{sql};")));
                if to.family() == Kind::Mysql {
                    let _ = tgt.exec("SET FOREIGN_KEY_CHECKS = 0", &[]);
                }
                let r = tgt.exec(&sql, &[]);
                if to.family() == Kind::Mysql {
                    let _ = tgt.exec("SET FOREIGN_KEY_CHECKS = 1", &[]);
                }
                r?;
            }
        }
    }
    for i in order {
        if cancel.load(Ordering::SeqCst) {
            report.stopped = true;
            break;
        }
        let t0 = Instant::now();
        let r = copy_table(cfg, (from, to), (sd, td), clients, &infos[i], &maps[i], &names, &methods[i], &cfg.tables[i], &masker, i, cancel, ev);
        let tr = &mut report.tables[i];
        tr.ms = t0.elapsed().as_millis() as u64;
        match r {
            Ok((rows, cols)) => {
                tr.rows = rows;
                tr.columns = cols;
                tr.ok = !cancel.load(Ordering::SeqCst);
                ev(MEv::Log(format!("{}: {rows} rows copied, {} values masked.", tr.target, tr.columns.iter().map(|c| c.changed).sum::<u64>())));
                ev(MEv::Done { table: i, ok: tr.ok });
            }
            Err(e) => {
                tr.message = e.message.clone();
                ev(MEv::Log(format!("{}: {}", tr.target, e.message)));
                ev(MEv::Done { table: i, ok: false });
                report.ms = started.elapsed().as_millis() as u64;
                return Err(SqlError::new(e.status, format!("{} failed: {}", tr.target, e.message)));
            }
        }
    }
    report.ms = started.elapsed().as_millis() as u64;
    if report.stopped {
        ev(MEv::Log("Stopped.".into()));
    }
    Ok(report)
}

#[allow(clippy::too_many_arguments)]
fn copy_table(cfg: &MaskCfg, kinds: (Kind, Kind), dialects: (&dyn Dialect, &dyn Dialect), clients: (&Client, &Client), info: &TableInfo, map: &TableMap, names: &HashMap<String, &TableMap>, methods: &[Method], tm: &TableMask, masker: &Masker, ti: usize, cancel: &AtomicBool, ev: &mut dyn FnMut(MEv)) -> Res<(u64, Vec<ColReport>)> {
    let ((from, to), (sd, td), (src, tgt)) = (kinds, dialects, clients);
    let tctx = cfg.target.ctx(&map.target);
    let tname = td.name(&tctx)?;
    let mut notes = Vec::new();
    let spec = common::clean_spec(&copy::target_spec(from, to, info, map, names, cfg.foreign_keys, &mut notes))?;
    for n in &notes {
        ev(MEv::Log(format!("Note: {n}")));
    }
    match (cfg.mode, exists(td, tgt, &tctx)?) {
        (Mode::Create, true) => return Err(SqlError::new(409, format!("{} already exists on the target (choose Replace, Append or Truncate first).", map.target))),
        (_, false) => {
            for s in td.create_sql(&cfg.target.base(), &spec)? {
                ev(MEv::Log(format!("{};", s.shown)));
                tgt.exec(&s.sql, &[])?;
            }
        }
        _ => {}
    }
    let cols: Vec<&ColMap> = map.columns.iter().filter(|c| c.include).collect();
    let src_at: Vec<usize> = cols.iter().map(|c| info.columns.iter().position(|x| x.name == c.source).unwrap_or(0)).collect();
    let tcols: Vec<(String, String)> = cols.iter().map(|c| (c.target.clone(), c.type_.clone())).collect();
    let key = info.key().unwrap_or_default();
    let keyed: HashSet<&str> = info.columns.iter().filter(|c| c.pk).map(|c| c.name.as_str()).chain(info.indexes.iter().filter(|x| x.unique).flat_map(|x| x.columns.iter().map(|s| s.as_str()))).collect();
    let sctx = cfg.source.ctx(&map.source);
    let sname = sd.name(&sctx)?;
    let order = if key.is_empty() { String::new() } else { format!(" ORDER BY {}", key.iter().map(|k| sd.q(k)).collect::<Vec<_>>().join(", ")) };
    let total = src.exec(&common::count_sql(sd, &sctx, "")?, &[]).ok().and_then(|r| r.rows.first().and_then(|r| r.first()).and_then(|v| v.full_text().parse::<u64>().ok()));
    // shuffled columns: all their values, in another order
    let mut shuffled: HashMap<usize, Vec<Value>> = HashMap::new();
    for (k, c) in cols.iter().enumerate() {
        if methods[src_at[k]] == Method::Shuffle {
            if total.is_some_and(|t| t > 5_000_000) {
                return Err(SqlError::bad(format!("{}.{}: shuffle holds the whole column in memory and the table has more than 5,000,000 rows: choose fake or hash.", map.source, c.source)));
            }
            let mut vals = Vec::new();
            let mut rd = src.run(&format!("SELECT {} FROM {sname}{order}", sd.q(&c.source)), true)?;
            loop {
                match rd.read(5000)? {
                    Ev::Rows(rows) => vals.extend(rows.into_iter().map(|mut r| r.swap_remove(0))),
                    Ev::Done => break,
                    _ => {}
                }
            }
            shuffle(&mut vals, masker.seed("shuffle", &format!("{}.{}", map.source, c.source)));
            shuffled.insert(k, vals);
        }
    }
    let mut report: Vec<ColReport> = cols
        .iter()
        .enumerate()
        .map(|(k, c)| ColReport { name: c.source.clone(), method: methods[src_at[k]].as_str(), reason: tm.columns.iter().find(|m| m.name == c.source).map(|m| m.reason.clone()).filter(|r| !r.is_empty()).unwrap_or_else(|| detect(&info.name, &info.columns[src_at[k]]).1), changed: 0 })
        .collect();
    let max_lens: Vec<Option<usize>> = cols.iter().map(|c| fakegen::max_len(&c.type_).or_else(|| fakegen::max_len(&c.source_type))).collect();
    let auto: Vec<String> = info.columns.iter().filter(|c| c.auto_increment).filter_map(|c| cols.iter().find(|m| m.source == c.name).map(|m| m.target.clone())).collect();
    if to == Kind::Mssql && !auto.is_empty() {
        let _ = tgt.exec(&format!("SET IDENTITY_INSERT {tname} ON"), &[]);
    }
    let upsert: Option<Vec<String>> = (cfg.mode == Mode::Upsert).then(|| key.iter().filter_map(|k| cols.iter().find(|c| &c.source == k).map(|c| c.target.clone())).collect());
    let per = copy::rows_per_insert(to, tcols.len(), cfg.batch);
    let list: Vec<String> = cols.iter().map(|c| sd.q(&c.source)).collect();
    let mut rd = src.run(&format!("SELECT {} FROM {sname}{order}", list.join(", ")), true)?;
    let t0 = Instant::now();
    let mut done = 0u64;
    let mut buf: Vec<Vec<Value>> = Vec::new();
    let mut finished = false;
    while !finished {
        if cancel.load(Ordering::SeqCst) {
            rd.close();
            break;
        }
        match rd.read(cfg.batch.max(1))? {
            Ev::Rows(rows) => buf.extend(rows),
            Ev::Done => finished = true,
            _ => {}
        }
        while buf.len() >= cfg.batch || (finished && !buf.is_empty()) {
            let n = buf.len().min(cfg.batch);
            let chunk: Vec<Vec<Value>> = buf
                .drain(..n)
                .enumerate()
                .map(|(j, row)| {
                    row.into_iter()
                        .enumerate()
                        .map(|(k, v)| {
                            let m = &methods[src_at[k]];
                            let out = match m {
                                Method::Keep => return v,
                                Method::Shuffle => shuffled.get(&k).and_then(|s| s.get(done as usize + j)).cloned().unwrap_or(v.clone()),
                                _ => masker.mask(m, &v, &info.columns[src_at[k]].type_, max_lens[k], keyed.contains(cols[k].source.as_str())),
                            };
                            if out != v {
                                report[k].changed += 1;
                            }
                            out
                        })
                        .collect()
                })
                .collect();
            let params: Vec<Value> = chunk.iter().flat_map(|r| r.iter().cloned().zip(&tcols).map(|(v, (_, t))| copy::coerce(v, t, to))).collect();
            let tx = to != Kind::Clickhouse;
            if tx {
                tgt.exec(td.begin(), &[])?;
            }
            let w = (|| -> Res<()> {
                let width = tcols.len();
                for (ci, part) in chunk.chunks(per.max(1)).enumerate() {
                    let sql = copy::insert_sql(td, &tname, &tcols, part.len(), upsert.as_deref()).ok_or_else(|| SqlError::bad(format!("Upsert is not available for {}.", to.label())))?;
                    let start = ci * per.max(1) * width;
                    tgt.exec(&sql, &params[start..start + part.len() * width])?;
                }
                Ok(())
            })();
            match w {
                Ok(()) => {
                    if tx {
                        tgt.exec(td.commit(), &[])?;
                    }
                }
                Err(e) => {
                    if tx {
                        let _ = tgt.exec(td.rollback(), &[]);
                    }
                    return Err(SqlError::new(e.status, format!("rows {}–{}: {}", done + 1, done + n as u64, e.message)));
                }
            }
            done += n as u64;
            ev(MEv::Progress { table: ti, rows: done, total, rate: done as f64 / t0.elapsed().as_secs_f64().max(0.001) });
            if cancel.load(Ordering::SeqCst) {
                break;
            }
        }
    }
    if to == Kind::Mssql && !auto.is_empty() {
        let _ = tgt.exec(&format!("SET IDENTITY_INSERT {tname} OFF"), &[]);
    }
    if finished && to.family() == Kind::Postgres && to != Kind::Cockroach {
        for col in &auto {
            let sql = format!("SELECT setval(pg_get_serial_sequence({}, {}), GREATEST(COALESCE(MAX({}), 0), 1)) FROM {tname}", td.str_lit(&tname), td.str_lit(col), td.q(col));
            let _ = tgt.exec(&sql, &[]);
        }
    }
    Ok((done, report))
}

/// Runs a saved "mask" task (headless). A new secret every run.
pub fn run_task(task: &Task, cancel: &AtomicBool, log: &mut dyn FnMut(&str)) -> Res<()> {
    let cfg = MaskCfg::from_json(&task.config).map_err(SqlError::bad)?;
    if cfg.source.conn.is_empty() || cfg.target.conn.is_empty() {
        return Err(SqlError::bad("The task has no source or target connection."));
    }
    copy::ensure_connected(&cfg.source.conn)?;
    copy::ensure_connected(&cfg.target.conn)?;
    log(&format!("Masked copy of {} table(s) ({}).\n", cfg.tables.len(), cfg.mode.label()));
    let mut last = Instant::now();
    let rep = run_mask(&cfg, cancel, &mut |e| match e {
        MEv::Log(s) => log(&format!("{s}\n")),
        MEv::Progress { table, rows, .. } => {
            if last.elapsed().as_secs() >= 10 {
                last = Instant::now();
                log(&format!("{}: {rows} rows\n", cfg.tables.get(table).map(|t| t.target.as_str()).unwrap_or("")));
            }
        }
        MEv::Done { .. } => {}
    })?;
    log(&rep.text());
    if rep.stopped {
        return Err(SqlError::new(499, "Stopped."));
    }
    Ok(())
}

#[cfg(test)]
#[path = "mask_live.rs"]
mod live;

#[cfg(test)]
mod tests {
    use super::*;

    fn col(n: &str, t: &str, nullable: bool) -> ColumnInfo {
        ColumnInfo { name: n.into(), type_: t.into(), nullable, ..Default::default() }
    }

    #[test]
    fn sql_mask_detect() {
        let m = |t: &str, n: &str, ty: &str| detect(t, &col(n, ty, true)).0.as_str();
        assert_eq!(m("users", "email", "varchar(100)"), "fake:email");
        assert_eq!(m("users", "name", "varchar(100)"), "fake:full name");
        assert_eq!(m("products", "name", "varchar(100)"), "keep", "a product's name is no person's");
        assert_eq!(m("pelanggan", "nama", "varchar(100)"), "fake:full name");
        assert_eq!(m("x", "no_hp", "varchar(20)"), "fake:phone");
        assert_eq!(m("x", "phone", "bigint"), "fake:phone");
        assert_eq!(m("x", "nik", "char(16)"), "fake:nik");
        assert_eq!(m("x", "npwp", "varchar(20)"), "fake:npwp");
        assert_eq!(m("x", "alamat", "text"), "fake:address");
        assert_eq!(m("x", "card_number", "varchar(19)"), "partial:4");
        assert_eq!(m("x", "last_login_ip", "varchar(45)"), "fake:ip");
        assert_eq!(m("x", "client", "inet"), "fake:ip");
        assert_eq!(m("x", "birth_date", "date"), "shift:180");
        assert_eq!(m("x", "password_hash", "varchar(100)"), "null");
        assert_eq!(detect("x", &col("api_token", "text", false)).0, Method::Hash);
        assert_eq!(m("x", "notes", "text"), "fake:lorem");
        assert_eq!(m("x", "description", "text"), "keep");
        assert_eq!(m("x", "created_at", "timestamp"), "keep");
        assert_eq!(m("x", "id", "int"), "keep");
        assert_eq!(m("x", "company_name", "varchar(80)"), "keep");
        assert_eq!(m("x", "spinner_count", "int"), "keep");
        for s in ["keep", "fake:email", "partial:6", "hash", "null", "shuffle", "shift:30"] {
            assert_eq!(Method::parse(s).unwrap().as_str(), s);
        }
        assert_eq!(Method::parse("partial").unwrap(), Method::Partial(4));
        assert!(Method::parse("fake:nonsense").is_err() && Method::parse("shift:0").is_err() && Method::parse("blur").is_err());
    }

    #[test]
    fn sql_mask_consistent_values() {
        let a = Masker::new(b"secret one", Locale::Id);
        let b = Masker::new(b"secret two", Locale::Id);
        let email = Method::Fake("email".into());
        let x = a.mask(&email, &Value::Text("budi@corp.co.id".into()), "varchar(100)", Some(100), true);
        // the same input, the same output, in any table or column of the run
        assert_eq!(x, a.mask(&email, &Value::Text(" budi@corp.co.id ".into()), "text", Some(100), false));
        assert_ne!(x, b.mask(&email, &Value::Text("budi@corp.co.id".into()), "varchar(100)", Some(100), true), "another run, another secret");
        assert_ne!(x, Value::Text("budi@corp.co.id".into()));
        assert!(x.full_text().contains('@'), "{x:?}");
        // different inputs stay apart (unique e-mails)
        let mut seen = HashSet::new();
        for i in 0..3000 {
            assert!(seen.insert(a.mask(&email, &Value::Text(format!("user{i}@corp.io")), "text", None, true).full_text()));
        }
        let name = a.mask(&Method::Fake("full name".into()), &Value::Text("Siti Rahma".into()), "varchar(5)", Some(5), false);
        assert!(name.full_text().chars().count() <= 5);
        let nik = a.mask(&Method::Fake("nik".into()), &Value::Text("3273014101900001".into()), "char(16)", Some(16), true);
        assert!(super::fakegen::locale::check_nik(&nik.full_text()).is_ok());
        assert_eq!(a.mask(&Method::Partial(4), &Value::Text("4111-1111-1111-1234".into()), "text", None, false), Value::Text("****-****-****-1234".into()));
        assert_eq!(a.mask(&Method::Partial(4), &Value::Text("12".into()), "text", None, false), Value::Text("12".into()));
        let h = a.mask(&Method::Hash, &Value::Text("x".into()), "varchar(12)", Some(12), false);
        assert_eq!(h.full_text().len(), 12);
        assert_eq!(h, a.mask(&Method::Hash, &Value::Text("x".into()), "varchar(12)", Some(12), false));
        assert!(matches!(a.mask(&Method::Hash, &Value::Int(5), "int", None, true), Value::Int(n) if (0..2_000_000_000).contains(&n)));
        assert_eq!(a.mask(&Method::Null, &Value::Text("x".into()), "text", None, false), Value::Null);
        assert_eq!(a.mask(&email, &Value::Null, "text", None, false), Value::Null);
        // a phone kept as a number stays a number of the same size
        assert!(matches!(a.mask(&Method::Fake("phone".into()), &Value::Int(81234567890), "bigint", None, false), Value::Int(n) if (10_000_000_000..100_000_000_000).contains(&n)));
        // dates move by up to N days (never 0), the same date the same way, the time kept
        let s1 = a.mask(&Method::Shift(10), &Value::Text("1990-05-17 08:30:00".into()), "timestamp", None, false).full_text();
        assert!(s1.ends_with(" 08:30:00"));
        let moved = fakegen::parse_date(&s1[..10]).unwrap() - fakegen::parse_date("1990-05-17").unwrap();
        assert!(moved != 0 && moved.abs() <= 10, "{moved}");
        assert_eq!(s1, a.mask(&Method::Shift(10), &Value::Text("1990-05-17 08:30:00".into()), "timestamp", None, false).full_text());
        assert_eq!(a.mask(&Method::Shift(10), &Value::Text("soon".into()), "text", None, false), Value::Text("soon".into()));
        let mut v: Vec<Value> = (0..50).map(Value::Int).collect();
        shuffle(&mut v, 7);
        let mut sorted = v.clone();
        sorted.sort_by_key(|x| if let Value::Int(i) = x { *i } else { 0 });
        assert_eq!(sorted, (0..50).map(Value::Int).collect::<Vec<_>>());
        assert_ne!(v, sorted);
    }

    #[test]
    fn sql_mask_resolve_keeps_relations() {
        let users = TableInfo {
            kind: "table".into(),
            name: "users".into(),
            columns: vec![ColumnInfo { pk: true, ..col("email", "varchar(100)", false) }, col("name", "text", true), col("pw", "text", false)],
            ..Default::default()
        };
        let orders = TableInfo {
            kind: "table".into(),
            name: "orders".into(),
            columns: vec![ColumnInfo { pk: true, ..col("id", "int", false) }, col("user_email", "varchar(100)", false), col("note", "text", true)],
            foreign_keys: vec![FkInfo { name: "fk".into(), columns: vec!["user_email".into()], ref_table: "users".into(), ref_columns: vec!["email".into()], ..Default::default() }],
            ..Default::default()
        };
        let tm = |n: &str, cols: Vec<(&str, Method)>| TableMask { source: n.into(), target: n.into(), columns: cols.into_iter().map(|(c, m)| ColMask { name: c.into(), type_: String::new(), method: m, reason: String::new() }).collect() };
        let (m, notes) = resolve(&[users.clone(), orders.clone()], &[tm("users", vec![("pw", Method::Hash)]), tm("orders", vec![("user_email", Method::Keep)])]).unwrap();
        assert_eq!(m[0], vec![Method::Fake("email".into()), Method::Fake("full name".into()), Method::Hash]);
        assert_eq!(m[1][1], Method::Fake("email".into()), "the foreign key follows the e-mail it points to");
        assert!(notes.iter().any(|n| n.contains("orders.user_email follows users.email")));
        // a key may not be shuffled, partly hidden or made NULL; a NOT NULL column may not be NULL
        assert!(resolve(&[users.clone()], &[tm("users", vec![("email", Method::Shuffle)])]).unwrap_err().contains("users.email is a key"));
        assert!(resolve(&[users.clone(), orders.clone()], &[tm("users", vec![("email", Method::Partial(4))]), tm("orders", vec![])]).is_err());
        assert!(resolve(&[users.clone()], &[tm("users", vec![("pw", Method::Null)])]).unwrap_err().contains("cannot be NULL"));
        // the masked values of both ends meet
        let k = Masker::new(b"k", Locale::En);
        let a = k.mask(&m[0][0], &Value::Text("ann@corp.io".into()), "varchar(100)", Some(100), true);
        let b = k.mask(&m[1][1], &Value::Text("ann@corp.io".into()), "varchar(100)", Some(100), false);
        assert_eq!(a, b);
        let cfg = MaskCfg { source: Place { conn: "a".into(), ..Default::default() }, target: Place { conn: "b".into(), ..Default::default() }, tables: vec![tm("users", vec![("pw", Method::Hash), ("name", Method::Shift(9))])], mode: Mode::Truncate, batch: 77, locale: Locale::Id, foreign_keys: false };
        assert_eq!(MaskCfg::from_json(&cfg.to_json()).unwrap(), cfg);
        assert!(MaskCfg::from_json(&json!({ "tables": [{ "source": "t", "columns": [{ "name": "x", "method": "blur" }] }] })).is_err());
    }
}
