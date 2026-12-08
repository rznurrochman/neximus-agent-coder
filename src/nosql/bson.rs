//! BSON (bsonspec.org 1.1), the documents MongoDB speaks: an ordered document type, the encoder and the decoder,
//! and the helpers the extended JSON and the shell syntax need (ObjectId, dates in ISO-8601, Decimal128 as text).
//! Hand-written: the wire format is small, and owning it keeps the field order of the user's documents.
use std::fmt::Write as _;

#[derive(Clone, Debug, PartialEq)]
pub enum Bson {
    Double(f64),
    String(String),
    Document(Doc),
    Array(Vec<Bson>),
    /// (subtype, bytes)
    Binary(u8, Vec<u8>),
    Undefined,
    ObjectId([u8; 12]),
    Bool(bool),
    /// milliseconds since 1970-01-01 UTC
    DateTime(i64),
    Null,
    /// (pattern, options)
    Regex(String, String),
    DbPointer(String, [u8; 12]),
    JavaScript(String),
    Symbol(String),
    JsWithScope(String, Doc),
    Int32(i32),
    /// (seconds, increment)
    Timestamp(u32, u32),
    Int64(i64),
    Decimal128([u8; 16]),
    MinKey,
    MaxKey,
}

/// A document: its fields in their order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Doc(pub Vec<(String, Bson)>);

impl Doc {
    pub fn new() -> Doc {
        Doc(Vec::new())
    }
    pub fn get(&self, k: &str) -> Option<&Bson> {
        self.0.iter().find(|(n, _)| n == k).map(|(_, v)| v)
    }
    /// Sets a field: in its place when it is there, else at the end.
    pub fn insert(&mut self, k: impl Into<String>, v: impl Into<Bson>) {
        let k = k.into();
        let v = v.into();
        match self.0.iter_mut().find(|(n, _)| *n == k) {
            Some(slot) => slot.1 = v,
            None => self.0.push((k, v)),
        }
    }
    /// Builder form of insert.
    pub fn with(mut self, k: impl Into<String>, v: impl Into<Bson>) -> Doc {
        self.insert(k, v);
        self
    }
    pub fn remove(&mut self, k: &str) -> Option<Bson> {
        let i = self.0.iter().position(|(n, _)| n == k)?;
        Some(self.0.remove(i).1)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(k, _)| k.as_str())
    }
    pub fn str(&self, k: &str) -> Option<&str> {
        match self.get(k) {
            Some(Bson::String(s)) => Some(s),
            _ => None,
        }
    }
    pub fn doc(&self, k: &str) -> Option<&Doc> {
        match self.get(k) {
            Some(Bson::Document(d)) => Some(d),
            _ => None,
        }
    }
    pub fn array(&self, k: &str) -> Option<&Vec<Bson>> {
        match self.get(k) {
            Some(Bson::Array(a)) => Some(a),
            _ => None,
        }
    }
    /// A number field as f64 (any numeric type).
    pub fn num(&self, k: &str) -> Option<f64> {
        self.get(k).and_then(|v| v.as_f64())
    }
    pub fn int(&self, k: &str) -> Option<i64> {
        self.get(k).and_then(|v| v.as_i64())
    }
    pub fn bool(&self, k: &str) -> Option<bool> {
        match self.get(k) {
            Some(Bson::Bool(b)) => Some(*b),
            Some(v) => v.as_f64().map(|n| n != 0.0),
            None => None,
        }
    }
    /// A field reached by a dotted path ("a.b.0.c").
    pub fn path(&self, p: &str) -> Option<&Bson> {
        let mut parts = p.split('.');
        let mut cur = self.get(parts.next()?)?;
        for part in parts {
            cur = match cur {
                Bson::Document(d) => d.get(part)?,
                Bson::Array(a) => a.get(part.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        Some(cur)
    }
}

impl From<&str> for Bson {
    fn from(s: &str) -> Bson {
        Bson::String(s.to_string())
    }
}
impl From<String> for Bson {
    fn from(s: String) -> Bson {
        Bson::String(s)
    }
}
impl From<i32> for Bson {
    fn from(n: i32) -> Bson {
        Bson::Int32(n)
    }
}
impl From<i64> for Bson {
    fn from(n: i64) -> Bson {
        Bson::Int64(n)
    }
}
impl From<f64> for Bson {
    fn from(n: f64) -> Bson {
        Bson::Double(n)
    }
}
impl From<bool> for Bson {
    fn from(b: bool) -> Bson {
        Bson::Bool(b)
    }
}
impl From<Doc> for Bson {
    fn from(d: Doc) -> Bson {
        Bson::Document(d)
    }
}
impl From<Vec<Bson>> for Bson {
    fn from(a: Vec<Bson>) -> Bson {
        Bson::Array(a)
    }
}

impl Bson {
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Bson::Double(f) => Some(*f),
            Bson::Int32(i) => Some(*i as f64),
            Bson::Int64(i) => Some(*i as f64),
            Bson::Decimal128(d) => decimal_to_string(d).parse().ok(),
            _ => None,
        }
    }
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Bson::Int32(i) => Some(*i as i64),
            Bson::Int64(i) => Some(*i),
            Bson::Double(f) if f.fract() == 0.0 && f.abs() < 9.2e18 => Some(*f as i64),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Bson::String(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_doc(&self) -> Option<&Doc> {
        match self {
            Bson::Document(d) => Some(d),
            _ => None,
        }
    }
    fn code(&self) -> u8 {
        match self {
            Bson::Double(_) => 0x01,
            Bson::String(_) => 0x02,
            Bson::Document(_) => 0x03,
            Bson::Array(_) => 0x04,
            Bson::Binary(..) => 0x05,
            Bson::Undefined => 0x06,
            Bson::ObjectId(_) => 0x07,
            Bson::Bool(_) => 0x08,
            Bson::DateTime(_) => 0x09,
            Bson::Null => 0x0A,
            Bson::Regex(..) => 0x0B,
            Bson::DbPointer(..) => 0x0C,
            Bson::JavaScript(_) => 0x0D,
            Bson::Symbol(_) => 0x0E,
            Bson::JsWithScope(..) => 0x0F,
            Bson::Int32(_) => 0x10,
            Bson::Timestamp(..) => 0x11,
            Bson::Int64(_) => 0x12,
            Bson::Decimal128(_) => 0x13,
            Bson::MinKey => 0xFF,
            Bson::MaxKey => 0x7F,
        }
    }
}

// ---------- encoding ----------

fn cstring(out: &mut Vec<u8>, s: &str) {
    // a key or a regex cannot hold a NUL: it ends the string
    out.extend(s.bytes().take_while(|b| *b != 0));
    out.push(0);
}

fn string(out: &mut Vec<u8>, s: &str) {
    out.extend(((s.len() + 1) as i32).to_le_bytes());
    out.extend(s.as_bytes());
    out.push(0);
}

pub fn encode(doc: &Doc) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    encode_into(&mut out, doc.0.iter().map(|(k, v)| (k.as_str(), v)));
    out
}

fn encode_into<'a>(out: &mut Vec<u8>, fields: impl Iterator<Item = (&'a str, &'a Bson)>) {
    let start = out.len();
    out.extend([0u8; 4]);
    for (k, v) in fields {
        out.push(v.code());
        cstring(out, k);
        encode_value(out, v);
    }
    out.push(0);
    let len = (out.len() - start) as i32;
    out[start..start + 4].copy_from_slice(&len.to_le_bytes());
}

fn encode_value(out: &mut Vec<u8>, v: &Bson) {
    match v {
        Bson::Double(f) => out.extend(f.to_le_bytes()),
        Bson::String(s) | Bson::JavaScript(s) | Bson::Symbol(s) => string(out, s),
        Bson::Document(d) => encode_into(out, d.0.iter().map(|(k, v)| (k.as_str(), v))),
        Bson::Array(a) => {
            let keys: Vec<String> = (0..a.len()).map(|i| i.to_string()).collect();
            encode_into(out, keys.iter().map(|k| k.as_str()).zip(a.iter()));
        }
        Bson::Binary(sub, bytes) => {
            if *sub == 0x02 {
                // the old binary subtype carries its length twice
                out.extend(((bytes.len() + 4) as i32).to_le_bytes());
                out.push(*sub);
                out.extend((bytes.len() as i32).to_le_bytes());
            } else {
                out.extend((bytes.len() as i32).to_le_bytes());
                out.push(*sub);
            }
            out.extend(bytes);
        }
        Bson::Undefined | Bson::Null | Bson::MinKey | Bson::MaxKey => {}
        Bson::ObjectId(o) => out.extend(o),
        Bson::Bool(b) => out.push(*b as u8),
        Bson::DateTime(ms) => out.extend(ms.to_le_bytes()),
        Bson::Regex(p, o) => {
            cstring(out, p);
            let mut opts: Vec<char> = o.chars().collect();
            opts.sort_unstable();
            cstring(out, &opts.into_iter().collect::<String>());
        }
        Bson::DbPointer(ns, id) => {
            string(out, ns);
            out.extend(id);
        }
        Bson::JsWithScope(code, scope) => {
            let start = out.len();
            out.extend([0u8; 4]);
            string(out, code);
            encode_into(out, scope.0.iter().map(|(k, v)| (k.as_str(), v)));
            let len = (out.len() - start) as i32;
            out[start..start + 4].copy_from_slice(&len.to_le_bytes());
        }
        Bson::Int32(i) => out.extend(i.to_le_bytes()),
        Bson::Timestamp(t, i) => {
            out.extend(i.to_le_bytes());
            out.extend(t.to_le_bytes());
        }
        Bson::Int64(i) => out.extend(i.to_le_bytes()),
        Bson::Decimal128(d) => out.extend(d),
    }
}

// ---------- decoding ----------

struct Rd<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Rd<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], String> {
        if self.i + n > self.b.len() {
            return Err("BSON: the document ends too early".into());
        }
        let s = &self.b[self.i..self.i + n];
        self.i += n;
        Ok(s)
    }
    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }
    fn i32(&mut self) -> Result<i32, String> {
        Ok(i32::from_le_bytes(self.take(4)?.try_into().unwrap_or([0; 4])))
    }
    fn i64(&mut self) -> Result<i64, String> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap_or([0; 8])))
    }
    fn cstr(&mut self) -> Result<String, String> {
        let rest = &self.b[self.i..];
        let n = rest.iter().position(|c| *c == 0).ok_or("BSON: a name has no end")?;
        let s = String::from_utf8_lossy(&rest[..n]).into_owned();
        self.i += n + 1;
        Ok(s)
    }
    fn string(&mut self) -> Result<String, String> {
        let n = self.i32()?;
        if n < 1 {
            return Err("BSON: bad string length".into());
        }
        let s = self.take(n as usize)?;
        Ok(String::from_utf8_lossy(&s[..s.len() - 1]).into_owned())
    }
}

/// Decodes one document (the whole slice, or its start: see `decode_len`).
pub fn decode(b: &[u8]) -> Result<Doc, String> {
    let mut r = Rd { b, i: 0 };
    read_doc(&mut r)
}

/// The length a document at the start of `b` says it has.
pub fn doc_len(b: &[u8]) -> Option<usize> {
    if b.len() < 4 {
        return None;
    }
    let n = i32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    (n >= 5).then_some(n as usize)
}

fn read_doc(r: &mut Rd) -> Result<Doc, String> {
    let start = r.i;
    let len = r.i32()?;
    if len < 5 || start + len as usize > r.b.len() {
        return Err("BSON: bad document length".into());
    }
    let end = start + len as usize;
    let mut doc = Doc::new();
    loop {
        if r.i >= end {
            return Err("BSON: a document has no end".into());
        }
        let t = r.u8()?;
        if t == 0 {
            break;
        }
        let k = r.cstr()?;
        let v = read_value(r, t)?;
        doc.0.push((k, v));
    }
    r.i = end;
    Ok(doc)
}

fn read_value(r: &mut Rd, t: u8) -> Result<Bson, String> {
    Ok(match t {
        0x01 => Bson::Double(f64::from_le_bytes(r.take(8)?.try_into().unwrap_or([0; 8]))),
        0x02 => Bson::String(r.string()?),
        0x03 => Bson::Document(read_doc(r)?),
        0x04 => Bson::Array(read_doc(r)?.0.into_iter().map(|(_, v)| v).collect()),
        0x05 => {
            let n = r.i32()?;
            if n < 0 {
                return Err("BSON: bad binary length".into());
            }
            let sub = r.u8()?;
            let mut bytes = r.take(n as usize)?.to_vec();
            if sub == 0x02 && bytes.len() >= 4 {
                bytes.drain(..4);
            }
            Bson::Binary(sub, bytes)
        }
        0x06 => Bson::Undefined,
        0x07 => Bson::ObjectId(r.take(12)?.try_into().unwrap_or([0; 12])),
        0x08 => Bson::Bool(r.u8()? != 0),
        0x09 => Bson::DateTime(r.i64()?),
        0x0A => Bson::Null,
        0x0B => {
            let p = r.cstr()?;
            Bson::Regex(p, r.cstr()?)
        }
        0x0C => {
            let ns = r.string()?;
            Bson::DbPointer(ns, r.take(12)?.try_into().unwrap_or([0; 12]))
        }
        0x0D => Bson::JavaScript(r.string()?),
        0x0E => Bson::Symbol(r.string()?),
        0x0F => {
            let _total = r.i32()?;
            let code = r.string()?;
            Bson::JsWithScope(code, read_doc(r)?)
        }
        0x10 => Bson::Int32(r.i32()?),
        0x11 => {
            let i = r.i32()? as u32;
            let t = r.i32()? as u32;
            Bson::Timestamp(t, i)
        }
        0x12 => Bson::Int64(r.i64()?),
        0x13 => Bson::Decimal128(r.take(16)?.try_into().unwrap_or([0; 16])),
        0xFF => Bson::MinKey,
        0x7F => Bson::MaxKey,
        other => return Err(format!("BSON: unknown type 0x{other:02x}")),
    })
}

// ---------- ObjectId ----------

pub fn oid_hex(o: &[u8; 12]) -> String {
    o.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn oid_parse(s: &str) -> Option<[u8; 12]> {
    if s.len() != 24 || !s.is_ascii() {
        return None;
    }
    let mut o = [0u8; 12];
    for (i, slot) in o.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(o)
}

/// A new ObjectId: seconds, 5 random bytes of this process, a counter.
pub fn oid_new() -> [u8; 12] {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::OnceLock;
    static RAND: OnceLock<[u8; 5]> = OnceLock::new();
    static COUNTER: OnceLock<AtomicU32> = OnceLock::new();
    let r = RAND.get_or_init(|| {
        let mut b = [0u8; 5];
        let _ = openssl::rand::rand_bytes(&mut b);
        b
    });
    let c = COUNTER.get_or_init(|| {
        let mut b = [0u8; 4];
        let _ = openssl::rand::rand_bytes(&mut b);
        AtomicU32::new(u32::from_le_bytes(b))
    });
    let n = c.fetch_add(1, Ordering::SeqCst);
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as u32).unwrap_or(0);
    let mut o = [0u8; 12];
    o[..4].copy_from_slice(&secs.to_be_bytes());
    o[4..9].copy_from_slice(r);
    o[9..].copy_from_slice(&n.to_be_bytes()[1..]);
    o
}

// ---------- dates ----------

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 2024-01-02T03:04:05.678Z
pub fn iso_date(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rest = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:03}Z", rest / 3_600_000, rest % 3_600_000 / 60_000, rest % 60_000 / 1000, rest % 1000)
}

/// Reads 2024-01-02, 2024-01-02T03:04, 2024-01-02T03:04:05.678Z, ...+07:00 (no zone: UTC, as the shell's ISODate).
pub fn parse_iso_date(s: &str) -> Option<i64> {
    let s = s.trim();
    let b = s.as_bytes();
    let num = |a: usize, n: usize| -> Option<i64> {
        let part = s.get(a..a + n)?;
        if !part.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let y = num(0, 4)?;
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    let mo = num(5, 2)?;
    let d = num(8, 2)?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let mut ms = days_from_civil(y, mo, d) * 86_400_000;
    let mut i = 10;
    if i == b.len() {
        return Some(ms);
    }
    if b[i] != b'T' && b[i] != b' ' && b[i] != b't' {
        return None;
    }
    i += 1;
    let h = num(i, 2)?;
    if b.get(i + 2) != Some(&b':') {
        return None;
    }
    let mi = num(i + 3, 2)?;
    i += 5;
    let mut sec = 0;
    let mut frac = 0i64;
    if b.get(i) == Some(&b':') {
        sec = num(i + 1, 2)?;
        i += 3;
        if b.get(i) == Some(&b'.') {
            i += 1;
            let st = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let digits = &s[st..i];
            let mut f = digits.chars().take(3).collect::<String>();
            while f.len() < 3 {
                f.push('0');
            }
            frac = f.parse().ok()?;
        }
    }
    ms += h * 3_600_000 + mi * 60_000 + sec * 1000 + frac;
    match b.get(i) {
        None => Some(ms),
        Some(b'Z') | Some(b'z') if i + 1 == b.len() => Some(ms),
        Some(&c) if c == b'+' || c == b'-' => {
            let rest = &s[i + 1..];
            let (oh, om) = if rest.len() == 5 && rest.as_bytes()[2] == b':' {
                (rest[..2].parse::<i64>().ok()?, rest[3..].parse::<i64>().ok()?)
            } else if rest.len() == 4 {
                (rest[..2].parse::<i64>().ok()?, rest[2..].parse::<i64>().ok()?)
            } else if rest.len() == 2 {
                (rest.parse::<i64>().ok()?, 0)
            } else {
                return None;
            };
            let off = (oh * 60 + om) * 60_000;
            Some(if c == b'+' { ms - off } else { ms + off })
        }
        _ => None,
    }
}

// ---------- Decimal128 ----------

const DEC_BIAS: i32 = 6176;
/// 34 nines: the largest significand
const MAX_SIG: u128 = 9_999_999_999_999_999_999_999_999_999_999_999;

/// The text of a Decimal128 (the extended JSON form of $numberDecimal).
pub fn decimal_to_string(d: &[u8; 16]) -> String {
    let low = u64::from_le_bytes(d[..8].try_into().unwrap_or([0; 8]));
    let high = u64::from_le_bytes(d[8..].try_into().unwrap_or([0; 8]));
    let neg = high >> 63 == 1;
    let sign = if neg { "-" } else { "" };
    let comb = (high >> 58) & 0x1f;
    if comb == 0x1f {
        return "NaN".into();
    }
    if comb == 0x1e {
        return format!("{sign}Infinity");
    }
    let (exp, sig): (i32, u128) = if (high >> 61) & 0x3 == 0x3 {
        // the significand would be above 2^113: not canonical, counts as zero
        (((high >> 47) & 0x3fff) as i32 - DEC_BIAS, 0)
    } else {
        let s = (((high & 0x1_ffff_ffff_ffff) as u128) << 64) | low as u128;
        (((high >> 49) & 0x3fff) as i32 - DEC_BIAS, if s > MAX_SIG { 0 } else { s })
    };
    let digits = sig.to_string();
    let n = digits.len() as i32;
    let adjusted = exp + n - 1;
    if exp <= 0 && adjusted >= -6 {
        if exp == 0 {
            return format!("{sign}{digits}");
        }
        let point = n + exp;
        if point > 0 {
            return format!("{sign}{}.{}", &digits[..point as usize], &digits[point as usize..]);
        }
        return format!("{sign}0.{}{}", "0".repeat((-point) as usize), digits);
    }
    let mut out = format!("{sign}{}", &digits[..1]);
    if n > 1 {
        out.push('.');
        out.push_str(&digits[1..]);
    }
    let _ = write!(out, "E{}{}", if adjusted >= 0 { "+" } else { "" }, adjusted);
    out
}

/// Reads "1.5", "-0.001", "1E+3", "Infinity", "NaN" into a Decimal128.
pub fn decimal_parse(s: &str) -> Option<[u8; 16]> {
    let t = s.trim();
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let sign_bit = if neg { 1u64 << 63 } else { 0 };
    let lower = body.to_ascii_lowercase();
    if lower == "nan" {
        return Some(pack(0, 0x7c00_0000_0000_0000));
    }
    if lower == "inf" || lower == "infinity" {
        return Some(pack(0, sign_bit | 0x7800_0000_0000_0000));
    }
    let (mant, exp_part) = match lower.find('e') {
        Some(i) => (&body[..i], Some(&body[i + 1..])),
        None => (body, None),
    };
    let mut exp: i64 = match exp_part {
        Some(e) => e.parse().ok()?,
        None => 0,
    };
    let (int, frac) = match mant.find('.') {
        Some(i) => (&mant[..i], &mant[i + 1..]),
        None => (mant, ""),
    };
    if int.is_empty() && frac.is_empty() || !int.bytes().chain(frac.bytes()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut digits: String = format!("{int}{frac}");
    exp -= frac.len() as i64;
    let trimmed = digits.trim_start_matches('0');
    digits = if trimmed.is_empty() { "0".into() } else { trimmed.to_string() };
    // more than 34 digits: drop trailing zeros only (anything else would lose the value)
    while digits.len() > 34 {
        if digits.ends_with('0') {
            digits.pop();
            exp += 1;
        } else {
            return None;
        }
    }
    let mut sig: u128 = digits.parse().ok()?;
    // bring the exponent into range when it can be done exactly
    while exp > 6111 && sig != 0 && sig * 10 <= MAX_SIG {
        sig *= 10;
        exp -= 1;
    }
    if sig == 0 {
        exp = exp.clamp(-6176, 6111);
    }
    if !(-6176..=6111).contains(&exp) {
        return None;
    }
    let biased = (exp + DEC_BIAS as i64) as u64;
    let high = sign_bit | (biased << 49) | ((sig >> 64) as u64 & 0x1_ffff_ffff_ffff);
    Some(pack(sig as u64, high))
}

fn pack(low: u64, high: u64) -> [u8; 16] {
    let mut d = [0u8; 16];
    d[..8].copy_from_slice(&low.to_le_bytes());
    d[8..].copy_from_slice(&high.to_le_bytes());
    d
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_all_types() {
        let inner = Doc::new().with("x", 1).with("y", "z");
        let d = Doc::new()
            .with("_id", Bson::ObjectId(oid_parse("5f1d7a8e9c3b2a1d0e4f5a6b").unwrap()))
            .with("d", 1.5)
            .with("s", "héllo")
            .with("doc", inner.clone())
            .with("arr", vec![Bson::Int32(1), Bson::String("two".into()), Bson::Null])
            .with("bin", Bson::Binary(4, vec![1, 2, 3]))
            .with("old", Bson::Binary(2, vec![9, 9]))
            .with("b", true)
            .with("date", Bson::DateTime(1_700_000_000_123))
            .with("re", Bson::Regex("^a.*".into(), "im".into()))
            .with("js", Bson::JavaScript("function(){}".into()))
            .with("scope", Bson::JsWithScope("x".into(), inner))
            .with("i32", -5)
            .with("ts", Bson::Timestamp(1_700_000_000, 7))
            .with("i64", 1i64 << 40)
            .with("dec", Bson::Decimal128(decimal_parse("12.345").unwrap()))
            .with("min", Bson::MinKey)
            .with("max", Bson::MaxKey)
            .with("u", Bson::Undefined)
            .with("ptr", Bson::DbPointer("db.c".into(), [1; 12]))
            .with("sym", Bson::Symbol("s".into()));
        let bytes = encode(&d);
        assert_eq!(doc_len(&bytes), Some(bytes.len()));
        let back = decode(&bytes).unwrap();
        assert_eq!(back, d);
        // the order is kept
        assert_eq!(back.keys().next(), Some("_id"));
        assert_eq!(back.path("doc.y"), Some(&Bson::String("z".into())));
        assert_eq!(back.path("arr.1"), Some(&Bson::String("two".into())));
    }

    #[test]
    fn known_bytes() {
        // {"hello": "world"} from bsonspec.org
        let d = Doc::new().with("hello", "world");
        assert_eq!(encode(&d), b"\x16\x00\x00\x00\x02hello\x00\x06\x00\x00\x00world\x00\x00".to_vec());
        assert!(decode(b"\x16\x00\x00\x00\x02hello\x00\x06\x00\x00\x00world").is_err());
    }

    #[test]
    fn dates() {
        assert_eq!(iso_date(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(iso_date(1_700_000_000_123), "2023-11-14T22:13:20.123Z");
        assert_eq!(parse_iso_date("2023-11-14T22:13:20.123Z"), Some(1_700_000_000_123));
        assert_eq!(parse_iso_date("2023-11-15T05:13:20.123+07:00"), Some(1_700_000_000_123));
        assert_eq!(parse_iso_date("1970-01-02"), Some(86_400_000));
        assert_eq!(parse_iso_date("1969-12-31T23:59:59Z"), Some(-1000));
        assert_eq!(iso_date(-1000), "1969-12-31T23:59:59.000Z");
        assert_eq!(parse_iso_date("2023-13-01"), None);
        assert_eq!(parse_iso_date("nope"), None);
    }

    #[test]
    fn decimals() {
        for s in ["0", "1", "-1", "12.345", "0.001", "1E+3", "1.5E-10", "-0.000001", "9999999999999999999999999999999999", "Infinity", "-Infinity", "NaN", "1.000"] {
            let d = decimal_parse(s).unwrap_or_else(|| panic!("{s}"));
            assert_eq!(decimal_to_string(&d), s, "{s}");
        }
        assert_eq!(decimal_to_string(&decimal_parse("1000e0").unwrap()), "1000");
        assert_eq!(decimal_to_string(&decimal_parse(".5").unwrap()), "0.5");
        assert_eq!(decimal_to_string(&decimal_parse("1e-7").unwrap()), "1E-7");
        assert!(decimal_parse("abc").is_none());
        // the bytes of 1 (spec test vector: 0x3040000000000000 high, 1 low)
        assert_eq!(decimal_parse("1").unwrap(), pack(1, 0x3040_0000_0000_0000));
    }

    #[test]
    fn object_ids() {
        let a = oid_new();
        let b = oid_new();
        assert_ne!(a, b);
        assert_eq!(oid_parse(&oid_hex(&a)), Some(a));
        assert!(oid_parse("xyz").is_none());
    }
}
